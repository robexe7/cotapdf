# Cota PDF

**English** · [Español](README.es.md)

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Releases](https://img.shields.io/github/v/release/robexe7/cotapdf?label=Downloads)](https://github.com/robexe7/cotapdf/releases)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Android-2ea44f)](#downloads)

A blazing-fast, all-in-one **PDF reader, editor, tablet note-taking app, and CAD measurement tool** built on a custom PDF engine written from scratch in **Rust** — zero Electron, zero heavy runtime, zero lag.

Created by **Robexe** ([@Robexe_](https://x.com/Robexe_)).

---

## What Cota PDF is built for

- **Tablet Note-Taking & Studying (Android, S Pen & active styluses):** A smooth, distraction-free workspace for annotating textbooks, slides, and documents with palm rejection, smart straight-line highlighting, customizable HEX/HSV colors, text boxes, page management, full-text search, and zero-flicker zoom.
- **Everyday PDF Reading, Editing & Forms (Windows & macOS):** Open massive PDFs (100,000+ pages or 1M+ vector strokes) instantaneously. Edit text directly in place, fill out interactive forms, draw and place signatures, annotate, organize pages, and save safely with instant undo.
- **Blueprints, Plans & Precision Measurements (Desktop):** Built-in CAD-grade tools with automatic scale detection (PDF viewports, graphic scale bars, title blocks), microsecond magnetic snapping (endpoints, intersections, midpoints, edges), grouped distance/polyline/area/count takeoffs, Excel/CSV export, and flicker-free layer (OCG) toggling.

---

## Downloads

Pre-built binaries are published on **[GitHub Releases](https://github.com/robexe7/cotapdf/releases)**:

| Platform | Package | Notes |
| --- | --- | --- |
| **Windows 10 / 11** (x64 & ARM64) | `CotaPDF-*-instalador.exe` | Single installer installs native x64 or ARM64 binary; no admin required. |
| **macOS** (Apple Silicon & Intel) | `CotaPDF-*-macOS-universal.dmg` | Universal binary. Unsigned ad-hoc build: on first launch, **Right-click → Open**. |
| **Android** (arm64 tablets & phones) | `CotaPDF.apk` | Consistently signed in CI — updates install right on top without losing your library or notes. |

---

## Android Tablet & Mobile

Built on the exact same Rust rendering core as the desktop app (`crates/movil` + `visor-core`) with a lightweight native Android shell (`android/`) for system file picking, keyboard input, and sharing:

- **Natural stylus & touch controls:** Active stylus (S Pen, etc.) writes while fingers pan and pinch-zoom smoothly with inertia; real palm rejection while hovering or writing; zero-flicker zoom even across highlighted text.
- **Floating, dockable toolbar** (Top, Bottom, Left, or Right):
  - **Pen** and **Smart Highlighter** (multiply blend mode that auto-straightens straight strokes over text).
  - **Custom palette:** 5 customizable color slots with HSV/HEX picker + 3 quick stroke sizes and continuous width slider.
  - **Stroke Eraser** (also triggered via the S Pen side button), **Lasso Select** (circle strokes, highlights, or text boxes to move, copy, duplicate, delete, or paste onto any page), **Text Boxes (`T`)** with native keyboard, **Undo**, and **Redo**.
- **Pages & Search:** Thumbnail sidebar for instant page jumps, full page management (add blank page, duplicate, rotate 90°, reorder up/down, two-tap delete), and **full-text search (`🔍`)** across the entire document.
- **Library, Folders & Standard PDF Export:** Organize PDFs into nested folders (create folders, import directly into any folder, move PDFs between folders), import multiple PDFs at once (or open via Android's *Open with* / *Share*), automatic incremental background saving without freezing the UI, and **Share / Export** back as standard PDF annotations readable in Acrobat, Preview, MuPDF, or any other viewer.
- **Desktop preview for development:**
  ```bash
  cargo run --release -p movil --example escritorio -- /path/to/folder_or_file.pdf
  ```

---

## Desktop App (Windows & macOS)

- **Navigation:** Scroll to pan · `Ctrl`/`Cmd` + scroll or pinch to zoom toward cursor · drag to pan · type page number + `Enter` to jump · `Ctrl`/`Cmd` + `0` fit page, `1` actual size, `2` fit width · `Ctrl`/`Cmd` + `O` open or drag-and-drop a PDF · `L` layer panel · `Ctrl`/`Cmd` + `F` background full-text search.
- **Text Editing & Forms:** Select text across pages (`Ctrl`/`Cmd` + `C` copy, `Ctrl`/`Cmd` + `A` select all); release selection for quick **Copy · Edit · Search · Highlight** bar; press `Enter` or `F2` to edit text directly in place. Click any form field to fill text, checkboxes, radios, or dropdowns, or draw & stamp a saved signature.
- **Annotations & Page Management:** Highlight, underline, strikethrough, squiggly, sticky notes, freehand ink, rectangles, ellipses, arrows, and whiteout redaction boxes. Drag to move, resize with handles, add comments, or organize pages from the thumbnail sidebar (rotate, delete, drag-reorder, insert another PDF, extract).
- **Precision Measurements (Plans & CAD):** **Measure** menu with Distance, Polyline Length, Area & Perimeter, Element Counter, and Calibration. Automatic scale detection per sheet/zone with reliability badges, magnetic geometric snapping (`Shift` locks 0°/45°/90°, `Alt` disables snap), grouped totals (**Measure List** / `M`), and CSV export ready for Excel.

---

## Architecture

```text
crates/motor        Custom PDF engine library (parser, renderer, text, forms, annotations, writer)
crates/motor-cli    `motor` CLI for inspecting, rendering, editing, measuring, and benchmarking
crates/visor-core   Platform-independent viewer core (layout, tiling, LRU caches, worker pool, gestures)
crates/visor        Desktop app for Windows & macOS (winit + softbuffer)
crates/movil        Tablet & mobile app for Android (iPadOS planned)
android/            Minimal Gradle + Java wrapper for Android intents, SAF file picker, keyboard & share
instalador/         Inno Setup script for Windows x64 + ARM64 installer
tools/              Synthetic stress-test PDF generators, fixtures, and icon generator
```

### Engine Highlights

- **Never read what isn't visible:** Memory-mapped I/O with lazy object parsing, binary-search page tree jumps, lock-free read caching, and automatic broken-xref repair.
- **Edit without waiting:** Page artwork and annotations are composited in separate layers. Adding/moving an annotation or measurement re-composites only the affected tiles (~25–40 ms even on 1.4M-stroke CAD sheets), and Undo truncates incremental updates in O(1) with 0 MB extra RAM.
- **Crash-safe saving:** Writes to a temporary file, fsyncs, verifies streaming byte-for-byte against the source, keeps rotating backups, handles locked files gracefully, and runs minute-by-minute recovery autosave.
- **Hardened against malformed PDFs:** Strict decompression and allocation limits; isolated per-page error handling; fuzz-tested against 30,000+ corrupted files without crashing.

---

## Building from Source

Requires [Rust](https://rustup.rs/) (stable).

```bash
# Build all workspace crates
cargo build --release

# Run the desktop viewer
cargo run --release -p visor -- document.pdf

# Run the full test suite
cargo test

# Use the `motor` CLI
target/release/motor info document.pdf
target/release/motor render document.pdf 1 page.png --dpi 150
target/release/motor buscar document.pdf "search term"
target/release/motor editar document.pdf 1 "old text" "new text" out.pdf
```

### Releases & Packaging

Tagging a version (`git tag v0.1.0 && git push origin v0.1.0`) triggers GitHub Actions ([instalador.yml](.github/workflows/instalador.yml)) to build in parallel and draft a GitHub Release containing:
- **Windows installer** (`x64` + `ARM64` via Inno Setup)
- **macOS Universal `.dmg`** (`Apple Silicon` + `Intel` via `lipo` + `hdiutil`)
- **Signed Android APK** (`arm64-v8a` via `cargo-ndk` + Gradle)

---

## Roadmap

- [x] **Core Engine:** Lazy parser, xref repair, RC4/AES-128/AES-256 decryption, TrueType/CFF/Type1 fonts from scratch, CCITT G3/G4 & JBIG2, JPEG & JPEG 2000, all 7 shading types, transparency groups & all 16 blend modes, OCG layers.
- [x] **Desktop Viewer & Editor (Windows & macOS):** Tiled multithreaded renderer, text extraction/search/editing, annotations, page organization, forms & signatures, CAD measurement suite with magnetic snap & scale detection.
- [x] **Android Tablet & Mobile:** Touch gestures, S Pen + palm rejection, floating dockable toolbar, custom HEX/HSV colors, smart highlighter, text boxes, page management, full-text search, background autosave, Share/Export PDF.
- [ ] **Coming next:** F-Droid / IzzyOnDroid distribution, on-tablet measurement tools, iPadOS (Apple Pencil), paragraph reflow, font subset embedding, and GPU compositing.

---

## License

Licensed under the **MIT License**. See [LICENSE](LICENSE) for details.  
Copyright © 2026 **Robexe** ([@Robexe_](https://x.com/Robexe_)).
