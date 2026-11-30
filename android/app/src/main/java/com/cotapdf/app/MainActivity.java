package com.cotapdf.app;

import android.app.NativeActivity;
import android.content.ClipData;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;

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

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        handle(getIntent());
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
            copyAsync(new Uri[] {uri}, true);
            // Que al volver a la app no se importe otra vez.
            intent.setAction(Intent.ACTION_MAIN);
            intent.setData(null);
        }
    }

    /** Abre el selector de PDF del sistema (lo llama Rust). */
    public void importar() {
        runOnUiThread(() -> {
            Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            i.addCategory(Intent.CATEGORY_OPENABLE);
            i.setType("application/pdf");
            i.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            try {
                startActivityForResult(i, IMPORTAR);
            } catch (Exception e) {
                setError("No hay selector de archivos: " + e.getMessage());
            }
        });
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != IMPORTAR || result != RESULT_OK || data == null) {
            return;
        }
        ClipData clip = data.getClipData();
        if (clip != null && clip.getItemCount() > 0) {
            Uri[] uris = new Uri[clip.getItemCount()];
            for (int k = 0; k < uris.length; k++) {
                uris[k] = clip.getItemAt(k).getUri();
            }
            // Uno solo: se abre; varios: quedan en la biblioteca.
            copyAsync(uris, uris.length == 1);
        } else if (data.getData() != null) {
            copyAsync(new Uri[] {data.getData()}, true);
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

    private void copyAsync(final Uri[] uris, final boolean open) {
        synchronized (this) {
            busy++;
        }
        new Thread(() -> {
            String last = null;
            for (Uri uri : uris) {
                try {
                    last = copy(uri);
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

    private String copy(Uri uri) throws Exception {
        File dir = library();
        String name = displayName(uri);
        File tmp = new File(dir, "." + name + ".importando");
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
        // El mismo fichero ya importado (mismo nombre y tamaño): se reutiliza.
        File dest = new File(dir, name);
        if (dest.exists() && dest.length() == size) {
            tmp.delete();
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
        return dest.getAbsolutePath();
    }
}
