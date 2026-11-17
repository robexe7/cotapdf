#!/usr/bin/env python3
"""Genera fuentes mínimas propias para los tests (sin problemas de licencia):

  crates/motor/tests/fixtures/mini.otf   OpenType-CFF con glifos A (rectángulo) y B (con curva)
  crates/motor/tests/fixtures/mini.t1    Type1 (texto + parte eexec) con los mismos glifos

  python tools/gen_font_fixtures.py      (necesita: pip install fonttools)
"""
import os

from fontTools.fontBuilder import FontBuilder
from fontTools.misc import eexec
from fontTools.pens.basePen import BasePen
from fontTools.pens.t2CharStringPen import T2CharStringPen


def t1_num(v):
    v = int(round(v))
    if -107 <= v <= 107:
        return bytes([v + 139])
    if 108 <= v <= 1131:
        v -= 108
        return bytes([247 + (v >> 8), v & 0xFF])
    if -1131 <= v <= -108:
        v = -v - 108
        return bytes([251 + (v >> 8), v & 0xFF])
    return b"\xff" + v.to_bytes(4, "big", signed=True)


class T1Pen(BasePen):
    """Charstrings Type1 mínimos: hsbw, rmoveto, rlineto, rrcurveto, closepath, endchar."""

    def __init__(self, width):
        super().__init__(None)
        self.code = bytearray(t1_num(0) + t1_num(width) + b"\x0d")  # 0 w hsbw
        self.cur = (0, 0)

    def _rel(self, p):
        d = (p[0] - self.cur[0], p[1] - self.cur[1])
        self.cur = p
        return t1_num(d[0]) + t1_num(d[1])

    def _moveTo(self, p):
        self.code += self._rel(p) + b"\x15"

    def _lineTo(self, p):
        self.code += self._rel(p) + b"\x05"

    def _curveToOne(self, p1, p2, p3):
        self.code += self._rel(p1) + self._rel(p2) + self._rel(p3) + b"\x08"

    def _closePath(self):
        self.code += b"\x09"

    def bytecode(self):
        return bytes(self.code + b"\x0e")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "crates", "motor", "tests", "fixtures")
GLYPHS = {".notdef": 500, "A": 700, "B": 650}


def draw(pen, name):
    if name == "A":  # rectángulo 100..600 x 0..700
        pen.moveTo((100, 0)); pen.lineTo((600, 0)); pen.lineTo((600, 700)); pen.lineTo((100, 700))
        pen.closePath()
    elif name == "B":  # D con una curva: 50..550 x 0..700
        pen.moveTo((50, 0)); pen.lineTo((300, 0))
        pen.curveTo((480, 0), (550, 150), (550, 350))
        pen.curveTo((550, 550), (480, 700), (300, 700))
        pen.lineTo((50, 700)); pen.closePath()


def otf():
    fb = FontBuilder(1000, isTTF=False)
    fb.setupGlyphOrder(list(GLYPHS))
    fb.setupCharacterMap({0x41: "A", 0x42: "B"})
    cs = {}
    for n, w in GLYPHS.items():
        pen = T2CharStringPen(w, None)
        draw(pen, n)
        cs[n] = pen.getCharString()
    fb.setupCFF("MiniCFF", {"FullName": "MiniCFF"}, cs, {})
    fb.setupHorizontalMetrics({n: (w, 0) for n, w in GLYPHS.items()})
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable({"familyName": "Mini", "styleName": "Regular"})
    fb.setupOS2()
    fb.setupPost()
    fb.save(os.path.join(OUT, "mini.otf"))


def t1():
    def charstring(name, w):
        pen = T1Pen(w)
        draw(pen, name)
        return eexec.encrypt(b"\0\0\0\0" + pen.bytecode(), 4330)[0]

    priv = bytearray(b"dup /Private 8 dict dup begin\n"
                     b"/RD{string currentfile exch readstring pop}executeonly def\n"
                     b"/ND{noaccess def}executeonly def\n/NP{noaccess put}executeonly def\n"
                     b"/lenIV 4 def\n/password 5839 def\n/MinFeature{16 16} def\n/BlueValues [] def\n"
                     b"/Subrs 1 array\n")
    ret = eexec.encrypt(b"\0\0\0\0\x0b", 4330)[0]
    priv += b"dup 0 %d RD " % len(ret) + ret + b" NP\nND\n"
    priv += b"2 index /CharStrings %d dict dup begin\n" % len(GLYPHS)
    for n, w in GLYPHS.items():
        b = charstring(n, w)
        priv += b"/%s %d RD " % (n.encode(), len(b)) + b + b" ND\n"
    priv += b"end\nend\nreadonly put\nnoaccess put\ndup /FontName get exch definefont pop\n"
    priv += b"mark currentfile closefile\n"
    clear = (b"%!PS-AdobeFont-1.0: MiniT1 001.000\n11 dict begin\n/FontName /MiniT1 def\n"
             b"/Encoding StandardEncoding def\n/PaintType 0 def\n/FontType 1 def\n"
             b"/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/FontBBox {0 0 700 700} readonly def\n"
             b"currentdict end\ncurrentfile eexec\n")
    enc = eexec.encrypt(b"\x12\x34\x56\x78" + bytes(priv), 55665)[0]
    trailer = (b"0" * 64 + b"\n") * 8 + b"cleartomark\n"
    with open(os.path.join(OUT, "mini.t1"), "wb") as f:
        f.write(clear + enc + trailer)


os.makedirs(OUT, exist_ok=True)
otf()
t1()
print("ok")
