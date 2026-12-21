//! Lector de EPUB: descomprime el .epub (es un .zip), sigue
//! `META-INF/container.xml` hasta el OPF, lee el `<spine>` para el orden de
//! los capítulos, el `<manifest>` para resolver rutas y el sumario
//! (`nav.xhtml` EPUB3 o `toc.ncx` EPUB2) para poder saltar directo a un
//! capítulo. Cada XHTML se convierte en una lista de bloques con algo de
//! formato real (títulos, negrita, listas, citas, imágenes) en vez de texto
//! plano sin estructura.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

/// Texto con o sin negrita (una "pasada" continua del mismo estilo).
#[derive(Clone, Debug)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
}

/// Un bloque de contenido dentro de un capítulo, en el orden en que aparece.
#[derive(Clone, Debug)]
pub enum Block {
    /// Título (nivel 1-6).
    Heading(u8, Vec<Run>),
    Paragraph(Vec<Run>),
    ListItem(Vec<Run>),
    Blockquote(Vec<Run>),
    /// Imagen aún sin decodificar (bytes tal cual venían en el EPUB).
    Image(Vec<u8>),
}

pub struct EpubBook {
    pub title: String,
    pub chapters: Vec<Vec<Block>>,
    /// Sumario: (título, índice de capítulo en `chapters`). Puede quedar vacío
    /// si el EPUB no trae `nav.xhtml` ni `toc.ncx`, o si no se pudo mapear.
    pub toc: Vec<(String, usize)>,
}

type Zip = zip::ZipArchive<std::io::Cursor<Vec<u8>>>;

impl EpubBook {
    pub fn load(path: &Path) -> Result<EpubBook, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| format!("zip inválido: {e}"))?;

        let container = read_zip_text(&mut zip, "META-INF/container.xml")?;
        let opf_path = find_attr(&container, "rootfile", "full-path")
            .ok_or_else(|| "container.xml sin rootfile".to_string())?;
        let opf = read_zip_text(&mut zip, &opf_path)?;
        let opf_dir = match opf_path.rfind('/') {
            Some(i) => &opf_path[..=i],
            None => "",
        };

        let title = find_tag_text(&opf, "dc:title")
            .or_else(|| find_tag_text(&opf, "title"))
            .unwrap_or_else(|| {
                path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "EPUB".into())
            });

        // manifest: id -> href
        let manifest = find_manifest_items(&opf);
        // spine: orden de lectura por idref
        let order = find_spine_order(&opf);

        let mut chapters = Vec::new();
        // href (relativo al OPF, sin fragmento) -> índice de capítulo, para mapear el sumario.
        let mut href_to_idx: HashMap<String, usize> = HashMap::new();
        for idref in &order {
            let Some(href) = manifest.get(idref.as_str()) else { continue };
            let full = normalize_path(&format!("{opf_dir}{href}"));
            let Ok(xhtml) = read_zip_text(&mut zip, &full) else { continue };
            let base_dir = match full.rfind('/') {
                Some(i) => full[..=i].to_string(),
                None => String::new(),
            };
            let blocks = html_to_blocks(&xhtml, &base_dir, &mut zip);
            if blocks.is_empty() {
                continue;
            }
            href_to_idx.entry(full.clone()).or_insert(chapters.len());
            chapters.push(blocks);
        }
        if chapters.is_empty() {
            return Err("no se encontró ningún capítulo legible".to_string());
        }

        let toc = find_toc(&opf, opf_dir, &manifest, &mut zip, &href_to_idx);

        Ok(EpubBook { title, chapters, toc })
    }
}

/// Quita `./` y resuelve `../` dentro de una ruta relativa simple (sin tocar el disco).
fn normalize_path(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            _ => out.push(part),
        }
    }
    out.join("/")
}

fn read_zip_bytes(zip: &mut Zip, name: &str) -> Result<Vec<u8>, String> {
    let name = normalize_path(name);
    let candidates = [name.clone(), name.trim_start_matches('/').to_string()];
    for cand in &candidates {
        if let Ok(mut f) = zip.by_name(cand) {
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
            return Ok(buf);
        }
    }
    let lower = name.to_lowercase();
    let found = (0..zip.len()).find(|&i| zip.by_index(i).map(|f| f.name().to_lowercase() == lower).unwrap_or(false));
    if let Some(i) = found {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        return Ok(buf);
    }
    Err(format!("no se encontró «{name}» dentro del EPUB"))
}

