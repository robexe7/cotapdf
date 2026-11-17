//! PDFs cifrados generados con pypdf (tools/gen_encrypted.py): una implementación
//! independiente de la nuestra.

use motor::{Document, Error, Object};

fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// Contenido de la primera página, ya descifrado y descomprimido.
fn first_page_text(doc: &Document) -> String {
    let page = doc.page(0).unwrap();
    let c = doc.resolve(page.dict.get(b"Contents").unwrap()).unwrap();
    let data = doc.decode_stream(c.as_stream().unwrap()).unwrap();
    String::from_utf8_lossy(&data).into_owned()
}

fn title(doc: &Document) -> Vec<u8> {
    let info = doc.resolve(doc.trailer().get(b"Info").unwrap()).unwrap();
    match info.as_dict().unwrap().get(b"Title") {
        Some(Object::String(s)) => s.clone(),
        _ => Vec::new(),
    }
}

#[test]
fn sin_contrasena_todas_las_variantes() {
    for f in ["rc4_40.pdf", "rc4_128.pdf", "aes_128.pdf", "aes_256.pdf"] {
        let doc = Document::open(fixture(f)).unwrap_or_else(|e| panic!("{f}: {e}"));
        assert!(doc.is_encrypted());
        assert_eq!(doc.page_count(), 3, "{f}");
        assert!(first_page_text(&doc).contains("(Pagina 1)"), "{f}");
        assert_eq!(title(&doc), b"Prueba de cifrado", "{f}");
    }
}

#[test]
fn con_contrasena() {
    for f in ["aes_256_clave.pdf", "rc4_128_clave.pdf"] {
        assert!(
            matches!(Document::open(fixture(f)), Err(Error::Password)),
            "{f}"
        );
        assert!(matches!(
            Document::open_with_password(fixture(f), b"mala"),
            Err(Error::Password)
        ));
        // Contraseña de usuario.
        let doc = Document::open_with_password(fixture(f), b"abc").unwrap();
        assert!(first_page_text(&doc).contains("(Pagina 1)"), "{f}");
        assert!(!doc.crypt().unwrap().owner);
        // Contraseña de propietario.
        let doc = Document::open_with_password(fixture(f), b"propietario").unwrap();
        assert!(first_page_text(&doc).contains("(Pagina 1)"), "{f}");
        assert!(doc.crypt().unwrap().owner);
    }
}
