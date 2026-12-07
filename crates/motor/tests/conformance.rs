//! Regression tests for PDF rendering conformance bugs reported in GitHub Issue #1.

use motor::render::{build_display_list, render_page_parallel, Pixmap};
use motor::Document;

/// Builds a minimal valid PDF 1.4 file from 1-based object bodies.
fn build_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f\r\n", objects.len() + 1).as_bytes(),
    );
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            objects.len() + 1,
            xref
        )
        .as_bytes(),
    );
    out
}

fn stream_obj(dict_entries: &str, data: &[u8]) -> Vec<u8> {
    let mut v = format!("<< {dict_entries} /Length {} >>\nstream\n", data.len()).into_bytes();
    v.extend_from_slice(data);
    v.extend_from_slice(b"\nendstream");
    v
}

fn render_first_page(pdf: Vec<u8>) -> Pixmap {
    let doc = Document::from_bytes(pdf).expect("failed to open PDF");
    assert!(doc.page_count() >= 1, "expected at least 1 page");
    let page = doc.page(0).expect("failed to load page 0");
    let list = build_display_list(&doc, &page).expect("failed to build display list");
    render_page_parallel(&list, &page, 1.0, 64, 2)
}

fn pixel(pix: &Pixmap, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * pix.width + x) * 4) as usize;
    [pix.data[i], pix.data[i + 1], pix.data[i + 2]]
}

fn count_matching(pix: &Pixmap, pred: impl Fn([u8; 3]) -> bool) -> usize {
    pix.data
        .chunks_exact(4)
        .filter(|p| pred([p[0], p[1], p[2]]))
        .count()
}

/// Regression: `ColorSpace::Indexed` with a >4-colorant `DeviceN` base previously panicked
/// with index-out-of-bounds on a fixed `[0.0f32; 4]` buffer.
#[test]
fn indexed_devicen_six_colorants_does_not_panic() {
    // PostScript Type 4 tint transform: takes 6 colorants, drops the 2 spot colorants -> 4 CMYK.
    let ps_fn = stream_obj(
        "/FunctionType 4 /Domain [0 1 0 1 0 1 0 1 0 1 0 1] /Range [0 1 0 1 0 1 0 1]",
        b"{ pop pop }",
    );
    // 2x1 Indexed image: pixel 0 = index 0 (white), pixel 1 = index 1 (C=1, M=1, Y=0, K=0 -> blue).
    let img = stream_obj(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 \
         /ColorSpace [/Indexed [/DeviceN [/Cyan /Magenta /Yellow /Black /Spot1 /Spot2] /DeviceCMYK 5 0 R] 1 <000000000000 FFFF00000000>]",
        &[0u8, 1u8],
    );
    let content = stream_obj("", b"q 100 0 0 100 0 0 cm /Im1 Do Q");
    let pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /Im1 6 0 R >> >> /Contents 4 0 R >>".to_vec(),
        content,
        ps_fn,
        img,
    ]);
    let pix = render_first_page(pdf);
    // Left half should be white; right half should be deep blue (C=1, M=1 -> low R, low G, high B).
    let left = pixel(&pix, 20, 50);
    let right = pixel(&pix, 80, 50);
    assert!(left[0] > 240 && left[1] > 240 && left[2] > 240, "left={left:?}");
    assert!(right[2] > 120 && right[0] < 80, "right={right:?}");
}

/// Regression: malformed `/Pages` root omitting `/Kids` previously errored on `page(0)`.
#[test]
fn malformed_page_tree_without_kids_recovers_page() {
    for pages_dict in [
        b"<< /Type /Pages /Count 1 >>".as_slice(),
        b"<< /Type /Pages >>".as_slice(),
    ] {
        let content = stream_obj("", b"1 0 0 rg 10 10 80 80 re f");
        let pdf = build_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            pages_dict.to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>".to_vec(),
            content,
        ]);
        let doc = Document::from_bytes(pdf).expect("should open malformed PDF");
        assert_eq!(doc.page_count(), 1);
        let page = doc.page(0).expect("should recover /Type /Page via xref scan");
        let list = build_display_list(&doc, &page).unwrap();
        let pix = render_page_parallel(&list, &page, 1.0, 64, 2);
        let center = pixel(&pix, 50, 50);
        assert!(center[0] > 240 && center[1] < 20 && center[2] < 20, "center={center:?}");
    }
}

