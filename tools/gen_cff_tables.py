#!/usr/bin/env python3
"""Genera crates/motor/src/render/cff_tables.rs (cadenas estándar CFF y nombres de
StandardEncoding) a partir de fontTools.

  python tools/gen_cff_tables.py     (necesita: pip install fonttools)
"""
import os

from fontTools.cffLib import cffStandardStrings
from fontTools.encodings.StandardEncoding import StandardEncoding

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "crates", "motor", "src", "render", "cff_tables.rs")

with open(OUT, "w", encoding="utf-8", newline="\n") as f:
    f.write("//! Generado por tools/gen_cff_tables.py. No editar a mano.\n\n")
    f.write("/// Cadenas estándar de CFF (SID 0..390).\n")
    f.write(f"pub static STANDARD_STRINGS: [&str; {len(cffStandardStrings)}] = [\n")
    for s in cffStandardStrings:
        f.write(f'    "{s}",\n')
    f.write("];\n\n")
    f.write("/// Nombre de glifo de cada código en StandardEncoding (\"\" = sin glifo).\n")
    f.write("pub static STANDARD_ENCODING: [&str; 256] = [\n")
    for s in StandardEncoding:
        f.write(f'    "{"" if s == ".notdef" else s}",\n')
    f.write("];\n")
print(OUT, len(cffStandardStrings))
