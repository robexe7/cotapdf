#!/usr/bin/env python3
"""Genera escaneos de prueba en CCITT (fax) y JBIG2 para los tests del motor.

Necesita: pip install pillow pymupdf

  python tools/gen_scan_fixtures.py crates/motor/tests/fixtures

Codificadores independientes del nuestro:
  - CCITT G4 y G3: libtiff (a través de Pillow).
  - JBIG2 MMR: los mismos datos G4 de libtiff dentro de una región JBIG2.
  - JBIG2 aritmético (región genérica y símbolos + texto): codificador MQ escrito
    aquí siguiendo la norma T.88; se valida contra la secuencia de prueba de la
    norma (anexo H.2) y además se comprueba que MuPDF (jbig2dec) decodifica cada
    fichero exactamente igual que la imagen original. Solo si MuPDF lo confirma
    se guarda el fichero: así el test del motor no se valida contra sí mismo.

Para cada PDF se guarda también la imagen esperada en PBM (P4).
"""
import io
import os
import random
import struct
import sys

from PIL import Image, ImageDraw, ImageFont, ImageOps, TiffImagePlugin

# ---------------------------------------------------------------------------
# Imágenes de prueba
# ---------------------------------------------------------------------------


def test_image(w=613, h=397, seed=1):
    """Texto, líneas, círculos y una zona tramada (muchas rachas cortas)."""
    rnd = random.Random(seed)
    im = Image.new("1", (w, h), 1)  # 1 = blanco en Pillow
    d = ImageDraw.Draw(im)
    font = ImageFont.load_default(size=22)
    d.text((10, 8), "Motor PDF - escaneo de prueba 0123456789", font=font, fill=0)
    d.text((10, 40), "AaBbCcDdEeFfGgHhIiJjKkLlMmNnOoPpQqRrSs", font=font, fill=0)
    d.rectangle((10, 80, 300, 200), outline=0, width=3)
    d.ellipse((320, 80, 600, 260), outline=0, width=5)
    for i in range(0, 300, 7):
        d.line((10 + i, 220, 300 - i, 390), fill=0)
    # Trama aleatoria
    for y in range(270, 390):
        for x in range(320, 600):
            if rnd.random() < (x - 320) / 300:
                im.putpixel((x, y), 0)
    d.rectangle((0, 0, w - 1, h - 1), outline=0)
    return im


def wide_image():
    """Rachas muy largas (códigos de relleno extendidos > 2560)."""
    w, h = 3100, 24
    im = Image.new("1", (w, h), 1)
    d = ImageDraw.Draw(im)
    d.rectangle((5, 2, 2900, 8), fill=0)
    d.rectangle((100, 12, 3099, 20), fill=0)
    for x in range(0, w, 97):
        d.line((x, 0, x, h - 1), fill=0)
    return im


def invert(im):
    """Blanco <-> negro de una imagen de 1 bit (Image.point no sirve en modo "1")."""
    return ImageOps.invert(im.convert("L")).convert("1")


def to_pbm(im):
    """P4 con 1 = negro (convención PBM)."""
    w, h = im.size
    inv = invert(im)  # en Pillow el 1 es blanco
    return b"P4\n%d %d\n" % (w, h) + inv.tobytes()


def packed_black1(im):
    """Filas empaquetadas con 1 = negro."""
    return Image.eval(im.convert("L"), lambda v: 255 if v == 0 else 0).convert("1").tobytes()


# ---------------------------------------------------------------------------
# PDF mínimo con una imagen por página
# ---------------------------------------------------------------------------