fn read_zip_text(zip: &mut Zip, name: &str) -> Result<String, String> {
    read_zip_bytes(zip, name).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Busca `attr="valor"` dentro de la primera etiqueta `<tag ...>` encontrada
/// (coincidencia exacta del nombre de etiqueta: no confunde `<rootfile>` con `<rootfiles>`).
fn find_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let start = find_tag_open(xml, tag)?;
    let end = xml[start..].find('>')? + start;
    attr_in(&xml[start..end], attr)
}

/// Encuentra `<tag` como nombre de etiqueta exacto (seguido de espacio, '/' o '>'), no como
/// prefijo de otra etiqueta más larga (p. ej. `<rootfile` no debe coincidir con `<rootfiles>`).
fn find_tag_open(xml: &str, tag: &str) -> Option<usize> {
    let needle = format!("<{tag}");
    let mut from = 0;
    while let Some(i) = xml[from..].find(&needle) {
        let pos = from + i;
        let after = xml.as_bytes().get(pos + needle.len()).copied();
        if matches!(after, Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/') | Some(b'>')) {
            return Some(pos);
        }
        from = pos + needle.len();
    }
    None
}

/// Texto plano dentro de la primera `<tag>...</tag>` (ignora el prefijo de namespace si no coincide exacto).
fn find_tag_text(xml: &str, tag: &str) -> Option<String> {
    let start = find_tag_open(xml, tag)?;
    let open_end = xml[start..].find('>')? + start + 1;
    let close_needle = format!("</{tag}>");
    let end = xml[open_end..].find(&close_needle)? + open_end;
    let raw = xml[open_end..end].trim();
    if raw.is_empty() {
        None
    } else {
        Some(decode_entities(raw))
    }
}

/// manifest: id -> (href, properties) relativos al OPF.
fn find_manifest_items(opf: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Some(ms) = opf.find("<manifest") else { return out };
    let Some(me) = opf[ms..].find("</manifest>") else { return out };
    let block = &opf[ms..ms + me];
    for item_start in find_all(block, "<item ") {
        let Some(item_end) = block[item_start..].find('>') else { continue };
        let tag = &block[item_start..item_start + item_end];
        if let (Some(id), Some(href)) = (attr_in(tag, "id"), attr_in(tag, "href")) {
            out.insert(id, decode_entities(&href));
        }
    }
    out
}

/// Busca el `<item>` del manifiesto marcado `properties="nav"` (sumario EPUB3).
fn find_nav_item(opf: &str) -> Option<String> {
    let ms = opf.find("<manifest")?;
    let me = opf[ms..].find("</manifest>")?;
    let block = &opf[ms..ms + me];
    for item_start in find_all(block, "<item ") {
        let item_end = block[item_start..].find('>')?;
        let tag = &block[item_start..item_start + item_end];
        if let Some(props) = attr_in(tag, "properties") {
            if props.split_whitespace().any(|p| p == "nav") {
                return attr_in(tag, "href").map(|h| decode_entities(&h));
            }
        }
    }
    None
}

/// id del `toc.ncx` referenciado por `<spine toc="...">` (sumario EPUB2).
fn find_ncx_id(opf: &str) -> Option<String> {
    let ss = opf.find("<spine")?;
    let tag_end = opf[ss..].find('>')?;
    attr_in(&opf[ss..ss + tag_end], "toc")
}