/// Regression: pages with missing `/Resources`, wrong-type `/Resources`, invalid `Tf` operands,
/// or text drawn without `Tf` previously rendered completely blank.
#[test]
fn missing_resources_and_invalid_font_name_still_render_text() {
    let cases: [(&str, &[u8], &[u8]); 4] = [
        (
            "missing /Resources",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>",
            b"BT /F1 28 Tf 20 40 Td (Hello PDF) Tj ET",
        ),
        (
            "non-dict /Resources",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources 42 /Contents 4 0 R >>",
            b"BT /F1 28 Tf 20 40 Td (Hello PDF) Tj ET",
        ),
        (
            "non-name font operand in Tf",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << >> /Contents 4 0 R >>",
            b"BT 123 28 Tf 20 40 Td (Hello PDF) Tj ET",
        ),
        (
            "text shown without Tf",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>",
            b"BT 20 40 Td (Hello PDF) Tj ET",
        ),
    ];

    for (label, page_dict, ops) in cases {
        let pdf = build_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            page_dict.to_vec(),
            stream_obj("", ops),
        ]);
        let pix = render_first_page(pdf);
        let dark = count_matching(&pix, |rgb| rgb[0] < 128 && rgb[1] < 128 && rgb[2] < 128);
        assert!(dark > 50, "case '{label}' rendered blank (dark pixels = {dark})");
    }
}

/// Regression: `Tr` modes 4..=7 must intersect the glyph outlines into the clipping path on `ET`.
/// Previously `7 Tr` ignored clipping, causing subsequent fills to flood the entire page.
#[test]
fn text_clipping_modes_clip_subsequent_fill() {
    let font_res = b"<< /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>";

    // Mode 7 (clip only): green fill must appear only inside the glyph "H", not at page corners.
    let pdf_clip_only = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        [
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources ".as_slice(),
            font_res,
            b" /Contents 4 0 R >>",
        ]
        .concat(),
        stream_obj(
            "",
            b"q BT /F1 120 Tf 7 Tr 1 0 0 1 55 55 Tm (H) Tj ET 0 1 0 rg 0 0 200 200 re f Q",
        ),
    ]);
    let pix = render_first_page(pdf_clip_only);
    for (x, y) in [(5, 5), (195, 5), (5, 195), (195, 195)] {
        let p = pixel(&pix, x, y);
        assert!(
            p[0] > 245 && p[1] > 245 && p[2] > 245,
            "corner ({x},{y}) should stay white, got {p:?}"
        );
    }
    let green = count_matching(&pix, |rgb| rgb[1] > 200 && rgb[0] < 40 && rgb[2] < 40);
    assert!(
        green > 500 && green < 15_000,
        "expected green pixels strictly inside glyph 'H', got {green}"
    );

    // Mode 7 with whitespace-only text must produce an empty clip (zero green pixels).
    let pdf_empty_clip = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        [
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources ".as_slice(),
            font_res,
            b" /Contents 4 0 R >>",
        ]
        .concat(),
        stream_obj(
            "",
            b"q BT /F1 120 Tf 7 Tr 1 0 0 1 55 55 Tm ( ) Tj ET 0 1 0 rg 0 0 200 200 re f Q",
        ),
    ]);
    let pix_empty = render_first_page(pdf_empty_clip);
    let green_empty = count_matching(&pix_empty, |rgb| rgb[1] > 200 && rgb[0] < 40);
    assert_eq!(green_empty, 0, "empty text clip should clip out subsequent fill");

    // Mode 4 (fill + clip): red "H" filled, then top half overpainted blue within glyph clip.
    let pdf_fill_clip = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        [
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources ".as_slice(),
            font_res,
            b" /Contents 4 0 R >>",
        ]
        .concat(),
        stream_obj(
            "",
            b"q 1 0 0 rg BT /F1 120 Tf 4 Tr 1 0 0 1 55 55 Tm (H) Tj ET 0 0 1 rg 0 100 200 100 re f Q",
        ),
    ]);
    let pix_fc = render_first_page(pdf_fill_clip);
    let red = count_matching(&pix_fc, |rgb| rgb[0] > 200 && rgb[1] < 40 && rgb[2] < 40);
    let blue = count_matching(&pix_fc, |rgb| rgb[2] > 200 && rgb[0] < 40 && rgb[1] < 40);
    assert!(red > 200, "expected red bottom half of 'H', got {red}");
    assert!(blue > 200 && blue < 10_000, "expected blue clipped top half of 'H', got {blue}");
    assert_eq!(pixel(&pix_fc, 5, 5), [255, 255, 255]);
}

