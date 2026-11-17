# Motor PDF

Motor PDF propio, escrito desde cero en Rust, con un objetivo: abrir PDFs
gigantes y planos al instante, hacer zoom sin tirones y editar el texto.

## Estructura

```
crates/motor      Núcleo del motor (biblioteca): lectura, render, edición
crates/motor-cli  Herramienta `motor` para probar y medir
tools/gen_pdf.py  Generador de PDFs de prueba gigantes
samples/          PDFs de prueba (no se suben a Git)
```

## Uso

```
cargo build --release
python tools/gen_pdf.py --pages 100000 --modern --out samples/moderno_100000.pdf
target/release/motor bench samples/moderno_100000.pdf
target/release/motor page  samples/moderno_100000.pdf 1004
target/release/motor info  fichero.pdf
target/release/motor obj   fichero.pdf 12
cargo test
```

## Principios de rendimiento

1. **Nunca leer lo que no se ve.** El fichero se mapea en memoria y cada objeto
   se interpreta solo cuando se pide.
2. **Saltar, no recorrer.** Ir a la página N baja por el árbol de páginas con
   `/Count` + búsqueda binaria.
3. **Caché sin bloqueos.** Varios hilos pueden leer el documento a la vez.
4. **Tolerancia a PDFs rotos.** Si la tabla xref miente, se reconstruye sola.

## Hoja de ruta

- [x] **Fase 1a. Lector:** lexer, parser, xref (clásica, streams, híbrida,
      incremental), object streams, filtros (Flate, LZW, ASCII85, ASCIIHex,
      RunLength, predictores PNG/TIFF), árbol de páginas, reparación.
- [ ] **Fase 1b. Render:** intérprete de contenido, rasterizador propio con
      antialiasing, colores, imágenes (JPEG...), fuentes (TrueType, CFF, Type1).
- [ ] **Fase 1c. Visor:** mosaicos (tiles), caché por zoom, hilos con
      prioridades/cancelación, composición en GPU.
- [ ] **Fase 2:** texto (extracción, selección, búsqueda), cifrado (RC4/AES).
- [ ] **Fase 3:** edición de texto y guardado incremental.
- [ ] **Fase 4:** apps Windows/Mac, después móvil.
