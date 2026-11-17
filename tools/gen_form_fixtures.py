#!/usr/bin/env python3
"""Genera un PDF con un formulario (con PyMuPDF, independiente de nuestro motor).

Necesita: pip install pymupdf

  python tools/gen_form_fixtures.py crates/motor/tests/fixtures/formulario.pdf
"""
import sys

import fitz


def main():
    out = sys.argv[1]
    doc = fitz.open()
    page = doc.new_page(width=595, height=842)
    page.insert_text((50, 60), "Formulario de prueba", fontsize=18)
    labels = [("Nombre", 100), ("Observaciones", 150), ("DNI", 250), ("Acepto", 300),
              ("Frecuencia", 340), ("Provincia", 420), ("Expediente", 470)]
    for t, y in labels:
        page.insert_text((50, y + 14), t, fontsize=11)

    def add(kind, name, rect, **kw):
        w = fitz.Widget()
        w.field_type = kind
        w.field_name = name
        w.rect = fitz.Rect(*rect)
        w.text_font = "Helv"
        w.text_fontsize = kw.pop("fontsize", 0)
        w.border_color = (0.4, 0.4, 0.4)
        w.fill_color = (0.93, 0.95, 1.0)
        for k, v in kw.items():
            setattr(w, k, v)
        page.add_widget(w)
        return w

    add(fitz.PDF_WIDGET_TYPE_TEXT, "nombre", (160, 98, 450, 118))
    add(fitz.PDF_WIDGET_TYPE_TEXT, "observaciones", (160, 148, 450, 230),
        field_flags=fitz.PDF_TX_FIELD_IS_MULTILINE, fontsize=11)
    add(fitz.PDF_WIDGET_TYPE_TEXT, "dni", (160, 248, 340, 268),
        field_flags=fitz.PDF_TX_FIELD_IS_COMB, text_maxlen=9)
    add(fitz.PDF_WIDGET_TYPE_CHECKBOX, "acepto", (160, 298, 176, 314))
    for i, (cap, x) in enumerate([("si", 160), ("no", 230), ("aveces", 300)]):
        add(fitz.PDF_WIDGET_TYPE_RADIOBUTTON, "frecuencia", (x, 338, x + 16, 354), field_value=(i == 0))
        page.insert_text((x + 20, 351), cap, fontsize=10)
    add(fitz.PDF_WIDGET_TYPE_COMBOBOX, "provincia", (160, 418, 340, 438),
        choice_values=["Madrid", "Barcelona", "Girona", "Sevilla"], field_value="Madrid")
    add(fitz.PDF_WIDGET_TYPE_TEXT, "expediente", (160, 468, 340, 488),
        field_value="2026/0001", field_flags=fitz.PDF_FIELD_IS_READ_ONLY)
    # PyMuPDF da el mismo nombre de estado a las opciones desmarcadas; en un
    # formulario real cada opción tiene el suyo (si, no, aveces).
    radios = [w for w in page.widgets() if w.field_type == fitz.PDF_WIDGET_TYPE_RADIOBUTTON]
    names = ["si", "no", "aveces"]
    parent = None
    for w, nm in zip(radios, names):
        ap = doc.xref_get_key(w.xref, "AP/N")[1]
        on_ref = [p for p in ap.strip("<>").split("/") if p and not p.startswith("Off")][0].split(None, 1)[1]
        off_ref = [p for p in ap.strip("<>").split("/") if p.startswith("Off")][0].split(None, 1)[1]
        doc.xref_set_key(w.xref, "AP/N", f"<</Off {off_ref}/{nm} {on_ref}>>")
        doc.xref_set_key(w.xref, "AS", "/si" if nm == "si" else "/Off")
        parent = int(doc.xref_get_key(w.xref, "Parent")[1].split()[0])
    doc.xref_set_key(parent, "V", "/si")
    doc.save(out)
    d = fitz.open(out)
    for w in d[0].widgets():
        print(w.field_name, w.field_type_string, repr(w.field_value), w.on_state() if w.field_type in (2, 5) else "")


if __name__ == "__main__":
    main()
