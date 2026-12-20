# Cota PDF

**English** · [Español](README.es.md)

[![Website](https://img.shields.io/badge/Website-cotapdf.com-09090b.svg)](https://cotapdf.com)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Releases](https://img.shields.io/github/v/release/robexe7/cotapdf?label=Downloads)](https://github.com/robexe7/cotapdf/releases)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux%20%7C%20Android-2ea44f)](#downloads)

A blazing-fast, all-in-one **PDF reader, editor, tablet note-taking app, and CAD measurement tool** built on a custom PDF engine written from scratch in **Rust** — zero Electron, zero heavy runtime, zero lag.

Created by **Robexe** ([@Robexe_](https://x.com/Robexe_)).

![Cota PDF desktop and tablet showcase](docs/showcase.png)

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
| **Windows 10 / 11 Installer** (x64 & ARM64) | `CotaPDF-*-instalador.exe` | Single installer that picks x64 or ARM64 automatically. No admin rights required. |
| **Windows 10 / 11 Portable** (x64 & ARM64) | `CotaPDF-*-portable-x64.exe` · `CotaPDF-*-portable-arm64.exe` | Standalone single-file executable (zero DLLs, no installation; stores `cota-settings.txt` alongside the `.exe`). |
| **macOS** (Apple Silicon & Intel) | `CotaPDF-*-macOS-universal.dmg` | Universal binary. Unsigned ad-hoc build: on first launch, **Right-click → Open**. |
| **Linux** (x86_64 AppImage, DEB & RPM) | `CotaPDF-*-x86_64.AppImage` · `cotapdf_*_amd64.deb` · `cotapdf-*-1.x86_64.rpm` | Built on Ubuntu 22.04 (glibc 2.35+), Wayland/X11, XDG Desktop Portal. Supports `COTA_CONFIG_DIR`, `XDG_CONFIG_HOME`, portable mode (`cota-settings.txt` next to the binary or `.AppImage`), and signed APT/RPM repos below. |
| **Android** (arm64 tablets & phones) | `CotaPDF-<ver>.apk` | **Zero permissions** (not even `INTERNET`). Consistently signed in CI — works with **Obtainium** and updates in place without touching your library or notes. |

### Windows (Scoop)

```powershell
scoop bucket add cotapdf https://github.com/robexe7/cotapdf
scoop install cotapdf/cotapdf
```
*(Automatically picks x64 or ARM64, adds `cotapdf` to PATH + Start Menu shortcut, and persists settings/session across `scoop update cotapdf`.)*

### Linux Repositories (automatic updates)

**Debian / Ubuntu (APT):**
```bash
curl -fsSL https://robexe7.github.io/cotapdf/gpg.key | sudo gpg --dearmor -o /usr/share/keyrings/cotapdf.gpg
echo "deb [arch=amd64 signed-by=/usr/share/keyrings/cotapdf.gpg] https://robexe7.github.io/cotapdf/apt stable main" | sudo tee /etc/apt/sources.list.d/cotapdf.list
sudo apt update && sudo apt install cotapdf
```

**Fedora (DNF):**
```bash
sudo curl -fsSL https://robexe7.github.io/cotapdf/rpm/cotapdf.repo -o /etc/yum.repos.d/cotapdf.repo
sudo dnf install cotapdf
```

**openSUSE Tumbleweed (Zypper):**
```bash
sudo zypper addrepo --refresh https://robexe7.github.io/cotapdf/rpm/cotapdf.repo
sudo zypper --gpg-auto-import-keys refresh && sudo zypper install cotapdf
```

### Verifying Release Downloads

Every release includes `SHA256SUMS.txt` (with detached GPG signature `SHA256SUMS.txt.asc`) and GitHub SLSA Build Provenance attestations:

```bash
# Verify GitHub Actions build provenance (requires GitHub CLI)
gh attestation verify <downloaded-file> --repo robexe7/cotapdf

# Verify GPG signature & SHA-256 checksum
curl -fsSL https://robexe7.github.io/cotapdf/gpg.key | gpg --import
gpg --verify SHA256SUMS.txt.asc SHA256SUMS.txt
sha256sum -c --ignore-missing SHA256SUMS.txt
```

**Languages (6 built-in):** English (default), Español, Deutsch, Français, Português, Italiano — auto-detected from your OS on first launch.
- **Desktop:** click the **gear icon (`Settings`)** in the top toolbar to switch language anytime (or set `COTAPDF_LANG=en|es|de|fr|pt|it`).
- **Android:** tap the **language pill (`EN` / `ES` / …)** in the top-right corner of the Library screen.

**Configuration, XDG & Portable Mode (Windows, macOS & Linux):**
- Set `COTA_CONFIG_DIR=/path/to/dir` to redirect all configuration, session history, instance lock, saved signatures, backups, recovery snapshots, and error logs into a single directory.
- On Linux, `XDG_CONFIG_HOME` is honored for all config and state (defaults to `~/.config/cotapdf`).
- **Portable mode** works on Windows, macOS, and Linux (including AppImage): create an empty `cota-settings.txt` next to the executable or `.AppImage` to keep settings, session, lock, and `cota-data/` alongside the binary.

---

## Benchmarks vs MuPDF & Chrome PDFium

![Cota PDF vs MuPDF & Chrome PDFium benchmarks](docs/benchmarks.png)

Measured in-process (warm OS cache medians, no process startup or PNG encoding) on a **Snapdragon X Elite** (12-core ARM64, 16 GB RAM, Windows 11). To keep the comparison strictly apples-to-apples, `Cota (x64)`, `PyMuPDF 2.2` (MuPDF C engine), `pypdfium2 5.15.2` (Chrome PDFium C++ engine), and `pypdf 7.3.0` all ran under the **exact same x86_64 ISA**; `Cota (ARM64)` shows native ARM64 speed on the same machine.

| Benchmark (lower is faster) | Cota ARM64 | Cota x64 *(same ISA)* | MuPDF (x64) | PDFium (x64) | Notes |
| --- | ---: | ---: | ---: | ---: | --- |
| **Open + jump to p. 50k & p. 100k** (`100,000p`, 51 MB) | **8.6 ms** | **14.1 ms** | 550.9 ms | 1,125 ms | **39×–131× faster** (`pypdf` crashes) |
| **Open large spec** (`PDF32000_2008`, 756p, 22.5 MB) | **4.9 ms** | **5.2 ms** | 43.2 ms | 18.1 ms | **3.5×–8.9× faster** (`pypdf`: 859 ms) |
| **Heavy CAD render @ 150 DPI** (A0, 300k strokes, 1T / 12T) | **1,493 / 372 ms** | **2,272 / 546 ms** | 5,801 ms *(1T)* | 5,979 ms *(1T)* | **2.6× (1T)** to **15.6× (MT)** faster |
| **CAD 1200 DPI zoom tile** (1024×1024, cold / cached DL) | **190 / 7.7 ms** | **291 / 10.1 ms** | 866 / 40.8 ms | 818 ms *(cold)* | **4.0×–5.3× faster** pan/zoom (~120 FPS) |
| **Full-doc text extraction** (756p, 2.04M chars, 1T / 12T) | **831 / 84 ms** | 1,783 / **173 ms** | 1,892 ms *(1T)* | 1,724 ms *(1T)* | **10×–22× faster** (lock-free rayon) |
| **Dense text render @ 150 DPI** (*Attention* p. 1, 1T / 12T) | 15.7 / 10.8 ms | 21.3 / 11.2 ms | **3.4 ms** | 7.2 ms | **Honest tradeoff:** see below |
| **Package / binary size** | **3.5–4.1 MB** | **4.1 MB** | ~63 MB wheel | ~12–20 MB | Full GUI app vs engine-only libs |

> **Honest tradeoff on dense text pages:** MuPDF (`3.4 ms`) and PDFium (`7.2 ms`) currently beat Cota (`10.8–21.3 ms`, and `64 ms` vs `2.6 ms` on complex-font test pages) because they cache rasterized glyph bitmaps across calls whereas `crates/motor` currently re-rasterizes vector glyph outlines. Adding a glyph bitmap cache is on the immediate roadmap.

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

## Desktop App (Windows, macOS & Linux)

- **Multi-PDF Tabs & Session Restore:** Open multiple PDFs in browser-style tabs (`+`, `Ctrl`/`Cmd` + `T` / `O`, drag-and-drop, or opening PDFs from Explorer/Finder into the existing window). Switch with `Ctrl` + `Tab` / `Ctrl` + `Shift` + `Tab` or scroll over the tab bar, middle-click or `Ctrl`/`Cmd` + `W` to close, `Ctrl`/`Cmd` + `Shift` + `T` to reopen the last closed tab. Remembers reading positions for up to 512 PDFs and restores large multi-tab sessions lazily in milliseconds.
- **Split View (Same-Document Dual Panes):** Toggle with the Split View button or `Ctrl`/`Cmd` + `\` (Off / Side-by-side / Top-bottom) to compare citations, appendices, or drawings simultaneously with zero extra memory. Drag the divider to resize, scroll/zoom whichever pane the mouse hovers over, and `Shift+Click` any internal PDF link to jump directly in the other pane.
- **Navigation & Reading Modes:** Scroll to pan · `Ctrl`/`Cmd` + scroll or pinch to zoom toward cursor · drag to pan · type page number + `Enter` to jump · `Ctrl`/`Cmd` + `0` fit page, `1` actual size, `2` fit width, `3` single / 2-page / book spread · `R` / `Shift+R` (`Ctrl`/`Cmd` + `]` / `[`) rotate page 90° CW / CCW · `Alt+D` Normal / Sepia / Dark reading theme · `Ctrl`/`Cmd` + `B` bookmarks / table of contents · `Alt+Left/Right` link history · `L` layer panel (auto-open configurable in Settings) · `Ctrl`/`Cmd` + `F` background full-text search · `Ctrl`/`Cmd` + `R` / `F5` reload (plus automatic live reload for LaTeX/Typst) · `Ctrl`/`Cmd` + `P` native printing.
- **Text Editing & Forms:** Select text across pages (`Ctrl`/`Cmd` + `C` copy, right-click selected text to copy, `Ctrl`/`Cmd` + `A` select all); release selection for quick **Copy · Edit · Search · Highlight** bar; press `Enter` or `F2` to edit text directly in place. Placed text boxes (`FreeText`) support font size (`pt` picker + wheel) and Bold (`Ctrl+B`) and can be edited inline via **Edit**, **double-click**, **`Enter`/`F2`**, or clicking with **`T`**. Click any form field to fill text, checkboxes, radios, or dropdowns, or draw & stamp a saved signature.
- **Annotations & Page Management:** Highlight, underline, strikethrough, squiggly, sticky notes, freehand ink, rectangles, ellipses, arrows, and visual whiteout boxes *(visual cover only, does not remove underlying PDF content)*. Drag to move, resize with handles, add comments, or organize pages from the thumbnail sidebar (rotate, delete, drag-reorder, insert another PDF, extract).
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

Tagging a version (`git tag v0.1.6 && git push origin v0.1.6`) triggers GitHub Actions ([instalador.yml](.github/workflows/instalador.yml)) to build in parallel and draft a GitHub Release containing:
- **Windows installer** (`x64` + `ARM64` via Inno Setup)
- **Windows portable executables** (`CotaPDF-*-portable-x64.exe` and `CotaPDF-*-portable-arm64.exe`)
- **macOS Universal `.dmg`** (`Apple Silicon` + `Intel` via `lipo` + `hdiutil`)
- **Linux AppImage** (`x86_64` built on Ubuntu 22.04 with bundled fallback fonts)
- **Signed Android APK** (`arm64-v8a` via `cargo-ndk` + Gradle)

---

## Roadmap

- [x] **Core Engine:** Lazy parser, xref repair, RC4/AES-128/AES-256 decryption, TrueType/CFF/Type1 fonts from scratch, CCITT G3/G4 & JBIG2, JPEG & JPEG 2000, all 7 shading types, transparency groups & all 16 blend modes, OCG layers.
- [x] **Desktop Viewer & Editor (Windows & macOS):** Tiled multithreaded renderer, text extraction/search/editing, annotations, page organization, forms & signatures, CAD measurement suite with magnetic snap & scale detection.
- [x] **Android Tablet & Mobile:** Touch gestures, S Pen + palm rejection, floating dockable toolbar, custom HEX/HSV colors, smart highlighter, text boxes, page management, full-text search, background autosave, Share/Export PDF.
- [ ] **Coming next:** Glyph bitmap cache for dense text rendering, F-Droid / IzzyOnDroid distribution, on-tablet measurement tools, iPadOS (Apple Pencil), paragraph reflow, font subset embedding, and GPU compositing.

---

## License

Licensed under the **MIT License**. See [LICENSE](LICENSE) for details.  
Copyright © 2026 **Robexe** ([@Robexe_](https://x.com/Robexe_)).
