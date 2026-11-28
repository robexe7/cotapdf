"""Genera el icono de Cota PDF.

Una hoja blanca sobre un cuadrado azul redondeado, cruzada por una cota
naranja (línea de medida con sus topes): un PDF que se mide.

    python tools/gen_icono.py

Escribe crates/visor/icono.ico (16 a 256 px, para el .exe y el instalador)
y crates/visor/icono_64.rgba (64×64 en bruto, para la ventana).
"""
from pathlib import Path

from PIL import Image, ImageDraw

S = 1024  # se dibuja grande y se reduce (bordes suaves)
AZUL = (37, 99, 235, 255)
NARANJA = (245, 158, 11, 255)
GRIS = (203, 213, 225, 255)
BLANCO = (255, 255, 255, 255)


def dibujar(size: int) -> Image.Image:
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    # Fondo: cuadrado redondeado.
    d.rounded_rectangle([24, 24, S - 24, S - 24], radius=200, fill=AZUL)
    # Hoja con la esquina doblada.
    x0, y0, x1, y1 = 250, 170, 774, 854
    f = 150
    d.polygon([(x0, y0), (x1 - f, y0), (x1, y0 + f), (x1, y1), (x0, y1)], fill=BLANCO)
    d.polygon([(x1 - f, y0), (x1 - f, y0 + f), (x1, y0 + f)], fill=GRIS)
    # Renglones (solo se ven en los tamaños grandes).
    if size >= 48:
        for i, w in enumerate([300, 360, 240]):
            y = 300 + i * 70
            d.rounded_rectangle([x0 + 60, y, x0 + 60 + w, y + 26], radius=13, fill=GRIS)
    # La cota: línea de medida con topes y flechas.
    cy = 640 if size >= 48 else 560
    t = 34 if size >= 48 else 56
    lx0, lx1 = 200, 824
    d.rectangle([lx0, cy - t // 2, lx1, cy + t // 2], fill=NARANJA)
    for x in (lx0, lx1 - t):
        d.rectangle([x, cy - 110, x + t, cy + 110], fill=NARANJA)
    a = 90 if size >= 48 else 120
    d.polygon([(lx0 + t, cy), (lx0 + t + a, cy - a * 0.55), (lx0 + t + a, cy + a * 0.55)], fill=NARANJA)
    d.polygon([(lx1 - t, cy), (lx1 - t - a, cy - a * 0.55), (lx1 - t - a, cy + a * 0.55)], fill=NARANJA)
    return img.resize((size, size), Image.LANCZOS)


def main() -> None:
    out = Path(__file__).resolve().parent.parent / "crates" / "visor"
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    imgs = [dibujar(s) for s in sizes]
    imgs[-1].save(out / "icono.ico", sizes=[(s, s) for s in sizes], append_images=imgs[:-1])
    (out / "icono_64.rgba").write_bytes(dibujar(64).tobytes())
    dibujar(256).save(Path(__file__).resolve().parent / "icono_256.png")
    print("icono listo")


if __name__ == "__main__":
    main()
