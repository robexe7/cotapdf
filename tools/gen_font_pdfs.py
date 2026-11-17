#!/usr/bin/env python3
"""Genera un PDF de prueba con fuentes CFF, OpenType-CFF, CID-CFF y Type1 incrustadas.

Necesita: pip install fonttools
Usa fuentes que el usuario tenga instaladas (no se copian al repositorio):

  python tools/gen_font_pdfs.py --otf MyriadPro-Regular.otf --cid AdobeSongStd-Light.otf \
         --type1 sy______.pfb --out samples/fuentes.pdf
"""
import argparse
import zlib

from fontTools.ttLib import TTFont


def pdf_str(s):
    return "(" + s.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)") + ")"


class Pdf:
    def __init__(self):
        self.objs = []

    def add(self, body):
        self.objs.append(body)
        return len(self.objs)

    def stream(self, dict_extra, data, compress=True):
        if compress:
            data = zlib.compress(data)
            dict_extra += b" /Filter /FlateDecode"
        return self.add(b"<< /Length %d %s >>\nstream\n" % (len(data), dict_extra) + data + b"\nendstream")

    def write(self, root):
        out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        offs = []
        for i, o in enumerate(self.objs, 1):
            offs.append(len(out))
            out += b"%d 0 obj\n" % i + o + b"\nendobj\n"
        x = len(out)
        out += b"xref\n0 %d\n0000000000 65535 f\r\n" % (len(self.objs) + 1)
        for o in offs:
            out += b"%010d 00000 n\r\n" % o
        out += b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n" % (len(self.objs) + 1, root, x)
        out += b"%%EOF\n"
        return bytes(out)


def widths_winansi(font):
    cmap = font.getBestCmap()
    upem = font["head"].unitsPerEm
    hmtx = font["hmtx"]
    ws = []
    for code in range(32, 127):
        g = cmap.get(code)
        ws.append(round(hmtx[g][0] * 1000 / upem) if g else 0)
    return b"[" + b" ".join(b"%d" % w for w in ws) + b"]"


def simple_font(pdf, font, name, ff_key, ff_obj, subtype=b"Type1"):
    fd = pdf.add(b"<< /Type /FontDescriptor /FontName /%s /Flags 32 /FontBBox [-200 -300 1200 1000] "
                 b"/ItalicAngle 0 /Ascent 750 /Descent -250 /CapHeight 700 /StemV 80 /%s %d 0 R >>"
                 % (name, ff_key, ff_obj))
    return pdf.add(b"<< /Type /Font /Subtype /%s /BaseFont /%s /FirstChar 32 /LastChar 126 /Widths %s "
                   b"/Encoding /WinAnsiEncoding /FontDescriptor %d 0 R >>"
                   % (subtype, name, widths_winansi(font), fd))