def make_pdf(images):
    """images: lista de (ancho, alto, dict_extra, datos, objetos_extra).
    dict_extra es texto PDF; objetos_extra es una lista de (num_relativo, bytes)."""
    objs = []

    def add(body):
        objs.append(body)
        return len(objs)

    pages_num = None
    page_nums = []
    catalog = add(b"")
    pages_num = add(b"")
    for (w, h, extra, data, globals_data) in images:
        gref = b""
        if globals_data is not None:
            g = add(b"<< /Length %d >>\nstream\n" % len(globals_data) + globals_data + b"\nendstream")
            gref = b" /DecodeParms << /JBIG2Globals %d 0 R >>" % g
        img = add(
            b"<< /Type /XObject /Subtype /Image /Width %d /Height %d /BitsPerComponent 1 "
            b"/ColorSpace /DeviceGray %s%s /Length %d >>\nstream\n"
            % (w, h, extra, gref, len(data)) + data + b"\nendstream"
        )
        content = b"q %d 0 0 %d 0 0 cm /Im0 Do Q" % (w, h)
        c = add(b"<< /Length %d >>\nstream\n" % len(content) + content + b"\nendstream")
        p = add(
            b"<< /Type /Page /Parent %d 0 R /MediaBox [0 0 %d %d] "
            b"/Resources << /XObject << /Im0 %d 0 R >> >> /Contents %d 0 R >>"
            % (pages_num, w, h, img, c)
        )
        page_nums.append(p)
    objs[catalog - 1] = b"<< /Type /Catalog /Pages %d 0 R >>" % pages_num
    kids = b" ".join(b"%d 0 R" % n for n in page_nums)
    objs[pages_num - 1] = b"<< /Type /Pages /Kids [%s] /Count %d >>" % (kids, len(page_nums))
    out = bytearray(b"%PDF-1.5\n%\xe2\xe3\xcf\xd3\n")
    offs = []
    for i, o in enumerate(objs):
        offs.append(len(out))
        out += b"%d 0 obj\n" % (i + 1) + o + b"\nendobj\n"
    x = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f\r\n" % (len(objs) + 1)
    for o in offs:
        out += b"%010d 00000 n\r\n" % o
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, x)
    return bytes(out)


# ---------------------------------------------------------------------------
# CCITT con libtiff
# ---------------------------------------------------------------------------


def tiff_strip(im, compression, t4options=None):
    TiffImagePlugin.STRIP_SIZE = 1 << 30  # una sola tira
    buf = io.BytesIO()
    kw = {}
    if t4options is not None:
        kw["tiffinfo"] = {292: t4options}
    im.save(buf, "TIFF", compression=compression, **kw)
    t = Image.open(io.BytesIO(buf.getvalue()))
    offs = t.tag_v2[273]
    counts = t.tag_v2[279]
    assert len(offs) == 1, "se esperaba una sola tira"
    photometric = t.tag_v2.get(262)
    raw = buf.getvalue()[offs[0]:offs[0] + counts[0]]
    return raw, photometric


def fax_data(im, compression, t4options=None):
    """Datos fax con la convención estándar (rachas "blancas" = píxeles blancos).
    libtiff codifica como blancos los bits a 0; si Pillow guarda en
    min-is-black (0 = negro), se codifica la imagen invertida.
    Devuelve (estándar, invertido): el segundo sirve para probar /BlackIs1."""
    raw, ph = tiff_strip(im, compression, t4options)
    inv, _ = tiff_strip(ImageOps.invert(im.convert("L")).convert("1"), compression, t4options)
    return (inv, raw) if ph == 1 else (raw, inv)


# ---------------------------------------------------------------------------
# JBIG2: codificador MQ (anexo E.2 de T.88)
# ---------------------------------------------------------------------------