/// Sumario del libro: intenta `nav.xhtml` (EPUB3) y si no hay, `toc.ncx` (EPUB2).
fn find_toc(
    opf: &str,
    opf_dir: &str,
    manifest: &HashMap<String, String>,
    zip: &mut Zip,
    href_to_idx: &HashMap<String, usize>,
) -> Vec<(String, usize)> {
    if let Some(nav_href) = find_nav_item(opf) {
        let full = normalize_path(&format!("{opf_dir}{nav_href}"));
        if let Ok(xhtml) = read_zip_text(zip, &full) {
            let base_dir = match full.rfind('/') {
                Some(i) => full[..=i].to_string(),
                None => String::new(),
            };
            let entries = find_anchor_entries(&xhtml, &base_dir);
            let mapped: Vec<_> = entries.into_iter().filter_map(|(t, h)| href_to_idx.get(&h).map(|&i| (t, i))).collect();
            if !mapped.is_empty() {
                return mapped;
            }
        }
    }
    if let Some(ncx_id) = find_ncx_id(opf) {
        if let Some(href) = manifest.get(&ncx_id) {
            let full = normalize_path(&format!("{opf_dir}{href}"));
            if let Ok(ncx) = read_zip_text(zip, &full) {
                let base_dir = match full.rfind('/') {
                    Some(i) => full[..=i].to_string(),
                    None => String::new(),
                };
                let entries = find_ncx_entries(&ncx, &base_dir);
                let mapped: Vec<_> =
                    entries.into_iter().filter_map(|(t, h)| href_to_idx.get(&h).map(|&i| (t, i))).collect();
                if !mapped.is_empty() {
                    return mapped;
                }
            }
        }
    }
    Vec::new()
}

/// `<a href="...">Título</a>` dentro de un `nav.xhtml`, con el href resuelto y sin fragmento.
fn find_anchor_entries(xhtml: &str, base_dir: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for start in find_all(xhtml, "<a ") {
        let Some(tag_end) = xhtml[start..].find('>') else { continue };
        let tag = &xhtml[start..start + tag_end];
        let Some(href) = attr_in(tag, "href") else { continue };
        let Some(close) = xhtml[start + tag_end..].find("</a>") else { continue };
        let inner = &xhtml[start + tag_end + 1..start + tag_end + close];
        let title = strip_tags_simple(inner).trim().to_string();
        if title.is_empty() {
            continue;
        }
        let href_no_frag = href.split('#').next().unwrap_or(&href);
        out.push((title, normalize_path(&format!("{base_dir}{}", decode_entities(href_no_frag)))));
    }
    out
}

/// `<navLabel><text>Título</text></navLabel><content src="..."/>` dentro de `toc.ncx`.
fn find_ncx_entries(ncx: &str, base_dir: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for start in find_all(ncx, "<navPoint") {
        let rest = &ncx[start..];
        let Some(title) = find_tag_text(rest, "text") else { continue };
        let Some(cs) = find_tag_open(rest, "content") else { continue };
        let Some(ce) = rest[cs..].find('>') else { continue };
        let Some(src) = attr_in(&rest[cs..cs + ce], "src") else { continue };
        let href_no_frag = src.split('#').next().unwrap_or(&src);
        out.push((title, normalize_path(&format!("{base_dir}{}", decode_entities(href_no_frag)))));
    }
    out
}

/// Quita etiquetas sin preservar estructura (para el texto de un enlace del sumario).
fn strip_tags_simple(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    decode_entities(&out)
}

/// Orden de lectura: lista de `idref` dentro de `<spine>...</spine>`.
fn find_spine_order(opf: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(ss) = opf.find("<spine") else { return out };
    let Some(se) = opf[ss..].find("</spine>") else { return out };
    let block = &opf[ss..ss + se];
    for item_start in find_all(block, "<itemref") {
        let Some(item_end) = block[item_start..].find('>') else { continue };
        let tag = &block[item_start..item_start + item_end];
        if let Some(idref) = attr_in(tag, "idref") {
            out.push(idref);
        }
    }
    out
}

fn attr_in(tag: &str, attr: &str) -> Option<String> {
    let akey = format!("{attr}=\"");
    let a = tag.find(&akey)? + akey.len();
    let b = tag[a..].find('"')? + a;
    Some(tag[a..b].to_string())
}

fn find_all(hay: &str, needle: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        out.push(from + i);
        from += i + needle.len();
    }
    out
}

