package com.cotapdf.app;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;

/**
 * Proveedor propio de solo lectura para compartir/exportar PDFs de la
 * biblioteca (files/biblioteca) sin añadir dependencias externas al APK.
 */
public class PdfProvider extends ContentProvider {
    public static final String AUTHORITY = "com.cotapdf.app.provider";
    private static final String[] DEFAULT_COLS = {
        OpenableColumns.DISPLAY_NAME,
        OpenableColumns.SIZE
    };

    @Override
    public boolean onCreate() {
        return true;
    }

    private File resolve(Uri uri) throws FileNotFoundException {
        Context ctx = getContext();
        if (ctx == null || uri == null) {
            throw new FileNotFoundException("sin contexto");
        }
        String name = uri.getLastPathSegment();
        if (name == null || name.isEmpty() || name.startsWith(".")
            || name.contains("/") || name.contains("\\") || name.contains("..")
            || !name.toLowerCase().endsWith(".pdf")) {
            throw new FileNotFoundException("nombre no válido");
        }
        File lib = new File(ctx.getFilesDir(), "biblioteca");
        File target = new File(lib, name);
        try {
            String libCanon = lib.getCanonicalPath();
            String targetCanon = target.getCanonicalPath();
            if (!targetCanon.startsWith(libCanon + File.separator) || !target.isFile()) {
                throw new FileNotFoundException("fichero fuera de la biblioteca");
            }
        } catch (IOException e) {
            throw new FileNotFoundException("no se puede acceder al fichero");
        }
        return target;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (mode != null && (mode.contains("w") || mode.contains("t"))) {
            throw new SecurityException("solo lectura");
        }
        File f = resolve(uri);
        return ParcelFileDescriptor.open(f, ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String selection, String[] selectionArgs, String sortOrder) {
        File f;
        try {
            f = resolve(uri);
        } catch (FileNotFoundException e) {
            return new MatrixCursor(projection != null ? projection : DEFAULT_COLS, 0);
        }
        String[] cols = projection != null ? projection : DEFAULT_COLS;
        MatrixCursor cursor = new MatrixCursor(cols, 1);
        Object[] row = new Object[cols.length];
        for (int i = 0; i < cols.length; i++) {
            if (OpenableColumns.DISPLAY_NAME.equals(cols[i])) {
                row[i] = f.getName();
            } else if (OpenableColumns.SIZE.equals(cols[i])) {
                row[i] = f.length();
            }
        }
        cursor.addRow(row);
        return cursor;
    }

    @Override
    public String getType(Uri uri) {
        return "application/pdf";
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException("solo lectura");
    }

    @Override
    public int delete(Uri uri, String selection, String[] selectionArgs) {
        throw new UnsupportedOperationException("solo lectura");
    }

    @Override
    public int update(Uri uri, ContentValues values, String selection, String[] selectionArgs) {
        throw new UnsupportedOperationException("solo lectura");
    }
}
