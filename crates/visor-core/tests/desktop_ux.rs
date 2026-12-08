//! Integration tests for desktop viewer UX upgrades:
//! - Reload from disk (preserving scroll/zoom and surviving mid-write LaTeX files)
//! - Custom annotation colors and stroke widths (markup, pen, shapes)
//! - Multi-PDF tab bar, modernized toolbar with Reload, and style bars

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use visor_core::motor::annot::{add_markup_styled, decode_image, list, Markup, Shape};
use visor_core::motor::render::geom::Pt;
use visor_core::motor::Document;
use visor_core::ui::{
    draw_color_picker, draw_inline_editor_at, draw_sign_bar, draw_style_bar, draw_tab_bar, draw_toolbar_at,
    draw_welcome, format_hex, hsv_to_u32, parse_hex, u32_to_hsv, ActionBar, AnnotStyle, Canvas, ColorPickerState,
    EditorAction, PadButton, PickerDrag, SelAction, SignBarHit, SignPad, StyleHit, StyleTarget, TabBar, TabHit,
    TabItem, Text, Tool, ToolbarState, ANNOT_PALETTE,
};
use visor_core::Viewer;

fn build_pdf(pages: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = vec![0usize];
    let mut add = |body: &[u8], out: &mut Vec<u8>| -> usize {
        let id = offs.len();
        offs.push(out.len());
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
        id
    };

    let font_id = add(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        &mut out,
    );
    let mut content_ids = Vec::new();
    for text in pages {
        let stream = format!("BT /F1 14 Tf 72 700 Td ({text}) Tj ET");
        let body = format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        );
        content_ids.push(add(body.as_bytes(), &mut out));
    }
    let pages_id = 2 + pages.len() * 2;
    let mut page_ids = Vec::new();
    for cid in content_ids {
        let body = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 {font_id} 0 R >> >> /Contents {cid} 0 R >>"
        );
        page_ids.push(add(body.as_bytes(), &mut out));
    }
    let kids: String = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    let actual_pages_id = add(
        format!(
            "<< /Type /Pages /Kids [{kids}] /Count {} >>",
            page_ids.len()
        )
        .as_bytes(),
        &mut out,
    );
    assert_eq!(actual_pages_id, pages_id);
    let catalog_id = add(
        format!("<< /Type /Catalog /Pages {pages_id} 0 R >>").as_bytes(),
        &mut out,
    );

    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len()).as_bytes());
    for &o in &offs[1..] {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root {catalog_id} 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offs.len()
        )
        .as_bytes(),
    );
    out
}

fn temp_pdf_path(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!("cota_test_{name}_{nanos}.pdf"))
}

