//! PDF navigation structures: document outline (table of contents / bookmarks)
//! and page link annotations (`/Subtype /Link`), including named destinations.

use std::collections::HashSet;

use crate::document::{text_string, Document};
use crate::object::{Dict, ObjRef, Object};

const MAX_OUTLINE_DEPTH: usize = 32;
const MAX_OUTLINE_ITEMS: usize = 10_000;
const MAX_NAMETREE_DEPTH: usize = 32;

/// Target of a PDF outline entry or clickable page link.
#[derive(Clone, Debug, PartialEq)]
pub enum NavTarget {
    /// Jump to 0-based page index, optionally targeting a PDF user-space Y coordinate.
    Page { page: usize, y_pt: Option<f64> },
    /// Open an external web or mailto URI (`http://`, `https://`, `mailto:`).
    Uri(String),
}

/// One node in the PDF document outline (bookmarks / table of contents).
#[derive(Clone, Debug)]
pub struct OutlineItem {
    pub title: String,
    pub target: Option<NavTarget>,
    /// Whether the PDF marked this node as initially expanded (`/Count > 0`).
    pub open: bool,
    pub children: Vec<OutlineItem>,
}

/// Clickable `/Link` annotation on a single PDF page.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkInfo {
    /// Bounding rectangle in PDF page coordinates `[x0, y0, x1, y1]`.
    pub rect: [f64; 4],
    pub target: NavTarget,
}

/// Extracts the document's `/Outlines` bookmark tree (empty if none exist).
pub fn outlines(doc: &Document) -> Vec<OutlineItem> {
    let Ok(cat) = doc.catalog() else {
        return Vec::new();
    };
    let Some(outlines_obj) = cat.as_dict().and_then(|d| d.get(b"Outlines")) else {
        return Vec::new();
    };
    let Ok(root) = doc.resolve(outlines_obj) else {
        return Vec::new();
    };
    let Some(first) = root.as_dict().and_then(|d| d.get(b"First")).and_then(|o| o.as_objref()) else {
        return Vec::new();
    };
    let mut visited = HashSet::new();
    let mut total = 0usize;
    read_siblings(doc, first, 0, &mut visited, &mut total)
}

fn read_siblings(
    doc: &Document,
    first: ObjRef,
    depth: usize,
    visited: &mut HashSet<u32>,
    total: &mut usize,
) -> Vec<OutlineItem> {
    if depth >= MAX_OUTLINE_DEPTH || *total >= MAX_OUTLINE_ITEMS {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut cur = Some(first);
    while let Some(id) = cur {
        if *total >= MAX_OUTLINE_ITEMS || !visited.insert(id.num) {
            break;
        }
        let Ok(obj) = doc.get(id) else { break };
        let Some(dict) = obj.as_dict() else { break };
        *total += 1;

        let title = dict
            .get(b"Title")
            .and_then(|t| doc.resolve(t).ok())
            .and_then(|t| t.as_string().map(text_string))
            .map(|s| s.replace(['\r', '\n', '\t'], " ").trim().to_string())
            .unwrap_or_default();

        let target = resolve_dict_target(doc, dict);
        let count = dict
            .get(b"Count")
            .and_then(|c| doc.resolve(c).ok())
            .and_then(|c| c.as_int())
            .unwrap_or(0);
        let open = count > 0 || (count == 0 && depth == 0);

        let children = dict
            .get(b"First")
            .and_then(|o| o.as_objref())
            .map(|child| read_siblings(doc, child, depth + 1, visited, total))
            .unwrap_or_default();

        if !title.is_empty() || !children.is_empty() {
            items.push(OutlineItem {
                title: if title.is_empty() { "(Untitled)".into() } else { title },
                target,
                open,
                children,
            });
        }
        cur = dict.get(b"Next").and_then(|o| o.as_objref());
    }
    items
}

/// Lists all clickable `/Link` annotations on `page` (0-based).
pub fn page_links(doc: &Document, page: usize) -> Vec<LinkInfo> {
    let Ok(pg) = doc.page(page) else {
        return Vec::new();
    };
    let Some(annots_obj) = pg.dict.get(b"Annots") else {
        return Vec::new();
    };
    let Ok(annots) = doc.resolve(annots_obj) else {
        return Vec::new();
    };
    let Some(arr) = annots.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Ok(obj) = doc.resolve(item) else { continue };
        let Some(dict) = obj.as_dict() else { continue };
        if dict.get_name(b"Subtype") != Some(b"Link") {
            continue;
        }
        let Some(rect) = parse_rect(doc, dict) else { continue };
        let Some(target) = resolve_dict_target(doc, dict) else { continue };
        out.push(LinkInfo { rect, target });
    }
    out
}

