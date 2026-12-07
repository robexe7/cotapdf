(() => {
  const I18N = {
    en: {
      "nav.features": "Features",
      "nav.benchmarks": "Benchmarks",
      "nav.download": "Download",
      "hero.eyebrow": "PURE RUST ENGINE · 3.5 MB BINARY · ZERO ELECTRON · MIT LICENSE",
      "hero.title": "Read, edit, annotate, and measure PDFs at native speed.",
      "hero.sub": "A custom PDF engine written from scratch in Rust powering a desktop editor, CAD blueprint measurement suite, and Android S Pen note-taking app—offline, open source, and instant even on 100,000-page files.",
      "hero.download": "Download Cota PDF",
      "hero.source": "Browse Source Code",
      "tabs.cad": "CAD & Measurements",
      "tabs.tablet": "Android Tablet & S Pen",
      "tabs.reader": "Desktop Reader & Editor",
      "caption.cad": "Desktop CAD mode — automatic scale detection, microsecond magnetic snapping, grouped takeoffs, and instant CSV export.",
      "caption.tablet": "Android tablet mode — active S Pen with real palm rejection, smart straight-line highlighter, lasso copy/paste across pages, and nested library folders.",
      "caption.reader": "Desktop reader & editor — instant 100,000+ page opening, direct in-place text editing, interactive forms, signatures, and crash-safe saving.",
      "metrics.size": "Complete native GUI app across Windows, macOS & Android",
      "metrics.jump": "Open & jump to page 50,000 & 100,000 in a 51 MB PDF",
      "metrics.cad": "Full 7021×4967 render of a 300,000-stroke A0 CAD blueprint",
      "metrics.rust": "Pure Rust engine — no Poppler, no MuPDF, no PDFium, no Electron",
      "features.eyebrow": "ONE ENGINE, THREE WORKFLOWS",
      "features.title": "Built for real documents, not bloated web views.",
      "p1.tag": "ANDROID · S PEN & STYLUS",
      "p1.title": "Tablet Note-Taking",
      "p1.desc": "Runs the exact same Rust rendering engine as the desktop app with a minimal native Android shell. Zero-flicker zoom, even across dense highlights.",
      "p1.b1": "Active stylus writing with real palm rejection and smooth inertial touch pan/zoom",
      "p1.b2": "Dockable toolbar, custom HEX/HSV palette, smart straight-line highlighter & text boxes",
      "p1.b3": "Lasso select to move, copy, duplicate, delete, or paste annotations across pages",
      "p1.b4": "Nested library folders, background incremental autosave & standard PDF export",
      "p2.tag": "WINDOWS & MACOS",
      "p2.title": "PDF Reader, Editor & Forms",
      "p2.desc": "Memory-mapped lazy parsing opens massive documents instantaneously. Edit safely without rewriting the entire file or risking corruption.",
      "p2.b1": "Direct in-place text editing, cross-page selection & background full-text search",
      "p2.b2": "Interactive form filling (text, checkboxes, radios, dropdowns) & saved signatures",
      "p2.b3": "Highlights, sticky notes, ink, shapes, redaction boxes & drag-and-drop page organizer",
      "p2.b4": "Atomic crash-safe saves with byte-for-byte verification & O(1) incremental undo",
      "p3.tag": "PLANS & ENGINEERING",
      "p3.title": "CAD Blueprint Measurements",
      "p3.desc": "Designed for heavy architectural and engineering sheets with hundreds of thousands of vector strokes and multiple drawing layers.",
      "p3.b1": "Automatic scale detection from PDF /VP viewports, graphic scale bars & title blocks",
      "p3.b2": "Microsecond geometric snapping to endpoints, intersections, midpoints & edges",
      "p3.b3": "Grouped distance, polyline length, area/perimeter & element count takeoffs",
      "p3.b4": "Flicker-free OCG layer toggling and one-click CSV export ready for Excel",
      "bench.eyebrow": "REPRODUCIBLE BENCHMARKS",
      "bench.title": "Measured honestly against MuPDF & Chrome PDFium.",
      "bench.lead": "In-process medians (warm OS cache, no process startup or PNG encoding) on a Snapdragon X Elite (12-core ARM64, Windows 11). To keep the comparison apples-to-apples, Cota (x64) ran under the exact same x86_64 ISA as PyMuPDF 2.2 and pypdfium2 5.15.2. Lower is faster.",
      "b1.title": "Open + Jump (100k Pages)",
      "b1.note": "O(log n) /Count page-tree descent. pypdf crashes (LimitReachedError).",
      "b2.title": "Heavy CAD Render @ 150 DPI",
      "b2.note": "Even single-threaded x64 Cota beats MuPDF & PDFium by 2.6× (ARM64 1T: 1,493 ms).",
      "b3.title": "CAD 1200 DPI Zoom Tile",
      "b3.note": "Cached display-list pan/zoom: Cota 7.7 ms (ARM64) / 10.1 ms (x64) vs MuPDF 40.8 ms.",
      "b4.title": "Full Text Extraction (756p)",
      "b4.note": "Lock-free parallel extraction across pages. Cota x64 1T: 1,783 ms (on par with C++).",
      "b5.title": "Open Large Document (756p)",
      "b5.note": "pypdf takes 858.5 ms (164× slower). 15-page ArXiv paper: Cota 0.21 ms vs MuPDF 1.6 ms.",
      "b6.title": "Dense Text Render @ 150 DPI",
      "b6.badge": "C/C++ win (glyph cache)",
      "b6.note": "Honest tradeoff: MuPDF & PDFium cache rasterized glyph bitmaps; Cota currently re-rasterizes vector outlines. Adding a glyph cache is next on the roadmap.",
      "bench.png": "Open high-res benchmark chart (PNG) →",
      "dl.eyebrow": "FREE & OPEN SOURCE · MIT LICENSE",
      "dl.title": "Download Cota PDF",
      "dl.lead": "No account, no telemetry, no subscription. Every release is compiled directly from public source on GitHub Actions.",
      "dl.win": "Single installer that automatically installs the native x64 or ARM64 binary. No administrator privileges required.",
      "dl.winBtn": "Download Installer (.exe)",
      "dl.mac": "Universal .dmg binary. Because it is unsigned (no paid Apple Developer cert), right-click → Open on first launch.",
      "dl.macBtn": "Download Universal (.dmg)",
      "dl.and": "Consistently signed in CI so future updates install right on top without losing your folders, library, or stylus notes.",
      "dl.andBtn": "Download APK (.apk)",
      "dl.buildTitle": "Or build from source (Rust stable)",
      "dl.copy": "Copy",
      "dl.copied": "Copied",
      "footer.releases": "Releases",
      "os.win": "Download for Windows (.exe)",
      "os.mac": "Download for macOS (.dmg)",
      "os.and": "Download for Android (.apk)"
    },
    es: {
      "nav.features": "Funciones",
      "nav.benchmarks": "Benchmarks",
      "nav.download": "Descargar",
      "hero.eyebrow": "MOTOR RUST PURO · BINARIO DE 3,5 MB · CERO ELECTRON · LICENCIA MIT",
      "hero.title": "Lee, edita, anota y mide planos PDF a velocidad nativa.",
      "hero.sub": "Un motor PDF escrito desde cero en Rust que impulsa un editor de escritorio, mediciones CAD de precisión y cuaderno de apuntes con S Pen en Android—offline, open source e instantáneo incluso en ficheros de 100.000 páginas.",
      "hero.download": "Descargar Cota PDF",
      "hero.source": "Ver código fuente",
      "tabs.cad": "CAD y Mediciones",
      "tabs.tablet": "Tablet Android y S Pen",
      "tabs.reader": "Visor y Editor Escritorio",
      "caption.cad": "Modo CAD de escritorio — detección automática de escala, imán geométrico en microsegundos, mediciones por grupos y exportación CSV.",
      "caption.tablet": "Modo tablet Android — S Pen activo con rechazo de palma real, subrayador recto inteligente, lazo para copiar/pegar entre páginas y carpetas en la biblioteca.",
      "caption.reader": "Visor y editor de escritorio — apertura instantánea de +100.000 páginas, edición de texto directa encima, formularios, firmas y guardado a prueba de fallos.",
      "metrics.size": "App GUI nativa completa en Windows, macOS y Android",
      "metrics.jump": "Abrir y saltar a la pág. 50.000 y 100.000 en un PDF de 51 MB",
      "metrics.cad": "Render completo 7021×4967 de un plano CAD A0 de 300.000 trazos",
      "metrics.rust": "Motor Rust puro — sin Poppler, sin MuPDF, sin PDFium y sin Electron",
      "features.eyebrow": "UN MOTOR, TRES FLUJOS",
      "features.title": "Hecho para documentos reales, no navegadores disfrazados.",
      "p1.tag": "ANDROID · S PEN Y LÁPIZ ACTIVO",
      "p1.title": "Apuntes en Tablet",
      "p1.desc": "Usa exactamente el mismo motor de renderizado en Rust que el escritorio con una capa nativa mínima en Android. Zoom sin parpadeos incluso sobre subrayados.",
      "p1.b1": "Escritura con lápiz activo, rechazo de palma real y pan/zoom táctil con inercia",
      "p1.b2": "Barra acoplable, paleta HEX/HSV, subrayador recto inteligente y cajas de texto",
      "p1.b3": "Lazo de selección para mover, copiar, duplicar, borrar o pegar entre páginas",
      "p1.b4": "Carpetas anidadas en tu biblioteca, autoguardado en segundo plano y exportación PDF estándar",
      "p2.tag": "WINDOWS Y MACOS",
      "p2.title": "Visor, Editor y Formularios",
      "p2.desc": "Lectura perezosa mapeada en memoria para abrir documentos masivos al instante. Edita con seguridad sin reescribir el fichero entero.",
      "p2.b1": "Edición de texto directa encima, selección entre páginas y búsqueda en segundo plano",
      "p2.b2": "Relleno de formularios interactivos (texto, casillas, radios, desplegables) y firmas guardadas",
      "p2.b3": "Resaltado, notas adhesivas, tinta, formas, tapado y organizador de páginas",
      "p2.b4": "Guardado atómico con verificación byte a byte y deshacer incremental en O(1)",
      "p3.tag": "PLANOS E INGENIERÍA",
      "p3.title": "Mediciones en Planos CAD",
      "p3.desc": "Pensado para planos pesados de arquitectura e ingeniería con cientos de miles de trazos vectoriales y múltiples capas.",
      "p3.b1": "Detección automática de escala en viewports /VP, barras gráficas y cajetines",
      "p3.b2": "Imán geométrico en microsegundos a extremos, cruces, puntos medios y aristas",
      "p3.b3": "Mediciones agrupadas de distancia, polilínea, área/perímetro y conteo de elementos",
      "p3.b4": "Activación de capas OCG sin parpadeos y exportación CSV lista para Excel",
      "bench.eyebrow": "BENCHMARKS REPRODUCIBLES",
      "bench.title": "Medido con transparencia frente a MuPDF y Chrome PDFium.",
      "bench.lead": "Medianas en memoria (caché del SO caliente, sin arranque de proceso ni codificación PNG) en un Snapdragon X Elite (12 núcleos ARM64, Windows 11). Para que sea 100 % justo, Cota (x64) corrió bajo la misma arquitectura x86_64 que PyMuPDF 2.2 y pypdfium2 5.15.2. Menor es mejor.",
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
      "b6.note": "Nota honesta: MuPDF y PDFium cachean bitmaps de glifos rasterizados; Cota rasteriza contornos vectoriales. Añadir esta caché es el siguiente paso en la hoja de ruta.",
      "bench.png": "Abrir gráfica de benchmarks en alta resolución (PNG) →",
      "dl.eyebrow": "GRATIS Y OPEN SOURCE · LICENCIA MIT",
      "dl.title": "Descargar Cota PDF",
      "dl.lead": "Sin cuentas, sin telemetría, sin suscripciones. Cada versión se compila directamente desde el código público en GitHub Actions.",
      "dl.win": "Instalador único que instala automáticamente el binario nativo x64 o ARM64. No pide permisos de administrador.",
      "dl.winBtn": "Descargar Instalador (.exe)",
      "dl.mac": "Binario universal .dmg. Al no llevar certificado de pago de Apple, haz clic derecho → Abrir la primera vez.",
      "dl.macBtn": "Descargar Universal (.dmg)",
      "dl.and": "Firmado de forma estable en CI para que futuras actualizaciones se instalen encima sin perder tus carpetas ni apuntes.",
      "dl.andBtn": "Descargar APK (.apk)",
      "dl.buildTitle": "O compila desde el código fuente (Rust estable)",
      "dl.copy": "Copiar",
      "dl.copied": "Copiado",
      "footer.releases": "Releases",
      "os.win": "Descargar para Windows (.exe)",
      "os.mac": "Descargar para macOS (.dmg)",
      "os.and": "Descargar para Android (.apk)"
    }
  };

  const SHOTS = {
    cad: { src: "assets/desktop-cad.png", captionKey: "caption.cad", alt: "Cota PDF CAD blueprint measurement interface" },
    tablet: { src: "assets/tablet.png", captionKey: "caption.tablet", alt: "Cota PDF Android tablet S Pen note-taking interface" },
    reader: { src: "assets/desktop-reader.png", captionKey: "caption.reader", alt: "Cota PDF desktop reader and editor interface" }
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
      if (dict[key]) el.textContent = dict[key];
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

  // Screenshot tabs
  document.querySelectorAll(".tab-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      const key = btn.dataset.shot;
      if (!SHOTS[key]) return;
      currentShot = key;

      document.querySelectorAll(".tab-btn").forEach((b) => {
        const active = b === btn;
        b.classList.toggle("active", active);
        b.setAttribute("aria-selected", active ? "true" : "false");
      });

      const img = document.getElementById("showcase-img");
      img.src = SHOTS[key].src;
      img.alt = SHOTS[key].alt;
      document.getElementById("showcase-caption").textContent = I18N[currentLang][SHOTS[key].captionKey];
    });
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
    } catch (_) {
      // ignore clipboard errors on non-HTTPS previews
    }
  });

  // Auto-refresh latest GitHub release links & file sizes (silent fallback to v0.1.0)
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
