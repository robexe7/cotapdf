# Cota PDF

[English](README.md) · **Español**

[![Web](https://img.shields.io/badge/Web-cotapdf.com-09090b.svg)](https://cotapdf.com)
[![Licencia: MIT](https://img.shields.io/badge/Licencia-MIT-blue.svg)](LICENSE)
[![Releases](https://img.shields.io/github/v/release/robexe7/cotapdf?label=Descargas)](https://github.com/robexe7/cotapdf/releases)
[![Plataformas](https://img.shields.io/badge/Plataformas-Windows%20%7C%20macOS%20%7C%20Linux%20%7C%20Android-2ea44f)](#descargas)

**Visor, editor de PDF, cuaderno de apuntes para tablet y herramienta de medición de planos**, todo en uno, impulsado por un motor PDF propio escrito desde cero en **Rust** — sin Electron, sin sobrecarga y sin tirones.

Creado por **Robexe** ([@Robexe_](https://x.com/Robexe_)).

![Capturas de Cota PDF en escritorio y tablet](docs/showcase.png)

---

## Para qué sirve Cota PDF

- **Apuntes y estudio en tablet (Android, S Pen y lápices activos):** espacio fluido y sin distracciones para subrayar apuntes, libros y diapositivas con rechazo de palma real, subrayador recto inteligente, paleta de colores HEX/HSV personalizable, cajas de texto, gestión de páginas, búsqueda de texto completo y zoom sin parpadeos.
- **Lectura, edición y formularios en el día a día (Windows y macOS):** abre PDFs enormes (100.000+ páginas o más de 1 millón de trazos vectoriales) al instante. Edita texto directamente encima, rellena formularios interactivos, firma documentos, añade anotaciones, organiza páginas y guarda de forma segura con deshacer instantáneo.
- **Planos técnicos y mediciones de precisión (Escritorio):** detección automática de escala (zonas `/VP`, barras de escala gráfica y rótulos), imán geométrico en microsegundos (extremos, cruces, puntos medios y aristas), medición de distancias, polilíneas, áreas, perímetros y conteos por grupos con exportación a Excel (CSV) y panel de capas (OCG) sin parpadeos.

---

## Descargas

Los instaladores oficiales se publican en **[GitHub Releases](https://github.com/robexe7/cotapdf/releases)**:

| Plataforma | Paquete | Notas |
| --- | --- | --- |
| **Windows 10 / 11 Instalador** (x64 y ARM64) | `CotaPDF-*-instalador.exe` | Un solo instalador que elige automáticamente x64 o ARM64. Sin permisos de administrador. |
| **Windows 10 / 11 Portable** (x64 y ARM64) | `CotaPDF-*-portable-x64.exe` · `CotaPDF-*-portable-arm64.exe` | Ejecutable autónomo en un único archivo (cero DLLs, sin instalar; guarda `cota-settings.txt` junto al `.exe`). |
| **macOS** (Apple Silicon e Intel) | `CotaPDF-*-macOS-universal.dmg` | Binario universal. Al no llevar firma de pago de Apple, la primera vez ábrelo con **clic derecho → Abrir**. |
| **Linux** (x86_64 AppImage) | `CotaPDF-*-x86_64.AppImage` | Compilado en Ubuntu 22.04 (glibc 2.35+), Wayland/X11, XDG Desktop Portal y fuentes de respaldo incluidas (`chmod +x` y ejecutar). |
| **Android** (tablets y móviles arm64) | `CotaPDF.apk` | **Cero permisos** (ni siquiera `INTERNET`). Firmado de forma estable en CI: compatible con **Obtainium** y actualiza encima sin tocar tus carpetas ni apuntes. |

**Idiomas (6 incluidos):** inglés (predeterminado), español, alemán, francés, portugués e italiano — detectados automáticamente según el idioma del sistema al abrir por primera vez.
- **Escritorio:** pulsa el **icono de engranaje (`Ajustes` / `Settings`)** en la barra superior para cambiar de idioma al instante (o define `COTAPDF_LANG=en|es|de|fr|pt|it`).
- **Android:** toca el **botón de idioma (`EN` / `ES` / …)** arriba a la derecha en la pantalla de Biblioteca.

---

## Benchmarks frente a MuPDF y Chrome PDFium

![Benchmarks de Cota PDF frente a MuPDF y Chrome PDFium](docs/benchmarks.png)

Medido en memoria (*in-process*, medianas con caché del SO caliente, sin coste de arranque de proceso ni codificación PNG) en un **Snapdragon X Elite** (12 núcleos ARM64, 16 GB RAM, Windows 11). Para que la comparativa sea 100 % justa, `Cota (x64)`, `PyMuPDF 2.2` (motor C MuPDF), `pypdfium2 5.15.2` (motor C++ PDFium de Chrome) y `pypdf 7.3.0` se ejecutaron bajo **exactamente la misma arquitectura x86_64**; `Cota (ARM64)` muestra el rendimiento nativo en el mismo equipo.

| Prueba (menor es mejor) | Cota ARM64 | Cota x64 *(misma ISA)* | MuPDF (x64) | PDFium (x64) | Notas |
| --- | ---: | ---: | ---: | ---: | --- |
| **Abrir + saltar a p. 50k y p. 100k** (`100.000 p.`, 51 MB) | **8,6 ms** | **14,1 ms** | 550,9 ms | 1.125 ms | **39×–131× más rápido** (`pypdf` falla) |
| **Abrir PDF grande** (`PDF32000_2008`, 756 p., 22,5 MB) | **4,9 ms** | **5,2 ms** | 43,2 ms | 18,1 ms | **3,5×–8,9× más rápido** (`pypdf`: 859 ms) |
| **Render CAD extremo @ 150 DPI** (A0, 300k trazos, 1T / 12T) | **1.493 / 372 ms** | **2.272 / 546 ms** | 5.801 ms *(1T)* | 5.979 ms *(1T)* | **2,6× (1T)** a **15,6× (MT)** más rápido |
| **Tile zoom CAD 1200 DPI** (1024×1024, frío / DL cacheada) | **190 / 7,7 ms** | **291 / 10,1 ms** | 866 / 40,8 ms | 818 ms *(frío)* | **4,0×–5,3× más rápido** (~120 FPS) |
| **Extracción de texto completa** (756 p., 2,04M chars, 1T / 12T) | **831 / 84 ms** | 1.783 / **173 ms** | 1.892 ms *(1T)* | 1.724 ms *(1T)* | **10×–22× más rápido** (multihilo sin bloqueos) |
| **Render de texto denso @ 150 DPI** (*Attention* p. 1, 1T / 12T) | 15,7 / 10,8 ms | 21,3 / 11,2 ms | **3,4 ms** | 7,2 ms | **Compromiso honesto:** ver abajo |
| **Tamaño del binario / paquete** | **3,5–4,1 MB** | **4,1 MB** | ~63 MB wheel | ~12–20 MB | App GUI completa vs solo librería |

> **Nota honesta en páginas de texto denso:** MuPDF (`3,4 ms`) y PDFium (`7,2 ms`) superan hoy a Cota (`10,8–21,3 ms`, y `64 ms` vs `2,6 ms` en páginas con fuentes complejas) porque cachean bitmaps rasterizados de cada glifo, mientras que `crates/motor` rasteriza los contornos vectoriales. Añadir una caché de bitmaps de glifos es la siguiente optimización prioritaria.

---

## Tablet y móvil (Android)

Comparte exactamente el mismo motor de renderizado en Rust que el escritorio (`crates/movil` + `visor-core`), con una capa ligera en Java (`android/`) para selector de archivos, teclado y compartir:

- **Lápiz y gestos naturales:** el lápiz activo (S Pen, etc.) escribe mientras los dedos desplazan con inercia y hacen pellizco para zoom; rechazo de palma real mientras el lápiz está cerca o apoyado; zoom suave sin parpadeos incluso sobre zonas subrayadas.
- **Barra de herramientas flotante y acoplable** (arriba, abajo, izquierda o derecha):
  - **Bolígrafo** y **Subrayador inteligente** (trazo fluorescente con modo de fusión que se endereza automáticamente al subrayar recto).
  - **Paleta personalizable:** 5 ranuras de color con selector HSV/HEX + 3 grosores rápidos y deslizador continuo.
  - **Borrador de trazos** (también desde el botón lateral del S Pen), **Lazo de selección** (rodea trazos, subrayados o textos para mover, copiar, duplicar, borrar o pegar en cualquier página), **Cajas de texto (`T`)** con teclado nativo, **Deshacer** y **Rehacer**.
- **Páginas y búsqueda:** panel lateral de miniaturas con salto rápido, gestión completa de páginas (añadir página en blanco, duplicar, rotar 90°, reordenar arriba/abajo y borrar con doble toque) y **búsqueda de texto completo (`🔍`)** en todo el documento.
- **Biblioteca, carpetas y exportación estándar:** organiza tus PDFs en carpetas (crea carpetas y subcarpetas, importa directamente en la carpeta actual y mueve PDFs entre carpetas), importa varios PDFs a la vez (o ábrelos con *Abrir con* / *Compartir* desde otras apps), autoguardado incremental en segundo plano sin congelar la pantalla y botón de **Compartir / Exportar** como anotaciones PDF estándar legibles en Acrobat, Vista Previa, MuPDF o cualquier otro visor.
- **Probar en el escritorio (desarrollo):**
  ```bash
  cargo run --release -p movil --example escritorio -- ruta/a/carpeta_o_fichero.pdf
  ```

---

## Escritorio (Windows y macOS)

- **Navegación:** rueda para desplazar · `Ctrl`/`Cmd` + rueda o pellizco para zoom hacia el cursor · arrastrar para mover · número + `Intro` para ir a página · `Ctrl`/`Cmd` + `0` página entera, `1` tamaño real, `2` ancho · `Ctrl`/`Cmd` + `O` abrir o arrastrar un PDF a la ventana · `L` panel de capas · `Ctrl`/`Cmd` + `F` búsqueda en segundo plano.
- **Edición de texto y formularios:** selección de texto incluso entre páginas (`Ctrl`/`Cmd` + `C` copiar, `Ctrl`/`Cmd` + `A` seleccionar todo); al soltar aparece la barra **Copiar · Editar · Buscar · Resaltar**; `Intro` o `F2` edita el texto directamente encima. Los cuadros de texto añadidos (`FreeText`) se editan inline desde **Editar**, con **doble clic**, **`Intro`/`F2`** o clic con **`T`**. Clic en cualquier campo de formulario para rellenar texto, casillas, opciones o desplegables, o dibujar y colocar una firma guardada.
- **Anotaciones y páginas:** resaltado, subrayado, tachado, ondulado, notas adhesivas, dibujo a mano alzada, rectángulos, elipses, flechas y tapado. Arrastrar para mover, redimensionar con tiradores, añadir comentarios y organizar páginas desde las miniaturas (girar, borrar, reordenar arrastrando, insertar otro PDF y extraer).
- **Mediciones de precisión (planos y CAD):** menú **Medir** con Distancia, Longitud con tramos, Área y Perímetro, Contar elementos y Calibrar. Detección automática de escala por hoja/zona con indicador de fiabilidad, imán geométrico (`Mayús` bloquea 0°/45°/90°, `Alt` suelta el imán), totales por grupo (**Lista de medidas** / `M`) y exportación CSV lista para Excel.

---

## Estructura del proyecto

```text
crates/motor        Núcleo del motor PDF (lector, render, texto, formularios, anotaciones, escritor)
crates/motor-cli    Herramienta CLI `motor` para inspeccionar, renderizar, editar, medir y medir tiempos
crates/visor-core   Núcleo portable del visor (maquetación, mosaicos, cachés LRU, hilos, gestos)
crates/visor        App de escritorio para Windows y macOS (winit + softbuffer)
crates/movil        App de tablet y móvil para Android (iPadOS previsto)
android/            Proyecto Gradle + envoltorio Java mínimo para intents, selector de archivos y compartir
instalador/         Script de Inno Setup para el instalador de Windows (x64 + ARM64)
tools/              Generadores de PDFs de prueba gigantes, fixtures y generador del icono
```

### Principios de rendimiento y fiabilidad

- **Nunca leer lo que no se ve:** ficheros mapeados en memoria, interpretación perezosa de objetos, salto por búsqueda binaria en el árbol de páginas, caché de lectura sin bloqueos y reconstrucción automática de tablas `xref` dañadas.
- **Editar sin esperar:** el dibujo de la hoja y sus anotaciones se componen por separado (~25–40 ms al anotar o medir incluso en hojas de 1,4 millones de trazos), y Deshacer recorta la actualización incremental con 0 MB de memoria adicional.
- **Guardar sin perder nada:** escritura a temporal, `fsync`, verificación streaming byte a byte, copias de seguridad rotativas, manejo seguro de ficheros bloqueados y autoguardado de recuperación cada minuto.
- **Robustez frente a PDFs rotos:** límites estrictos de descompresión y memoria, aislamiento de fallos por página y más de 30.000 casos de fuzzing sin cierres inesperados.

---

## Compilar desde el código fuente

Requiere [Rust](https://rustup.rs/) (canal estable).

```bash
# Compilar todo el workspace
cargo build --release

# Ejecutar el visor de escritorio
cargo run --release -p visor -- documento.pdf

# Ejecutar toda la batería de tests
cargo test

# Usar la herramienta CLI `motor`
target/release/motor info documento.pdf
target/release/motor render documento.pdf 1 pagina.png --dpi 150
target/release/motor buscar documento.pdf "texto a buscar"
target/release/motor editar documento.pdf 1 "texto viejo" "texto nuevo" salida.pdf
```

### Releases y empaquetado

Al subir una etiqueta (`git tag v0.1.5 && git push origin v0.1.5`), GitHub Actions ([instalador.yml](.github/workflows/instalador.yml)) compila en paralelo y prepara un borrador en GitHub Releases con:
- **Instalador de Windows** (`x64` + `ARM64` con Inno Setup)
- **Ejecutables portables de Windows** (`CotaPDF-*-portable-x64.exe` y `CotaPDF-*-portable-arm64.exe`)
- **macOS Universal `.dmg`** (`Apple Silicon` + `Intel` con `lipo` + `hdiutil`)
- **Linux AppImage** (`x86_64` compilado en Ubuntu 22.04 con fuentes de respaldo incluidas)
- **APK firmado de Android** (`arm64-v8a` con `cargo-ndk` + Gradle)

---

## Hoja de ruta

- [x] **Motor propio:** lector perezoso, reparación de xref, cifrado RC4/AES-128/AES-256, fuentes TrueType/CFF/Type1 desde cero, CCITT G3/G4 y JBIG2, JPEG y JPEG 2000, los 7 tipos de degradados, grupos de transparencia y los 16 modos de fusión, capas OCG.
- [x] **Escritorio (Windows y macOS):** render por mosaicos multihilo, extracción/búsqueda/edición de texto, anotaciones, organización de páginas, formularios y firma, mediciones CAD con imán geométrico y detección de escala.
- [x] **Tablet y móvil (Android):** gestos táctiles, S Pen con rechazo de palma, barra flotante acoplable, colores HEX/HSV, subrayador inteligente, cajas de texto, gestión de páginas, búsqueda de texto completo, autoguardado en segundo plano y Compartir/Exportar PDF.
- [ ] **Próximamente:** caché de bitmaps de glifos para render de texto denso, publicación en IzzyOnDroid / F-Droid, mediciones en tablet, iPadOS (Apple Pencil), reflujo de párrafos, incrustado de subconjuntos de fuentes y composición en GPU.

---

## Licencia

Distribuido bajo la licencia **MIT**. Consulta [LICENSE](LICENSE) para más detalles.  
Copyright © 2026 **Robexe** ([@Robexe_](https://x.com/Robexe_)).