#[test]
fn reload_from_disk_preserves_view_and_handles_partial_writes() {
    let path = temp_pdf_path("reload");
    std::fs::write(&path, build_pdf(&["Draft v1 page 1", "Draft v1 page 2"])).unwrap();

    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();
    let mut fb = vec![0u32; 800 * 600];
    let _ = v.render(&mut fb, 800, 600);
    v.zoom_at(1.5, 400.0, 300.0);
    v.goto_page(1);
    let saved_zoom = v.zoom();
    let saved_y = v.scroll_v().0;
    assert_eq!(v.current_page(), 1);

    // Simulate a half-written LaTeX output file: reload must fail cleanly without corrupting state.
    std::fs::write(&path, b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog").unwrap();
    assert!(v.reload_from_disk(&path, b"").is_err());
    assert_eq!(v.page_count(), 2);
    assert_eq!(v.current_page(), 1);

    // Now write a complete updated PDF with a 3rd page and new text.
    std::fs::write(
        &path,
        build_pdf(&["Final v2 page 1", "Final v2 page 2", "Final v2 page 3"]),
    )
    .unwrap();
    v.reload_from_disk(&path, b"").unwrap();
    assert_eq!(v.page_count(), 3);
    assert!(!v.is_dirty());
    assert!((v.zoom() - saved_zoom).abs() < 1e-6);
    assert!((v.scroll_v().0 - saved_y).abs() < 1e-3);
    assert_eq!(v.current_page(), 1);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn styled_markup_color_and_width_scale() {
    let bytes = build_pdf(&["Custom markup styling test"]);
    let doc = Document::from_bytes(bytes).unwrap();
    let quad = [
        Pt::new(72.0, 695.0),
        Pt::new(220.0, 695.0),
        Pt::new(220.0, 712.0),
        Pt::new(72.0, 712.0),
    ];

    let thin = add_markup_styled(&doc, 0, &[quad], Markup::Underline, [0.15, 0.44, 0.90], 0.7).unwrap();
    let thick = add_markup_styled(&doc, 0, &[quad], Markup::Underline, [0.84, 0.14, 0.14], 1.75).unwrap();
    assert_ne!(thin, thick);

    let doc_thin = Document::from_bytes(thin).unwrap();
    let doc_thick = Document::from_bytes(thick).unwrap();
    let ann_thin = list(&doc_thin, 0).unwrap();
    let ann_thick = list(&doc_thick, 0).unwrap();
    assert_eq!(ann_thin.len(), 1);
    assert_eq!(ann_thick.len(), 1);
    assert_eq!(ann_thin[0].subtype, "Underline");
    assert_eq!(ann_thick[0].subtype, "Underline");

    // Verify the custom color RGB is written into the /C dictionary entry.
    let obj = doc_thick.get(ann_thick[0].id).unwrap();
    let c_arr = obj.as_dict().unwrap().get(b"C").unwrap().as_array().unwrap();
    assert!((c_arr[0].as_f64().unwrap() - 0.84).abs() < 0.02);
    assert!((c_arr[1].as_f64().unwrap() - 0.14).abs() < 0.02);
}

#[test]
fn styled_drawing_and_shape_annotations() {
    let path = temp_pdf_path("styled_draw");
    std::fs::write(&path, build_pdf(&["Canvas page"])).unwrap();
    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();

    v.add_drawing_styled(
        0,
        &[Pt::new(100.0, 500.0), Pt::new(180.0, 520.0)],
        ANNOT_PALETTE[2].stroke,
        3.8,
    )
    .unwrap();
    v.add_shape_styled(
        0,
        Shape::Arrow,
        Pt::new(120.0, 400.0),
        Pt::new(260.0, 460.0),
        ANNOT_PALETTE[1].stroke,
        2.0,
    )
    .unwrap();
    assert!(v.is_dirty());
    let annots = v.annotations(0);
    assert_eq!(annots.len(), 2);
    assert_eq!(annots[0].subtype, "Ink");
    assert_eq!(annots[1].subtype, "Line");

    let _ = std::fs::remove_file(&path);
}

#[test]
fn tab_bar_and_toolbar_hit_testing_matches_ci_coords() {
    let (w, h) = (1400usize, 900usize);
    let mut px = vec![0u32; w * h];
    let mut cv = Canvas { px: &mut px, w, h };
    let Some(mut text) = Text::new(false) else {
        // Headless CI without system fonts can skip rasterizer text hit checks.
        return;
    };

    let tabs = [
        TabItem { title: "thesis.pdf", dirty: false, active: true },
        TabItem { title: "notes.pdf", dirty: true, active: false },
    ];
    let tb_tabs = draw_tab_bar(&mut cv, &mut text, &tabs, None, 1.0);
    let tab_h = TabBar::height(1.0) as i32;
    assert_eq!(tab_h, 34);
    assert_eq!(tb_tabs.hit(40.0, 18.0), Some(TabHit::Select(0)));
    assert_eq!(tb_tabs.hit(250.0, 18.0), Some(TabHit::Select(1)));
    assert_eq!(tb_tabs.tab_at(250.0, 18.0), Some(1));
    // Close button on the right edge of tab 0 (~x=200)
    assert_eq!(tb_tabs.hit(203.0, 18.0), Some(TabHit::Close(0)));
    // New tab '+' button right after tab 1 (~x=445)
    assert_eq!(tb_tabs.hit(445.0, 18.0), Some(TabHit::NewTab));

    let st = ToolbarState {
        has_doc: true,
        page: 0,
        pages: 5,
        zoom_pct: 100.0,
        dirty: true,
        can_undo: true,
        has_layers: true,
        thumbs_on: false,
        outlines_on: false,
        has_outlines: true,
        layers_on: false,
        measures_on: false,
        search_on: false,
        page_layout: visor_core::PageLayout::Single,
        page_theme: visor_core::PageTheme::Normal,
        goto: None,
        placing: None,
    };
    let toolbar = draw_toolbar_at(&mut cv, &mut text, &st, None, tab_h, 1.0);
    // Verify Linux Xvfb CI coordinates match AddText and Settings exactly.
    assert_eq!(toolbar.hit(593.0, 56.0), Some(Tool::AddText));
    assert_eq!(toolbar.hit(1375.0, 56.0), Some(Tool::Settings));
    // Reload, Print, PageTheme, Spread, and Outlines sit cleanly to the left of Search.
    assert_eq!(toolbar.hit(1375.0 - 38.0 * 3.0, 56.0), Some(Tool::Reload));
    assert_eq!(toolbar.hit(1375.0 - 38.0 * 4.0, 56.0), Some(Tool::Print));
    assert_eq!(toolbar.hit(1375.0 - 38.0 * 5.0, 56.0), Some(Tool::PageTheme));
    assert_eq!(toolbar.hit(1375.0 - 38.0 * 6.0, 56.0), Some(Tool::Spread));
    assert_eq!(toolbar.hit(1375.0 - 38.0 * 7.0, 56.0), Some(Tool::Outlines));

    // Smoke-test welcome screen drawing.
    draw_welcome(&mut cv, &mut text, 1.0);
}

#[test]
fn action_bar_and_style_bar_hit_testing() {
    let (w, h) = (900usize, 600usize);
    let mut px = vec![0u32; w * h];
    let mut cv = Canvas { px: &mut px, w, h };
    let Some(mut text) = Text::new(false) else {
        return;
    };

    let style = AnnotStyle::default();
    let ab = ActionBar::layout_styled(&text, (300.0, 220.0, 520.0, 240.0), (w as i32, h as i32), style, 1.0);
    ab.draw(&mut cv, &mut text, None, 1.0);
    // Row 2 contains color swatches and width pills inside `ab.rect`.
    let row2_y = (ab.rect.3 - 15) as f64;
    let mut saw_color = false;
    let mut saw_custom = false;
    let mut saw_width = false;
    for x in ab.rect.0..ab.rect.2 {
        match ab.hit(x as f64, row2_y) {
            Some(SelAction::SetColor(_)) => saw_color = true,
            Some(SelAction::OpenCustomColor) => saw_custom = true,
            Some(SelAction::SetWidth(_)) => saw_width = true,
            _ => {}
        }
    }
    assert!(saw_color && saw_custom && saw_width);

    let sb = draw_style_bar(&mut cv, &mut text, style, false, None, 1.0);
    let cy = ((sb.rect.1 + sb.rect.3) / 2) as f64;
    let mut sb_color = false;
    let mut sb_custom = false;
    let mut sb_width = false;
    for x in sb.rect.0..sb.rect.2 {
        match sb.hit(x as f64, cy) {
            Some(StyleHit::Color(_)) => sb_color = true,
            Some(StyleHit::CustomColor) => sb_custom = true,
            Some(StyleHit::Width(_)) => sb_width = true,
            None => {}
        }
    }
    assert!(sb_color && sb_custom && sb_width);

    // Test HSV <-> RGB <-> HEX roundtrip and live typing/pasting in ColorPickerState.
    assert_eq!(parse_hex("#FF6B00"), Some(0xFF6B00));
    assert_eq!(parse_hex("0af"), Some(0x00AAFF));
    let (hh, ss, vv) = u32_to_hsv(0x7C3AED);
    let back = hsv_to_u32(hh, ss, vv);
    assert_eq!(format_hex(back), "7C3AED");

    let mut picker = ColorPickerState::open(StyleTarget::Draw, 0xF87171, sb.rect);
    assert_eq!(picker.paste_hex("#00C2A8"), Some(0x00C2A8));
    assert_eq!(picker.hex_buf, "00C2A8");
    let layout = draw_color_picker(&mut cv, &mut text, &picker, style, None, 1.0);
    assert_eq!(
        layout.hit_drag(
            ((layout.sv_rect.0 + layout.sv_rect.2) / 2) as f64,
            ((layout.sv_rect.1 + layout.sv_rect.3) / 2) as f64
        ),
        Some(PickerDrag::Sv)
    );
    assert_eq!(
        layout.hit_drag(
            ((layout.hue_rect.0 + layout.hue_rect.2) / 2) as f64,
            ((layout.hue_rect.1 + layout.hue_rect.3) / 2) as f64
        ),
        Some(PickerDrag::Hue)
    );
    let wr = layout.width_rect.expect("draw picker has width slider");
    assert_eq!(
        layout.hit_drag(((wr.0 + wr.2) / 2) as f64, ((wr.1 + wr.3) / 2) as f64),
        Some(PickerDrag::Width)
    );
}

#[test]
fn signature_ink_annotation_is_resizable_and_scales_strokes() {
    let path = temp_pdf_path("sig_resize");
    std::fs::write(&path, build_pdf(&["Signature line: ____________"])).unwrap();
    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();

    let strokes = vec![
        vec![Pt::new(100.0, 200.0), Pt::new(250.0, 240.0)],
        vec![Pt::new(140.0, 210.0), Pt::new(210.0, 220.0)],
    ];
    v.add_ink(0, &strokes, 1.6).unwrap();
    let annots = v.annotations(0);
    assert_eq!(annots.len(), 1);
    assert_eq!(annots[0].subtype, "Ink");
    assert!(annots[0].resizable(), "placed Ink/signature must be resizable");

    let new_rect = [120.0, 180.0, 200.0, 230.0];
    v.resize_annot(0, annots[0].id, new_rect).unwrap();
    let after = v.annotations(0);
    assert_eq!(after.len(), 1);
    for i in 0..4 {
        assert!((after[0].rect[i] - new_rect[i]).abs() < 0.05);
    }

    // Verify all scaled InkList stroke points lie strictly inside the resized rect.
    let doc = Document::from_bytes(v.document_data().to_vec()).unwrap();
    let pts = visor_core::motor::annot::ink_points(&doc, after[0].id);
    assert_eq!(pts.len(), 4);
    for p in pts {
        assert!(p.x as f64 >= new_rect[0] && p.x as f64 <= new_rect[2]);
        assert!(p.y as f64 >= new_rect[1] && p.y as f64 <= new_rect[3]);
    }

    let _ = std::fs::remove_file(&path);
}

#[test]
fn sign_pad_localized_and_sign_bar_hit_testing() {
    visor_core::i18n::set(visor_core::i18n::Lang::En);
    let (w, h) = (900usize, 600usize);
    let mut px = vec![0u32; w * h];
    let mut cv = Canvas { px: &mut px, w, h };
    let Some(mut text) = Text::new(false) else {
        return;
    };

    let pad = SignPad::new(w as i32, h as i32, 1.0);
    pad.draw(&mut cv, &mut text, None, 1.0);
    let mut saw_clear = false;
    let mut saw_pad_img = false;
    let mut saw_cancel = false;
    let mut saw_accept = false;
    for y in (0..h).step_by(6) {
        for x in (0..w).step_by(6) {
            match pad.hit(x as f64, y as f64) {
                Some(PadButton::Clear) => saw_clear = true,
                Some(PadButton::ImportImage) => saw_pad_img = true,
                Some(PadButton::Cancel) => saw_cancel = true,
                Some(PadButton::Accept) => saw_accept = true,
                None => {}
            }
        }
    }
    assert!(saw_clear && saw_pad_img && saw_cancel && saw_accept);

    let sb = draw_sign_bar(&mut cv, &mut text, 150.0, None, 1.0);
    let cy = ((sb.rect.1 + sb.rect.3) / 2) as f64;
    let mut saw_small = false;
    let mut saw_large = false;
    let mut saw_redraw = false;
    let mut saw_img = false;
    let mut saw_del = false;
    for x in sb.rect.0..sb.rect.2 {
        match sb.hit(x as f64, cy) {
            Some(SignBarHit::Smaller) => saw_small = true,
            Some(SignBarHit::Larger) => saw_large = true,
            Some(SignBarHit::Redraw) => saw_redraw = true,
            Some(SignBarHit::ImportImage) => saw_img = true,
            Some(SignBarHit::DeleteSaved) => saw_del = true,
            None => {}
        }
    }
    assert!(saw_small && saw_large && saw_redraw && saw_img && saw_del);

    // Inline editor action pill exposes clickable Apply and Cancel buttons.
    let eb = draw_inline_editor_at(&mut cv, &mut text, (120.0, 200.0, 320.0, 224.0), "Hello", 5, None, "Enter · Esc", 1.0);
    let mut saw_apply = false;
    let mut saw_cancel = false;
    for y in (225..275).step_by(3) {
        for x in (110..380).step_by(4) {
            match eb.hit_action(x as f64, y as f64) {
                Some(EditorAction::Apply) => saw_apply = true,
                Some(EditorAction::Cancel) => saw_cancel = true,
                None => {}
            }
        }
    }
    assert!(saw_apply && saw_cancel);
}

#[test]
fn png_image_decode_insert_and_resize() {
    // Build a 16x16 RGBA PNG with transparent edges and a solid red center.
    let mut pm = visor_core::motor::render::Pixmap::new(16, 16);
    for y in 0..16u32 {
        for x in 0..16u32 {
            let o = ((y * 16 + x) * 4) as usize;
            if (4..12).contains(&x) && (4..12).contains(&y) {
                pm.data[o..o + 4].copy_from_slice(&[220, 40, 40, 255]);
            } else {
                pm.data[o..o + 4].copy_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    let png_bytes = pm.encode_png();
    let img = decode_image(&png_bytes).unwrap();
    assert_eq!((img.width, img.height), (16, 16));
    assert_eq!(img.rgba[3], 0, "corner pixel should remain transparent");
    let center = ((8 * 16 + 8) * 4) as usize;
    assert_eq!(&img.rgba[center..center + 4], &[220, 40, 40, 255]);

    let path = temp_pdf_path("image_stamp");
    std::fs::write(&path, build_pdf(&["Image insert page"])).unwrap();
    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();
    v.add_image(0, [100.0, 300.0, 220.0, 420.0], &img).unwrap();
    let annots = v.annotations(0);
    assert_eq!(annots.len(), 1);
    assert_eq!(annots[0].subtype, "Stamp");
    assert!(annots[0].resizable());

    v.resize_annot(0, annots[0].id, [150.0, 250.0, 350.0, 450.0]).unwrap();
    let after = v.annotations(0);
    assert!((after[0].rect[0] - 150.0).abs() < 0.05);
    assert!((after[0].rect[2] - 350.0).abs() < 0.05);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn edit_text_line_and_word_selection() {
    let path = temp_pdf_path("edit_text_ux");
    std::fs::write(&path, build_pdf(&["Hello Cota PDF editor"])).unwrap();
    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();
    let mut fb = vec![0u32; 800 * 1000];
    let _ = v.render(&mut fb, 800, 1000);
    // Give background render/text extraction a brief moment if needed, or load via search/select.
    let mut screen_pt = None;
    for _ in 0..40 {
        let _ = v.render(&mut fb, 800, 1000);
        if let Some((sx, sy)) = v.page_to_screen(0, Pt::new(110.0, 705.0)) {
            if v.text_line_at(sx, sy).is_some() {
                screen_pt = Some((sx, sy));
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if let Some((sx, sy)) = screen_pt {
        assert!(v.select_word_at(sx, sy));
        let line_text = v.select_line_at(sx, sy).expect("editable line text");
        assert!(line_text.contains("Hello"), "got: {line_text}");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn outlines_links_and_nav_history_work() {
    use visor_core::motor::nav::NavTarget;
    use visor_core::ui::{OutlineAction, OutlinePanel};

    // Build a 2-page PDF with an outline tree + internal link + external URI link.
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = vec![0usize];
    let mut add = |body: &[u8], out: &mut Vec<u8>| -> usize {
        let id = offs.len();
        offs.push(out.len());
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
        id
    };
    let _p1 = add(b"<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >>", &mut out);
    let _p2 = add(b"<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>", &mut out);
    let _pages = add(b"<< /Type /Pages /Kids [1 0 R 2 0 R] /Count 2 >>", &mut out);
    let _link = add(b"<< /Type /Annot /Subtype /Link /Rect [100 600 300 640] /Dest [2 0 R /XYZ 0 700 0] >>", &mut out);
    let _oroot = add(b"<< /Type /Outlines /First 6 0 R /Last 7 0 R /Count 2 >>", &mut out);
    let _o1 = add(b"<< /Title (Intro) /Parent 5 0 R /Next 7 0 R /Dest [1 0 R /Fit] >>", &mut out);
    let _o2 = add(b"<< /Title (Appendix) /Parent 5 0 R /Prev 6 0 R /Dest [2 0 R /XYZ 0 700 0] >>", &mut out);
    let _cat = add(b"<< /Type /Catalog /Pages 3 0 R /Outlines 5 0 R >>", &mut out);
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len()).as_bytes());
    for &o in &offs[1..] {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 8 0 R >>\nstartxref\n{xref}\n%%EOF\n", offs.len()).as_bytes());

    let path = temp_pdf_path("nav_outlines");
    std::fs::write(&path, out).unwrap();

    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();
    let mut fb = vec![0u32; 800 * 1000];
    let _ = v.render(&mut fb, 800, 1000);
    assert!(v.has_outlines());
    assert_eq!(v.outlines().len(), 2);

    // Hit-test link on page 1 -> target is page 2 (index 1).
    let (sx, sy) = v.page_to_screen(0, Pt::new(150.0, 620.0)).unwrap();
    let link = v.link_at(sx, sy).expect("link hit on page 1");
    assert_eq!(link.target, NavTarget::Page { page: 1, y_pt: Some(700.0) });

    // Jump to page 2 and verify Alt+Left / Alt+Right history works.
    assert_eq!(v.current_page(), 0);
    v.jump_to_dest(1, Some(700.0));
    assert_eq!(v.current_page(), 1);
    assert!(v.nav_back());
    assert_eq!(v.current_page(), 0);
    assert!(v.nav_forward());
    assert_eq!(v.current_page(), 1);

    // OutlinePanel draw + click row 2 -> Jump to Appendix (page 1).
    if let Some(mut text) = Text::new(false) {
        let mut panel = OutlinePanel::default();
        panel.open = true;
        let mut pbuf = vec![0u32; 260 * 500];
        let mut cv = Canvas { px: &mut pbuf, w: 260, h: 500 };
        panel.draw(&mut cv, &mut text, v.outlines(), 0, None, 1.0);
        // Header is 42 px, row height is 28 px -> row 1 ("Appendix") center is at y = 42 + 28 + 14 = 84.
        let act = panel.click(80.0, 84.0, v.outlines(), 1.0);
        assert_eq!(act, Some(OutlineAction::Jump(NavTarget::Page { page: 1, y_pt: Some(700.0) })));
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn dark_and_sepia_reading_themes_transform_page_pixels() {
    use visor_core::PageTheme;

    let path = temp_pdf_path("themes");
    std::fs::write(&path, build_pdf(&["Reading theme test"])).unwrap();
    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();
    let mut fb = vec![0u32; 600 * 800];

    let sample_center = |v: &mut Viewer, fb: &mut [u32]| -> (u32, u32, u32) {
        let _ = v.render(fb, 600, 800);
        let px = fb[400 * 600 + 300];
        ((px >> 16) & 0xFF, (px >> 8) & 0xFF, px & 0xFF)
    };

    v.set_page_theme(PageTheme::Normal);
    let (nr, ng, nb) = sample_center(&mut v, &mut fb);
    assert_eq!((nr, ng, nb), (255, 255, 255));

    v.set_page_theme(PageTheme::Sepia);
    let (sr, sg, sb) = sample_center(&mut v, &mut fb);
    assert!(sr > sg && sg > sb, "sepia should be warm: {:?}", (sr, sg, sb));

    v.set_page_theme(PageTheme::Dark);
    let (dr, dg, db) = sample_center(&mut v, &mut fb);
    assert!(dr < 40 && dg < 45 && db < 50, "dark paper should be dark slate: {:?}", (dr, dg, db));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn two_page_spread_and_print_rasterization() {
    use visor_core::PageLayout;

    let path = temp_pdf_path("spread_print");
    std::fs::write(&path, build_pdf(&["Page One", "Page Two", "Page Three"])).unwrap();
    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();
    let mut fb = vec![0u32; 1200 * 800];
    let _ = v.render(&mut fb, 1200, 800);

    v.set_page_layout(PageLayout::Facing);
    let _ = v.render(&mut fb, 1200, 800);
    // In Facing mode, page 0 is on the left half and page 1 is on the right half.
    let left_pt = v.page_point(350.0, 400.0).expect("left page hit");
    let right_pt = v.page_point(850.0, 400.0).expect("right page hit");
    assert_eq!(left_pt.0, 0);
    assert_eq!(right_pt.0, 1);

    v.set_page_layout(PageLayout::Book);
    let _ = v.render(&mut fb, 1200, 800);
    assert_eq!(v.page_layout(), PageLayout::Book);

    // Synchronous rasterization for native printing at 150 DPI.
    let (pw, ph, rgba) = v.render_page_rgba(0, 150.0).expect("render page for print");
    assert!(pw > 1000 && ph > 1000);
    assert_eq!(rgba.len(), (pw * ph * 4) as usize);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn welcome_screen_recent_files_hit_testing() {
    use visor_core::ui::{draw_welcome_with_recents, RecentEntry, WelcomeHit};

    let Some(mut text) = Text::new(false) else {
        return;
    };
    let mut px = vec![0u32; 1000 * 700];
    let mut cv = Canvas { px: &mut px, w: 1000, h: 700 };
    let recents = [
        RecentEntry { name: "paper.pdf", folder: "C:/Docs", page: 4 },
        RecentEntry { name: "blueprint.pdf", folder: "C:/CAD", page: 0 },
    ];
    let hits = draw_welcome_with_recents(&mut cv, &mut text, &recents, None, 1.0);
    let ob = hits.open_btn;
    assert_eq!(hits.hit((ob.0 + ob.2) as f64 * 0.5, (ob.1 + ob.3) as f64 * 0.5), Some(WelcomeHit::OpenFile));
    assert_eq!(hits.recents.len(), 2);
    let r1 = hits.recents[1].1;
    assert_eq!(hits.hit((r1.0 + r1.2) as f64 * 0.5, (r1.1 + r1.3) as f64 * 0.5), Some(WelcomeHit::Recent(1)));
}

#[test]
#[ignore]
fn render_visual_preview() {
    let Ok(out_path) = std::env::var("COTA_PREVIEW_PNG") else {
        return;
    };
    let (w, h) = (1400usize, 820usize);
    let mut px = vec![0x262932u32; w * h];
    let mut text = Text::new(false).expect("system font required for visual preview");

    // Draw a crisp mock PDF paper sheet in the viewport so we see contrast & floating controls.
    let tab_h = TabBar::height(1.0) as i32;
    let bar_h = visor_core::ui::Toolbar::height(1.0) as i32;
    let top = (tab_h + bar_h) as usize;
    {
        let mut cv = Canvas { px: &mut px, w, h };
        // Paper shadow & sheet
        cv.rrect(366.0, (top + 36) as f32, 1044.0, (h - 24) as f32, 4.0, 0x16181F);
        cv.rrect(360.0, (top + 30) as f32, 1040.0, (h - 30) as f32, 3.0, 0xFFFFFF);
        text.draw(&mut cv, 420.0, (top + 100) as f32, "LaTeX Paper Draft — Section 3: Results", 24.0, 0x111827);
        text.draw(&mut cv, 420.0, (top + 142) as f32, "Auto-reloads instantly when pdflatex finishes compiling while keeping", 15.0, 0x374151);
        text.draw(&mut cv, 420.0, (top + 166) as f32, "your exact scroll offset and zoom level untouched.", 15.0, 0x374151);
        // Simulated selected text highlight
        cv.fill(420, (top + 430) as i32, 760, (top + 452) as i32, 0xCBE0FF);
        text.draw(&mut cv, 420.0, (top + 446) as f32, "Custom highlight, underline & strikeout styles", 16.0, 0x111827);
        // Simulated custom HEX highlight & thick underline examples
        cv.fill(420, (top + 498) as i32, 720, (top + 520) as i32, 0xC4B5FD);
        text.draw(&mut cv, 420.0, (top + 514) as f32, "Custom #7C3AED lavender highlight + Multiply", 15.0, 0x111827);
        text.draw(&mut cv, 420.0, (top + 554) as f32, "Thick vivid teal #00A896 underline annotation", 15.0, 0x111827);
        cv.fill(420, (top + 558) as i32, 710, (top + 562) as i32, 0x00A896);
    }

    // Draw floating StyleBar, open HSV/HEX ColorPicker, and styled ActionBar.
    {
        let vh = h - top;
        let mut view = vec![0u32; w * vh];
        view.copy_from_slice(&px[top * w..]);
        let mut vcv = Canvas { px: &mut view, w, h: vh };
        let style = AnnotStyle {
            markup_color: 0x00A896, // Custom HEX teal
            markup_width_scale: 1.75,
            draw_color: 0x7C3AED,   // Custom HEX purple
            draw_width_pt: 4.5,
            cover_color: 0xFFFFFF,
        };
        let sb = draw_style_bar(&mut vcv, &mut text, style, false, None, 1.0);
        let picker = ColorPickerState::open(StyleTarget::Draw, style.draw_color, sb.rect);
        let _ = draw_color_picker(&mut vcv, &mut text, &picker, style, None, 1.0);
        let ab = ActionBar::layout_styled(&text, (420.0, 430.0, 760.0, 452.0), (w as i32, vh as i32), style, 1.0);
        ab.draw(&mut vcv, &mut text, None, 1.0);
        px[top * w..].copy_from_slice(&view);
    }

    // Draw TabBar + modernized Toolbar on top.
    {
        let mut cv = Canvas { px: &mut px, w, h };
        let tabs = [
            TabItem { title: "thesis_v3.pdf", dirty: false, active: true },
            TabItem { title: "architecture_plan.pdf", dirty: true, active: false },
            TabItem { title: "references_2026.pdf", dirty: false, active: false },
        ];
        let _ = draw_tab_bar(&mut cv, &mut text, &tabs, Some((320.0, 18.0)), 1.0);
        let st = ToolbarState {
            has_doc: true,
            page: 2,
            pages: 18,
            zoom_pct: 125.0,
            dirty: true,
            can_undo: true,
            has_layers: true,
            thumbs_on: false,
            outlines_on: false,
            has_outlines: true,
            layers_on: false,
            measures_on: false,
            search_on: false,
            page_layout: visor_core::PageLayout::Single,
            page_theme: visor_core::PageTheme::Normal,
            goto: None,
            placing: Some(Tool::Pen),
        };
        let _ = draw_toolbar_at(&mut cv, &mut text, &st, Some((1261.0, 56.0)), tab_h, 1.0);
    }

    // Encode 0RGB buffer into PNG via motor's Pixmap.
    let mut pm = visor_core::motor::render::Pixmap::new(w as u32, h as u32);
    for (i, &c) in px.iter().enumerate() {
        pm.data[i * 4] = ((c >> 16) & 0xFF) as u8;
        pm.data[i * 4 + 1] = ((c >> 8) & 0xFF) as u8;
        pm.data[i * 4 + 2] = (c & 0xFF) as u8;
        pm.data[i * 4 + 3] = 255;
    }
    std::fs::write(&out_path, pm.encode_png()).unwrap();
}