def read_pfb(path):
    data = open(path, "rb").read()
    parts, i = [], 0
    while i < len(data) and data[i] == 0x80 and data[i + 1] in (1, 2):
        n = int.from_bytes(data[i + 2:i + 6], "little")
        parts.append((data[i + 1], data[i + 6:i + 6 + n]))
        i += 6 + n
    clear = b"".join(p for t, p in parts if t == 1 and b"cleartomark" not in p)
    binary = b"".join(p for t, p in parts if t == 2)
    trailer = b"".join(p for t, p in parts if t == 1 and b"cleartomark" in p)
    return clear, binary, trailer


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--otf", required=True)
    ap.add_argument("--cid", required=True)
    ap.add_argument("--type1", required=True)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    pdf = Pdf()

    otf = TTFont(a.otf)
    otf_bytes = open(a.otf, "rb").read()
    cff_bytes = otf.reader["CFF "]

    # F1: OpenType-CFF completo.  F2: CFF desnudo (Type1C).
    ff1 = pdf.stream(b"/Subtype /OpenType", otf_bytes)
    f1 = simple_font(pdf, otf, b"MyriadOT", b"FontFile3", ff1)
    ff2 = pdf.stream(b"/Subtype /Type1C", cff_bytes)
    f2 = simple_font(pdf, otf, b"MyriadCFF", b"FontFile3", ff2)

    # F3: Type1 (Symbol), con su codificación propia.
    clear, binary, trailer = read_pfb(a.type1)
    ff3 = pdf.stream(b"/Length1 %d /Length2 %d /Length3 %d" % (len(clear), len(binary), len(trailer)),
                     clear + binary + trailer)
    fd3 = pdf.add(b"<< /Type /FontDescriptor /FontName /Symbol /Flags 4 /FontBBox [-180 -293 1090 1010] "
                  b"/ItalicAngle 0 /Ascent 1010 /Descent -293 /CapHeight 700 /StemV 85 /FontFile %d 0 R >>" % ff3)
    f3 = pdf.add(b"<< /Type /Font /Subtype /Type1 /BaseFont /Symbol /FontDescriptor %d 0 R >>" % fd3)

    # F4: CFF con CID (chino), Identity-H.
    cid = TTFont(a.cid)
    ccmap = cid.getBestCmap()
    text_cn = "中文字体测试"
    cids = [int(ccmap[ord(ch)][3:]) for ch in text_cn]
    upem = cid["head"].unitsPerEm
    w = b" ".join(b"%d [%d]" % (c, round(cid["hmtx"][ccmap[ord(ch)]][0] * 1000 / upem))
                  for c, ch in zip(cids, text_cn))
    ff4 = pdf.stream(b"/Subtype /CIDFontType0C", cid.reader["CFF "])
    fd4 = pdf.add(b"<< /Type /FontDescriptor /FontName /AdobeSong /Flags 4 /FontBBox [-200 -300 1200 1000] "
                  b"/ItalicAngle 0 /Ascent 880 /Descent -120 /CapHeight 700 /StemV 80 /FontFile3 %d 0 R >>" % ff4)
    cidf = pdf.add(b"<< /Type /Font /Subtype /CIDFontType0 /BaseFont /AdobeSong "
                   b"/CIDSystemInfo << /Registry (Adobe) /Ordering (GB1) /Supplement 4 >> "
                   b"/FontDescriptor %d 0 R /DW 1000 /W [%s] >>" % (fd4, w))
    f4 = pdf.add(b"<< /Type /Font /Subtype /Type0 /BaseFont /AdobeSong /Encoding /Identity-H "
                 b"/DescendantFonts [%d 0 R] >>" % cidf)
    hex_cn = "".join("%04X" % c for c in cids)

    content = "\n".join([
        "BT /F1 40 Tf 40 760 Td (OpenType CFF: Hola Mundo 123) Tj ET",
        "BT /F2 40 Tf 40 680 Td (CFF desnudo: Hola Mundo 123) Tj ET",
        "BT /F3 40 Tf 40 600 Td (abgdpWS) Tj ET",
        "BT /F1 16 Tf 360 600 Td (<- Symbol Type1: alfa beta gamma delta pi Omega Sigma) Tj ET",
        f"BT /F4 48 Tf 40 500 Td <{hex_cn}> Tj ET",
        "BT /F1 16 Tf 360 510 Td (<- CID-CFF chino) Tj ET",
    ]).encode()
    cs = pdf.stream(b"", content)
    page = pdf.add(b"<< /Type /Page /Parent 999 0 R /MediaBox [0 0 842 842] "
                   b"/Resources << /Font << /F1 %d 0 R /F2 %d 0 R /F3 %d 0 R /F4 %d 0 R >> >> /Contents %d 0 R >>"
                   % (f1, f2, f3, f4, cs))
    pages = pdf.add(b"<< /Type /Pages /Kids [%d 0 R] /Count 1 >>" % page)
    pdf.objs[page - 1] = pdf.objs[page - 1].replace(b"999 0 R", b"%d 0 R" % pages)
    root = pdf.add(b"<< /Type /Catalog /Pages %d 0 R >>" % pages)
    open(a.out, "wb").write(pdf.write(root))
    print(a.out)


if __name__ == "__main__":
    main()