/// Convierte un XHTML de capítulo en bloques: títulos, párrafos, listas,
/// citas e imágenes (ya resueltas y leídas del zip), con negrita/cursiva por
/// tramos. Ignora `<script>`/`<style>` y CSS externo (sin maquetación propia).
#[allow(unused_assignments)]
fn html_to_blocks(html: &str, base_dir: &str, zip: &mut Zip) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut cur_runs: Vec<Run> = Vec::new();
    let mut cur_text = String::new();
    let mut bold_depth = 0u32;
    let mut italic_depth = 0u32;
    let mut heading_level: Option<u8> = None;
    let mut in_blockquote = 0u32;
    let mut in_li = 0u32;
    let mut skip_until: Option<&'static str> = None;

    macro_rules! flush_run {
        () => {{
            if !cur_text.is_empty() {
                cur_runs.push(Run { text: std::mem::take(&mut cur_text), bold: bold_depth > 0, italic: italic_depth > 0 });
            }
        }};
    }
    macro_rules! flush_block {
        () => {{
            flush_run!();
            if !cur_runs.is_empty() {
                let runs = std::mem::take(&mut cur_runs);
                let block = if let Some(lv) = heading_level {
                    Block::Heading(lv, runs)
                } else if in_li > 0 {
                    Block::ListItem(runs)
                } else if in_blockquote > 0 {
                    Block::Blockquote(runs)
                } else {
                    Block::Paragraph(runs)
                };
                blocks.push(block);
            }
            heading_level = None;
        }};
    }

    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut in_tag = false;
    let mut tag_buf = String::new();
    while i < bytes.len() {
        if !in_tag {
            if bytes[i] == b'<' {
                in_tag = true;
                tag_buf.clear();
                i += 1;
                continue;
            }
            if skip_until.is_none() {
                let rest = &html[i..];
                let next_lt = rest.find('<').unwrap_or(rest.len());
                cur_text.push_str(&decode_entities(&rest[..next_lt]));
                i += next_lt;
                continue;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'>' {
            in_tag = false;
            let tag = tag_buf.trim();
            let is_close = tag.starts_with('/');
            let name_src = if is_close { &tag[1..] } else { tag };
            let name = name_src.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("").to_lowercase();
            if let Some(skip_tag) = skip_until {
                if is_close && name == skip_tag {
                    skip_until = None;
                }
            } else {
                match name.as_str() {
                    "script" | "style" if !is_close => skip_until = Some(static_name(&name)),
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        if is_close {
                            flush_block!();
                        } else {
                            flush_block!();
                            heading_level = Some(name.as_bytes()[1] - b'0');
                        }
                    }
                    "p" | "div" if is_close => flush_block!(),
                    "li" => {
                        if is_close {
                            flush_block!();
                            if in_li > 0 {
                                in_li -= 1;
                            }
                        } else {
                            in_li += 1;
                        }
                    }
                    "blockquote" => {
                        if is_close {
                            flush_block!();
                            if in_blockquote > 0 {
                                in_blockquote -= 1;
                            }
                        } else {
                            in_blockquote += 1;
                        }
                    }
                    "b" | "strong" => {
                        flush_run!();
                        if is_close {
                            bold_depth = bold_depth.saturating_sub(1);
                        } else {
                            bold_depth += 1;
                        }
                    }
                    "i" | "em" => {
                        flush_run!();
                        if is_close {
                            italic_depth = italic_depth.saturating_sub(1);
                        } else {
                            italic_depth += 1;
                        }
                    }
                    "br" => cur_text.push('\n'),
                    "img" if !is_close => {
                        if let Some(src) = attr_in(tag, "src") {
                            flush_block!();
                            let path = normalize_path(&format!("{base_dir}{}", decode_entities(&src)));
                            if let Ok(data) = read_zip_bytes(zip, &path) {
                                blocks.push(Block::Image(data));
                            }
                        }
                    }
                    "image" if !is_close => {
                        // <image xlink:href="..."/> dentro de un wrapper <svg> (portadas típicas).
                        if let Some(href) = attr_in(tag, "xlink:href").or_else(|| attr_in(tag, "href")) {
                            flush_block!();
                            let path = normalize_path(&format!("{base_dir}{}", decode_entities(&href)));
                            if let Ok(data) = read_zip_bytes(zip, &path) {
                                blocks.push(Block::Image(data));
                            }
                        }
                    }
                    _ => {}
                }
            }
            i += 1;
            continue;
        }
        tag_buf.push(bytes[i] as char);
        i += 1;
    }
    flush_block!();
    blocks
}

fn static_name(n: &str) -> &'static str {
    match n {
        "script" => "script",
        "style" => "style",
        _ => "",
    }
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

