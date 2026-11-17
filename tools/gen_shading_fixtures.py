#!/usr/bin/env python3
"""Genera un PDF con los 7 tipos de degradado y patrones de mosaico, y las
imágenes de referencia de MuPDF (render independiente del nuestro).

Necesita: pip install pymupdf

  python tools/gen_shading_fixtures.py crates/motor/tests/fixtures

Crea degradados.pdf (una página de 100x100 pt por caso) y degradados_N.ppm
(render de MuPDF a 72 ppp de cada página).
"""
import os
import struct
import sys

import fitz


class Pdf:
    def __init__(self):
        self.objs = []

    def add(self, body):
        self.objs.append(body)
        return len(self.objs)

    def stream(self, dict_body, data):
        if isinstance(data, str):
            data = data.encode()
        return self.add(b"<< %s /Length %d >>\nstream\n" % (dict_body.encode(), len(data)) + data + b"\nendstream")

    def build(self, pages):
        """pages: lista de (contenido, recursos)."""
        catalog = self.add(b"")
        pages_num = self.add(b"")
        kids = []
        for content, res in pages:
            c = self.stream("", content)
            kids.append(self.add(b"<< /Type /Page /Parent %d 0 R /MediaBox [0 0 100 100] /Resources %s /Contents %d 0 R >>"
                                 % (pages_num, res.encode(), c)))
        self.objs[catalog - 1] = b"<< /Type /Catalog /Pages %d 0 R >>" % pages_num
        self.objs[pages_num - 1] = b"<< /Type /Pages /Kids [%s] /Count %d >>" % (
            b" ".join(b"%d 0 R" % k for k in kids), len(kids))
        out = bytearray(b"%PDF-1.7\n")
        offs = []
        for i, o in enumerate(self.objs):
            offs.append(len(out))
            out += b"%d 0 obj\n" % (i + 1) + o + b"\nendobj\n"
        x = len(out)
        out += b"xref\n0 %d\n0000000000 65535 f\r\n" % (len(self.objs) + 1)
        for o in offs:
            out += b"%010d 00000 n\r\n" % o
        out += b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(self.objs) + 1, catalog, x)
        return bytes(out)


def u16(v, lo, hi):
    return struct.pack(">H", round((v - lo) / (hi - lo) * 65535))


def rgb8(c):
    return bytes(round(v * 255) for v in c)


