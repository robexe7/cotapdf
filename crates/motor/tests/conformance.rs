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

/// Regression: Adobe APP14 CMYK and YCCK JPEGs with or without PDF `/Decode [1 0 1 0 1 0 1 0]`
/// must invert exactly once and preserve chroma + black channels accurately.
#[test]
fn cmyk_and_ycck_jpeg_with_decode_not_double_inverted() {
    // Pure white in Adobe inverted CMYK: (255, 255, 255, 255) -> C=0, M=0, Y=0, K=0.
    let cmyk_white = build_1x1_adobe_jpeg([255, 255, 255, 255], 0);
    // Pure cyan in Adobe inverted CMYK: (0, 255, 255, 255) -> C=1, M=0, Y=0, K=0.
    let cmyk_cyan = build_1x1_adobe_jpeg([0, 255, 255, 255], 0);
    // Pure white in Adobe YCCK: Y=255, Cb=128, Cr=128, K_inv=255.
    let ycck_white = build_1x1_adobe_jpeg([255, 128, 128, 255], 2);
    // Pure cyan in Adobe YCCK: R=0, G=255, B=255 -> Y=179, Cb=171, Cr=0, K_inv=255.
    let ycck_cyan = build_1x1_adobe_jpeg([179, 171, 0, 255], 2);
    // Pure black in Adobe YCCK: Y=255, Cb=128, Cr=128, K_inv=0 -> C=M=Y=0, K=1.
    let ycck_black = build_1x1_adobe_jpeg([255, 128, 128, 0], 2);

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
        ("Adobe CMYK white + /Decode", cmyk_white.as_slice(), "/Decode [1 0 1 0 1 0 1 0]"),
        ("Adobe CMYK white no /Decode", cmyk_white.as_slice(), ""),
        ("Adobe YCCK white + /Decode", ycck_white.as_slice(), "/Decode [1 0 1 0 1 0 1 0]"),
        ("Adobe YCCK white no /Decode", ycck_white.as_slice(), ""),
    ] {
        let p = render_jpeg(jpeg, decode_entry);
        assert!(p[0] > 240 && p[1] > 240 && p[2] > 240, "{label}: got {p:?}");
    }

    for (label, jpeg, decode_entry) in [
        ("Adobe CMYK cyan + /Decode", cmyk_cyan.as_slice(), "/Decode [1 0 1 0 1 0 1 0]"),
        ("Adobe YCCK cyan + /Decode", ycck_cyan.as_slice(), "/Decode [1 0 1 0 1 0 1 0]"),
        ("Adobe YCCK cyan no /Decode", ycck_cyan.as_slice(), ""),
    ] {
        let p = render_jpeg(jpeg, decode_entry);
        assert!(p[0] < 40 && p[1] > 140 && p[2] > 200, "{label}: got {p:?}");
    }

    let blk = render_jpeg(&ycck_black, "/Decode [1 0 1 0 1 0 1 0]");
    assert!(blk[0] < 40 && blk[1] < 40 && blk[2] < 40, "Adobe YCCK black: got {blk:?}");
}
