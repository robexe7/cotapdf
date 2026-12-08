package com.cotapdf.app;

import android.app.AlertDialog;
import android.app.NativeActivity;
import android.content.ClipData;
import android.content.Intent;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.OpenableColumns;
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

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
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

    private String opened;
    private String error;
    private int busy;
    private String textEvent;
    private String searchEvent;
    private String folderEvent;
    private File importDir;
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
            } catch (Exception e) {
                setError("No hay selector de archivos: " + e.getMessage());
            }
        });
    }

    /** Abre el selector de PDF del sistema (lo llama Rust). */
    public void importar() {
        importarEn(null);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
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
        if (name == null || name.trim().isEmpty()) {
            name = "documento";
        }
        name = name.replace('/', '_').replace('\\', '_').replace(':', '_').trim();
        if (!name.toLowerCase().endsWith(".pdf")) {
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
        tryPersistUri(uri);
        dir.mkdirs();
        String name = displayName(uri);
        File linked = findLinkedLibraryFile(uri);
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
            return dest.getAbsolutePath();
        }
        String base = name.substring(0, name.length() - 4);
        for (int k = 2; dest.exists(); k++) {
            dest = new File(dir, base + " (" + k + ").pdf");
        }
        if (!tmp.renameTo(dest)) {
            tmp.delete();
            throw new Exception("no se pudo guardar");
        }
        rememberSourceUri(dest, uri);
        return dest.getAbsolutePath();
    }
}
