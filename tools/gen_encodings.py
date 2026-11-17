#!/usr/bin/env python3
"""Genera crates/motor/src/render/encodings.rs: tablas de codificación PDF y
nombres de glifo → Unicode.

  python tools/gen_encodings.py
"""
import os
import unicodedata

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "crates", "motor", "src", "render", "encodings.rs")

# Nombres de glifo (Adobe Glyph List) para lo que no se deduce del nombre Unicode.
SPECIAL = {
    0x20: "space", 0x21: "exclam", 0x22: "quotedbl", 0x23: "numbersign", 0x24: "dollar",
    0x25: "percent", 0x26: "ampersand", 0x27: "quotesingle", 0x28: "parenleft",
    0x29: "parenright", 0x2A: "asterisk", 0x2B: "plus", 0x2C: "comma", 0x2D: "hyphen",
    0x2E: "period", 0x2F: "slash", 0x30: "zero", 0x31: "one", 0x32: "two", 0x33: "three",
    0x34: "four", 0x35: "five", 0x36: "six", 0x37: "seven", 0x38: "eight", 0x39: "nine",
    0x3A: "colon", 0x3B: "semicolon", 0x3C: "less", 0x3D: "equal", 0x3E: "greater",
    0x3F: "question", 0x40: "at", 0x5B: "bracketleft", 0x5C: "backslash",
    0x5D: "bracketright", 0x5E: "asciicircum", 0x5F: "underscore", 0x60: "grave",
    0x7B: "braceleft", 0x7C: "bar", 0x7D: "braceright", 0x7E: "asciitilde",
    0xA0: "nbspace", 0xA1: "exclamdown", 0xA2: "cent", 0xA3: "sterling", 0xA4: "currency",
    0xA5: "yen", 0xA6: "brokenbar", 0xA7: "section", 0xA8: "dieresis", 0xA9: "copyright",
    0xAA: "ordfeminine", 0xAB: "guillemotleft", 0xAC: "logicalnot", 0xAD: "sfthyphen",
    0xAE: "registered", 0xAF: "macron", 0xB0: "degree", 0xB1: "plusminus",
    0xB2: "twosuperior", 0xB3: "threesuperior", 0xB4: "acute", 0xB5: "mu",
    0xB6: "paragraph", 0xB7: "periodcentered", 0xB8: "cedilla", 0xB9: "onesuperior",
    0xBA: "ordmasculine", 0xBB: "guillemotright", 0xBC: "onequarter", 0xBD: "onehalf",
    0xBE: "threequarters", 0xBF: "questiondown", 0xC6: "AE", 0xD0: "Eth", 0xD7: "multiply",
    0xD8: "Oslash", 0xDE: "Thorn", 0xDF: "germandbls", 0xE6: "ae", 0xF0: "eth",
    0xF7: "divide", 0xF8: "oslash", 0xFE: "thorn", 0x131: "dotlessi", 0x141: "Lslash",
    0x142: "lslash", 0x152: "OE", 0x153: "oe", 0x192: "florin", 0x2C6: "circumflex",
    0x2C7: "caron", 0x2D8: "breve", 0x2D9: "dotaccent", 0x2DA: "ring", 0x2DB: "ogonek",
    0x2DC: "tilde", 0x2DD: "hungarumlaut", 0x2013: "endash", 0x2014: "emdash",
    0x2018: "quoteleft", 0x2019: "quoteright", 0x201A: "quotesinglbase",
    0x201C: "quotedblleft", 0x201D: "quotedblright", 0x201E: "quotedblbase",
    0x2020: "dagger", 0x2021: "daggerdbl", 0x2022: "bullet", 0x2026: "ellipsis",
    0x2030: "perthousand", 0x2039: "guilsinglleft", 0x203A: "guilsinglright",
    0x2044: "fraction", 0x20AC: "Euro", 0x2122: "trademark", 0x2212: "minus",
    0xFB01: "fi", 0xFB02: "fl", 0x3A9: "Omega", 0x3BC: "mu1", 0x2202: "partialdiff",
    0x2206: "Delta", 0x220F: "product", 0x2211: "summation", 0x221A: "radical",
    0x221E: "infinity", 0x222B: "integral", 0x2248: "approxequal", 0x2260: "notequal",
    0x2264: "lessequal", 0x2265: "greaterequal", 0x25CA: "lozenge", 0x3C0: "pi",
    0xF8FF: "apple",
}
ACCENTS = {
    "ACUTE": "acute", "GRAVE": "grave", "CIRCUMFLEX": "circumflex",
    "DIAERESIS": "dieresis", "TILDE": "tilde", "RING ABOVE": "ring",
    "CEDILLA": "cedilla", "CARON": "caron", "STROKE": "slash", "BREVE": "breve",
    "OGONEK": "ogonek", "DOT ABOVE": "dotaccent", "MACRON": "macron",
    "DOUBLE ACUTE": "hungarumlaut",
}