/// Regression: `/SMask` streams must resolve indirect `/Width`/`/Height` references and
/// un-premultiply `/Matte` colors per ISO 32000-1 §11.6.5.3.
#[test]
fn smask_matte_and_indirect_dims_render_cleanly() {
    // True foreground is black (0,0,0) at alpha=128/255 premultiplied over white matte (1,1,1):
    // stored sample = 255 * (1 - 128/255) = 127.
    let img = stream_obj(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 \
         /ColorSpace /DeviceRGB /SMask 6 0 R",
        &[127u8; 2 * 2 * 3],
    );
    let smask = stream_obj(
        "/Type /XObject /Subtype /Image /Width 7 0 R /Height 8 0 R /BitsPerComponent 8 \
         /ColorSpace /DeviceGray /Matte [1 1 1]",
        &[128u8; 4],
    );
    let content = stream_obj("", b"0 0 0 rg 0 0 100 100 re f q 100 0 0 100 0 0 cm /Im1 Do Q");
    let pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
        content,
        img,
        smask,
        b"2".to_vec(),
        b"2".to_vec(),
    ]);
    let pix = render_first_page(pdf);
    let center = pixel(&pix, 50, 50);
    // Without /Matte un-premultiplication, compositing 127 at alpha 0.5 over black gives ~64.
    assert!(
        center[0] <= 4 && center[1] <= 4 && center[2] <= 4,
        "expected un-matted black over black, got {center:?}"
    );
}

