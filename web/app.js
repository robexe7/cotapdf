(() => {
  const I18N = {
    en: {
      "_title": "Cota PDF — Native Rust PDF Viewer, Editor, Tablet Notes & CAD Measurements",
      "nav.difference": "Why Cota",
      "nav.workflows": "Features",
      "nav.benchmarks": "Benchmarks",
      "nav.download": "Download",
      "hero.pill": "Pure Rust PDF Engine · 3.5 MB · Zero Electron · MIT",
      "hero.title": "PDFs without the weight.",
      "hero.sub": "A desktop PDF reader and editor, an Android S Pen notebook, and a CAD blueprint measurement tool—built on one custom Rust engine that opens 100,000-page files in milliseconds.",
      "hero.download": "Download Cota PDF",
      "hero.source": "View Source",
      "hero.meta": "Windows (x64 & ARM64) · macOS Universal · Android (arm64) · Free & Offline",
      "tabs.cad": "CAD & Measurements",
      "tabs.tablet": "Android Tablet & S Pen",
      "tabs.reader": "Desktop Reader & Editor",
      "caption.cad": "Desktop CAD mode — automatic scale detection, microsecond magnetic snapping, grouped takeoffs, and instant CSV export.",
      "caption.tablet": "Android tablet mode — active S Pen with real palm rejection, smart straight-line highlighter, lasso copy/paste across pages, and nested library folders.",
      "caption.reader": "Desktop reader & editor — instant 100,000+ page opening, direct in-place text editing, interactive forms, signatures, and crash-safe saving.",
      "stats.size": "Complete native app across desktop & tablet—15× smaller than MuPDF alone",
      "stats.jump": "Open & jump to pages 50,000 and 100,000 in a 51 MB document",
      "stats.cad": "Full 7021×4967 px render of a 300,000-stroke A0 CAD blueprint",
      "stats.mit": "Open source, strictly offline, zero accounts, zero telemetry",
      "diff.kicker": "WHAT SETS COTA APART",
      "diff.title": "Built from scratch so you don't compromise.",
      "diff.desc": "Most PDF apps wrap a 200 MB browser, lock your notes in proprietary formats, or choke on real engineering plans. Cota replaces three separate apps with a single 3.5 MB Rust engine.",
      "cmp.aspect": "Capability",
      "cmp.acrobat": "Legacy Suites (Acrobat, etc.)",
      "cmp.electron": "Electron / Web Viewers",
      "cmp.notes": "Closed Note Apps",
      "cmp.r1": "App Size & Runtime",
      "cmp.r1c": "Native Rust",
      "cmp.r1a": "500 MB–1.5 GB installer",
      "cmp.r1e": "150–300 MB (Chromium)",
      "cmp.r1n": "100–400 MB",
      "cmp.r2": "100k Pages & 300k CAD Strokes",
      "cmp.r2c": "Instant (8.6 ms / 372 ms)",
      "cmp.r2a": "Multi-second freezes",
      "cmp.r2e": "High RAM & stutter",
      "cmp.r2n": "Not supported / crashes",
      "cmp.r3": "Tablet Stylus + Desktop + CAD",
      "cmp.r3c": "All three, one engine",
      "cmp.r3a": "Desktop-heavy, basic pen",
      "cmp.r3e": "No CAD snap or S Pen",
      "cmp.r3n": "Tablet only, no CAD/forms",
      "cmp.r4": "File Ownership & Format",
      "cmp.r4c": "100% standard PDF",
      "cmp.r4a": "Standard PDF + cloud push",
      "cmp.r4e": "Standard PDF",
      "cmp.r4n": "Proprietary format lock-in",
      "cmp.r5": "Pricing & Privacy",
      "cmp.r5c": "Free · MIT · Offline",
      "cmp.r5a": "Monthly subscription + login",
      "cmp.r5e": "Often freemium / telemetry",
      "cmp.r5n": "Paid tiers + cloud sync",
      "wf.kicker": "EVERYTHING COTA DOES",
      "wf.title": "Three complete tools, zero clutter.",
      "r1.tag": "CAD & BLUEPRINTS · DESKTOP",
      "r1.title": "Measure architectural & engineering plans with precision.",
      "r1.desc": "Built to handle massive A0 drawings with hundreds of thousands of vector strokes and complex OCG layer trees without dropping a frame.",
      "r1.b1": "<strong>Automatic scale detection</strong> from PDF /VP viewports, graphic scale bars, and title blocks—with reliability badges.",
      "r1.b2": "<strong>Microsecond magnetic snapping</strong> to endpoints, intersections, midpoints, and edges (<kbd>Shift</kbd> locks 0°/45°/90°).",
      "r1.b3": "<strong>Grouped takeoffs</strong> for distances, polylines, areas, perimeters, and element counts—exportable to Excel CSV in one click.",
      "r1.b4": "<strong>Flicker-free OCG layers</strong> and 1200 DPI zoomed tiles in 7.7 ms for silky-smooth inspection.",
      "r2.tag": "TABLET NOTEBOOK · ANDROID & S PEN",
      "r2.title": "Study and annotate with S Pen. Export standard PDFs.",
      "r2.desc": "Shares the exact same Rust rendering core as desktop inside a lightweight native Android shell. Your notes stay standard PDF annotations readable in Acrobat, Preview, or any viewer.",
      "r2.b1": "<strong>Natural stylus feel:</strong> active S Pen writes while fingers smoothly pan & pinch-zoom with real palm rejection and zero flicker.",
      "r2.b2": "<strong>Dockable floating toolbar:</strong> pen, smart straight-line highlighter, 5 custom HEX/HSV color slots, stroke eraser, and text boxes.",
      "r2.b3": "<strong>Lasso tool:</strong> circle any mix of ink, highlights, or text boxes to move, copy, duplicate, delete, or paste onto any other page.",
      "r2.b4": "<strong>Organized library:</strong> nested folders, full-text search, page management, and non-blocking incremental background autosave.",
      "r3.tag": "EVERYDAY PDF · WINDOWS & MACOS",
      "r3.title": "Edit text, fill forms, sign, and organize pages instantaneously.",
      "r3.desc": "Open 100,000-page archives without waiting. Make quick edits or full document revisions with crash-safe atomic saves that never corrupt your source file.",
      "r3.b1": "<strong>In-place text editing & search:</strong> select text across pages, press <kbd>Enter</kbd> or <kbd>F2</kbd> to edit directly, or search large files in the background.",
      "r3.b2": "<strong>Interactive forms & signatures:</strong> fill text fields, checkboxes, radios, and dropdowns; draw and stamp reusable signatures.",
      "r3.b3": "<strong>Full annotations & pages:</strong> highlights, sticky notes, arrows, shapes, visual whiteout boxes (cover only), and drag-and-drop page reordering/extraction.",
      "r3.b4": "<strong>O(1) Undo & crash safety:</strong> incremental saves verify byte-for-byte against the original with automatic recovery backups.",
      "eng.e1t": "Lazy Memory-Mapped I/O",
      "eng.e1d": "Never parses pages you haven't opened. Binary-search /Count page-tree jumps & automatic broken-xref repair.",
      "eng.e2t": "Layered Tile Compositing",
      "eng.e2d": "Page artwork and annotations stay separate—editing re-composites only affected tiles (~25–40 ms even on 1.4M-stroke sheets).",
      "eng.e3t": "Complete PDF Spec in Rust",
      "eng.e3d": "RC4/AES-256 decryption, TrueType/CFF/Type1 fonts from scratch, CCITT G3/G4, JBIG2, JPEG 2000, all 7 shadings & 16 blend modes.",
      "eng.e4t": "Fuzz-Hardened Safety",
      "eng.e4d": "Strict allocation and decompression caps, per-page fault isolation, and 30,000+ corrupted files fuzz-tested without crashing.",
      "bench.kicker": "HONEST BENCHMARKS",
      "bench.title": "Tested head-to-head against MuPDF & Chrome PDFium.",
      "bench.desc": "In-process medians (warm OS cache, no process startup or PNG encoding) on a Snapdragon X Elite (12-core ARM64, Windows 11). For strict apples-to-apples fairness, <strong>Cota (x64)</strong> ran under the exact same x86_64 ISA as <code>PyMuPDF 2.2</code> and <code>pypdfium2 5.15.2</code>. Lower is faster.",
      "leg.arm64": "Cota (ARM64 native)",
      "leg.x64": "Cota (x64, same ISA)",
      "b1.title": "Open + Jump (100k Pages)",
      "b1.note": "O(log n) /Count page-tree descent. pypdf crashes (LimitReachedError).",
      "b2.title": "Heavy CAD Render @ 150 DPI",
      "b2.note": "Even 1-thread x64 Cota beats MuPDF & PDFium by 2.6× (ARM64 1T: 1,493 ms).",
      "b3.title": "CAD 1200 DPI Zoom Tile",
      "b3.note": "Cached display-list pan/zoom: Cota 7.7 ms (ARM64) / 10.1 ms (x64) vs MuPDF 40.8 ms.",
      "b4.title": "Full Text Extraction (756p)",
      "b4.note": "Lock-free parallel extraction across pages. Cota x64 1T: 1,783 ms (on par with C++).",
      "b5.title": "Open Large Document (756p)",
      "b5.note": "pypdf takes 858.5 ms (164× slower). 15-page ArXiv paper: Cota 0.21 ms vs MuPDF 1.6 ms.",
      "b6.title": "Dense Text Render @ 150 DPI",
      "b6.badge": "C/C++ win (glyph cache)",
      "b6.note": "Honest tradeoff: MuPDF & PDFium cache rasterized glyph bitmaps; Cota currently re-rasterizes vector outlines. Glyph bitmap caching is next on the roadmap.",
      "bench.png": "View full summary chart (PNG) ↗",
      "dl.kicker": "GET COTA PDF",
      "dl.title": "Download in 3 seconds.",
      "dl.desc": "Free, open source under MIT, and compiled directly from public source on GitHub Actions. No account or internet connection required.",
      "dl.win": "Single installer that picks the native x64 or ARM64 binary automatically. No admin rights required.",
      "dl.winBtn": "Installer (.exe)",
      "dl.mac": "Universal .dmg binary. Unsigned ad-hoc build: right-click → Open the first time you launch it.",
      "dl.macBtn": "Universal (.dmg)",
      "dl.and": "Consistently signed in CI so updates install seamlessly on top without touching your folders or notes.",
      "dl.andBtn": "Android APK (.apk)",
      "dl.buildTitle": "Or compile from source with Rust stable",
      "dl.copy": "Copy",
      "dl.copied": "Copied",
      "footer.releases": "Releases",
      "os.win": "Download for Windows (.exe)",
      "os.mac": "Download for macOS (.dmg)",
      "os.and": "Download for Android (.apk)"
    },
    es: {
      "_title": "Cota PDF — Visor, editor PDF, apuntes en tablet y mediciones CAD en Rust",
      "nav.difference": "Por qué Cota",
      "nav.workflows": "Funciones",
      "nav.benchmarks": "Rendimiento",
      "nav.download": "Descargar",
      "hero.pill": "Motor propio en Rust · 3,5 MB · Sin Electron · Código abierto (MIT)",
      "hero.title": "Tus PDFs, a velocidad nativa.",
      "hero.sub": "Visor y editor de escritorio, cuaderno para estudiar con S Pen en tablet Android y mediciones de planos CAD. Todo en una sola app gratuita, sin internet y capaz de abrir 100.000 páginas al instante.",
      "hero.download": "Descargar Cota PDF",
      "hero.source": "Ver código en GitHub",
      "hero.meta": "Windows (x64 y ARM64) · macOS Universal · Android · Gratis y sin conexión",
      "tabs.cad": "Planos y CAD",
      "tabs.tablet": "Tablet y S Pen",
      "tabs.reader": "Visor y Editor",
      "caption.cad": "Modo CAD en escritorio: detección automática de escala, imán geométrico en microsegundos, mediciones agrupadas y exportación directa a Excel (CSV).",
      "caption.tablet": "Modo tablet Android: biblioteca con carpetas, S Pen con rechazo de palma real, subrayador que se endereza solo y selección con lazo entre páginas.",
      "caption.reader": "Visor y editor de escritorio: apertura instantánea de +100.000 páginas, edición de texto directa, formularios, firmas y guardado seguro.",
      "stats.size": "La app completa en escritorio y tablet (15× más ligera que solo el motor MuPDF)",
      "stats.jump": "Lo que tarda en abrir y saltar a la página 100.000 de un PDF de 51 MB",
      "stats.cad": "Renderizado completo (7021×4967 px) de un plano CAD A0 con 300.000 trazos",
      "stats.mit": "Código abierto, 100 % local, sin cuentas, sin suscripciones ni telemetría",
      "diff.kicker": "POR QUÉ COTA",
      "diff.title": "Un solo motor propio. Sin compromisos.",
      "diff.desc": "La mayoría de programas PDF meten un navegador de 200 MB dentro, atrapan tus apuntes en formatos cerrados o se quedan colgados con planos pesados. Cota sustituye tres apps distintas por una sola aplicación nativa de 3,5 MB.",
      "cmp.aspect": "Qué ofrece",
      "cmp.acrobat": "Acrobat y suites clásicas",
      "cmp.electron": "Apps web / Electron",
      "cmp.notes": "Apps de apuntes cerradas",
      "cmp.r1": "Tamaño y tecnología",
      "cmp.r1c": "Rust nativo",
      "cmp.r1a": "Instalador de 500 MB–1,5 GB",
      "cmp.r1e": "150–300 MB (Chromium)",
      "cmp.r1n": "100–400 MB",
      "cmp.r2": "100k páginas y planos de 300k trazos",
      "cmp.r2c": "Al instante (8,6 ms / 372 ms)",
      "cmp.r2a": "Bloqueos de varios segundos",
      "cmp.r2e": "Consumo alto de RAM y lag",
      "cmp.r2n": "No los soporta o se cierra",
      "cmp.r3": "Escritorio + Tablet + CAD",
      "cmp.r3c": "Los tres en la misma app",
      "cmp.r3a": "Pesado, soporte de lápiz básico",
      "cmp.r3e": "Sin imán CAD ni S Pen real",
      "cmp.r3n": "Solo tablet, sin CAD ni formularios",
      "cmp.r4": "Formato y propiedad",
      "cmp.r4c": "PDF estándar de verdad",
      "cmp.r4a": "PDF estándar + empuje a la nube",
      "cmp.r4e": "PDF estándar",
      "cmp.r4n": "Formato propietario cerrado",
      "cmp.r5": "Precio y privacidad",
      "cmp.r5c": "Gratis · MIT · Sin internet",
      "cmp.r5a": "Suscripción mensual + cuenta",
      "cmp.r5e": "Freemium o telemetría",
      "cmp.r5n": "Planes de pago + nube",
      "wf.kicker": "TRES USOS, UNA SOLA APP",
      "wf.title": "Todo lo que necesitas con tus PDFs, sin estorbos.",
      "r1.tag": "PLANOS Y CAD · ESCRITORIO",
      "r1.title": "Mide planos de arquitectura e ingeniería al milímetro.",
      "r1.desc": "Pensado para trabajar con planos A0 cargados de cientos de miles de líneas y capas técnicas, moviéndose siempre con total fluidez.",
      "r1.b1": "<strong>Escala automática:</strong> detecta escalas en planos, barras gráficas y cajetines, avisándote siempre de su nivel de fiabilidad.",
      "r1.b2": "<strong>Imán geométrico instantáneo:</strong> se ajusta en microsegundos a esquinas, cruces, puntos medios y aristas (<kbd>Mayús</kbd> bloquea 0°, 45° y 90°).",
      "r1.b3": "<strong>Mediciones por grupos:</strong> distancias, polilíneas, áreas, perímetros y conteos listos para exportar a Excel (CSV) en un clic.",
      "r1.b4": "<strong>Capas OCG sin parpadeos:</strong> activa y oculta capas al instante, con zoom a 1200 DPI en apenas 7,7 ms.",
      "r2.tag": "APUNTES EN TABLET · ANDROID Y S PEN",
      "r2.title": "Estudia y subraya con S Pen. Tus notas siguen siendo PDF.",
      "r2.desc": "Usa exactamente el mismo motor en Rust que la versión de escritorio dentro de una app Android ligera. Todo lo que anotes se guarda en formato PDF estándar, legible en Acrobat, Vista Previa o cualquier visor.",
      "r2.b1": "<strong>Escritura natural:</strong> escribe con el S Pen mientras desplazas y haces zoom con los dedos, con rechazo de palma real y cero parpadeos.",
      "r2.b2": "<strong>Barra flotante a tu medida:</strong> bolígrafo, subrayador que se endereza solo, 5 colores HEX/HSV personalizables, borrador de trazos y cajas de texto.",
      "r2.b3": "<strong>Selección con lazo:</strong> rodea trazos, subrayados o textos para moverlos, copiarlos, duplicarlos o pegarlos en cualquier otra página.",
      "r2.b4": "<strong>Tu biblioteca en orden:</strong> crea carpetas y subcarpetas, busca texto en todo el documento y olvídate de guardar gracias al autoguardado en segundo plano.",
      "r3.tag": "USO DIARIO · WINDOWS Y MACOS",
      "r3.title": "Edita texto, rellena formularios, firma y ordena páginas sin esperas.",
      "r3.desc": "Abre archivos de 100.000 páginas al vuelo y haz cambios rápidos o revisiones completas con un sistema de guardado diseñado para no corromper nunca tus documentos.",
      "r3.b1": "<strong>Edición directa y búsqueda:</strong> selecciona texto incluso entre páginas, pulsa <kbd>Intro</kbd> o <kbd>F2</kbd> para corregirlo encima y busca en segundo plano.",
      "r3.b2": "<strong>Formularios y firmas:</strong> rellena campos de texto, casillas, opciones y desplegables; dibuja y guarda tu firma para reutilizarla.",
      "r3.b3": "<strong>Anotaciones y páginas:</strong> resaltado, notas, flechas, formas, tapado y organización de páginas arrastrando en las miniaturas.",
      "r3.b4": "<strong>Deshacer al instante y guardado seguro:</strong> escritura atómica verificada byte a byte y copias automáticas de recuperación.",
      "eng.e1t": "Apertura al instante",
      "eng.e1d": "Solo lee lo que estás viendo. Salta por el árbol de páginas en O(log n) y repara tablas xref dañadas automáticamente.",
      "eng.e2t": "Composición por capas",
      "eng.e2d": "El documento y tus anotaciones se dibujan por separado: editar recalcula solo la zona tocada (~25–40 ms incluso con 1,4M de trazos).",
      "eng.e3t": "Estándar PDF completo en Rust",
      "eng.e3d": "Descifrado RC4/AES-256, motor propio de fuentes TrueType/CFF/Type1, CCITT G3/G4, JBIG2, JPEG 2000, degradados y los 16 modos de fusión.",
      "eng.e4t": "Probado contra archivos rotos",
      "eng.e4d": "Límites estrictos de memoria y descompresión, aislamiento por página y más de 30.000 PDFs corruptos probados con fuzzing sin cierres.",
      "bench.kicker": "RENDIMIENTO MEDIDO",
      "bench.title": "Cara a cara contra MuPDF y Chrome PDFium.",
      "bench.desc": "Medianas medidas en memoria (caché del sistema caliente, sin arranque de proceso ni exportación a PNG) en un Snapdragon X Elite (12 núcleos ARM64, Windows 11). Para que la comparativa sea totalmente justa, <strong>Cota (x64)</strong> se ejecutó en la misma arquitectura x86_64 que <code>PyMuPDF 2.2</code> y <code>pypdfium2 5.15.2</code>. Cuanto más bajo, más rápido.",
      "leg.arm64": "Cota (ARM64 nativo)",
      "leg.x64": "Cota (x64, misma ISA)",
      "b1.title": "Abrir y saltar (100.000 págs.)",
      "b1.note": "Búsqueda binaria O(log n) por /Count sin cargar todo el archivo. pypdf falla con LimitReachedError.",
      "b2.title": "Plano CAD pesado a 150 DPI",
      "b2.note": "Incluso en un solo hilo x64, Cota es 2,6× más rápido que MuPDF y PDFium (ARM64 1 hilo: 1.493 ms).",
      "b3.title": "Zoom CAD a 1200 DPI (recorte)",
      "b3.note": "Con la escena en caché al hacer zoom o moverse: Cota tarda 7,7 ms (ARM64) / 10,1 ms (x64) frente a 40,8 ms en MuPDF.",
      "b4.title": "Extracción de texto (756 págs.)",
      "b4.note": "Extracción en paralelo sin bloqueos entre páginas. En 1 hilo x64: 1.783 ms, a la par que C++.",
      "b5.title": "Abrir documento grande (756 págs.)",
      "b5.note": "pypdf tarda 858,5 ms (164× más lento). En un paper de 15 páginas: Cota 0,21 ms frente a 1,6 ms de MuPDF.",
      "b6.title": "Render de texto denso a 150 DPI",
      "b6.badge": "Ganan C/C++ (caché de glifos)",
      "b6.note": "Transparencia: MuPDF y PDFium guardan en caché los glifos ya rasterizados; Cota todavía rasteriza sus contornos vectoriales. Añadir esta caché es nuestra próxima mejora.",
      "bench.png": "Abrir gráfica resumen en alta resolución (PNG) ↗",
      "dl.kicker": "DESCARGA GRATUITA",
      "dl.title": "Instálalo en segundos.",
      "dl.desc": "Gratis, de código abierto bajo licencia MIT y compilado públicamente en GitHub Actions. Sin cuentas, sin suscripciones y 100 % sin conexión.",
      "dl.win": "Instalador único que elige automáticamente la versión nativa x64 o ARM64. No pide permisos de administrador.",
      "dl.winBtn": "Instalador (.exe)",
      "dl.mac": "Imagen universal .dmg para Apple Silicon e Intel. Al no llevar firma de pago de Apple, ábrelo con clic derecho → Abrir la primera vez.",
      "dl.macBtn": "Universal (.dmg)",
      "dl.and": "Firmado de forma estable en CI para que futuras actualizaciones se instalen encima sin perder tus carpetas ni apuntes.",
      "dl.andBtn": "APK de Android (.apk)",
      "dl.buildTitle": "O compílalo desde el código fuente con Rust",
      "dl.copy": "Copiar",
      "dl.copied": "Copiado",
      "footer.releases": "Versiones",
      "os.win": "Descargar para Windows (.exe)",
      "os.mac": "Descargar para macOS (.dmg)",
      "os.and": "Descargar para Android (.apk)"
    }
  };

  const HTML_KEYS = new Set([
    "r1.b1", "r1.b2", "r1.b3", "r1.b4",
    "r2.b1", "r2.b2", "r2.b3", "r2.b4",
    "r3.b1", "r3.b2", "r3.b3", "r3.b4",
    "bench.desc"
  ]);

  const SHOTS = {
    cad: {
      type: "video",
      src: "assets/demo-cad.mp4",
      poster: "assets/desktop-cad.png",
      lightbox: "assets/desktop-cad.png",
      captionKey: "caption.cad",
      alt: "Cota PDF live CAD blueprint measurements and grouped totals"
    },
    tablet: {
      type: "video",
      src: "assets/demo-tablet.mp4",
      poster: "assets/tablet-showcase.png",
      lightbox: "assets/tablet-showcase.png",
      captionKey: "caption.tablet",
      alt: "Cota PDF Android tablet library folders and S Pen smart highlights"
    },
    reader: {
      type: "image",
      src: "assets/desktop-reader.png",
      lightbox: "assets/desktop-reader.png",
      captionKey: "caption.reader",
      alt: "Cota PDF desktop reader showing Attention Is All You Need with multi-page thumbnails"
    }
  };

  let currentLang = (navigator.language || "en").toLowerCase().startsWith("es") ? "es" : "en";
  let currentShot = "cad";

  function detectOS() {
    const ua = navigator.userAgent || "";
    if (/Android/i.test(ua)) return "android";
    if (/Macintosh|Mac OS X/i.test(ua)) return "macos";
    if (/Windows/i.test(ua)) return "windows";
    return "unknown";
  }

  const detectedOS = detectOS();

  function updatePrimaryDownload() {
    const primaryBtn = document.getElementById("primary-dl-btn");
    const primaryLbl = document.getElementById("primary-dl-label");
    const dict = I18N[currentLang];

    document.querySelectorAll(".dl-card").forEach((c) => c.classList.remove("recommended"));

    if (detectedOS === "windows") {
      primaryBtn.href = document.getElementById("dl-win").href;
      primaryLbl.textContent = dict["os.win"];
      document.getElementById("card-windows").classList.add("recommended");
    } else if (detectedOS === "macos") {
      primaryBtn.href = document.getElementById("dl-mac").href;
      primaryLbl.textContent = dict["os.mac"];
      document.getElementById("card-macos").classList.add("recommended");
    } else if (detectedOS === "android") {
      primaryBtn.href = document.getElementById("dl-and").href;
      primaryLbl.textContent = dict["os.and"];
      document.getElementById("card-android").classList.add("recommended");
    } else {
      primaryBtn.href = "#download";
      primaryLbl.textContent = dict["hero.download"];
    }
  }

  function applyLang(lang) {
    currentLang = lang;
    document.documentElement.lang = lang;
    const dict = I18N[lang];
    if (dict["_title"]) document.title = dict["_title"];

    document.querySelectorAll("[data-i18n]").forEach((el) => {
      const key = el.getAttribute("data-i18n");
      if (!dict[key]) return;
      if (HTML_KEYS.has(key)) {
        el.innerHTML = dict[key];
      } else {
        el.textContent = dict[key];
      }
    });

    const shot = SHOTS[currentShot];
    document.getElementById("showcase-caption").textContent = dict[shot.captionKey];

    document.querySelectorAll(".lang-btn").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.lang === lang);
    });

    updatePrimaryDownload();
  }

  // Language switcher
  document.querySelectorAll(".lang-btn").forEach((btn) => {
    btn.addEventListener("click", () => applyLang(btn.dataset.lang));
  });

  // Hero showcase tabs (preloaded videos for instant 0 ms tab switches)
  const stageVideoCad = document.getElementById("showcase-video-cad");
  const stageVideoTablet = document.getElementById("showcase-video-tablet");
  const stageImg = document.getElementById("showcase-img");
  const heroLightboxBtn = document.getElementById("hero-lightbox-btn");
  heroLightboxBtn.dataset.src = SHOTS.cad.lightbox;

  document.querySelectorAll(".stage-tab").forEach((btn) => {
    btn.addEventListener("click", () => {
      const key = btn.dataset.shot;
      const shot = SHOTS[key];
      if (!shot) return;
      currentShot = key;

      document.querySelectorAll(".stage-tab").forEach((b) => {
        const active = b === btn;
        b.classList.toggle("active", active);
        b.setAttribute("aria-selected", active ? "true" : "false");
      });

      heroLightboxBtn.dataset.src = shot.lightbox;
      stageVideoCad.hidden = key !== "cad";
      stageVideoTablet.hidden = key !== "tablet";
      stageImg.hidden = key !== "reader";

      if (key === "cad") stageVideoCad.play().catch(() => {});
      if (key === "tablet") stageVideoTablet.play().catch(() => {});

      document.getElementById("showcase-caption").textContent = I18N[currentLang][shot.captionKey];
    });
  });

  // Lightbox for inspecting real UI screenshots full-size
  const lightbox = document.getElementById("lightbox");
  const lightboxImg = document.getElementById("lightbox-img");
  const lightboxClose = document.getElementById("lightbox-close");

  function openLightbox(src, alt) {
    lightboxImg.src = src;
    lightboxImg.alt = alt || "";
    lightbox.hidden = false;
    document.body.style.overflow = "hidden";
  }

  function closeLightbox() {
    lightbox.hidden = true;
    document.body.style.overflow = "";
  }

  document.querySelectorAll(".lightbox-trigger").forEach((el) => {
    el.addEventListener("click", () => {
      const img = el.querySelector("img");
      const src = el.dataset.src || (img && img.src);
      if (src) openLightbox(src, img ? img.alt : "");
    });
  });

  lightboxClose.addEventListener("click", closeLightbox);
  lightbox.addEventListener("click", (e) => {
    if (e.target === lightbox) closeLightbox();
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !lightbox.hidden) closeLightbox();
  });

  // Copy build command
  const copyBtn = document.getElementById("copy-cmd-btn");
  copyBtn.addEventListener("click", async () => {
    const text = document.getElementById("build-cmd").innerText.trim();
    try {
      await navigator.clipboard.writeText(text);
      copyBtn.textContent = I18N[currentLang]["dl.copied"];
      setTimeout(() => {
        copyBtn.textContent = I18N[currentLang]["dl.copy"];
      }, 1800);
    } catch (_) {}
  });

  // Auto-sync latest GitHub Release links & file sizes
  function formatMB(bytes) {
    return (bytes / (1024 * 1024)).toFixed(1) + " MB";
  }

  fetch("https://api.github.com/repos/robexe7/cotapdf/releases/latest", {
    headers: { Accept: "application/vnd.github+json" }
  })
    .then((r) => (r.ok ? r.json() : null))
    .then((rel) => {
      if (!rel || !Array.isArray(rel.assets)) return;
      if (rel.tag_name) {
        document.getElementById("nav-version").textContent = rel.tag_name;
      }
      let hasPortable = false;
      for (const a of rel.assets) {
        const lower = a.name.toLowerCase();
        if (lower.includes("portable-x64") && lower.endsWith(".exe")) {
          document.getElementById("dl-win-p64").href = a.browser_download_url;
          hasPortable = true;
        } else if (lower.includes("portable-arm64") && lower.endsWith(".exe")) {
          document.getElementById("dl-win-parm").href = a.browser_download_url;
          hasPortable = true;
        } else if (lower.endsWith(".exe")) {
          document.getElementById("dl-win").href = a.browser_download_url;
          document.getElementById("size-win").textContent = formatMB(a.size);
        } else if (lower.endsWith(".dmg")) {
          document.getElementById("dl-mac").href = a.browser_download_url;
          document.getElementById("size-mac").textContent = formatMB(a.size);
        } else if (lower.endsWith(".apk")) {
          document.getElementById("dl-and").href = a.browser_download_url;
          document.getElementById("size-and").textContent = formatMB(a.size);
        }
      }
      if (hasPortable) {
        const row = document.getElementById("dl-portable-row");
        if (row) row.hidden = false;
      }
      updatePrimaryDownload();
    })
    .catch(() => {});

  applyLang(currentLang);
})();