QE = [
    (0x5601, 1, 1, 1), (0x3401, 2, 6, 0), (0x1801, 3, 9, 0), (0x0AC1, 4, 12, 0),
    (0x0521, 5, 29, 0), (0x0221, 38, 33, 0), (0x5601, 7, 6, 1), (0x5401, 8, 14, 0),
    (0x4801, 9, 14, 0), (0x3801, 10, 14, 0), (0x3001, 11, 17, 0), (0x2401, 12, 18, 0),
    (0x1C01, 13, 20, 0), (0x1601, 29, 21, 0), (0x5601, 15, 14, 1), (0x5401, 16, 14, 0),
    (0x5101, 17, 15, 0), (0x4801, 18, 16, 0), (0x3801, 19, 17, 0), (0x3401, 20, 18, 0),
    (0x3001, 21, 19, 0), (0x2801, 22, 19, 0), (0x2401, 23, 20, 0), (0x2201, 24, 21, 0),
    (0x1C01, 25, 22, 0), (0x1801, 26, 23, 0), (0x1601, 27, 24, 0), (0x1401, 28, 25, 0),
    (0x1201, 29, 26, 0), (0x1101, 30, 27, 0), (0x0AC1, 31, 28, 0), (0x09C1, 32, 29, 0),
    (0x08A1, 33, 30, 0), (0x0521, 34, 31, 0), (0x0441, 35, 32, 0), (0x02A1, 36, 33, 0),
    (0x0221, 37, 34, 0), (0x0141, 38, 35, 0), (0x0111, 39, 36, 0), (0x0085, 40, 37, 0),
    (0x0049, 41, 38, 0), (0x0025, 42, 39, 0), (0x0015, 43, 40, 0), (0x0009, 44, 41, 0),
    (0x0005, 45, 42, 0), (0x0001, 45, 43, 0), (0x5601, 46, 46, 0),
]


class MQ:
    def __init__(self):
        self.a = 0x8000
        self.c = 0
        self.ct = 12
        self.buf = bytearray([0])  # byte "anterior" ficticio (BPST - 1)

    def encode(self, cx, i, d):
        st = cx.get(i, 0)
        idx, mps = st >> 1, st & 1
        qe, nmps, nlps, sw = QE[idx]
        if d == mps:
            self.a -= qe
            if self.a & 0x8000 == 0:
                if self.a < qe:
                    self.a = qe
                else:
                    self.c += qe
                idx = nmps
                self.renorm()
            else:
                self.c += qe
        else:
            self.a -= qe
            if self.a < qe:
                self.c += qe
            else:
                self.a = qe
            if sw:
                mps = 1 - mps
            idx = nlps
            self.renorm()
        cx[i] = (idx << 1) | mps

    def renorm(self):
        while True:
            self.a = (self.a << 1) & 0xFFFF
            self.c = (self.c << 1) & 0xFFFFFFFF
            self.ct -= 1
            if self.ct == 0:
                self.byteout()
            if self.a & 0x8000:
                break

    def byteout(self):
        b = self.buf
        if b[-1] == 0xFF:
            b.append((self.c >> 20) & 0xFF)
            self.c &= 0xFFFFF
            self.ct = 7
        elif self.c < 0x8000000:
            b.append((self.c >> 19) & 0xFF)
            self.c &= 0x7FFFF
            self.ct = 8
        else:
            b[-1] += 1
            if b[-1] == 0xFF:
                self.c &= 0x7FFFFFF
                b.append((self.c >> 20) & 0xFF)
                self.c &= 0xFFFFF
                self.ct = 7
            else:
                b.append((self.c >> 19) & 0xFF)
                self.c &= 0x7FFFF
                self.ct = 8

    def flush(self):
        tempc = self.c + self.a
        self.c |= 0xFFFF
        if self.c >= tempc:
            self.c -= 0x8000
        self.c = (self.c << self.ct) & 0xFFFFFFFF
        self.byteout()
        self.c = (self.c << self.ct) & 0xFFFFFFFF
        self.byteout()
        if self.buf[-1] != 0xFF:
            self.buf.append(0xFF)
        self.buf.append(0xAC)
        return bytes(self.buf[1:])


def check_mq():
    data = bytes.fromhex("000200510000 00C0 0352872AAAAAAAAA82C02000FCD79EF6BF7FED904F46A3BF".replace(" ", ""))
    enc = MQ()
    cx = {}
    for byte in data:
        for k in range(7, -1, -1):
            enc.encode(cx, 0, (byte >> k) & 1)
    out = enc.flush()
    expected = bytes.fromhex("84C73BFCE1A143040220000041 0DBB86F4317FFF88FF37471ADB6ADFFFAC".replace(" ", ""))
    assert out == expected, out.hex()