/// Builds a minimal valid 1x1 8-bit 4-component baseline JPEG with an Adobe APP14 marker
/// (`transform`: 0 = CMYK, 2 = YCCK) where every component has constant DC value `comps`.
fn build_1x1_adobe_jpeg(comps: [u8; 4], transform: u8) -> Vec<u8> {
    let mut j = Vec::new();
    // SOI
    j.extend_from_slice(&[0xFF, 0xD8]);
    // APP14 "Adobe" (12 payload bytes -> length 14)
    j.extend_from_slice(&[
        0xFF, 0xEE, 0x00, 0x0E, b'A', b'd', b'o', b'b', b'e', 0x00, 0x64, 0x00, 0x00, 0x00, 0x00,
        transform,
    ]);
    // DQT table 0: all quantization values = 1
    j.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
    j.extend_from_slice(&[1u8; 64]);
    // SOF0: 1x1, 8-bit, 4 components (IDs 1..=4, 1x1 sampling, quant table 0)
    j.extend_from_slice(&[
        0xFF, 0xC0, 0x00, 0x14, 0x08, 0x00, 0x01, 0x00, 0x01, 0x04, //
        1, 0x11, 0, //
        2, 0x11, 0, //
        3, 0x11, 0, //
        4, 0x11, 0,
    ]);
    // DHT DC table 0: supports categories 0..=11 via uniform 4-bit codes (12 symbols at length 4).
    j.extend_from_slice(&[0xFF, 0xC4, 0x00, 0x1F, 0x00]);
    let mut dc_counts = [0u8; 16];
    dc_counts[3] = 12; // 12 codes of length 4: 0000..1011 -> symbols 0..11
    j.extend_from_slice(&dc_counts);
    j.extend_from_slice(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    // DHT AC table 0: single 1-bit code `0` -> EOB (0x00).
    j.extend_from_slice(&[0xFF, 0xC4, 0x00, 0x14, 0x10]);
    let mut ac_counts = [0u8; 16];
    ac_counts[0] = 1;
    j.extend_from_slice(&ac_counts);
    j.push(0x00);
    // SOS: 4 components, DC=0 AC=0
    j.extend_from_slice(&[
        0xFF, 0xDA, 0x00, 0x0E, 0x04, //
        1, 0x00, 2, 0x00, 3, 0x00, 4, 0x00, //
        0x00, 0x3F, 0x00,
    ]);

    // Bit writer for entropy-coded segment (with 0xFF -> 0xFF 0x00 byte stuffing).
    let mut bits: u32 = 0;
    let mut nbits: u8 = 0;
    let mut push_bits = |val: u32, len: u8, out: &mut Vec<u8>| {
        bits = (bits << len) | (val & ((1u32 << len) - 1));
        nbits += len;
        while nbits >= 8 {
            nbits -= 8;
            let byte = ((bits >> nbits) & 0xFF) as u8;
            out.push(byte);
            if byte == 0xFF {
                out.push(0x00);
            }
        }
    };

    for &c in &comps {
        // Level-shifted constant 8x8 block has DC coeff = (c - 128) * 8.
        let dc = (c as i32 - 128) * 8;
        if dc == 0 {
            push_bits(0, 4, &mut j); // category 0
        } else {
            let abs = dc.unsigned_abs();
            let cat = (32 - abs.leading_zeros()) as u8;
            push_bits(cat as u32, 4, &mut j);
            let mag = if dc > 0 {
                dc as u32
            } else {
                ((1u32 << cat) - 1) - abs
            };
            push_bits(mag, cat, &mut j);
        }
        push_bits(0, 1, &mut j); // AC EOB
    }
    drop(push_bits);
    if nbits > 0 {
        let pad = 8 - nbits;
        let byte = (((bits << pad) | ((1u32 << pad) - 1)) & 0xFF) as u8;
        j.push(byte);
        if byte == 0xFF {
            j.push(0x00);
        }
    }
    // EOI
    j.extend_from_slice(&[0xFF, 0xD9]);
    j
}

/// Regression: PDF `DCTDecode` YCCK (ISO 32000-1 §7.4.8) encodes `(255-C, 255-M, 255-Y)` in
/// YCbCr and passes `K` through directly; Adobe/Photoshop-inverted CMYK uses `/Decode [1 0..]`.
#[test]
fn cmyk_and_ycck_jpeg_with_decode_not_double_inverted() {
    // Pure white in Photoshop inverted CMYK (transform=0) with /Decode [1 0..]: (255,255,255,255) -> (0,0,0,0).
    let cmyk_white_inv = build_1x1_adobe_jpeg([255, 255, 255, 255], 0);
    // Pure cyan in Photoshop inverted CMYK (transform=0) with /Decode [1 0..]: (0,255,255,255) -> (1,0,0,0).
    let cmyk_cyan_inv = build_1x1_adobe_jpeg([0, 255, 255, 255], 0);
    // Standard PDF YCCK (transform=2, no /Decode):
    //   white (C=M=Y=K=0) -> RGB_ycbcr=(255,255,255) -> Y=255, Cb=128, Cr=128, K=0.
    let ycck_white = build_1x1_adobe_jpeg([255, 128, 128, 0], 2);
    //   cyan (C=1,M=Y=K=0) -> RGB_ycbcr=(0,255,255) -> Y=179, Cb=171, Cr=0, K=0.
    let ycck_cyan = build_1x1_adobe_jpeg([179, 171, 0, 0], 2);
    //   black (C=M=Y=0,K=1) -> RGB_ycbcr=(255,255,255) -> Y=255, Cb=128, Cr=128, K=255.
    let ycck_black = build_1x1_adobe_jpeg([255, 128, 128, 255], 2);

    let render_jpeg = |jpeg: &[u8], decode_entry: &str| -> [u8; 3] {
        let img = stream_obj(
            &format!(
                "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
                 /ColorSpace /DeviceCMYK /Filter /DCTDecode {decode_entry}"
            ),
            jpeg,
        );
        let content = stream_obj("", b"q 50 0 0 50 0 0 cm /Im1 Do Q");
        let pdf = build_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 50 50] /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
            content,
            img,
        ]);
        let pix = render_first_page(pdf);
        pixel(&pix, 25, 25)
    };

    for (label, jpeg, decode_entry) in [
        ("CMYK white + /Decode [1 0..]", cmyk_white_inv.as_slice(), "/Decode [1 0 1 0 1 0 1 0]"),
        ("PDF YCCK white no /Decode", ycck_white.as_slice(), ""),
    ] {
        let p = render_jpeg(jpeg, decode_entry);
        assert!(p[0] > 240 && p[1] > 240 && p[2] > 240, "{label}: got {p:?}");
    }

    for (label, jpeg, decode_entry) in [
        ("CMYK cyan + /Decode [1 0..]", cmyk_cyan_inv.as_slice(), "/Decode [1 0 1 0 1 0 1 0]"),
        ("PDF YCCK cyan no /Decode", ycck_cyan.as_slice(), ""),
    ] {
        let p = render_jpeg(jpeg, decode_entry);
        assert!(p[0] < 40 && p[1] > 140 && p[2] > 200, "{label}: got {p:?}");
    }

    let blk = render_jpeg(&ycck_black, "");
    assert!(blk[0] < 45 && blk[1] < 45 && blk[2] < 45, "PDF YCCK black: got {blk:?}");
}

