#!/usr/bin/env python3
"""Genera PDFs de prueba grandes para medir el motor.

Ejemplos:
  python tools/gen_pdf.py --pages 5000 --out samples/clasico_5000.pdf
  python tools/gen_pdf.py --pages 20000 --modern --out samples/moderno_20000.pdf
  python tools/gen_pdf.py --pages 10000 --flat --out samples/plano_10000.pdf

--modern usa object streams + xref stream comprimidos (PDF 1.5+, lo habitual hoy).
--flat pone todas las páginas como hijas directas de la raíz (peor caso del árbol).
"""
import argparse
import os
import zlib


def page_content(i):
    # Rejilla tipo plano + texto, para tener contenido vectorial real.
    lines = ["q 0.4 w 0.7 0.7 0.7 RG"]
    for x in range(0, 596, 20):
        lines.append(f"{x} 0 m {x} 842 l S")
    for y in range(0, 843, 20):
        lines.append(f"0 {y} m 595 {y} l S")
    lines.append("Q")
    lines.append(f"BT /F1 40 Tf 72 740 Td (Pagina {i + 1}) Tj ET")
    lines.append("BT /F1 12 Tf 72 700 Td (Documento de prueba del motor PDF) Tj ET")
    return "\n".join(lines).encode()


def build(pages, flat):
    objs = {}
    counter = [0]

    def alloc():
        counter[0] += 1
        return counter[0]

    catalog = alloc()
    font = alloc()
    objs[font] = ("obj", b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")

    leaves = []
    for i in range(pages):
        p = alloc()
        c = alloc()
        leaves.append(p)
        objs[c] = ("stream", page_content(i))
        objs[p] = ("page", c)

    parent_of = {}
    counts = {p: 1 for p in leaves}
    fan = max(1, len(leaves)) if flat else 10
    level = leaves
    while True:
        new = []
        for k in range(0, len(level), fan):
            group = level[k:k + fan]
            n = alloc()
            for g in group:
                parent_of[g] = n
            counts[n] = sum(counts[g] for g in group)
            objs[n] = ("pages", group)
            new.append(n)
        level = new
        if len(level) == 1:
            break
    root = level[0]
    objs[catalog] = ("obj", b"<< /Type /Catalog /Pages %d 0 R >>" % root)

    def ser(n):
        kind = objs[n][0]
        if kind == "obj":
            return objs[n][1]
        if kind == "page":
            return (b"<< /Type /Page /Parent %d 0 R /MediaBox [0 0 595 842] "
                    b"/Resources << /Font << /F1 %d 0 R >> >> /Contents %d 0 R >>"
                    % (parent_of[n], font, objs[n][1]))
        if kind == "pages":
            kids = b" ".join(b"%d 0 R" % k for k in objs[n][1])
            parent = b" /Parent %d 0 R" % parent_of[n] if n in parent_of else b""
            return b"<< /Type /Pages /Kids [%s] /Count %d%s >>" % (kids, counts[n], parent)
        raise ValueError(kind)

    return objs, ser, catalog, alloc


def write_classic(objs, ser, catalog, compress):
    out = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for n in sorted(objs):
        offsets[n] = len(out)
        if objs[n][0] == "stream":
            data = zlib.compress(objs[n][1]) if compress else objs[n][1]
            filt = b" /Filter /FlateDecode" if compress else b""
            out += b"%d 0 obj\n<< /Length %d%s >>\nstream\n" % (n, len(data), filt)
            out += data + b"\nendstream\nendobj\n"
        else:
            out += b"%d 0 obj\n" % n + ser(n) + b"\nendobj\n"
    size = max(objs) + 1
    xref = len(out)
    out += b"xref\n0 %d\n" % size
    out += b"0000000000 65535 f\r\n"
    for n in range(1, size):
        out += b"%010d 00000 n\r\n" % offsets[n]
    out += b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n" % (size, catalog, xref)
    out += b"%%EOF\n"
    return out


def write_modern(objs, ser, catalog, alloc):
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    entries = {}
    for n in sorted(objs):
        if objs[n][0] == "stream":
            data = zlib.compress(objs[n][1])
            entries[n] = (1, len(out), 0)
            out += b"%d 0 obj\n<< /Length %d /Filter /FlateDecode >>\nstream\n" % (n, len(data))
            out += data + b"\nendstream\nendobj\n"
    nonstream = [n for n in sorted(objs) if objs[n][0] != "stream"]
    for k in range(0, len(nonstream), 200):
        chunk = nonstream[k:k + 200]
        sn = alloc()
        header = []
        bodies = bytearray()
        for idx, n in enumerate(chunk):
            header.append(b"%d %d" % (n, len(bodies)))
            bodies += ser(n) + b"\n"
            entries[n] = (2, sn, idx)
        hdr = b" ".join(header) + b"\n"
        data = zlib.compress(bytes(hdr + bodies))
        entries[sn] = (1, len(out), 0)
        out += (b"%d 0 obj\n<< /Type /ObjStm /N %d /First %d /Length %d /Filter /FlateDecode >>\nstream\n"
                % (sn, len(chunk), len(hdr), len(data)))
        out += data + b"\nendstream\nendobj\n"
    xn = alloc()
    size = xn + 1
    xref_off = len(out)
    entries[xn] = (1, xref_off, 0)
    rows = bytearray()
    for n in range(size):
        t, a, b = entries.get(n, (0, 0, 65535 if n == 0 else 0))
        rows += bytes([t]) + a.to_bytes(4, "big") + b.to_bytes(2, "big")
    data = zlib.compress(bytes(rows))
    out += (b"%d 0 obj\n<< /Type /XRef /Size %d /W [1 4 2] /Root %d 0 R /Length %d /Filter /FlateDecode >>\nstream\n"
            % (xn, size, catalog, len(data)))
    out += data + b"\nendstream\nendobj\n"
    out += b"startxref\n%d\n" % xref_off
    out += b"%%EOF\n"
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--pages", type=int, default=1000)
    ap.add_argument("--out", required=True)
    ap.add_argument("--modern", action="store_true")
    ap.add_argument("--flat", action="store_true")
    ap.add_argument("--no-compress", action="store_true")
    args = ap.parse_args()

    objs, ser, catalog, alloc = build(args.pages, args.flat)
    if args.modern:
        data = write_modern(objs, ser, catalog, alloc)
    else:
        data = write_classic(objs, ser, catalog, not args.no_compress)
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "wb") as f:
        f.write(data)
    print(f"{args.out}: {args.pages} páginas, {len(data) / 1048576:.2f} MB")


if __name__ == "__main__":
    main()