def enc_int(enc, cx, v):
    prev = [1]

    def bits(val, n):
        for k in range(n - 1, -1, -1):
            b = (val >> k) & 1
            enc.encode(cx, prev[0], b)
            p = prev[0]
            prev[0] = ((p << 1) | b) if p < 256 else ((((p << 1) | b) & 511) | 256)

    if v is None:  # OOB
        bits(1, 1); bits(0, 1); bits(0, 2)
        return
    s = 1 if v < 0 else 0
    a = abs(v)
    bits(s, 1)
    if a < 4:
        bits(0, 1); bits(a, 2)
    elif a < 20:
        bits(2, 2); bits(a - 4, 4)
    elif a < 84:
        bits(6, 3); bits(a - 20, 6)
    elif a < 340:
        bits(14, 4); bits(a - 84, 8)
    elif a < 4436:
        bits(30, 5); bits(a - 340, 12)
    else:
        bits(31, 5); bits(a - 4436, 32)


def enc_iaid(enc, cx, v, n):
    prev = 1
    for k in range(n - 1, -1, -1):
        b = (v >> k) & 1
        enc.encode(cx, prev, b)
        prev = (prev << 1) | b


def enc_generic(enc, cx, px, w, h, tpgdon=False):
    """Plantilla 0 con los píxeles adaptativos por defecto. px[y][x] con 1 = negro."""
    def g(x, y):
        return px[y][x] if 0 <= x < w and 0 <= y < h else 0

    ltp = 0
    for y in range(h):
        if tpgdon:
            same = px[y] == (px[y - 1] if y > 0 else [0] * w)
            sltp = int(same) ^ ltp
            enc.encode(cx, 0x9B25, sltp)
            ltp = int(same)
            if same:
                continue
        for x in range(w):
            ctx = (g(x - 2, y - 2) << 15 | g(x - 1, y - 2) << 14 | g(x, y - 2) << 13
                   | g(x + 1, y - 2) << 12 | g(x + 2, y - 2) << 11 | g(x - 3, y - 1) << 10
                   | g(x - 2, y - 1) << 9 | g(x - 1, y - 1) << 8 | g(x, y - 1) << 7
                   | g(x + 1, y - 1) << 6 | g(x + 2, y - 1) << 5 | g(x + 3, y - 1) << 4
                   | g(x - 4, y) << 3 | g(x - 3, y) << 2 | g(x - 2, y) << 1 | g(x - 1, y))
            enc.encode(cx, ctx, px[y][x])


def pixels(im):
    w, h = im.size
    return [[0 if im.getpixel((x, y)) else 1 for x in range(w)] for y in range(h)]


def segment(num, kind, refs, data):
    hdr = struct.pack(">IB", num, kind) + bytes([len(refs) << 5]) + bytes(refs) + bytes([1])
    return hdr + struct.pack(">I", len(data)) + data


def page_info(w, h):
    return struct.pack(">IIIIBH", w, h, 0, 0, 0, 0)


def region_info(w, h, x=0, y=0, op=0):
    return struct.pack(">IIiiB", w, h, x, y, op)


AT0 = bytes([3, 0xFF, 0xFD, 0xFF, 2, 0xFE, 0xFE, 0xFE])


def jbig2_generic(im, tpgdon):
    w, h = im.size
    enc = MQ()
    enc_generic(enc, {}, pixels(im), w, h, tpgdon)
    flags = 0x08 if tpgdon else 0
    data = region_info(w, h) + bytes([flags]) + AT0 + enc.flush()
    return (segment(0, 48, [], page_info(w, h)) + segment(1, 38, [], data)
            + segment(2, 49, [], b""))