def glyph_name(cp):
    if cp in SPECIAL:
        return SPECIAL[cp]
    ch = chr(cp)
    if ch.isascii() and ch.isalpha():
        return ch
    try:
        name = unicodedata.name(ch)
    except ValueError:
        return None
    for case in ("CAPITAL", "SMALL"):
        prefix = f"LATIN {case} LETTER "
        if name.startswith(prefix) and " WITH " in name:
            base, acc = name[len(prefix):].split(" WITH ", 1)
            if len(base) == 1 and acc in ACCENTS:
                b = base if case == "CAPITAL" else base.lower()
                return b + ACCENTS[acc]
    return None


def table(codec):
    out = []
    for b in range(256):
        try:
            out.append(ord(bytes([b]).decode(codec)))
        except UnicodeDecodeError:
            out.append(0)
    return out


win = table("cp1252")
# Huecos de WinAnsi: la especificación PDF los muestra como viñeta.
for b in (0x81, 0x8D, 0x8F, 0x90, 0x9D):
    win[b] = 0x2022 if win[b] in (0, b) else win[b]
win[0x7F] = 0x2022
mac = table("mac_roman")

# StandardEncoding de Adobe (no tiene códec en Python).
std = [0] * 256
for b in range(0x20, 0x7F):
    std[b] = b
std[0x27] = 0x2019
std[0x60] = 0x2018
STD_HIGH = {
    0xA1: 0xA1, 0xA2: 0xA2, 0xA3: 0xA3, 0xA4: 0x2044, 0xA5: 0xA5, 0xA6: 0x192, 0xA7: 0xA7,
    0xA8: 0xA4, 0xA9: 0x27, 0xAA: 0x201C, 0xAB: 0xAB, 0xAC: 0x2039, 0xAD: 0x203A,
    0xAE: 0xFB01, 0xAF: 0xFB02, 0xB1: 0x2013, 0xB2: 0x2020, 0xB3: 0x2021, 0xB4: 0xB7,
    0xB6: 0xB6, 0xB7: 0x2022, 0xB8: 0x201A, 0xB9: 0x201E, 0xBA: 0x201D, 0xBB: 0xBB,
    0xBC: 0x2026, 0xBD: 0x2030, 0xBF: 0xBF, 0xC1: 0x60, 0xC2: 0xB4, 0xC3: 0x2C6,
    0xC4: 0x2DC, 0xC5: 0xAF, 0xC6: 0x2D8, 0xC7: 0x2D9, 0xC8: 0xA8, 0xCA: 0x2DA,
    0xCB: 0xB8, 0xCD: 0x2DD, 0xCE: 0x2DB, 0xCF: 0x2C7, 0xD0: 0x2014, 0xE1: 0xC6,
    0xE3: 0xAA, 0xE8: 0x141, 0xE9: 0xD8, 0xEA: 0x152, 0xEB: 0xBA, 0xF1: 0xE6,
    0xF5: 0x131, 0xF8: 0x142, 0xF9: 0xF8, 0xFA: 0x153, 0xFB: 0xDF,
}
for k, v in STD_HIGH.items():
    std[k] = v

names = {}
for cp in set(win) | set(mac) | set(std) | set(SPECIAL) | set(range(0x100, 0x180)):
    if cp == 0:
        continue
    n = glyph_name(cp)
    if n and n not in names:
        names[n] = cp
# Alias habituales.
names.setdefault("space", 0x20)
names["nonbreakingspace"] = 0xA0
names["minus"] = 0x2212
names["mu"] = 0xB5
names["quotesingle"] = 0x27
names["hyphen"] = 0x2D
names["sfthyphen"] = 0xAD
names["middot"] = 0xB7
names["Euro"] = 0x20AC
names["ff"] = 0xFB00
names["ffi"] = 0xFB03
names["ffl"] = 0xFB04


def rust_table(name, vals):
    rows = []
    for i in range(0, 256, 8):
        rows.append("    " + ", ".join(f"0x{v:04X}" for v in vals[i:i + 8]) + ",")
    return f"pub static {name}: [u16; 256] = [\n" + "\n".join(rows) + "\n];\n"


with open(OUT, "w", encoding="utf-8", newline="\n") as f:
    f.write("//! Generado por tools/gen_encodings.py. No editar a mano.\n\n")
    f.write(rust_table("WIN_ANSI", win) + "\n")
    f.write(rust_table("MAC_ROMAN", mac) + "\n")
    f.write(rust_table("STANDARD", std) + "\n")
    items = sorted(names.items())
    f.write("/// Nombres de glifo → Unicode, ordenados para búsqueda binaria.\n")
    f.write("pub static GLYPH_NAMES: &[(&str, u16)] = &[\n")
    for n, cp in items:
        f.write(f'    ("{n}", 0x{cp:04X}),\n')
    f.write("];\n")
print(f"{OUT}: {len(names)} nombres de glifo")
