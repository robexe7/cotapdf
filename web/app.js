(() => {
  const I18N = {
    en: {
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
      "r3.b3": "<strong>Full annotations & pages:</strong> highlights, sticky notes, arrows, shapes, redaction whiteout, and drag-and-drop page reordering/extraction.",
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
      "nav.difference": "Por qué Cota",
      "nav.workflows": "Funciones",
      "nav.benchmarks": "Benchmarks",
      "nav.download": "Descargar",
      "hero.pill": "Motor PDF en Rust puro · 3,5 MB · Cero Electron · MIT",
      "hero.title": "PDFs sin lastre.",
      "hero.sub": "Un lector y editor de escritorio, un cuaderno de apuntes con S Pen para Android y una herramienta de medición de planos CAD—impulsados por un único motor propio en Rust que abre 100.000 páginas en milisegundos.",
      "hero.download": "Descargar Cota PDF",
      "hero.source": "Ver código",
      "hero.meta": "Windows (x64 y ARM64) · macOS Universal · Android (arm64) · Gratis y Offline",
      "tabs.cad": "CAD y Mediciones",
      "tabs.tablet": "Tablet Android y S Pen",
      "tabs.reader": "Visor y Editor Escritorio",
      "caption.cad": "Modo CAD de escritorio — detección automática de escala, imán geométrico en microsegundos, mediciones por grupos y exportación CSV.",
      "caption.tablet": "Modo tablet Android — S Pen activo con rechazo de palma real, subrayador recto inteligente, lazo para copiar/pegar entre páginas y carpetas en tu biblioteca.",
      "caption.reader": "Visor y editor de escritorio — apertura instantánea de +100.000 páginas, edición de texto directa encima, formularios, firmas y guardado a prueba de fallos.",
      "stats.size": "App nativa completa en escritorio y tablet—15× más ligera que solo MuPDF",
      "stats.jump": "Abrir y saltar a las páginas 50.000 y 100.000 en un PDF de 51 MB",
      "stats.cad": "Render completo 7021×4967 px de un plano CAD A0 de 300.000 trazos",
      "stats.mit": "Open source, 100 % offline, sin cuentas ni telemetría",
      "diff.kicker": "QUÉ NOS DIFERENCIA",
      "diff.title": "Hecho desde cero para no tener que elegir.",
      "diff.desc": "La mayoría de apps PDF meten un navegador de 200 MB dentro, encierran tus apuntes en formatos propietarios o se congelan con planos reales. Cota sustituye tres apps distintas por un único motor Rust de 3,5 MB.",
      "cmp.aspect": "Capacidad",
      "cmp.acrobat": "Suites clásicas (Acrobat, etc.)",
      "cmp.electron": "Apps Electron / Web",
      "cmp.notes": "Apps de notas cerradas",
      "cmp.r1": "Tamaño y motor",
      "cmp.r1c": "Rust nativo",
      "cmp.r1a": "Instalador de 500 MB–1,5 GB",
      "cmp.r1e": "150–300 MB (Chromium)",
      "cmp.r1n": "100–400 MB",
      "cmp.r2": "100k páginas y planos de 300k trazos",
      "cmp.r2c": "Instantáneo (8,6 ms / 372 ms)",
      "cmp.r2a": "Tirones de varios segundos",
      "cmp.r2e": "Mucha RAM y lag",
      "cmp.r2n": "No soportado / se cierra",
      "cmp.r3": "Tablet con lápiz + Escritorio + CAD",
      "cmp.r3c": "Los tres, un solo motor",
      "cmp.r3a": "Pesado, lápiz muy básico",
      "cmp.r3e": "Sin imán CAD ni S Pen",
      "cmp.r3n": "Solo tablet, sin CAD ni formularios",
      "cmp.r4": "Propiedad y formato",
      "cmp.r4c": "100 % PDF estándar",
      "cmp.r4a": "PDF estándar + empuje a la nube",
      "cmp.r4e": "PDF estándar",
      "cmp.r4n": "Formato propietario cerrado",
      "cmp.r5": "Precio y privacidad",
      "cmp.r5c": "Gratis · MIT · Offline",
      "cmp.r5a": "Suscripción mensual + cuenta",
      "cmp.r5e": "Freemium / telemetría",
      "cmp.r5n": "Planes de pago + nube",
      "wf.kicker": "TODO LO QUE HACE COTA",
      "wf.title": "Tres herramientas completas, cero ruido.",
      "r1.tag": "CAD Y PLANOS · ESCRITORIO",
      "r1.title": "Mide planos de arquitectura e ingeniería con precisión.",
      "r1.desc": "Diseñado para mover planos A0 pesados con cientos de miles de trazos vectoriales y múltiples capas OCG sin un solo tirón.",
      "r1.b1": "<strong>Detección automática de escala</strong> en viewports /VP, barras gráficas y cajetines, con indicador de fiabilidad.",
      "r1.b2": "<strong>Imán geométrico en microsegundos</strong> a extremos, cruces, puntos medios y aristas (<kbd>Mayús</kbd> bloquea 0°/45°/90°).",
      "r1.b3": "<strong>Mediciones agrupadas</strong> de distancias, polilíneas, áreas, perímetros y conteos—exportables a CSV para Excel en un clic.",
      "r1.b4": "<strong>Capas OCG sin parpadeos</strong> y mosaicos a 1200 DPI en 7,7 ms para revisar hasta el último milímetro.",
      "r2.tag": "CUADERNO EN TABLET · ANDROID Y S PEN",
      "r2.title": "Estudia y anota con S Pen. Exporta PDFs estándar.",
      "r2.desc": "Comparte exactamente el mismo motor de renderizado en Rust que el escritorio dentro de una capa nativa mínima en Android. Tus notas se guardan como anotaciones PDF estándar legibles en cualquier visor.",
      "r2.b1": "<strong>Sensación real de lápiz:</strong> el S Pen escribe mientras tus dedos desplazan y hacen zoom con inercia, rechazo de palma real y cero parpadeos.",
      "r2.b2": "<strong>Barra flotante acoplable:</strong> bolígrafo, subrayador recto inteligente, 5 colores HEX/HSV personalizables, borrador de trazos y cajas de texto.",
      "r2.b3": "<strong>Herramienta Lazo:</strong> rodea trazos, subrayados o textos para mover, copiar, duplicar, borrar o pegar en cualquier otra página.",
      "r2.b4": "<strong>Biblioteca organizada:</strong> carpetas anidadas, búsqueda de texto completo, gestión de páginas y autoguardado incremental en segundo plano.",
      "r3.tag": "PDF EN EL DÍA A DÍA · WINDOWS Y MACOS",
      "r3.title": "Edita texto, rellena formularios, firma y organiza páginas al instante.",
      "r3.desc": "Abre archivos de 100.000 páginas sin esperas. Haz cambios rápidos o revisiones completas con guardado atómico a prueba de cierres inesperados.",
      "r3.b1": "<strong>Edición directa y búsqueda:</strong> selecciona texto entre páginas, pulsa <kbd>Intro</kbd> o <kbd>F2</kbd> para editar encima, o busca en segundo plano.",
      "r3.b2": "<strong>Formularios y firmas:</strong> rellena campos de texto, casillas, opciones y desplegables; dibuja y coloca firmas guardadas.",
      "r3.b3": "<strong>Anotaciones y páginas:</strong> resaltado, notas adhesivas, flechas, formas, tapado y reordenación o extracción de páginas arrastrando.",
      "r3.b4": "<strong>Deshacer O(1) y seguridad:</strong> guardado incremental verificado byte a byte frente al original con copias automáticas de recuperación.",
      "eng.e1t": "Lectura perezosa mapeada",
      "eng.e1d": "Nunca interpreta páginas que no estás viendo. Salto binario por /Count y reparación automática de tablas xref dañadas.",
      "eng.e2t": "Composición por capas",
      "eng.e2d": "El plano y las anotaciones van separados: editar recompone solo los mosaicos afectados (~25–40 ms incluso con 1,4M trazos).",
      "eng.e3t": "Estándar PDF completo en Rust",
      "eng.e3d": "Descifrado RC4/AES-256, fuentes TrueType/CFF/Type1 desde cero, CCITT G3/G4, JBIG2, JPEG 2000, los 7 degradados y 16 modos de fusión.",
      "eng.e4t": "Blindado con fuzzing",
      "eng.e4d": "Límites estrictos de memoria y descompresión, aislamiento por página y +30.000 PDFs corruptos probados sin cierres inesperados.",
      "bench.kicker": "BENCHMARKS HONESTOS",
      "bench.title": "Probado cara a cara frente a MuPDF y Chrome PDFium.",
      "bench.desc": "Medianas en memoria (caché del SO caliente, sin arranque de proceso ni codificación PNG) en un Snapdragon X Elite (12 núcleos ARM64, Windows 11). Para que sea 100 % justo, <strong>Cota (x64)</strong> corrió bajo exactamente la misma arquitectura x86_64 que <code>PyMuPDF 2.2</code> y <code>pypdfium2 5.15.2</code>. Menor es mejor.",
      "b1.title": "Abrir + Saltar (100k Páginas)",
      "b1.note": "Descenso O(log n) por /Count en el árbol de páginas. pypdf falla (LimitReachedError).",
      "b2.title": "Render CAD Pesado @ 150 DPI",
      "b2.note": "Incluso a 1 hilo en x64 Cota supera 2,6× a MuPDF y PDFium (ARM64 1T: 1.493 ms).",
      "b3.title": "Tile Zoom CAD 1200 DPI",
      "b3.note": "Con display list cacheada: Cota 7,7 ms (ARM64) / 10,1 ms (x64) vs MuPDF 40,8 ms.",
      "b4.title": "Extracción de Texto (756 p.)",
      "b4.note": "Paralelo sin bloqueos entre páginas. Cota x64 1T: 1.783 ms (a la par que C++).",
      "b5.title": "Abrir PDF Grande (756 p.)",
      "b5.note": "pypdf tarda 858,5 ms (164× más lento). Paper ArXiv 15 p.: Cota 0,21 ms vs MuPDF 1,6 ms.",
      "b6.title": "Render Texto Denso @ 150 DPI",
      "b6.badge": "Gana C/C++ (caché de glifos)",
      "b6.note": "Nota honesta: MuPDF y PDFium cachean bitmaps de glifos rasterizados; Cota rasteriza contornos vectoriales. La caché de glifos es el siguiente paso en la hoja de ruta.",
      "bench.png": "Ver gráfica resumen en alta resolución (PNG) ↗",
      "dl.kicker": "DESCARGAR COTA PDF",
      "dl.title": "Descárgalo en 3 segundos.",
      "dl.desc": "Gratis, open source bajo licencia MIT y compilado directamente desde el código público en GitHub Actions. Sin cuentas ni conexión a internet.",
      "dl.win": "Instalador único que instala el binario nativo x64 o ARM64 automáticamente. No pide permisos de administrador.",
      "dl.winBtn": "Instalador (.exe)",
      "dl.mac": "Binario universal .dmg. Al no llevar certificado de pago de Apple, haz clic derecho → Abrir la primera vez.",
      "dl.macBtn": "Universal (.dmg)",
      "dl.and": "Firmado de forma estable en CI para que las actualizaciones se instalen encima sin tocar tus carpetas ni apuntes.",
      "dl.andBtn": "Android APK (.apk)",
      "dl.buildTitle": "O compila desde el código fuente con Rust estable",
      "dl.copy": "Copiar",
      "dl.copied": "Copiado",
      "footer.releases": "Releases",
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
      for (const a of rel.assets) {
        if (a.name.endsWith(".exe")) {
          document.getElementById("dl-win").href = a.browser_download_url;
          document.getElementById("size-win").textContent = formatMB(a.size);
        } else if (a.name.endsWith(".dmg")) {
          document.getElementById("dl-mac").href = a.browser_download_url;
          document.getElementById("size-mac").textContent = formatMB(a.size);
        } else if (a.name.endsWith(".apk")) {
          document.getElementById("dl-and").href = a.browser_download_url;
          document.getElementById("size-and").textContent = formatMB(a.size);
        }
      }
      updatePrimaryDownload();
    })
    .catch(() => {});

  applyLang(currentLang);
})();
