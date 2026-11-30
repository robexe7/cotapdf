"""Genera el icono de Cota PDF y las imágenes del instalador.

El diseño es el de crates/visor/icono.svg (versión «COTA»): un cuadrado azul
redondeado, unas paredes blancas en forma de C (un plano visto desde arriba
y la C de Cota) y debajo una cota naranja (la línea con topes que marca una
medida en un plano). Aquí se dibuja con esa misma geometría, en una
cuadrícula de 128 y a 16 veces el tamaño final, para que salga nítido en
todos los tamaños.

    python tools/gen_icono.py

Escribe:
  crates/visor/icono.ico        16 a 256 px, para el .exe
  crates/visor/icono_64.rgba    64×64 en bruto, para la ventana
  instalador/imagenes/*.bmp     imágenes del instalador (normal, 150 % y 200 %)
  tools/icono_256.png           vista previa

Las imágenes del instalador llevan texto: necesita las fuentes Segoe UI de
Windows (en otro sistema, pon la ruta de una fuente en FUENTE_*).
"""
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

AZUL = (0x17, 0x64, 0xAC)
NARANJA = (0xFF, 0x9A, 0x32)
BLANCO = (255, 255, 255)

RAIZ = Path(__file__).resolve().parent.parent
FUENTE_NEGRITA = "C:/Windows/Fonts/segoeuib.ttf"
FUENTE_FINA = "C:/Windows/Fonts/segoeuisl.ttf"
FUENTE_NORMAL = "C:/Windows/Fonts/segoeui.ttf"

# Trazos del SVG (grosor 8, extremos cuadrados) como rectángulos de la
# cuadrícula de 128: (x0, y0, x1, y1).
PAREDES = [(39, 36, 87, 44), (79, 36, 87, 56), (39, 36, 47, 86), (39, 78, 87, 86)]
COTA = [(35, 99, 93, 107), (35, 93, 43, 113), (85, 93, 93, 113)]


def simbolo(d: ImageDraw.ImageDraw, ox: float, oy: float, k: float, fondo: bool) -> None:
    """Dibuja el icono con la cuadrícula de 128 escalada `k` desde (ox, oy)."""
    if fondo:
        d.rounded_rectangle([ox + 2 * k, oy + 2 * k, ox + 126 * k, oy + 126 * k], radius=25 * k, fill=AZUL)
    for rects, color in ((PAREDES, BLANCO), (COTA, NARANJA)):
        for x0, y0, x1, y1 in rects:
            d.rectangle([ox + x0 * k, oy + y0 * k, ox + x1 * k - 1, oy + y1 * k - 1], fill=color)


def icono(size: int) -> Image.Image:
    ss = 16
    img = Image.new("RGBA", (size * ss, size * ss), (0, 0, 0, 0))
    simbolo(ImageDraw.Draw(img), 0, 0, size * ss / 128, True)
    return img.resize((size, size), Image.LANCZOS)


def instalador_grande(w: int, h: int) -> Image.Image:
    """Panel izquierdo de las páginas de bienvenida y final: azul, el símbolo
    y el nombre."""
    ss = 4
    img = Image.new("RGB", (w * ss, h * ss), AZUL)
    d = ImageDraw.Draw(img)
    k = w * ss * 0.78 / 128
    ox = (w * ss - 128 * k) / 2
    simbolo(d, ox, h * ss * 0.16, k, False)
    img = img.resize((w, h), Image.LANCZOS)
    d = ImageDraw.Draw(img)
    s = w / 164
    negrita = ImageFont.truetype(FUENTE_NEGRITA, round(27 * s))
    fina = ImageFont.truetype(FUENTE_FINA, round(27 * s))
    lema = ImageFont.truetype(FUENTE_NORMAL, round(11 * s))
    a, b = "Cota", " PDF"
    wa = d.textlength(a, font=negrita)
    wb = d.textlength(b, font=fina)
    x = (w - wa - wb) / 2
    y = h * 0.62
    d.text((x, y), a, font=negrita, fill=BLANCO)
    d.text((x + wa, y), b, font=fina, fill=BLANCO)
    t = "Planos en PDF, medidos"
    d.text(((w - d.textlength(t, font=lema)) / 2, y + 40 * s), t, font=lema, fill=(0xCF, 0xE0, 0xF2))
    return img


def instalador_pequeno(n: int) -> Image.Image:
    """Arriba a la derecha de las demás páginas: el icono sobre blanco."""
    img = Image.new("RGB", (n, n), BLANCO)
    ic = icono(round(n * 0.9))
    img.paste(ic, ((n - ic.width) // 2, (n - ic.height) // 2), ic)
    return img


def main() -> None:
    visor = RAIZ / "crates" / "visor"
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    imgs = [icono(s) for s in sizes]
    imgs[-1].save(visor / "icono.ico", sizes=[(s, s) for s in sizes], append_images=imgs[:-1])
    (visor / "icono_64.rgba").write_bytes(icono(64).tobytes())
    icono(256).save(RAIZ / "tools" / "icono_256.png")

    # Android: icono de la app en cada densidad de pantalla.
    for carpeta, n in (("mdpi", 48), ("hdpi", 72), ("xhdpi", 96), ("xxhdpi", 144), ("xxxhdpi", 192)):
        d = RAIZ / "android" / "app" / "src" / "main" / "res" / f"mipmap-{carpeta}"
        d.mkdir(parents=True, exist_ok=True)
        icono(n).save(d / "ic_launcher.png")

    out = RAIZ / "instalador" / "imagenes"
    out.mkdir(parents=True, exist_ok=True)
    for pct, (w, h), n in ((100, (164, 314), 55), (150, (246, 471), 83), (200, (328, 628), 110)):
        instalador_grande(w, h).save(out / f"grande-{pct}.bmp")
        instalador_pequeno(n).save(out / f"pequena-{pct}.bmp")
    print("icono e imágenes del instalador listos")


if __name__ == "__main__":
    main()
