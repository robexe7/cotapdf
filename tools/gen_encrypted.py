#!/usr/bin/env python3
"""Genera PDFs cifrados de prueba con pypdf (implementación independiente de la nuestra).

Necesita: pip install pypdf cryptography

  python tools/gen_encrypted.py samples/clasico_5000.pdf samples/cifrados

Crea, a partir de las 3 primeras páginas del PDF de entrada:
  rc4_40.pdf, rc4_128.pdf, aes_128.pdf, aes_256.pdf   (sin contraseña de apertura,
                                                        solo permisos restringidos)
  aes_256_clave.pdf, rc4_128_clave.pdf                 (contraseña de apertura "abc")
"""
import os
import sys

from pypdf import PdfReader, PdfWriter
from pypdf.generic import NameObject, TextStringObject


def make(src, out, algorithm, user_pw=""):
    reader = PdfReader(src)
    writer = PdfWriter()
    for page in reader.pages[:3]:
        writer.add_page(page)
    # Metadatos con texto (cadenas cifradas también).
    writer.add_metadata({"/Title": "Prueba de cifrado", "/Author": "Motor PDF"})
    writer.encrypt(user_password=user_pw, owner_password="propietario", algorithm=algorithm,
                   permissions_flag=0b1111_1111_1111_1111_1111_1100_1100)
    with open(out, "wb") as f:
        writer.write(f)
    print(out)


def main():
    src, outdir = sys.argv[1], sys.argv[2]
    os.makedirs(outdir, exist_ok=True)
    for name, alg in [("rc4_40", "RC4-40"), ("rc4_128", "RC4-128"),
                      ("aes_128", "AES-128"), ("aes_256", "AES-256")]:
        make(src, os.path.join(outdir, f"{name}.pdf"), alg)
    make(src, os.path.join(outdir, "aes_256_clave.pdf"), "AES-256", "abc")
    make(src, os.path.join(outdir, "rc4_128_clave.pdf"), "RC4-128", "abc")


if __name__ == "__main__":
    main()