/// Regression (PDF-HUL-140): malformed xref subsection starting at `1 N` whose first entry
/// is the object-0 free-list head `0000000000 65535 f` must shift back to 0-based indexing.
#[test]
fn xref_subsection_starting_at_one_with_free_head_recovers() {
    let mut pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 80 80] /Contents 4 0 R >>".to_vec(),
        stream_obj("", b"1 0 0 rg 10 10 60 60 re f"),
    ]);
    // Corrupt `xref\n0 5` into `xref\n1 5` (same bug as PDF-HUL-140).
    let needle = b"xref\n0 5\n";
    let pos = pdf
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("xref header");
    pdf[pos + 5] = b'1';
    let pix = render_first_page(pdf);
    let c = pixel(&pix, 40, 40);
    assert!(c[0] > 240 && c[1] < 20 && c[2] < 20, "expected red square, got {c:?}");
}

/// Regression (GWG152): OCMD `/VE` visibility expressions (`/And`, `/Or`, `/Not`) must control
/// optional content visibility.
#[test]
fn ocmd_visibility_expression_and_or_not() {
    let content = stream_obj(
        "",
        b"/OC /Visible BDC 0 1 0 rg 0 0 50 100 re f EMC \
          /OC /Hidden BDC 1 0 0 rg 50 0 50 100 re f EMC",
    );
    let pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << /ON [5 0 R] /OFF [6 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /Properties << /Visible 7 0 R /Hidden 8 0 R >> >> /Contents 4 0 R >>".to_vec(),
        content,
        b"<< /Type /OCG /Name (OnLayer) >>".to_vec(),
        b"<< /Type /OCG /Name (OffLayer) >>".to_vec(),
        b"<< /Type /OCMD /VE [/And 5 0 R [/Not 6 0 R]] >>".to_vec(),
        b"<< /Type /OCMD /VE [/And 5 0 R [/Or 6 0 R]] >>".to_vec(),
    ]);
    let pix = render_first_page(pdf);
    let left = pixel(&pix, 25, 50);
    let right = pixel(&pix, 75, 50);
    assert!(left[1] > 200 && left[0] < 30, "visible OCMD should draw green, got {left:?}");
    assert!(right[0] > 240 && right[1] > 240 && right[2] > 240, "hidden OCMD should stay white, got {right:?}");
}

