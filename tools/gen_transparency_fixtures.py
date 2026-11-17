#!/usr/bin/env python3
"""PDF de prueba de transparencias y referencias de MuPDF.

Necesita: pip install pymupdf

  python tools/gen_transparency_fixtures.py crates/motor/tests/fixtures

Páginas (100x100 pt):
  1. Los 16 modos de fusión sobre un fondo de dos colores.
  2. Máscara suave de luminosidad (un degradado) sobre un rectángulo rojo.
  3. Máscara suave de alfa (forma semitransparente) y con /BC y /TR.
  4. Grupo de transparencia con opacidad 0,5: lo que se solapa dentro no se
     oscurece dos veces (comparado con lo mismo sin grupo).
Crea transparencias.pdf y transparencias_N.ppm (MuPDF a 72 ppp).
"""
import os
import sys

import fitz

sys.path.insert(0, os.path.dirname(__file__))
from gen_shading_fixtures import Pdf  # noqa: E402

MODES = ["Normal", "Multiply", "Screen", "Overlay", "Darken", "Lighten", "ColorDodge", "ColorBurn",
         "HardLight", "SoftLight", "Difference", "Exclusion", "Hue", "Saturation", "Color", "Luminosity"]


def main():
    out = sys.argv[1]
    pdf = Pdf()
    pages = []

    # 1. Modos de fusión.
    gs = " ".join("/B%d << /BM /%s >>" % (i, m) for i, m in enumerate(MODES))
    c = "1 0.5 0 rg 0 0 50 100 re f 0.2 0.4 0.8 rg 50 0 50 100 re f\n"
    for i in range(16):
        x, y = (i % 4) * 25, (i // 4) * 25
        c += "q /B%d gs 0.3 0.8 0.5 rg %d %d 20 20 re f 0.9 0.1 0.6 rg %d %d 8 8 re f Q\n" % (
            i, x + 2, y + 2, x + 14, y + 14)
    pages.append((c, "<< /ExtGState << %s >> >>" % gs))

    # 2. Máscara de luminosidad: degradado de negro a blanco.
    g = pdf.stream("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency /CS /DeviceGray >> "
                   "/Resources << /Shading << /S << /ShadingType 2 /ColorSpace /DeviceGray /Coords [10 0 90 0] "
                   "/Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> /Extend [true true] >> >> >>",
                   "/S sh")
    c = ("0 0 1 rg 0 0 100 100 re f 1 1 0 rg 0 0 50 50 re f 50 50 50 50 re f "
         "q /M gs 1 0 0 rg 10 10 80 80 re f Q")
    pages.append((c, "<< /ExtGState << /M << /SMask << /S /Luminosity /G %d 0 R >> >> >> >>" % g))

    # 3. Máscara de alfa y máscara de luminosidad con fondo blanco y transferencia invertida.
    ga = pdf.stream("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency >> "
                    "/Resources << /ExtGState << /H << /ca 0.4 >> >> >>",
                    "/H gs 0 0 0 rg 20 50 m 50 95 l 80 50 l h f 1 0 0 rg 0 0 100 30 re f")
    gl = pdf.stream("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency /CS /DeviceGray >>",
                    "0.25 g 0 0 50 45 re f")
    c = ("0.9 0.9 0.9 rg 0 0 100 100 re f "
         "q /A gs 0 0.5 1 rg 0 0 100 100 re f Q "
         "q /L gs 0.6 0 0.6 rg 5 5 90 40 re f Q")
    pages.append((c, "<< /ExtGState << /A << /SMask << /S /Alpha /G %d 0 R >> >> "
                     "/L << /SMask << /S /Luminosity /G %d 0 R /BC [1] "
                     "/TR << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >> >> >> >> >>" % (ga, gl)))

    # 4. Grupo con opacidad (izquierda) frente a objetos sueltos con opacidad (derecha).
    form = pdf.stream("/Type /XObject /Subtype /Form /BBox [0 0 50 100] /Group << /S /Transparency >>",
                      "1 0 0 rg 5 20 30 40 re f 0 0 1 rg 15 40 30 40 re f")
    c = ("0 0.6 0 rg 0 45 100 10 re f "
         "q /T gs /F Do Q "
         "q /T gs 1 0 0 1 50 0 cm 1 0 0 rg 5 20 30 40 re f 0 0 1 rg 15 40 30 40 re f Q")
    pages.append((c, "<< /ExtGState << /T << /ca 0.5 >> >> /XObject << /F %d 0 R >> >>" % form))

    data = pdf.build(pages)
    path = os.path.join(out, "transparencias.pdf")
    with open(path, "wb") as fh:
        fh.write(data)
    doc = fitz.open(path)
    for i, page in enumerate(doc):
        pix = page.get_pixmap(matrix=fitz.Matrix(1, 1), alpha=False)
        with open(os.path.join(out, "transparencias_%d.ppm" % (i + 1)), "wb") as fh:
            fh.write(b"P6\n%d %d\n255\n" % (pix.width, pix.height) + pix.samples)
    print(path, len(doc), "páginas")


if __name__ == "__main__":
    main()