fn parse_rect(doc: &Document, dict: &Dict) -> Option<[f64; 4]> {
    let r = doc.resolve(dict.get(b"Rect")?).ok()?;
    let a = r.as_array()?;
    if a.len() < 4 {
        return None;
    }
    let mut v = [0.0f64; 4];
    for i in 0..4 {
        v[i] = doc.resolve(&a[i]).ok()?.as_f64()?;
        if !v[i].is_finite() {
            return None;
        }
    }
    let x0 = v[0].min(v[2]);
    let y0 = v[1].min(v[3]);
    let x1 = v[0].max(v[2]);
    let y1 = v[1].max(v[3]);
    if (x1 - x0) < 0.5 || (y1 - y0) < 0.5 {
        return None;
    }
    Some([x0, y0, x1, y1])
}

fn resolve_dict_target(doc: &Document, dict: &Dict) -> Option<NavTarget> {
    if let Some(dest) = dict.get(b"Dest") {
        if let Some(t) = resolve_dest(doc, dest, 0) {
            return Some(t);
        }
    }
    if let Some(action) = dict.get(b"A") {
        if let Some(t) = resolve_action(doc, action) {
            return Some(t);
        }
    }
    None
}

fn resolve_action(doc: &Document, action: &Object) -> Option<NavTarget> {
    let resolved = doc.resolve(action).ok()?;
    let dict = resolved.as_dict()?;
    match dict.get_name(b"S")? {
        b"GoTo" => {
            let dest = dict.get(b"D")?;
            resolve_dest(doc, dest, 0)
        }
        b"URI" => {
            let uri_obj = doc.resolve(dict.get(b"URI")?).ok()?;
            let raw = uri_obj.as_string()?;
            let uri = text_string(raw).trim().to_string();
            sanitize_uri(&uri).map(NavTarget::Uri)
        }
        _ => None,
    }
}

/// Only allows safe external URI schemes so malicious PDFs cannot launch local executables.
pub fn sanitize_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 || trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
        Some(trimmed.to_string())
    } else if lower.starts_with("www.") {
        Some(format!("https://{trimmed}"))
    } else {
        None
    }
}

fn resolve_dest(doc: &Document, dest: &Object, depth: usize) -> Option<NavTarget> {
    if depth > 6 {
        return None;
    }
    let resolved = doc.resolve(dest).ok()?;
    match &*resolved {
        Object::Array(arr) => parse_dest_array(doc, arr),
        Object::Dict(d) => d.get(b"D").and_then(|inner| resolve_dest(doc, inner, depth + 1)),
        Object::String(name) | Object::Name(name) => {
            let target = lookup_named_dest(doc, name)?;
            resolve_dest(doc, &target, depth + 1)
        }
        _ => None,
    }
}

fn parse_dest_array(doc: &Document, arr: &[Object]) -> Option<NavTarget> {
    let first = arr.first()?;
    let page = match first {
        Object::Ref(r) => doc.page_index_of(*r)?,
        Object::Int(i) if *i >= 0 && (*i as usize) < doc.page_count() => *i as usize,
        _ => return None,
    };
    let mode = arr.get(1).and_then(|o| doc.resolve(o).ok());
    let y_pt = match mode.as_deref().and_then(|o| o.as_name()) {
        Some(b"XYZ") => arr.get(3).and_then(|o| doc.resolve(o).ok()).and_then(|o| o.as_f64()),
        Some(b"FitH") | Some(b"FitBH") => {
            arr.get(2).and_then(|o| doc.resolve(o).ok()).and_then(|o| o.as_f64())
        }
        Some(b"FitR") => arr.get(5).and_then(|o| doc.resolve(o).ok()).and_then(|o| o.as_f64()),
        _ => None,
    }
    .filter(|v| v.is_finite());
    Some(NavTarget::Page { page, y_pt })
}

fn lookup_named_dest(doc: &Document, key: &[u8]) -> Option<Object> {
    let cat = doc.catalog().ok()?;
    let cat_dict = cat.as_dict()?;

    // PDF 1.1: /Catalog -> /Dests dictionary
    if let Some(dests_obj) = cat_dict.get(b"Dests") {
        if let Ok(dests) = doc.resolve(dests_obj) {
            if let Some(d) = dests.as_dict() {
                if let Some(v) = d.get(key) {
                    return Some(v.clone());
                }
            }
        }
    }

    // PDF 1.2+: /Catalog -> /Names -> /Dests name tree
    let names_obj = cat_dict.get(b"Names")?;
    let names = doc.resolve(names_obj).ok()?;
    let dests_tree = names.as_dict()?.get(b"Dests")?;
    let mut visited = HashSet::new();
    search_name_tree(doc, dests_tree, key, 0, &mut visited)
}