/// Regression (kateking_presentation_WN23): text stroke width (`2 Tr`) is in user space (CTM),
/// not multiplied by `Tm` (which caused giant jagged strokes on large `Tm` scales).
#[test]
fn text_stroke_width_uses_user_space_not_text_matrix() {
    let content = stream_obj(
        "",
        b"0 0 1 rg 0 0 1 RG 1 w 2 Tr q 0.25 0 0 0.25 0 0 cm \
          BT 100 0 0 100 80 300 Tm /F1 1 Tf (I) Tj ET Q",
    );
    let pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> /Contents 4 0 R >>".to_vec(),
        content,
    ]);
    let pix = render_first_page(pdf);
    // Far right side of page must remain white (no 25pt+ exploding stroke).
    assert_eq!(pixel(&pix, 150, 100), [255, 255, 255]);
    assert_eq!(pixel(&pix, 180, 180), [255, 255, 255]);
}

/// Regression (GWG090): Type 3 fonts must execute `/CharProcs` under `/FontMatrix` and advance
/// by glyph-space `/Widths` scaled by `/FontMatrix`.
#[test]
fn type3_font_renders_charprocs_with_font_matrix_widths() {
    // Glyph 'a': solid 80x80 square in 100-unit glyph space (FontMatrix = 0.01).
    let char_a = stream_obj("", b"100 0 d0 0 0 80 80 re f");
    let font_t3 = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] \
                     /FontMatrix [0.01 0 0 0.01 0 0] /FirstChar 97 /LastChar 97 \
                     /Widths [100] /Encoding << /Type /Encoding /Differences [97 /a] >> \
                     /CharProcs << /a 6 0 R >> >>"
        .to_vec();
    // Draw two 'a' glyphs at 40pt: first at x=20..52, second at x=60..92 (separated by gap at x=56!).
    let content = stream_obj("", b"0 0 0 rg BT /T3 40 Tf 20 30 Td (aa) Tj ET");
    let pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 150 100] /Resources << /Font << /T3 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
        content,
        font_t3,
        char_a,
    ]);
    let pix = render_first_page(pdf);
    // y=50 (page y=50, inside 30..62): first glyph at x=35, white gap at x=56, second glyph at x=75.
    assert!(pixel(&pix, 35, 50)[0] < 20, "first Type 3 glyph missing");
    assert!(pixel(&pix, 56, 50)[0] > 240, "Type 3 glyphs piled up instead of advancing");
    assert!(pixel(&pix, 75, 50)[0] < 20, "second Type 3 glyph missing");
}