def jbig2_mmr(im, g4):
    w, h = im.size
    data = region_info(w, h) + bytes([1]) + g4
    return segment(0, 48, [], page_info(w, h)) + segment(1, 38, [], data) + segment(2, 49, [], b"")


def glyphs():
    """Letras sueltas como símbolos (mapas de bits recortados)."""
    font = ImageFont.load_default(size=26)
    out = []
    for ch in "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789":
        im = Image.new("1", (40, 40), 1)
        ImageDraw.Draw(im).text((5, 2), ch, font=font, fill=0)
        inv = invert(im)
        bb = inv.getbbox()
        out.append(im.crop(bb))
    return out


def jbig2_symbols(seed=3):
    """Diccionario de símbolos (en JBIG2Globals) + región de texto en la página.
    Devuelve (globals, datos_página, imagen esperada)."""
    rnd = random.Random(seed)
    syms = glyphs()
    w, h = 700, 300
    page = Image.new("1", (w, h), 1)
    # Instancias: líneas de palabras alineadas por abajo (REFCORNER = BOTTOMLEFT).
    inst = []  # (x, t_abajo, id)
    for line in range(8):
        base = 30 + line * 34
        x = 6
        while x < w - 60:
            for _ in range(rnd.randint(2, 7)):
                i = rnd.randrange(len(syms))
                s = syms[i]
                if x + s.size[0] >= w:
                    break
                inst.append((x, base, i))
                x += s.size[0] + 2
            x += 12
    for (x, t, i) in inst:
        s = syms[i]
        sw, sh = s.size
        page.paste(Image.new("1", s.size, 0), (x, t - sh + 1), mask=invert(s))

    # --- Diccionario: clases de altura en orden, anchuras por diferencias.
    order = sorted(range(len(syms)), key=lambda i: (syms[i].size[1], syms[i].size[0]))
    new_id = {old: k for k, old in enumerate(order)}
    enc = MQ()
    cx_dh, cx_dw, cx_gb, cx_ex = {}, {}, {}, {}
    k = 0
    hc = 0
    while k < len(order):
        hh = syms[order[k]].size[1]
        enc_int(enc, cx_dh, hh - hc)
        hc = hh
        sw = 0
        while k < len(order) and syms[order[k]].size[1] == hh:
            s = syms[order[k]]
            enc_int(enc, cx_dw, s.size[0] - sw)
            sw = s.size[0]
            enc_generic(enc, cx_gb, pixels(s), s.size[0], s.size[1])
            k += 1
        enc_int(enc, cx_dw, None)
    enc_int(enc, cx_ex, 0)
    enc_int(enc, cx_ex, len(syms))
    sd = struct.pack(">H", 0) + AT0 + struct.pack(">II", len(syms), len(syms)) + enc.flush()
    globals_data = segment(0, 0, [], sd)

    # --- Región de texto (aritmética, 1 franja, REFCORNER abajo-izquierda).
    code_len = 0
    while (1 << code_len) < len(syms):
        code_len += 1
    enc = MQ()
    cx = {n: {} for n in ("IADT", "IAFS", "IADS", "IAID")}
    strips = {}
    for (x, t, i) in inst:
        strips.setdefault(t, []).append((x, i))
    enc_int(enc, cx["IADT"], 0)  # STRIPT inicial = 0
    stript = 0
    firsts = 0
    for t in sorted(strips):
        enc_int(enc, cx["IADT"], t - stript)
        stript = t
        row = sorted(strips[t])
        enc_int(enc, cx["IAFS"], row[0][0] - firsts)
        firsts = row[0][0]
        curs = firsts
        for j, (x, i) in enumerate(row):
            if j > 0:
                enc_int(enc, cx["IADS"], x - curs)
                curs = x
            enc_iaid(enc, cx["IAID"], new_id[i], code_len)
            curs += syms[i].size[0] - 1
        enc_int(enc, cx["IADS"], None)
    tr = region_info(w, h) + struct.pack(">H", 0) + struct.pack(">I", len(inst)) + enc.flush()
    data = segment(1, 48, [], page_info(w, h)) + segment(2, 6, [0], tr) + segment(3, 49, [], b"")
    return globals_data, data, page


