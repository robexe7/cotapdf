# Cota PDF

[![Licencia: MIT](https://img.shields.io/badge/Licencia-MIT-blue.svg)](LICENSE)
[![Releases](https://img.shields.io/github/v/release/orbiauto/cotapdf?label=Descargas)](https://github.com/orbiauto/cotapdf/releases)

Visor y editor de PDF para planos y apuntes, con motor propio escrito desde cero en
Rust. Objetivo: abrir PDFs gigantes y planos al instante, hacer zoom sin
tirones ni parpadeos, editar el texto, anotar con lápiz y medir mejor que nadie.

Creado por **Robexe** ([@Robexe_](https://x.com/Robexe_)).

## Descargas

Los instaladores de **Windows (x64 y ARM64)** y el **APK firmado para Android**
se publican en [GitHub Releases](https://github.com/orbiauto/cotapdf/releases).

## Estructura

```
crates/motor      Núcleo del motor (biblioteca): lectura, render, edición
crates/motor-cli  Herramienta `motor` para probar y medir
crates/visor-core Núcleo del visor, sin plataforma: maquetación, mosaicos,
                  cachés, trabajadores con prioridades (sirve para iPad/Android/e-ink)
crates/visor      Visor de escritorio (Windows/Mac): ventana winit + softbuffer
crates/movil      Tablet y móvil (Android; iPad después): mismo núcleo, manejo con los dedos
tools/gen_pdf.py  Generador de PDFs de prueba gigantes
tools/gen_*_fixtures.py  Ficheros de prueba de escaneos y degradados
                  (validados con codificadores o renders independientes)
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
target/release/motor render fichero.pdf 1 salida.png --dpi 150
target/release/motor render fichero.pdf 1 zoom.png --dpi 1200 --crop 26000,13000,1600,1000
target/release/motor render fichero.pdf 1 eink.png --eink 16
target/release/motor capas fichero.pdf
target/release/motor texto fichero.pdf 12
target/release/motor buscar fichero.pdf "interest rate swap"
target/release/motor editar fichero.pdf 11 "texto viejo" "texto nuevo" salida.pdf
target/release/motor paginas fichero.pdf 3,1,2g90 salida.pdf   # orden, borrar, girar
target/release/motor extraer fichero.pdf 2,5 salida.pdf
target/release/motor unir a.pdf b.pdf salida.pdf
target/release/motor campos formulario.pdf
target/release/motor rellenar formulario.pdf salida.pdf "nombre=Ana" acepto=si
target/release/motor anotaciones fichero.pdf
target/release/motor anotar fichero.pdf salida.pdf 5 subrayar "texto"   # o tachar, ondulado
target/release/motor anotar fichero.pdf salida.pdf 5 nota 420 700 "Revisar"
target/release/motor anotar fichero.pdf salida.pdf 5 flecha 100 300 350 350  # o rect, elipse, linea
target/release/motor escala plano.pdf
target/release/motor medir plano.pdf salida.pdf 1 300,400 900,400 [1:50]
target/release/motor area plano.pdf salida.pdf 1 100,100 400,100 400,300
target/release/motor render plano.pdf 1 sin_textos.png --ocultar "A-000-T_TEXT"
MOTOR_PASSWORD=secreto target/release/motor render protegido.pdf 1 p.png
python tools/gen_pdf.py --plan 300000 --out samples/plano_A0_300k.pdf
cargo test
target/release/visor fichero.pdf
cargo run --release -p visor-core --example headless -- fichero.pdf samples/visor
cargo run --release -p visor-core --example capas -- plano.pdf samples/capas
```

### Visor

Rueda: desplazar · Ctrl+rueda o pellizco: zoom hacia el cursor · arrastrar:
mover · número + Intro: ir a página · Ctrl+0 página entera · Ctrl+1 tamaño
real · Ctrl+2 ancho · Ctrl+O abrir · arrastrar un PDF a la ventana ·
L: panel de capas (se abre solo en los planos con capas; clic para encender
o apagar, «Mostrar todas» / «Ocultar todas», rueda para recorrer la lista) ·
Ctrl+F buscar (Intro siguiente, Mayús+Intro anterior, Esc cerrar) ·
arrastrar sobre texto: seleccionar (también entre páginas) · Ctrl+C copiar · Ctrl+A seleccionar todo el documento ·
al soltar una selección aparece una barra con Copiar · Editar · Buscar ·
Resaltar (el texto se edita encima de él mismo) · Intro o F2 con texto seleccionado: editarlo (F2 en la búsqueda: cambiar el
resultado actual) · Ctrl+Z deshacer · Ctrl+S guardar · Ctrl+Mayús+S guardar como ·
al escribir (editar texto, campos, notas, comentarios): ← → para moverse (Ctrl: por palabras),
Inicio/Fin, ↑ ↓ en textos de varias líneas, Supr y Retroceso (Ctrl: palabras), Ctrl+A seleccionar todo,
Mayús+flechas/Inicio/Fin o arrastrar con el ratón para seleccionar un trozo, Ctrl+C/X/V
y clic con el ratón para poner el cursor (avisa al cerrar si hay
cambios sin guardar) ·
formularios: clic en un campo para escribir, Intro aplicar, Tab siguiente campo,
Mayús+Intro nueva línea (en campos de una sola línea salta al siguiente),
Esc cancelar ·
anotaciones: Subrayar y Tachar en la barra de la selección; botones Nota,
Lápiz, Rectángulo, Elipse y Flecha (arrastrar sobre la página; Esc termina);
botón Tapar (rectángulo blanco sin borde: tapa a la vista, pero lo de debajo sigue en el PDF); los rectángulos, elipses y tapados se redimensionan con sus tiradores;
clic en una anotación para seleccionarla, arrastrar para moverla, Supr para
borrarla, «Comentario» para escribirle una nota; al pasar el ratón por una
nota se ve su texto ·
medir: botón **Medir ▾** con Distancia (arrastrar entre dos puntos), Longitud
con tramos (clic en cada punto; Intro o clic otra vez en el último termina),
Área y Perímetro (clic en cada esquina; Intro o clic en la primera cierra),
Contar elementos (un clic en cada uno: círculos numerados), Calibrar (trazar
una medida conocida y escribir cuánto mide) y el **grupo** de las medidas
nuevas («Solados», «Puertas»...: cada grupo con su color); Retroceso quita el
último punto y Esc descarta; la medida se ve en directo junto al cursor;
botón **Lista de medidas** (o tecla M): todas las medidas por grupos con sus
totales (de la hoja o de todo el documento), clic para ir a una, «···» para
cambiarle el nombre o el grupo, y **Exportar a Excel (CSV)**; arriba, cuántas
hojas tienen la escala verificada, del PDF, sin confirmar o sin escala, y
«Revisar» lleva a la siguiente por confirmar;
la etiqueta de arriba dice con qué escala se mide y si fiarse de ella, por
colores (verde verificada, azul del PDF, ámbar sin confirmar, rojo sin
escala), con un botón **Es correcta** para confirmar la detectada y avisos si
el rótulo y la barra no coinciden o la hoja tiene dibujos a distinta escala; arriba a la izquierda, la escala que se está
usando y de dónde sale; el cursor se engancha al dibujo (□ extremo, ✕ cruce,
△ punto medio, ◇ sobre línea); Mayús: recto a 0/45/90°; Alt: sin imán.

## Tablet y móvil (Android)

La misma base que el escritorio con manejo táctil (`visor-core/src/gestos.rs`):
un dedo desplaza con inercia, dos dedos pellizcan para hacer zoom sin
parpadeos (incluso sobre zonas subrayadas) y doble toque alterna entre acercar
y ajustar al ancho de página. Al abrir aparece la **biblioteca**: «Importar»
abre el selector del sistema (Archivos, Drive, Descargas; varios PDFs a la vez)
y copia los documentos a la app; también llegan con «Abrir con» o «Compartir»
desde otras apps.

- **Lápiz (S Pen y lápices activos):** rechazo de palma real mientras el lápiz
  está cerca o apoyado; el lápiz escribe y los dedos navegan.
- **Barra de herramientas flotante y acoplable** (arriba, abajo, izquierda o
  derecha):
  - **Bolígrafo** y **Subrayador inteligente** (trazo fluorescente con modo de
    fusión que se endereza automáticamente al subrayar recto).
  - **Paleta personalizable:** 5 ranuras de color con selector HSV/HEX y 3
    grosores rápidos + deslizador continuo.
  - **Borrador** de trazos (también desde el botón lateral del S Pen),
    **Cajas de texto (`T`)** con teclado nativo, **Deshacer** y **Rehacer**.
- **Páginas y búsqueda:** panel lateral de miniaturas con salto rápido,
  gestión de páginas (añadir página en blanco, duplicar, rotar 90°, reordenar y
  borrar con doble toque) y **búsqueda de texto completo (`🔍`)** en todo el PDF.
- **Guardado y exportación:** autoguardado incremental en segundo plano sin
  congelar la pantalla y botón de **Compartir / Exportar** para devolver el PDF
  con anotaciones estándar legibles en cualquier visor (Acrobat, MuPDF, etc.).
- **Cómo está hecho:** casi todo en Rust (`crates/movil`); en `android/`, el
  proyecto Gradle con una capa ligera en Java (`MainActivity`) para el selector
  de archivos, teclado, compartir y recibir documentos de otras apps.
- **APK:** GitHub compila y firma automáticamente el APK en cada cambio
  (Actions → «Android» y en cada Release). Al usar una firma estable de CI, se
  instala permitiendo «instalar apps desconocidas» y las nuevas versiones se
  actualizan encima conservando todos tus documentos y anotaciones.
- **Probar en el escritorio:** `cargo run --release -p movil --example escritorio -- carpeta` (o `plano.pdf`)
  (el ratón hace de dedo, la rueda de pellizco), o
  `cargo run --release -p movil --example captura -- plano.pdf salida.png 1600 1000 2`
  para una imagen sin ventana.
- **Pendiente:** medir con el dedo o el lápiz (con lupa), lista de medidas, iPad.

## Instalador (Windows) y Releases

Un solo instalador, `CotaPDF-<versión>-instalador.exe`, para Windows 10 y 11
de PC normal (x64) y de portátiles ARM (ARM64): copia el ejecutable nativo de
cada equipo. Se instala para el usuario sin pedir administrador (o para
todos, si se elige), crea el acceso en el menú Inicio (y en el escritorio si
se marca) y se ofrece para abrir PDF en «Abrir con» y en Configuración →
Aplicaciones predeterminadas, sin quitárselos al programa que ya los abre.
Desinstalar lo quita todo menos los datos del usuario (`%APPDATA%\MotorPDF`:
firma y recuperación).

- **En GitHub:** pestaña Actions → «Instalador» → *Run workflow*; o etiquetar
  una versión (`git tag v0.1.0` y subir la etiqueta), que compila en paralelo
  el **instalador de Windows (x64 + ARM64)** y el **APK firmado de Android**
  (`CotaPDF.apk`) y los adjunta a un borrador en GitHub Releases. La versión
  sale de `Cargo.toml`.
- **En local:** `powershell -ExecutionPolicy Bypass -File instalador\construir.ps1`
  (necesita Inno Setup 6.3+ y los objetivos de Rust x64 y ARM64).
- **Icono y logo:** el diseño está en `crates/visor/icono.svg` (paredes en C y
  la cota naranja; azul `#1764AC`, naranja `#FF9A32`). `python tools/gen_icono.py`
  genera con esa geometría el `.ico` del programa y las imágenes del instalador.
- **Pendiente:** firmar el instalador y el programa de Windows con un
  certificado de firma de código; sin él, Windows avisa de «editor desconocido»
  al instalar.

## Robustez

- Un PDF roto o malicioso no cierra el programa: si una página falla, esa
  página muestra un aviso y el resto sigue funcionando (y se puede guardar).
- Límites: 512 MB por stream descomprimido (bombas de descompresión), tamaños
  de página e imágenes acotados, reservas de memoria nunca a ciegas.
- Prueba de PDFs estropeados al azar (`cargo test -p motor --test robustez`;
  `MOTOR_FUZZ_CASOS=2000` para una ronda larga): 30.000 casos sin fallos.
- Registro de errores en `%APPDATA%\MotorPDF\errores.log` (qué, dónde, con
  qué documento).

## Guardar sin perder nada

- Se escribe a un temporal, se fuerza al disco, se vuelve a leer y se compara
  byte a byte; solo entonces se sustituye el original de una vez.
- Copia de seguridad del fichero anterior en `%APPDATA%\MotorPDF\copias`
  (las 20 más recientes, hasta 2 GB).
- Si el PDF está abierto y bloqueado en otro programa, el original no se toca
  y el trabajo queda en `nombre.pdf.guardando` (el aviso dice dónde).
- Autoguardado de recuperación cada minuto si hay cambios
  (`%APPDATA%\MotorPDF\recuperacion`): si el programa se cierra de golpe, al
  volver a abrir el PDF se ofrece recuperar el trabajo (Ctrl+Z vuelve al
  fichero tal como estaba).
- PDF con firma digital: se pregunta antes de la primera edición.
- Tests con fallos provocados en cada paso del guardado.

## Editar sin esperar

El dibujo de la hoja y sus anotaciones se guardan por separado: al anotar,
medir, mover o borrar no se vuelve a leer la hoja, solo se pintan las
anotaciones encima del dibujo ya pintado (con sus modos de fusión). El motor
sobrevive a las ediciones y solo descarta lo que cada una toca (anotaciones de
una página, el dibujo de una página o todo). Deshacer recorta el fichero a la
longitud anterior (las ediciones solo añaden al final): no guarda copias.
En la hoja más pesada probada (1,4 millones de trazos): añadir una cota y
verla nítida, ~25-40 ms (antes ~1.150 ms); deshacer ~20 ms; memoria del
deshacer 0 MB (antes 66 MB por nivel). Idéntico píxel a píxel a abrir el
fichero de cero (test `edicion_rapida`).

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
- [x] **Fase 1b. Render (base):** intérprete de contenido → display list,
      rasterizador propio con antialiasing exacto (nonzero/even-odd), trazos
      (grosor, uniones, remates, discontinuas), recortes, transparencia simple,
      colores (gris, RGB, CMYK, ICC, Lab, indexado, tintas planas), imágenes
      sin comprimir/Flate con máscaras, fuentes TrueType incrustadas y
      sustitución por fuentes del sistema, render por mosaicos multihilo,
      salida PNG, escala de grises y e-ink (difuminado a N niveles).
- [x] **Rendimiento con planos reales:** contenido descomprimido en paralelo
      (zlib-rs), imágenes decodificadas en paralelo y sin duplicados, JPEG,
      display list en arena compacta (9 bytes por línea).
- [x] **Compatibilidad 1:** PDFs cifrados (RC4 40-128, AES-128, AES-256,
      contraseña de usuario y de propietario), fuentes CFF / OpenType-CFF /
      CID-CFF / Type1 escritas desde cero, capas (contenido opcional: OCG,
      OCMD, contenido marcado, XObjects con /OC).
- [x] **Compatibilidad 2:** escaneos en blanco y negro con decodificadores
      propios (fax CCITT G3/G4, JBIG2 completo), imágenes reducidas suaves
      (mipmaps), degradados de los 7 tipos (función, axial, radial, mallas de
      triángulos, parches de Coons y tensoriales), patrones de degradado y de
      mosaico, funciones PDF muestreadas de N entradas y PostScript.
- [x] **Transparencias:** grupos de transparencia (capas con alfa
      premultiplicado), máscaras suaves de luminosidad y de alfa (con /BC y
      /TR), los 16 modos de fusión.
- [x] **JPEG 2000** (JPXDecode) con hayro-jpeg2000 (Rust puro, MIT/Apache),
      y escaneos por capas (fondo + color + máscara nítida de las letras): la
      imagen se amplía a la resolución de su máscara para no perder nitidez.
- [ ] **Compatibilidad 3:** grupos knockout y no aislados con fusión, Type3,
      CMaps predefinidos (CJK sin incrustar).
- [x] **Fase 1c. Visor (base):** núcleo portable, mosaicos con caché LRU por
      zoom, trabajadores con prioridad y cancelación, capas de respaldo (vista
      previa y zoom anterior) para que el zoom nunca se pare, recortes
      rectangulares sin máscara, trazos finos sin uniones invisibles.
- [ ] **Fase 1c (resto):** índice espacial de la display list, nivel de
      detalle para planos muy alejados, composición en GPU, gestos táctiles.
- [x] **Interfaz:** barra de herramientas con iconos propios y ayudas
      (abrir, guardar, deshacer, páginas, zoom, ajustar, buscar, capas) y
      panel de miniaturas (clic para ir a la página; sigue a la actual) y
      barras de desplazamiento (arrastrar con globo de página, clic en la guía).
- [x] **Panel de capas:** lista con casillas dibujada con nuestro propio
      motor de fuentes; al cambiar una capa se sigue viendo la imagen
      anterior hasta que llega la nueva (sin parpadeos).
- [x] **Fase 2:** texto: extracción con la posición de cada letra (también
      el OCR invisible de los escaneos), búsqueda sin mayúsculas ni acentos
      en segundo plano con resaltado, selección y copiar. Igual que MuPDF en
      el 99,7-100 % de las palabras de los PDF de prueba.
- [x] **Fase 3 (base):** guardado incremental (el original queda intacto
      dentro del fichero; validado con MuPDF y pypdf) y edición de texto:
      con la fuente original si tiene las letras; si no, con la fuente
      estándar del mismo estilo en el mismo sitio y color. Deshacer.
- [x] **Anotaciones:** se dibujan las de otros programas (apariencia /AP:
      resaltados, notas, sellos, campos rellenados) y se crean resaltados,
      subrayados, tachados, ondulados, notas adhesivas, dibujo a mano
      alzada, rectángulos, elipses, líneas y flechas, que Acrobat y MuPDF
      reconocen como tales. Se seleccionan con un clic, se mueven
      arrastrando, se borran (Supr) y se les escribe un comentario.
- [x] **Organizar páginas:** desde las miniaturas (selección con Ctrl y
      Mayús): girar, borrar (Supr), mover arrastrando, insertar otro PDF y
      extraer a un PDF nuevo y limpio. Todo con deshacer.
- [x] **Formularios y firma:** rellenar campos de texto (también de varias
      líneas y con una letra por casilla), casillas, opciones y desplegables,
      con su apariencia generada (se ve igual en cualquier visor); escribir
      texto en cualquier sitio; dibujar la firma, que se recuerda, y
      colocarla. Símbolos ZapfDingbats de las casillas dibujados por el motor.
- [x] **Mediciones:** cada hoja (y cada zona de una hoja) mide con su
      escala sin hacer nada: la que declara el PDF (zonas /VP), la **escala
      gráfica** dibujada en el plano (marcas de la barra + números 0-10-50 m,
      ajustadas por mínimos cuadrados: exacta aunque el plano se haya
      impreso a otro tamaño) o el rótulo "ESCALA 1:100" (las pendientes
      "1:20" sueltas se ignoran). Si un rótulo contradice a su barra, manda
      la barra y se avisa. Calibrar una hoja ("3,5 m", "350 cm", "1:50") la
      guarda en el PDF. **Imán**: el cursor se engancha a extremos, cruces,
      puntos medios y líneas del dibujo (rejilla espacial: microsegundos con
      más de un millón de trazos); Mayús mide a 0/45/90°; Alt suelta el imán.
      **Medidas como datos**: distancia, longitud con tramos, área,
      perímetro y conteo, con grupo, nombre y escala guardados en el PDF;
      siguen siendo medidas estándar que Acrobat reconoce, y también se leen
      las que hacen otros programas. Calibrar una hoja recalcula lo ya
      medido en ella (un solo Ctrl+Z lo deshace). Totales por grupo, hoja y
      documento, y CSV para el Excel en español (punto y coma, coma decimal).
- [x] **Fiabilidad de la escala:** cada zona sabe si su escala está
      verificada (calibrada o confirmada), viene del PDF, está detectada sin
      confirmar o no existe. En un plano con dibujos a distinta escala,
      confirmar o calibrar uno no toca los demás (se guarda por zona en el
      PDF, con un recuadro aproximado para otros programas). Cada medida
      guarda con qué fiabilidad se hizo (columna «Fiabilidad» en el Excel).
      Repaso de todas las hojas en segundo plano para el resumen.
- [ ] **Fase 3 (resto):** reflujo de párrafos, incrustar subconjuntos de
      fuentes del sistema, guardar PDFs cifrados, panel de comentarios,
      elegir colores y grosores.
- [ ] **Fase 4:** apps Windows/Mac, después móvil.

## Licencia

Distribuido bajo la licencia **MIT**. Consulta [LICENSE](LICENSE) para más
detalles. © 2026 Robexe ([@Robexe_](https://x.com/Robexe_)).