/// Regression (GWG030 / GWG040): CMYK overprint (`op=true`, `OPM=0` vs `OPM=1`) and spot plates
/// must preserve unaffected plates per ISO 32000-1 §8.6.7.
#[test]
fn cmyk_overprint_opm0_opm1_and_spot_plates() {
    let spot_cs = b"[/Separation /SpotGreen /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0.5 0 1 0] /N 1 >>]".to_vec();
    let sep_black = b"[/Separation /Black /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 0 1] /N 1 >>]".to_vec();
    let content = stream_obj(
        "",
        // Cell 1 (x=0..50): CMYK green + white CMYK overprint with OPM=1 -> stays green!
        b"0.5 0 1 0 k 0 0 50 100 re f /GS1 gs 0 0 0 0 k 10 10 30 80 re f \
          % Cell 2 (x=50..100): CMYK green + white CMYK overprint with OPM=0 -> knocks out to white!
          /GS_KO gs 0.5 0 1 0 k 50 0 50 100 re f /GS0 gs 0 0 0 0 k 60 10 30 80 re f \
          % Cell 3 (x=100..150): Spot green + white CMYK overprint with OPM=0 -> preserves Spot green!
          /GS_KO gs /Spot cs 1 scn 100 0 50 100 re f /GS0 gs 0 0 0 0 k 110 10 30 80 re f \
          % Cell 4 (x=150..200): CMYK green + Sep /Black 0 overprint -> preserves C/Y green!
          /GS_KO gs 0.5 0 1 0 k 150 0 50 100 re f /GS0 gs /SepK cs 0 scn 160 10 30 80 re f",
    );
    let pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << \
          /ColorSpace << /Spot 5 0 R /SepK 6 0 R >> \
          /ExtGState << /GS_KO << /op false /OPM 0 >> /GS0 << /op true /OPM 0 >> /GS1 << /op true /OPM 1 >> >> \
          >> /Contents 4 0 R >>".to_vec(),
        content,
        spot_cs,
        sep_black,
    ]);
    let pix = render_first_page(pdf);
    let bg_green = pixel(&pix, 2, 50);
    // Cell 1 (OPM=1 white over CMYK): matches green background!
    assert_eq!(pixel(&pix, 25, 50), bg_green, "OPM=1 white over CMYK should stay green");
    // Cell 2 (OPM=0 white over CMYK): knocks out to white!
    assert!(pixel(&pix, 75, 50)[0] > 245 && pixel(&pix, 75, 50)[1] > 245, "OPM=0 white over CMYK should knock out to white");
    // Cell 3 (OPM=0 white CMYK over Spot): preserves Spot green!
    assert_eq!(pixel(&pix, 125, 50), bg_green, "CMYK over Spot should preserve Spot");
    // Cell 4 (Sep /Black 0 over CMYK): preserves C/Y green!
    assert_eq!(pixel(&pix, 175, 50), bg_green, "Sep /Black overprint should preserve C/M/Y");
}

/// Regression (GWG220): `/Group << /CS /DeviceCMYK >>` must perform transparency blending in
/// subtractive CMYK space so `HardLight(0.8 0.67 0.67 0.1, 0 0 0 0.66)` matches `0 0 0 0.39`.
#[test]
fn cmyk_transparency_group_hardlight_blending() {
    let form = stream_obj(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /Type /Group /S /Transparency /CS /DeviceCMYK >>",
        b"0 0 0 0.66 k 0 0 100 100 re f",
    );
    let content = stream_obj(
        "",
        b"0.8 0.67 0.67 0.1 k 0 0 100 100 re f \
          q /GS_HL gs /Fm0 Do Q \
          0 0 0 0.39 k 30 30 40 40 re f",
    );
    let pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
          /Group << /Type /Group /S /Transparency /CS /DeviceCMYK >> \
          /Resources << /ExtGState << /GS_HL << /BM /HardLight /ca 1 >> >> /XObject << /Fm0 5 0 R >> >> \
          /Contents 4 0 R >>".to_vec(),
        content,
        form,
    ]);
    let pix = render_first_page(pdf);
    let outer = pixel(&pix, 10, 10);
    let inner = pixel(&pix, 50, 50);
    for ch in 0..3 {
        let diff = (outer[ch] as i32 - inner[ch] as i32).abs();
        assert!(
            diff <= 2,
            "HardLight in CMYK should match 0 0 0 0.39 k (outer={outer:?}, inner={inner:?})"
        );
    }
}