def main():
    out = sys.argv[1]
    pdf = Pdf()
    pages = []
    red, green, blue, yellow = (1, 0, 0), (0, 1, 0), (0, 0, 1), (1, 1, 0)
    magenta, cyan, white = (1, 0, 1), (0, 1, 1), (1, 1, 1)

    # 1. Axial con extensión, girado y recortado.
    pages.append(("q 1 0 0 1 0 0 cm 10 15 80 70 re W n 0.9 0.4 -0.4 0.9 30 -10 cm /S sh Q",
                  "<< /Shading << /S << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [20 20 80 60] "
                  "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> "
                  "/Extend [true true] >> >> >>"))

    # 2. Radial con función por tramos, extensión solo al final.
    pages.append(("/S sh",
                  "<< /Shading << /S << /ShadingType 3 /ColorSpace /DeviceRGB /Coords [40 40 5 55 55 40] "
                  "/Function << /FunctionType 3 /Domain [0 1] /Bounds [0.5] /Encode [0 1 0 1] /Functions ["
                  "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 0] /C1 [1 0 0] /N 1 >> "
                  "<< /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 0.5] /N 2 >> ] >> "
                  "/Extend [false true] >> >> >>"))

    # 3. Por función (tipo 1) con una función PostScript (tipo 4).
    f = pdf.stream("/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]", "{ 2 copy mul }")
    pages.append(("/S sh",
                  "<< /Shading << /S << /ShadingType 1 /ColorSpace /DeviceRGB /Domain [0 1 0 1] "
                  "/Matrix [80 0 0 80 10 10] /Function %d 0 R >> >> >>" % f))

    # 4. Malla libre (tipo 4) con un lado compartido (bandera 1).
    data = b""
    for flag, (x, y), c in [(0, (10, 10), red), (0, (90, 10), green), (0, (50, 90), blue), (1, (90, 90), yellow)]:
        data += bytes([flag]) + u16(x, 0, 100) + u16(y, 0, 100) + rgb8(c)
    s = pdf.stream("/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 16 /BitsPerComponent 8 "
                   "/BitsPerFlag 8 /Decode [0 100 0 100 0 1 0 1 0 1]", data)
    pages.append(("/S sh", "<< /Shading << /S %d 0 R >> >>" % s))

    # 5. Rejilla (tipo 5) con función muestreada.
    fs = pdf.stream("/FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [3] /BitsPerSample 8",
                    bytes([255, 0, 0, 0, 255, 0, 0, 0, 255]))
    data = b""
    for row, y in enumerate([10, 50, 90]):
        for col, x in enumerate([10, 55, 90]):
            t = (row + col) / 4
            data += u16(x + (5 if row == 1 else 0), 0, 100) + u16(y, 0, 100) + u16(t, 0, 1)
    s = pdf.stream("/ShadingType 5 /ColorSpace /DeviceRGB /BitsPerCoordinate 16 /BitsPerComponent 16 "
                   "/VerticesPerRow 3 /Decode [0 100 0 100 0 1] /Function %d 0 R" % fs, data)
    pages.append(("/S sh", "<< /Shading << /S %d 0 R >> >>" % s))

    # 6. Dos parches de Coons (tipo 6); el segundo comparte un lado (bandera 2).
    p1 = [(10, 10), (5, 35), (15, 65), (10, 90), (25, 95), (35, 85), (50, 90),
          (55, 65), (45, 35), (50, 10), (35, 5), (25, 15)]
    p2 = [(65, 5), (75, 15), (90, 10), (95, 35), (85, 65), (90, 90), (75, 95), (65, 85)]
    data = bytes([0]) + b"".join(u16(x, 0, 100) + u16(y, 0, 100) for x, y in p1)
    data += b"".join(rgb8(c) for c in (red, green, blue, yellow))
    data += bytes([2]) + b"".join(u16(x, 0, 100) + u16(y, 0, 100) for x, y in p2)
    data += rgb8(magenta) + rgb8(cyan)
    s = pdf.stream("/ShadingType 6 /ColorSpace /DeviceRGB /BitsPerCoordinate 16 /BitsPerComponent 8 "
                   "/BitsPerFlag 8 /Decode [0 100 0 100 0 1 0 1 0 1]", data)
    pages.append(("/S sh", "<< /Shading << /S %d 0 R >> >>" % s))

    # 7. Parche de producto tensorial (tipo 7) con puntos interiores desplazados.
    p = [(10, 10), (10, 37), (10, 63), (10, 90), (37, 90), (63, 90), (90, 90), (90, 63),
         (90, 37), (90, 10), (63, 10), (37, 10), (60, 30), (30, 70), (63, 63), (70, 20)]
    data = bytes([0]) + b"".join(u16(x, 0, 100) + u16(y, 0, 100) for x, y in p)
    data += b"".join(rgb8(c) for c in (red, green, blue, white))
    s = pdf.stream("/ShadingType 7 /ColorSpace /DeviceRGB /BitsPerCoordinate 16 /BitsPerComponent 8 "
                   "/BitsPerFlag 8 /Decode [0 100 0 100 0 1 0 1 0 1]", data)
    pages.append(("/S sh", "<< /Shading << /S %d 0 R >> >>" % s))

    # 8. Patrón de degradado rellenando una estrella (con matriz de patrón).
    star = "50 95 m 61 62 l 95 62 l 67 42 l 78 8 l 50 28 l 22 8 l 33 42 l 5 62 l 39 62 l h f"
    pages.append(("/Pattern cs /P scn " + star,
                  "<< /Pattern << /P << /PatternType 2 /Matrix [1 0 0 1 10 0] /Shading << /ShadingType 2 "
                  "/ColorSpace /DeviceRGB /Coords [0 0 80 0] /Function << /FunctionType 2 /Domain [0 1] "
                  "/C0 [0 0.5 0] /C1 [1 0.8 0] /N 1 >> /Extend [true true] >> >> >> >>"))

    # 9. Mosaicos: con color propio (girado 30°) y sin color (rayas verdes).
    cell = pdf.stream("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 "
                      "/Matrix [0.866 0.5 -0.5 0.866 0 0] /Resources << >>",
                      "1 0 0 rg 0 0 5 5 re f 0 0 1 rg 5 5 5 5 re f")
    stripes = pdf.stream("/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 6 10] /XStep 6 /YStep 10 "
                         "/Resources << >>", "0 0 2 10 re f")
    pages.append(("/Pattern cs /A scn 50 5 45 90 re f /C cs 0 0.6 0 /B scn 5 5 40 90 re f",
                  "<< /Pattern << /A %d 0 R /B %d 0 R >> /ColorSpace << /C [/Pattern /DeviceRGB] >> >>"
                  % (cell, stripes)))

    data = pdf.build(pages)
    path = os.path.join(out, "degradados.pdf")
    with open(path, "wb") as fh:
        fh.write(data)
    doc = fitz.open(path)
    for i, page in enumerate(doc):
        pix = page.get_pixmap(matrix=fitz.Matrix(1, 1), alpha=False)
        with open(os.path.join(out, "degradados_%d.ppm" % (i + 1)), "wb") as fh:
            fh.write(b"P6\n%d %d\n255\n" % (pix.width, pix.height) + pix.samples)
    print(path, len(doc), "páginas")


if __name__ == "__main__":
    main()