fn search_name_tree(
    doc: &Document,
    node_obj: &Object,
    key: &[u8],
    depth: usize,
    visited: &mut HashSet<u32>,
) -> Option<Object> {
    if depth >= MAX_NAMETREE_DEPTH {
        return None;
    }
    if let Object::Ref(r) = node_obj {
        if !visited.insert(r.num) {
            return None;
        }
    }
    let node = doc.resolve(node_obj).ok()?;
    let dict = node.as_dict()?;

    if let Some(limits_obj) = dict.get(b"Limits") {
        if let Ok(limits) = doc.resolve(limits_obj) {
            if let Some(arr) = limits.as_array() {
                if arr.len() >= 2 {
                    let lo = doc.resolve(&arr[0]).ok().and_then(|o| o.as_string().map(|s| s.to_vec()));
                    let hi = doc.resolve(&arr[1]).ok().and_then(|o| o.as_string().map(|s| s.to_vec()));
                    if let (Some(lo), Some(hi)) = (lo, hi) {
                        if key < lo.as_slice() || key > hi.as_slice() {
                            return None;
                        }
                    }
                }
            }
        }
    }

    if let Some(names_obj) = dict.get(b"Names") {
        if let Ok(names) = doc.resolve(names_obj) {
            if let Some(arr) = names.as_array() {
                for pair in arr.chunks_exact(2) {
                    if let Ok(k) = doc.resolve(&pair[0]) {
                        if k.as_string() == Some(key) {
                            return Some(pair[1].clone());
                        }
                    }
                }
            }
        }
    }

    if let Some(kids_obj) = dict.get(b"Kids") {
        if let Ok(kids) = doc.resolve(kids_obj) {
            if let Some(arr) = kids.as_array() {
                for kid in arr {
                    if let Some(found) = search_name_tree(doc, kid, key, depth + 1, visited) {
                        return Some(found);
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_nav_pdf() -> Vec<u8> {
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

        // 1: page 1 with two links (internal GoTo + external URI)
        let _p1 = add(
            b"<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] /Annots [4 0 R 5 0 R] >>",
            &mut out,
        );
        // 2: page 2
        let _p2 = add(
            b"<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>",
            &mut out,
        );
        // 3: Pages
        let _pages = add(b"<< /Type /Pages /Kids [1 0 R 2 0 R] /Count 2 >>", &mut out);
        // 4: Link to named destination "sec2"
        let _l1 = add(
            b"<< /Type /Annot /Subtype /Link /Rect [50 700 200 720] /Dest (sec2) >>",
            &mut out,
        );
        // 5: External URI link
        let _l2 = add(
            b"<< /Type /Annot /Subtype /Link /Rect [50 650 220 670] /A << /S /URI /URI (https://github.com/robexe7/cotapdf) >> >>",
            &mut out,
        );
        // 6: Outline root
        let _oroot = add(b"<< /Type /Outlines /First 7 0 R /Last 8 0 R /Count 2 >>", &mut out);
        // 7: Outline item 1 with child 9
        let _o1 = add(
            b"<< /Title (Chapter 1) /Parent 6 0 R /Next 8 0 R /First 9 0 R /Last 9 0 R /Count 1 /Dest [1 0 R /XYZ 0 750 0] >>",
            &mut out,
        );
        // 8: Outline item 2 via GoTo named dest
        let _o2 = add(
            b"<< /Title (Chapter 2) /Parent 6 0 R /Prev 7 0 R /A << /S /GoTo /D (sec2) >> >>",
            &mut out,
        );
        // 9: Child outline item
        let _o1_1 = add(
            b"<< /Title (Section 1.1) /Parent 7 0 R /Dest [1 0 R /FitH 500] >>",
            &mut out,
        );
        // 10: Catalog with /Names /Dests tree
        let _cat = add(
            b"<< /Type /Catalog /Pages 3 0 R /Outlines 6 0 R /Names << /Dests << /Names [(sec2) [2 0 R /XYZ 0 600 0]] >> >> >>",
            &mut out,
        );

        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len()).as_bytes());
        for &o in &offs[1..] {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {} /Root 10 0 R >>\nstartxref\n{xref}\n%%EOF\n", offs.len())
                .as_bytes(),
        );
        out
    }

    #[test]
    fn parses_outlines_links_and_named_dests() {
        let doc = Document::from_bytes(build_nav_pdf()).unwrap();
        let items = outlines(&doc);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Chapter 1");
        assert_eq!(items[0].target, Some(NavTarget::Page { page: 0, y_pt: Some(750.0) }));
        assert_eq!(items[0].children.len(), 1);
        assert_eq!(items[0].children[0].title, "Section 1.1");
        assert_eq!(items[0].children[0].target, Some(NavTarget::Page { page: 0, y_pt: Some(500.0) }));
        assert_eq!(items[1].title, "Chapter 2");
        assert_eq!(items[1].target, Some(NavTarget::Page { page: 1, y_pt: Some(600.0) }));

        let links = page_links(&doc, 0);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].target, NavTarget::Page { page: 1, y_pt: Some(600.0) });
        assert_eq!(links[1].target, NavTarget::Uri("https://github.com/robexe7/cotapdf".into()));
    }

    #[test]
    fn blocks_unsafe_uri_schemes() {
        assert_eq!(sanitize_uri("https://example.com"), Some("https://example.com".into()));
        assert_eq!(sanitize_uri("mailto:test@example.com"), Some("mailto:test@example.com".into()));
        assert_eq!(sanitize_uri("www.example.com"), Some("https://www.example.com".into()));
        assert_eq!(sanitize_uri("file:///C:/Windows/System32/cmd.exe"), None);
        assert_eq!(sanitize_uri("javascript:alert(1)"), None);
    }
}