/// Texto plano concatenado de los `Run` de un bloque (para pruebas y para construir
/// el renglón de búsqueda/wrap en la interfaz).
#[cfg(test)]
pub fn block_text(b: &Block) -> String {
    match b {
        Block::Heading(_, runs) | Block::Paragraph(runs) | Block::ListItem(runs) | Block::Blockquote(runs) => {
            runs.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join("")
        }
        Block::Image(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Crea un EPUB real con 2 capítulos, formato (título, negrita, cursiva,
    /// lista, cita), una imagen PNG de 1x1 embebida y un `nav.xhtml` (EPUB3)
    /// con el sumario, para probar todo el camino de punta a punta.
    fn build_test_epub() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("epub_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("libro.epub");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::FileOptions<'_, ()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?>
<container><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/content.opf", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?>
<package><metadata><dc:title>Libro de Prueba</dc:title></metadata>
<manifest>
<item id="cap1" href="cap1.xhtml" media-type="application/xhtml+xml"/>
<item id="cap2" href="cap2.xhtml" media-type="application/xhtml+xml"/>
<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
<item id="cover" href="img/cover.png" media-type="image/png"/>
</manifest>
<spine><itemref idref="cap1"/><itemref idref="cap2"/></spine>
</package>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/nav.xhtml", opts).unwrap();
        zip.write_all(
            r#"<html><body><nav epub:type="toc"><ol>
<li><a href="cap1.xhtml">Capítulo Uno</a></li>
<li><a href="cap2.xhtml">Capítulo Dos</a></li>
</ol></nav></body></html>"#
                .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/cap1.xhtml", opts).unwrap();
        zip.write_all(
            r#"<html><body><h1>Capítulo uno</h1><p>Hola <b>mundo</b> &amp; <i>bienvenido</i>.</p>
<ul><li>Primer punto</li><li>Segundo punto</li></ul>
<blockquote><p>Una cita célebre.</p></blockquote>
<img src="img/cover.png"/>
</body></html>"#
                .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/cap2.xhtml", opts).unwrap();
        zip.write_all(r#"<html><body><p>Contenido del capítulo dos.</p></body></html>"#.as_bytes()).unwrap();

        // PNG de 1x1 píxel válido (el decodificador real no se ejercita en este test,
        // solo que los bytes crudos del zip llegan intactos al bloque Imagen).
        zip.start_file("OEBPS/img/cover.png", opts).unwrap();
        let png_1x1: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00,
            0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00,
            0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x62, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01,
            0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        zip.write_all(png_1x1).unwrap();

        zip.finish().unwrap();
        path
    }

    #[test]
    fn carga_epub_con_formato_imagen_y_sumario() {
        let path = build_test_epub();
        let book = EpubBook::load(&path).expect("debería cargar el EPUB de prueba");
        assert_eq!(book.title, "Libro de Prueba");
        assert_eq!(book.chapters.len(), 2);

        let cap1 = &book.chapters[0];
        // Título.
        assert!(matches!(&cap1[0], Block::Heading(1, runs) if block_text(&Block::Heading(1, runs.clone())).contains("Capítulo uno")));
        // Párrafo con negrita y cursiva correctas, entidad decodificada.
        let Block::Paragraph(runs) = &cap1[1] else { panic!("esperaba párrafo") };
        assert!(runs.iter().any(|r| r.text.contains("mundo") && r.bold));
        assert!(runs.iter().any(|r| r.text.contains("bienvenido") && r.italic));
        assert!(runs.iter().any(|r| r.text.contains('&')));
        // Lista.
        assert_eq!(cap1.iter().filter(|b| matches!(b, Block::ListItem(_))).count(), 2);
        // Cita.
        assert!(cap1.iter().any(|b| matches!(b, Block::Blockquote(_))));
        // Imagen con los bytes del PNG embebido.
        assert!(cap1.iter().any(|b| matches!(b, Block::Image(data) if data.starts_with(b"\x89PNG"))));

        // Sumario mapeado a los índices de capítulo correctos.
        assert_eq!(book.toc, vec![("Capítulo Uno".to_string(), 0), ("Capítulo Dos".to_string(), 1)]);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
