package com.cotapdf.app;

import android.app.AlertDialog;
import android.app.NativeActivity;
import android.content.ClipData;
import android.content.Intent;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.text.InputType;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.LinearLayout;

import com.google.mlkit.vision.common.InputImage;
import com.google.mlkit.vision.text.Text;
import com.google.mlkit.vision.text.TextRecognition;
import com.google.mlkit.vision.text.TextRecognizer;
import com.google.mlkit.vision.text.latin.TextRecognizerOptions;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

/**
 * La ventana de Cota PDF en Android. Todo lo de la app está en Rust
 * (libmovil.so); aquí solo lo que Android exige en Java:
 *
 * - Importar: el selector de archivos del sistema (Archivos, Drive,
 *   Descargas...), que devuelve el resultado a esta actividad.
 * - «Abrir con» y «Compartir» desde otras apps, también con la app ya
 *   abierta (llegan por onNewIntent).
 *
 * Cada PDF se copia a la biblioteca de la app (files/biblioteca). Rust
 * pregunta con takeOpened() qué abrir y con busy() si aún se está copiando.
 */
public class MainActivity extends NativeActivity {
    private static final int IMPORTAR = 1;
    private static final int IMPORTAR_PASTA = 2;

    private String opened;
    private String error;
    private int busy;
    private volatile int importTotal;
    private volatile int importDone;
    private String textEvent;
    private String searchEvent;
    private String folderEvent;
    private String passwordEvent;
    private String pinEvent;
    private volatile String ocrEvent;
    private TextRecognizer ocrRecognizer;
    private File importDir;
    private File importDirPasta;
    private volatile int topInsetPx;
    private volatile int bottomInsetPx;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        configureSystemBars();
        topInsetPx = defaultStatusBarHeight();
        View content = findViewById(android.R.id.content);
        if (content != null) {
            content.setOnApplyWindowInsetsListener((v, insets) -> {
                WindowInsets root = v.getRootWindowInsets();
                updateInsets(root != null ? root : insets);
                return v.onApplyWindowInsets(insets);
            });
            content.requestApplyInsets();
        }
        handle(getIntent());
        maybeAskAllFilesAccess();
    }

    /**
     * Pregunta una sola vez (nunca más, salvo que el usuario borre datos de la app) si
     * quiere conceder «Acceso a todos los archivos». Con ella, importar deja de copiar
     * el PDF/EPUB a la biblioteca interna: se enlaza directo al archivo original (se lee
     * y se guarda ahí mismo, sin duplicar espacio). Sin ella, todo sigue igual que antes.
     */
    private void maybeAskAllFilesAccess() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R || Environment.isExternalStorageManager()) {
            return;
        }
        SharedPreferences prefs = sourcePrefs();
        if (prefs.getBoolean("asked_all_files_access", false)) {
            return;
        }
        prefs.edit().putBoolean("asked_all_files_access", true).apply();
        try {
            new AlertDialog.Builder(this)
                .setTitle("Importar sem duplicar")
                .setMessage(
                    "O Cota PDF pode abrir e salvar seus PDF/EPUB direto na pasta original, "
                        + "em vez de copiá-los pra dentro do app (o que hoje ocupa o dobro de espaço). "
                        + "Isso exige a permissão «Acesso a todos os arquivos».\n\n"
                        + "Pode conceder agora ou continuar como está (continua copiando)."
                )
                .setPositiveButton("Abrir configurações", (d, w) -> {
                    try {
                        Intent i = new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION);
                        i.setData(Uri.parse("package:" + getPackageName()));
                        startActivity(i);
                    } catch (Exception e) {
                        try {
                            startActivity(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
                        } catch (Exception ignored) {
                        }
                    }
                })
                .setNegativeButton("Agora não", null)
                .show();
        } catch (Exception ignored) {
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            configureSystemBars();
            View decor = getWindow().getDecorView();
            if (decor != null) {
                updateInsets(decor.getRootWindowInsets());
            }
        }
    }

    @SuppressWarnings("deprecation")
    private void configureSystemBars() {
        try {
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS);
            getWindow().setStatusBarColor(0xFF1C1D22);
            View decor = getWindow().getDecorView();
            if (Build.VERSION.SDK_INT >= 30) {
                WindowInsetsController ctrl = getWindow().getInsetsController();
                if (ctrl != null) {
                    ctrl.setSystemBarsAppearance(0, WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS);
                }
            } else if (decor != null) {
                int flags = decor.getSystemUiVisibility();
                decor.setSystemUiVisibility(flags & ~View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR);
            }
        } catch (Exception ignored) {
        }
    }

    @SuppressWarnings("deprecation")
    private void updateInsets(WindowInsets insets) {
        if (insets == null) {
            return;
        }
        if (Build.VERSION.SDK_INT >= 30) {
            Insets top = insets.getInsets(WindowInsets.Type.statusBars() | WindowInsets.Type.displayCutout());
            Insets nav = insets.getInsets(WindowInsets.Type.navigationBars());
            topInsetPx = Math.max(0, top.top);
            bottomInsetPx = Math.max(0, nav.bottom);
        } else {
            int top = insets.getSystemWindowInsetTop();
            if (Build.VERSION.SDK_INT >= 28 && insets.getDisplayCutout() != null) {
                top = Math.max(top, insets.getDisplayCutout().getSafeInsetTop());
            }
            topInsetPx = Math.max(0, top);
            bottomInsetPx = Math.max(0, insets.getSystemWindowInsetBottom());
        }
    }

    private int defaultStatusBarHeight() {
        try {
            int id = getResources().getIdentifier("status_bar_height", "dimen", "android");
            if (id > 0) {
                return Math.max(0, getResources().getDimensionPixelSize(id));
            }
        } catch (Exception ignored) {
        }
        return 0;
    }

    /** Alto de la barra de estado + recorte superior en píxeles físicos. */
    public int topInset() {
        return topInsetPx;
    }

    /** Alto de la barra de navegación inferior en píxeles físicos. */
    public int bottomInset() {
        return bottomInsetPx;
    }

    /**
     * Densidad real de pantalla (px físicos por dp), según {@code DisplayMetrics}.
     * Se usa como fuente de verdad desde el lado nativo (NDK) porque
     * {@code AConfiguration_getDensity()} puede devolver un valor incorrecto
     * o ausente en algunos fabricantes (visto en MIUI/HyperOS), lo que
     * desajusta toda la interfaz dibujada a mano (textos e iconos quedan
     * superpuestos porque la escala no coincide con los píxeles reales).
     */
    public float displayDensity() {
        return getResources().getDisplayMetrics().density;
    }

    /** Abre un cuadro nativo con el teclado de la tablet para crear o editar una caja de texto. */
    public void editarTexto(final String inicial, final boolean permitirBorrar) {
        synchronized (this) {
            textEvent = null;
        }
        runOnUiThread(() -> {
            try {
                AlertDialog.Builder b = new AlertDialog.Builder(
                    this,
                    android.R.style.Theme_Material_Dialog_Alert
                );
                float d = getResources().getDisplayMetrics().density;
                int padH = (int) (20 * d);
                int padV = (int) (12 * d);

                LinearLayout box = new LinearLayout(b.getContext());
                box.setOrientation(LinearLayout.VERTICAL);
                box.setPadding(padH, padV, padH, padV / 2);

                EditText edit = new EditText(b.getContext());
                edit.setInputType(
                    InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                        | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
                );
                edit.setHint("Escribe aquí…");
                edit.setMinLines(3);
                edit.setMaxLines(8);
                edit.setGravity(Gravity.TOP | Gravity.START);
                if (inicial != null && !inicial.isEmpty()) {
                    edit.setText(inicial);
                    edit.setSelection(inicial.length());
                }
                box.addView(edit);

                b.setTitle(permitirBorrar ? "Editar caja de texto" : "Nueva caja de texto");
                b.setView(box);
                b.setPositiveButton("Aceptar", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        textEvent = "S" + edit.getText().toString();
                    }
                });
                b.setNegativeButton("Cancelar", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        textEvent = "C";
                    }
                });
                if (permitirBorrar) {
                    b.setNeutralButton("Borrar", (dlg, which) -> {
                        synchronized (MainActivity.this) {
                            textEvent = "D";
                        }
                    });
                }
                AlertDialog dlg = b.create();
                dlg.setOnCancelListener(d2 -> {
                    synchronized (MainActivity.this) {
                        if (textEvent == null) {
                            textEvent = "C";
                        }
                    }
                });
                if (dlg.getWindow() != null) {
                    dlg.getWindow().setSoftInputMode(
                        WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE
                    );
                }
                dlg.show();
                edit.requestFocus();
            } catch (Exception e) {
                synchronized (MainActivity.this) {
                    textEvent = "C";
                }
                setError("No se pudo abrir el cuadro de texto: " + e.getMessage());
            }
        });
    }

    /** Resultado del cuadro de texto: null (pendiente), "C" (cancelado), "D" (borrar), "S..." (texto). */
    public synchronized String takeTextEvent() {
        String e = textEvent;
        textEvent = null;
        return e;
    }

    /** Abre un cuadro nativo con el teclado de la tablet para buscar texto dentro del PDF. */
    public void buscarTexto(final String inicial) {
        synchronized (this) {
            searchEvent = null;
        }
        runOnUiThread(() -> {
            try {
                AlertDialog.Builder b = new AlertDialog.Builder(
                    this,
                    android.R.style.Theme_Material_Dialog_Alert
                );
                float d = getResources().getDisplayMetrics().density;
                int padH = (int) (20 * d);
                int padV = (int) (12 * d);

                LinearLayout box = new LinearLayout(b.getContext());
                box.setOrientation(LinearLayout.VERTICAL);
                box.setPadding(padH, padV, padH, padV / 2);

                EditText edit = new EditText(b.getContext());
                edit.setInputType(InputType.TYPE_CLASS_TEXT);
                edit.setSingleLine(true);
                edit.setImeOptions(EditorInfo.IME_ACTION_SEARCH);
                edit.setHint("Buscar en el PDF…");
                if (inicial != null && !inicial.isEmpty()) {
                    edit.setText(inicial);
                    edit.setSelection(0, inicial.length());
                }
                box.addView(edit);

                b.setTitle("Buscar texto");
                b.setView(box);
                b.setPositiveButton("Buscar", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        searchEvent = "Q" + edit.getText().toString();
                    }
                });
                b.setNegativeButton("Cancelar", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        searchEvent = "C";
                    }
                });
                if (inicial != null && !inicial.isEmpty()) {
                    b.setNeutralButton("Limpiar", (dlg, which) -> {
                        synchronized (MainActivity.this) {
                            searchEvent = "X";
                        }
                    });
                }
                AlertDialog dlg = b.create();
                edit.setOnEditorActionListener((v, actionId, ev) -> {
                    if (actionId == EditorInfo.IME_ACTION_SEARCH
                        || (ev != null && ev.getKeyCode() == KeyEvent.KEYCODE_ENTER && ev.getAction() == KeyEvent.ACTION_DOWN)) {
                        synchronized (MainActivity.this) {
                            searchEvent = "Q" + edit.getText().toString();
                        }
                        dlg.dismiss();
                        return true;
                    }
                    return false;
                });
                dlg.setOnCancelListener(d2 -> {
                    synchronized (MainActivity.this) {
                        if (searchEvent == null) {
                            searchEvent = "C";
                        }
                    }
                });
                if (dlg.getWindow() != null) {
                    dlg.getWindow().setSoftInputMode(
                        WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE
                    );
                }
                dlg.show();
                edit.requestFocus();
            } catch (Exception e) {
                synchronized (MainActivity.this) {
                    searchEvent = "C";
                }
                setError("No se pudo abrir el buscador: " + e.getMessage());
            }
        });
    }

    /** Resultado del cuadro de búsqueda: null (pendiente), "C" (cancelado), "X" (limpiar), "Q..." (consulta). */
    public synchronized String takeSearchEvent() {
        String e = searchEvent;
        searchEvent = null;
        return e;
    }

    /** Abre un cuadro nativo con teclado para pedir el nombre de una nueva carpeta en la biblioteca. */
    public void nuevaCarpeta() {
        synchronized (this) {
            folderEvent = null;
        }
        runOnUiThread(() -> {
            try {
                AlertDialog.Builder b = new AlertDialog.Builder(
                    this,
                    android.R.style.Theme_Material_Dialog_Alert
                );
                float d = getResources().getDisplayMetrics().density;
                int padH = (int) (20 * d);
                int padV = (int) (12 * d);

                LinearLayout box = new LinearLayout(b.getContext());
                box.setOrientation(LinearLayout.VERTICAL);
                box.setPadding(padH, padV, padH, padV / 2);

                EditText edit = new EditText(b.getContext());
                edit.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);
                edit.setSingleLine(true);
                edit.setImeOptions(EditorInfo.IME_ACTION_DONE);
                edit.setHint("Nombre de la carpeta…");
                box.addView(edit);

                b.setTitle("Nueva carpeta");
                b.setView(box);
                b.setPositiveButton("Crear", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        folderEvent = "N" + edit.getText().toString();
                    }
                });
                b.setNegativeButton("Cancelar", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        folderEvent = "C";
                    }
                });
                AlertDialog dlg = b.create();
                edit.setOnEditorActionListener((v, actionId, ev) -> {
                    if (actionId == EditorInfo.IME_ACTION_DONE
                        || (ev != null && ev.getKeyCode() == KeyEvent.KEYCODE_ENTER && ev.getAction() == KeyEvent.ACTION_DOWN)) {
                        synchronized (MainActivity.this) {
                            folderEvent = "N" + edit.getText().toString();
                        }
                        dlg.dismiss();
                        return true;
                    }
                    return false;
                });
                dlg.setOnCancelListener(d2 -> {
                    synchronized (MainActivity.this) {
                        if (folderEvent == null) {
                            folderEvent = "C";
                        }
                    }
                });
                if (dlg.getWindow() != null) {
                    dlg.getWindow().setSoftInputMode(
                        WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE
                    );
                }
                dlg.show();
                edit.requestFocus();
            } catch (Exception e) {
                synchronized (MainActivity.this) {
                    folderEvent = "C";
                }
                setError("No se pudo abrir el diálogo de carpeta: " + e.getMessage());
            }
        });
    }

    /** Resultado del cuadro de nueva carpeta: null (pendiente), "C" (cancelado), "N..." (nombre). */
    public synchronized String takeFolderEvent() {
        String e = folderEvent;
        folderEvent = null;
        return e;
    }

    /** Abre un cuadro nativo con teclado para pedir la contraseña de un PDF protegido. */
    public void pedirContrasena() {
        synchronized (this) {
            passwordEvent = null;
        }
        runOnUiThread(() -> {
            try {
                AlertDialog.Builder b = new AlertDialog.Builder(
                    this,
                    android.R.style.Theme_Material_Dialog_Alert
                );
                float d = getResources().getDisplayMetrics().density;
                int padH = (int) (20 * d);
                int padV = (int) (12 * d);

                LinearLayout box = new LinearLayout(b.getContext());
                box.setOrientation(LinearLayout.VERTICAL);
                box.setPadding(padH, padV, padH, padV / 2);

                EditText edit = new EditText(b.getContext());
                edit.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
                edit.setSingleLine(true);
                edit.setImeOptions(EditorInfo.IME_ACTION_DONE);
                edit.setHint("Contraseña del PDF…");
                box.addView(edit);

                b.setTitle("PDF protegido");
                b.setView(box);
                b.setPositiveButton("Abrir", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        passwordEvent = "P" + edit.getText().toString();
                    }
                });
                b.setNegativeButton("Cancelar", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        passwordEvent = "C";
                    }
                });
                AlertDialog dlg = b.create();
                edit.setOnEditorActionListener((v, actionId, ev) -> {
                    if (actionId == EditorInfo.IME_ACTION_DONE
                        || (ev != null && ev.getKeyCode() == KeyEvent.KEYCODE_ENTER && ev.getAction() == KeyEvent.ACTION_DOWN)) {
                        synchronized (MainActivity.this) {
                            passwordEvent = "P" + edit.getText().toString();
                        }
                        dlg.dismiss();
                        return true;
                    }
                    return false;
                });
                dlg.setOnCancelListener(d2 -> {
                    synchronized (MainActivity.this) {
                        if (passwordEvent == null) {
                            passwordEvent = "C";
                        }
                    }
                });
                if (dlg.getWindow() != null) {
                    dlg.getWindow().setSoftInputMode(
                        WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE
                    );
                }
                dlg.show();
                edit.requestFocus();
            } catch (Exception e) {
                synchronized (MainActivity.this) {
                    passwordEvent = "C";
                }
                setError("No se pudo abrir el diálogo de contraseña: " + e.getMessage());
            }
        });
    }

    /** Resultado del cuadro de contraseña: null (pendiente), "C" (cancelado), "P..." (contraseña). */
    public synchronized String takePasswordEvent() {
        String e = passwordEvent;
        passwordEvent = null;
        return e;
    }

    /** Abre un cuadro nativo con teclado numérico para pedir/crear el PIN de la app. */
    public void pedirPin(final String titulo) {
        synchronized (this) {
            pinEvent = null;
        }
        runOnUiThread(() -> {
            try {
                AlertDialog.Builder b = new AlertDialog.Builder(
                    this,
                    android.R.style.Theme_Material_Dialog_Alert
                );
                float d = getResources().getDisplayMetrics().density;
                int padH = (int) (20 * d);
                int padV = (int) (12 * d);

                LinearLayout box = new LinearLayout(b.getContext());
                box.setOrientation(LinearLayout.VERTICAL);
                box.setPadding(padH, padV, padH, padV / 2);

                EditText edit = new EditText(b.getContext());
                edit.setInputType(InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_VARIATION_PASSWORD);
                edit.setSingleLine(true);
                edit.setImeOptions(EditorInfo.IME_ACTION_DONE);
                edit.setHint("PIN (4-8 dígitos)…");
                box.addView(edit);

                b.setTitle(titulo);
                b.setView(box);
                b.setPositiveButton("Aceptar", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        pinEvent = "P" + edit.getText().toString();
                    }
                });
                b.setNegativeButton("Cancelar", (dlg, which) -> {
                    synchronized (MainActivity.this) {
                        pinEvent = "C";
                    }
                });
                AlertDialog dlg = b.create();
                edit.setOnEditorActionListener((v, actionId, ev) -> {
                    if (actionId == EditorInfo.IME_ACTION_DONE
                        || (ev != null && ev.getKeyCode() == KeyEvent.KEYCODE_ENTER && ev.getAction() == KeyEvent.ACTION_DOWN)) {
                        synchronized (MainActivity.this) {
                            pinEvent = "P" + edit.getText().toString();
                        }
                        dlg.dismiss();
                        return true;
                    }
                    return false;
                });
                dlg.setOnCancelListener(d2 -> {
                    synchronized (MainActivity.this) {
                        if (pinEvent == null) {
                            pinEvent = "C";
                        }
                    }
                });
                if (dlg.getWindow() != null) {
                    dlg.getWindow().setSoftInputMode(
                        WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE
                    );
                }
                dlg.show();
                edit.requestFocus();
            } catch (Exception e) {
                synchronized (MainActivity.this) {
                    pinEvent = "C";
                }
                setError("No se pudo abrir el diálogo de PIN: " + e.getMessage());
            }
        });
    }

    /** Resultado del cuadro de PIN: null (pendiente), "C" (cancelado), "P..." (PIN). */
    public synchronized String takePinEvent() {
        String e = pinEvent;
        pinEvent = null;
        return e;
    }

    /**
     * Reconoce el texto de una página (RGBA de w×h) con ML Kit (en el dispositivo,
     * sin conexión tras la primera vez que se descarga el modelo). El resultado llega
     * por takeOcrEvent(): "T..." con el texto, o "E..." con el mensaje de error.
     */
    public void reconocerTexto(byte[] rgba, int w, int h) {
        synchronized (this) {
            ocrEvent = null;
        }
        try {
            if (ocrRecognizer == null) {
                ocrRecognizer = TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS);
            }
            Bitmap bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
            bmp.copyPixelsFromBuffer(ByteBuffer.wrap(rgba));
            InputImage image = InputImage.fromBitmap(bmp, 0);
            ocrRecognizer
                .process(image)
                .addOnSuccessListener((Text result) -> {
                    synchronized (MainActivity.this) {
                        ocrEvent = "T" + result.getText();
                    }
                })
                .addOnFailureListener((Exception e) -> {
                    synchronized (MainActivity.this) {
                        ocrEvent = "E" + e.getMessage();
                    }
                });
        } catch (Exception e) {
            synchronized (this) {
                ocrEvent = "E" + e.getMessage();
            }
        }
    }

    /** Resultado del OCR: null (pendiente), "T..." (texto reconocido), "E..." (error). */
    public synchronized String takeOcrEvent() {
        String e = ocrEvent;
        ocrEvent = null;
        return e;
    }

    /** Comparte o exporta un PDF de la biblioteca (raíz o subcarpeta) hacia otras apps. */
    public void compartir(final String ruta) {
        runOnUiThread(() -> {
            try {
                File f = new File(ruta);
                if (!f.isFile()) {
                    setError("No se encontró el PDF para compartir");
                    return;
                }
                File lib = library();
                String libCanon = lib.getCanonicalPath();
                String fCanon = f.getCanonicalPath();
                if (!fCanon.startsWith(libCanon + File.separator)) {
                    setError("No se encontró el PDF dentro de la biblioteca");
                    return;
                }
                String rel = fCanon.substring(libCanon.length() + 1);
                Uri.Builder ub = new Uri.Builder()
                    .scheme("content")
                    .authority(PdfProvider.AUTHORITY);
                for (String seg : rel.split(java.util.regex.Pattern.quote(File.separator))) {
                    if (!seg.isEmpty()) {
                        ub.appendPath(seg);
                    }
                }
                Uri uri = ub.build();
                Intent send = new Intent(Intent.ACTION_SEND);
                send.setType("application/pdf");
                send.putExtra(Intent.EXTRA_STREAM, uri);
                send.putExtra(Intent.EXTRA_SUBJECT, f.getName());
                send.setClipData(ClipData.newRawUri(f.getName(), uri));
                send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                Intent chooser = Intent.createChooser(send, "Compartir o exportar PDF");
                chooser.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                startActivity(chooser);
            } catch (Exception e) {
                setError("No se pudo compartir: " + e.getMessage());
            }
        });
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handle(intent);
    }

    private void handle(Intent intent) {
        if (intent == null) {
            return;
        }
        Uri uri = null;
        if (Intent.ACTION_VIEW.equals(intent.getAction())) {
            uri = intent.getData();
        } else if (Intent.ACTION_SEND.equals(intent.getAction())) {
            uri = intent.getParcelableExtra(Intent.EXTRA_STREAM);
        }
        if (uri != null) {
            copyAsync(new Uri[] {uri}, true, library());
            // Que al volver a la app no se importe otra vez.
            intent.setAction(Intent.ACTION_MAIN);
            intent.setData(null);
        }
    }

    /** Abre el selector de PDF del sistema guardando en la carpeta `ruta` (o la raíz si es null). */
    public void importarEn(final String ruta) {
        File dest = library();
        if (ruta != null && !ruta.isEmpty()) {
            try {
                File cand = new File(ruta);
                String libCanon = dest.getCanonicalPath();
                String candCanon = cand.getCanonicalPath();
                if (cand.isDirectory() && (candCanon.equals(libCanon) || candCanon.startsWith(libCanon + File.separator))) {
                    dest = cand;
                }
            } catch (Exception ignored) {
            }
        }
        synchronized (this) {
            importDir = dest;
        }
        runOnUiThread(() -> {
            Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            i.addCategory(Intent.CATEGORY_OPENABLE);
            i.setType("application/pdf");
            i.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            i.addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION
                    | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
            );
            try {
                startActivityForResult(i, IMPORTAR);
                overridePendingTransition(0, 0);
            } catch (Exception e) {
                setError("No hay selector de archivos: " + e.getMessage());
            }
        });
    }

    /** Abre el selector de PDF del sistema (lo llama Rust). */
    public void importar() {
        importarEn(null);
    }

    /** Abre el selector de carpetas del sistema guardando en la carpeta `ruta` (o la raíz si es null). */
    public void importarPastaEn(final String ruta) {
        File dest = library();
        if (ruta != null && !ruta.isEmpty()) {
            try {
                File cand = new File(ruta);
                String libCanon = dest.getCanonicalPath();
                String candCanon = cand.getCanonicalPath();
                if (cand.isDirectory() && (candCanon.equals(libCanon) || candCanon.startsWith(libCanon + File.separator))) {
                    dest = cand;
                }
            } catch (Exception ignored) {
            }
        }
        synchronized (this) {
            importDirPasta = dest;
        }
        runOnUiThread(() -> {
            Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
            i.addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION
                    | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
            );
            try {
                startActivityForResult(i, IMPORTAR_PASTA);
                overridePendingTransition(0, 0);
            } catch (Exception e) {
                setError("No hay selector de carpetas: " + e.getMessage());
            }
        });
    }

    /** Recoge todos los .pdf y .epub (recursivo) bajo el árbol de documentos `tree` y los
     * copia a `targetDir`, recreando ahí las mismas subcarpetas en las que estaban. */
    private void copyTreeAsync(final Uri tree, final File targetDir) {
        synchronized (this) {
            busy++;
        }
        new Thread(() -> {
            String last = null;
            try {
                try {
                    getContentResolver().takePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION);
                } catch (Exception ignored) {
                }
                List<android.util.Pair<String, Uri>> found = new ArrayList<>();
                String rootDocId = DocumentsContract.getTreeDocumentId(tree);
                collectPdfs(tree, rootDocId, "", found);
                if (found.isEmpty()) {
                    setError("No se encontró ningún PDF o EPUB en esa carpeta");
                } else {
                    synchronized (this) {
                        importTotal = found.size();
                        importDone = 0;
                    }
                    final File dir = (targetDir != null && targetDir.isDirectory()) ? targetDir : library();
                    String libCanon = library().getCanonicalPath();
                    for (android.util.Pair<String, Uri> entry : found) {
                        try {
                            File sub = dir;
                            if (!entry.first.isEmpty()) {
                                sub = new File(dir, entry.first);
                                // No salir de la biblioteca ni seguir enlaces raros al recrear subcarpetas.
                                if (!sub.getCanonicalPath().startsWith(libCanon + File.separator)) {
                                    sub = dir;
                                }
                                sub.mkdirs();
                            }
                            last = copy(entry.second, sub, false);
                        } catch (Exception e) {
                            setError("No se pudo importar: " + e.getMessage());
                        }
                        synchronized (this) {
                            importDone++;
                        }
                    }
                }
            } catch (Exception e) {
                setError("No se pudo leer la carpeta: " + e.getMessage());
            }
            // Una carpeta puede tener muchos PDF: nunca se abre automáticamente,
            // todos quedan listados en la biblioteca.
            finished(last, false);
        }).start();
    }

    /** Nombre de carpeta seguro para crear en el sistema de archivos local. */
    private String sanitizeFolderName(String name) {
        if (name == null) {
            return "Carpeta";
        }
        String s = name.replaceAll("[/\\\\]+", "_").trim();
        while (s.startsWith(".")) {
            s = s.substring(1);
        }
        if (s.isEmpty()) {
            s = "Carpeta";
        }
        return s;
    }

    /** Recorre recursivamente `docId` (dentro del árbol `tree`) buscando archivos PDF o
     * EPUB, guardando junto a cada uno la ruta relativa (subcarpetas) en la que estaba. */
    private void collectPdfs(Uri tree, String docId, String relPath, List<android.util.Pair<String, Uri>> out) {
        Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, docId);
        try (Cursor c = getContentResolver().query(
            children,
            new String[] {
                DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                DocumentsContract.Document.COLUMN_MIME_TYPE,
            },
            null, null, null
        )) {
            if (c == null) {
                return;
            }
            while (c.moveToNext()) {
                String childId = c.getString(0);
                String name = c.getString(1);
                String mime = c.getString(2);
                if (childId == null) {
                    continue;
                }
                if (DocumentsContract.Document.MIME_TYPE_DIR.equals(mime)) {
                    String childRel = relPath.isEmpty() ? sanitizeFolderName(name) : relPath + File.separator + sanitizeFolderName(name);
                    collectPdfs(tree, childId, childRel, out);
                } else if (name != null && (name.toLowerCase().endsWith(".pdf") || name.toLowerCase().endsWith(".epub"))) {
                    out.add(new android.util.Pair<>(relPath, DocumentsContract.buildDocumentUriUsingTree(tree, childId)));
                }
            }
        } catch (Exception ignored) {
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        // Sin esto, Android hace un fundido cruzado entre la pantalla del selector de
        // sistema y la nuestra al volver, y como pintamos con un buffer de píxeles crudo
        // (no una View normal), ese fundido puede mezclar un fotograma viejo con el nuevo
        // y dejar texto fantasma superpuesto por un instante.
        overridePendingTransition(0, 0);
        if (request == IMPORTAR_PASTA) {
            if (result != RESULT_OK || data == null || data.getData() == null) {
                return;
            }
            File targetDir;
            synchronized (this) {
                targetDir = (importDirPasta != null && importDirPasta.isDirectory()) ? importDirPasta : library();
            }
            copyTreeAsync(data.getData(), targetDir);
            return;
        }
        if (request != IMPORTAR || result != RESULT_OK || data == null) {
            return;
        }
        File targetDir;
        synchronized (this) {
            targetDir = (importDir != null && importDir.isDirectory()) ? importDir : library();
        }
        ClipData clip = data.getClipData();
        if (clip != null && clip.getItemCount() > 0) {
            Uri[] uris = new Uri[clip.getItemCount()];
            for (int k = 0; k < uris.length; k++) {
                uris[k] = clip.getItemAt(k).getUri();
            }
            // Uno solo: se abre; varios: quedan en la biblioteca.
            copyAsync(uris, uris.length == 1, targetDir);
        } else if (data.getData() != null) {
            copyAsync(new Uri[] {data.getData()}, true, targetDir);
        }
    }

    /** El PDF que hay que abrir (ruta en la biblioteca), o null. */
    public synchronized String takeOpened() {
        String p = opened;
        opened = null;
        return p;
    }

    /** Un error para enseñar al usuario, o null. */
    public synchronized String takeError() {
        String e = error;
        error = null;
        return e;
    }

    /** Copias en curso. */
    public synchronized int busy() {
        return busy;
    }

    /** Total de archivos encontrados en el import de carpeta en curso (0 si no hay). */
    public int importTotal() {
        return importTotal;
    }

    /** Cuántos de `importTotal()` ya se copiaron/enlazaron. */
    public int importDone() {
        return importDone;
    }

    private synchronized void setError(String e) {
        error = e;
    }

    private synchronized void finished(String path, boolean open) {
        busy--;
        if (open && path != null) {
            opened = path;
        }
    }

    private void copyAsync(final Uri[] uris, final boolean open, final File targetDir) {
        synchronized (this) {
            busy++;
        }
        final File dir = (targetDir != null && targetDir.isDirectory()) ? targetDir : library();
        new Thread(() -> {
            String last = null;
            for (Uri uri : uris) {
                try {
                    last = copy(uri, dir);
                } catch (Exception e) {
                    setError("No se pudo importar: " + e.getMessage());
                }
            }
            finished(last, open);
        }).start();
    }

    /** Biblioteca de la app (la misma carpeta que lista Rust). */
    private File library() {
        File dir = new File(getFilesDir(), "biblioteca");
        dir.mkdirs();
        return dir;
    }

    private String displayName(Uri uri) {
        String name = null;
        try (Cursor c = getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                name = c.getString(0);
            }
        } catch (Exception ignored) {
        }
        if (name == null) {
            name = uri.getLastPathSegment();
        }
        return sanitizeImportName(name);
    }

    /** Limpia un nombre de archivo (de un Uri o de una ruta real) para usarlo en la
     * biblioteca: sin separadores raros, y con extensión .pdf si no tiene una reconocida. */
    private String sanitizeImportName(String name) {
        if (name == null || name.trim().isEmpty()) {
            name = "documento";
        }
        name = name.replace('/', '_').replace('\\', '_').replace(':', '_').trim();
        String lower = name.toLowerCase();
        if (!lower.endsWith(".pdf") && !lower.endsWith(".epub")) {
            name = name + ".pdf";
        }
        return name;
    }

    private SharedPreferences sourcePrefs() {
        return getSharedPreferences("cota_source_uris", MODE_PRIVATE);
    }

    private void tryPersistUri(Uri uri) {
        if (uri == null) {
            return;
        }
        try {
            getContentResolver().takePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
            );
        } catch (Exception ignored) {
            try {
                getContentResolver().takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION
                );
            } catch (Exception ignored2) {
            }
        }
    }

    private void rememberSourceUri(File dest, Uri uri) {
        if (dest == null || uri == null) {
            return;
        }
        try {
            sourcePrefs().edit().putString(dest.getCanonicalPath(), uri.toString()).apply();
        } catch (Exception ignored) {
        }
    }

    /** Removes the stored source URI mapping when a library copy is deleted. */
    public void olvidarOriginal(final String ruta) {
        if (ruta == null) {
            return;
        }
        try {
            String key = new File(ruta).getCanonicalPath();
            sourcePrefs().edit().remove(key).apply();
        } catch (Exception ignored) {
        }
    }

    /**
     * Writes the edited library PDF back to its original SAF content:// URI in
     * its original folder with its original filename.
     * Returns "" if no source URI is linked, "OK" on success, or "E:<msg>" on error.
     */
    public String guardarEnOriginal(final String ruta) {
        if (ruta == null || ruta.isEmpty()) {
            return "";
        }
        try {
            File src = new File(ruta);
            if (!src.isFile()) {
                return "";
            }
            String key = src.getCanonicalPath();
            String uriStr = sourcePrefs().getString(key, null);
            if (uriStr == null || uriStr.isEmpty()) {
                return "";
            }
            Uri uri = Uri.parse(uriStr);
            OutputStream out = null;
            try {
                out = getContentResolver().openOutputStream(uri, "wt");
            } catch (Exception ignored) {
                out = getContentResolver().openOutputStream(uri, "w");
            }
            if (out == null) {
                return "E:Original file is read-only";
            }
            try (InputStream in = new FileInputStream(src); OutputStream dst = out) {
                byte[] buf = new byte[1 << 16];
                int n;
                while ((n = in.read(buf)) > 0) {
                    dst.write(buf, 0, n);
                }
                dst.flush();
            }
            return "OK";
        } catch (SecurityException se) {
            return "E:Original file is read-only";
        } catch (Exception e) {
            return "E:" + e.getMessage();
        }
    }

    private File findLinkedLibraryFile(Uri uri) {
        if (uri == null) {
            return null;
        }
        String target = uri.toString();
        Map<String, ?> all = sourcePrefs().getAll();
        for (Map.Entry<String, ?> entry : all.entrySet()) {
            if (target.equals(entry.getValue())) {
                File f = new File(entry.getKey());
                if (f.isFile()) {
                    return f;
                }
            }
        }
        return null;
    }

    private String copy(Uri uri, File dir) throws Exception {
        return copy(uri, dir, true);
    }

    /**
     * Copia `uri` a `dir`. Si `honorLink` es true (importación normal, «Abrir con»,
     * «Compartir»): si ya estaba vinculado a una copia existente en la biblioteca
     * (en cualquier carpeta), esa copia se actualiza en su sitio en vez de duplicarla.
     * Si es false (importar una carpeta entera): siempre se guarda en `dir`, aunque
     * ya hubiera un vínculo antiguo con otra carpeta; esa copia antigua, si queda
     * huérfana (ya no es la vinculada), se borra para no dejar duplicados sueltos.
     */
    private String copy(Uri uri, File dir, boolean honorLink) throws Exception {
        dir.mkdirs();

        // Camino rápido: si el Uri resuelve a una ruta real y tenemos «Acceso a todos los
        // archivos», enlazamos directo SIN tocar el ContentResolver para nada (ni para leer
        // el nombre, ni para persistir el permiso) — por eso es mucho más rápido: cada llamada
        // al ContentResolver es una IPC real con el proveedor de documentos.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && Environment.isExternalStorageManager()) {
            File real = resolveRealPath(uri);
            if (real != null && real.isFile() && real.canRead()) {
                String name = sanitizeImportName(real.getName());
                File linked = honorLink ? findLinkedLibraryFile(uri) : null;
                File targetDir = (linked != null && linked.getParentFile() != null) ? linked.getParentFile() : dir;
                String direct = tryDirectLink(uri, targetDir, linked, name, real);
                if (direct != null) {
                    return direct;
                }
            }
        }

        // Camino de siempre: copia de verdad por ContentResolver (nube, sin el permiso, etc.).
        tryPersistUri(uri);
        String name = displayName(uri);
        File previousLink = findLinkedLibraryFile(uri);
        File linked = honorLink ? previousLink : null;
        File targetDir = (linked != null && linked.getParentFile() != null) ? linked.getParentFile() : dir;

        File tmp = new File(targetDir, "." + name + ".importando");
        long size = 0;
        try (InputStream in = getContentResolver().openInputStream(uri);
             OutputStream out = new FileOutputStream(tmp)) {
            if (in == null) {
                throw new Exception("no se puede leer");
            }
            byte[] buf = new byte[1 << 16];
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
                size += n;
            }
        }
        // Reopening the exact same linked source URI refreshes the existing library copy in place.
        if (linked != null) {
            if (tmp.renameTo(linked)) {
                rememberSourceUri(linked, uri);
                return linked.getAbsolutePath();
            }
            tmp.delete();
            rememberSourceUri(linked, uri);
            return linked.getAbsolutePath();
        }
        // El mismo fichero ya importado (mismo nombre y tamaño): se reutiliza.
        File dest = new File(dir, name);
        if (dest.exists() && dest.length() == size) {
            tmp.delete();
            rememberSourceUri(dest, uri);
            removeStaleLinkedCopy(previousLink, dest);
            return dest.getAbsolutePath();
        }
        String ext = name.toLowerCase().endsWith(".epub") ? ".epub" : ".pdf";
        String base = name.substring(0, name.length() - ext.length());
        for (int k = 2; dest.exists(); k++) {
            dest = new File(dir, base + " (" + k + ")" + ext);
        }
        if (!tmp.renameTo(dest)) {
            tmp.delete();
            throw new Exception("no se pudo guardar");
        }
        rememberSourceUri(dest, uri);
        removeStaleLinkedCopy(previousLink, dest);
        return dest.getAbsolutePath();
    }

    /**
     * Si `uri` resuelve a una ruta real del dispositivo (almacenamiento externo, tarjeta SD)
     * y la app tiene «Acceso a todos los archivos», crea (o reutiliza) un enlace simbólico en
     * `targetDir` que apunta directo a esa ruta: no se copian bytes, y abrir/guardar ahí
     * lee/escribe el archivo original en el mismo sitio. Devuelve la ruta del enlace, o `null`
     * si no se pudo (sin permiso, proveedor sin ruta real como Drive, o falló el symlink) —
     * en ese caso el llamador debe copiar como siempre.
     */
    private String tryDirectLink(Uri uri, File targetDir, File linked, String name, File real) {
        String realCanon;
        try {
            realCanon = real.getCanonicalPath();
        } catch (Exception e) {
            return null;
        }
        if (linked != null) {
            if (isSymlinkTo(linked, realCanon)) {
                rememberSourceUri(linked, uri);
                return linked.getAbsolutePath();
            }
            // Era una copia (o un enlace a otra ruta) de antes de tener este permiso: se
            // reemplaza por el enlace nuevo, no se deja la copia vieja duplicada.
            linked.delete();
        }
        targetDir.mkdirs();
        File dest = new File(targetDir, name);
        if (isSymlinkTo(dest, realCanon)) {
            rememberSourceUri(dest, uri);
            return dest.getAbsolutePath();
        }
        if (dest.exists()) {
            String ext = name.toLowerCase().endsWith(".epub") ? ".epub" : ".pdf";
            String base = name.substring(0, name.length() - ext.length());
            for (int k = 2; dest.exists(); k++) {
                dest = new File(targetDir, base + " (" + k + ")" + ext);
            }
        }
        try {
            android.system.Os.symlink(real.getAbsolutePath(), dest.getAbsolutePath());
        } catch (Exception e) {
            return null;
        }
        rememberSourceUri(dest, uri);
        return dest.getAbsolutePath();
    }

    /** Ruta real en disco a la que apunta `uri`, o `null` si el proveedor no da una
     * (nube, otros proveedores de documentos sin respaldo local, etc.). */
    private File resolveRealPath(Uri uri) {
        try {
            if ("file".equals(uri.getScheme())) {
                String p = uri.getPath();
                return p != null ? new File(p) : null;
            }
            if (!"content".equals(uri.getScheme()) || !"com.android.externalstorage.documents".equals(uri.getAuthority())) {
                return null;
            }
            // getDocumentId() ya sabe leer tanto un Uri de documento simple («/document/<id>»)
            // como uno de documento-dentro-de-árbol («/tree/<t>/document/<id>», el formato que
            // usa el import de carpetas): NUNCA hay que mirar isTreeUri() aquí, porque esa
            // función solo mira si el Uri *empieza* con «/tree/», y estos Uris sí empiezan así
            // aunque tengan un documento colgando — por eso antes resolvía siempre a la raíz
            // del árbol en vez de al archivo real.
            String docId;
            try {
                docId = DocumentsContract.getDocumentId(uri);
            } catch (IllegalArgumentException e) {
                return null;
            }
            int sep = docId.indexOf(':');
            if (sep < 0) {
                return null;
            }
            String volume = docId.substring(0, sep);
            String rel = docId.substring(sep + 1);
            File base = "primary".equals(volume) ? Environment.getExternalStorageDirectory() : new File("/storage/" + volume);
            return new File(base, rel);
        } catch (Exception ignored) {
            return null;
        }
    }

    /** `true` si `link` es un enlace simbólico que apunta (ya resuelto) a `realCanon`. */
    private boolean isSymlinkTo(File link, String realCanon) {
        try {
            String target = android.system.Os.readlink(link.getAbsolutePath());
            File t = new File(target);
            if (!t.isAbsolute()) {
                t = new File(link.getParentFile(), target);
            }
            return t.getCanonicalPath().equals(realCanon);
        } catch (Exception e) {
            return false;
        }
    }

    /**
     * Si `old` es una copia distinta de `dest` que ya estaba vinculada a esta misma
     * fuente (de antes de importar por carpetas), se borra para no dejar un PDF
     * duplicado suelto sin carpeta.
     */
    private void removeStaleLinkedCopy(File old, File dest) {
        try {
            if (old != null && old.isFile() && !old.getCanonicalPath().equals(dest.getCanonicalPath())) {
                old.delete();
            }
        } catch (Exception ignored) {
        }
    }
}
