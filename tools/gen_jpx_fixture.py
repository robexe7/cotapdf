"""Genera crates/motor/tests/fixtures/jpx.pdf: una página con una imagen
JPEG 2000 (JPXDecode) de 64x48 en cuatro franjas de color, sin pérdidas.

    python tools/gen_jpx_fixture.py
"""
import io
from pathlib import Path

from PIL import Image

W, H = 64, 48
COLORS = [(220, 30, 30), (30, 160, 60), (30, 60, 200), (240, 200, 40)]

img = Image.new("RGB", (W, H))
for y in range(H):
    for x in range(W):
        img.putpixel((x, y), COLORS[x * 4 // W])
buf = io.BytesIO()
img.save(buf, format="JPEG2000", irreversible=False)  # sin pérdidas
jp2 = buf.getvalue()

objs = [
    b"<< /Type /Catalog /Pages 2 0 R >>",
    b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 48] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>",
]
content = b"q 64 0 0 48 0 0 cm /Im0 Do Q"
objs.append(b"<< /Length %d >>\nstream\n" % len(content) + content + b"\nendstream")
# Sin /ColorSpace ni /BitsPerComponent: en JPX los da la propia imagen.
objs.append(b"<< /Type /XObject /Subtype /Image /Width %d /Height %d /Filter /JPXDecode /Length %d >>\nstream\n" % (W, H, len(jp2)) + jp2 + b"\nendstream")

out = bytearray(b"%PDF-1.7\n")
offs = []
for i, o in enumerate(objs):
    offs.append(len(out))
    out += b"%d 0 obj\n" % (i + 1) + o + b"\nendobj\n"
x = len(out)
out += b"xref\n0 %d\n0000000000 65535 f\r\n" % (len(objs) + 1)
for o in offs:
    out += b"%010d 00000 n\r\n" % o
out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, x)
dest = Path(__file__).resolve().parent.parent / "crates/motor/tests/fixtures/jpx.pdf"
dest.write_bytes(out)
print(dest, len(out), "bytes")