# ---------------------------------------------------------------------------


def check_with_mupdf(pdf_bytes, expected_images):
    """MuPDF debe decodificar cada imagen exactamente como la original."""
    import fitz
    doc = fitz.open(stream=pdf_bytes, filetype="pdf")
    for pno, im in enumerate(expected_images):
        xref = doc[pno].get_images()[0][0]
        pix = fitz.Pixmap(doc, xref)
        got = Image.frombytes("L", (pix.width, pix.height), pix.samples).point(lambda v: 255 if v > 127 else 0)
        exp = im.convert("L")
        if got.tobytes() != exp.tobytes():
            diff = sum(a != b for a, b in zip(got.tobytes(), exp.tobytes()))
            return False, f"página {pno + 1}: {diff} píxeles distintos"
    return True, "ok"


def main():
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    check_mq()
    a, b = test_image(), wide_image()
    with open(os.path.join(out, "escaneo_a.pbm"), "wb") as f:
        f.write(to_pbm(a))
    with open(os.path.join(out, "escaneo_b.pbm"), "wb") as f:
        f.write(to_pbm(b))

    results = {}
    # CCITT: G4, G3 1D y G3 2D.
    for name, comp, opt, k in [("ccitt_g4", "group4", None, -1),
                               ("ccitt_g3_1d", "group3", None, 0),
                               ("ccitt_g3_2d", "group3", 1, 1)]:
        imgs = []
        for n, im in enumerate((a, b)):
            std, inv = fax_data(im, comp, opt)
            w, h = im.size
            # La segunda imagen va con los colores invertidos y /BlackIs1 true.
            raw, black_is_1 = (std, b"false") if n == 0 else (inv, b"true")
            extra = (b"/Filter /CCITTFaxDecode /DecodeParms << /K %d /Columns %d /Rows %d "
                     b"/BlackIs1 %s >>" % (k, w, h, black_is_1))
            imgs.append((w, h, extra, raw, None))
        pdf = make_pdf(imgs)
        ok, msg = check_with_mupdf(pdf, [a, b])
        results[name] = (pdf, ok, msg)

    # JBIG2 genérica aritmética (con y sin predicción típica) y MMR.
    imgs = [(a.size[0], a.size[1], b"/Filter /JBIG2Decode", jbig2_generic(a, False), None),
            (b.size[0], b.size[1], b"/Filter /JBIG2Decode", jbig2_generic(b, True), None)]
    pdf = make_pdf(imgs)
    results["jbig2_generica"] = (pdf,) + check_with_mupdf(pdf, [a, b])

    imgs = []
    for im in (a, b):
        g4, _ = fax_data(im, "group4")
        # En JBIG2 MMR el 1 es negro: rachas "negras" = píxeles negros.
        imgs.append((im.size[0], im.size[1], b"/Filter /JBIG2Decode", jbig2_mmr(im, g4), None))
    pdf = make_pdf(imgs)
    results["jbig2_mmr"] = (pdf,) + check_with_mupdf(pdf, [a, b])

    g, data, page = jbig2_symbols()
    with open(os.path.join(out, "escaneo_simbolos.pbm"), "wb") as f:
        f.write(to_pbm(page))
    pdf = make_pdf([(page.size[0], page.size[1], b"/Filter /JBIG2Decode", data, g)])
    results["jbig2_simbolos"] = (pdf,) + check_with_mupdf(pdf, [page])

    for name, (pdf, ok, msg) in results.items():
        print(f"{name:16} MuPDF: {msg}")
        if ok:
            with open(os.path.join(out, name + ".pdf"), "wb") as f:
                f.write(pdf)


if __name__ == "__main__":
    main()
