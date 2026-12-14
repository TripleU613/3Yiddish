package org.tripleu.yiddish;

import android.app.NativeActivity;
import android.content.Intent;

public final class MainActivity extends NativeActivity {
    static { System.loadLibrary("yiddish"); }
    private native void result(int request, String data);
    private int keyboardBottom;
    private boolean modal;
    // Keep API 33 types out of fields loaded on older devices.
    private Runnable unregisterBack;
    private void setModal(boolean open) {
        if (modal == open) return;
        modal = open;
        if (android.os.Build.VERSION.SDK_INT >= 33 && open) {
            android.window.OnBackInvokedCallback back = () -> result(40, "back");
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, back);
            unregisterBack = () -> getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(back);
        } else if (unregisterBack != null) {
            unregisterBack.run();
            unregisterBack = null;
        }
    }
    @Override public void onBackPressed() {
        if (modal) result(40, "back");
        else super.onBackPressed();
    }
    @Override protected void onCreate(android.os.Bundle saved) {
        super.onCreate(saved);
        if (saved == null) loginReturn(getIntent());
        android.view.View decor = getWindow().getDecorView();
        android.graphics.Rect visible = new android.graphics.Rect();
        int[] location = new int[2];
        decor.getViewTreeObserver().addOnGlobalLayoutListener(() -> {
            decor.getWindowVisibleDisplayFrame(visible);
            decor.getLocationOnScreen(location);
            int covered = location[1] + decor.getHeight() - visible.bottom;
            // System bars already come through Slint's safe area. Report the
            // full bottom occlusion only for a docked keyboard.
            int bottom = covered > 80 * getResources().getDisplayMetrics().density ? covered : 0;
            if (bottom != keyboardBottom) {
                keyboardBottom = bottom;
                result(22, Integer.toString(bottom));
            }
        });
    }
    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        loginReturn(intent);
    }
    private void loginReturn(Intent intent) {
        if (intent == null || !Intent.ACTION_VIEW.equals(intent.getAction())) return;
        android.net.Uri uri = intent.getData();
        if (uri == null || !"threeyiddish".equals(uri.getScheme()) ||
            !"auth".equals(uri.getEncodedAuthority()) || !"/callback".equals(uri.getEncodedPath())) return;
        result(3, uri.toString());
        intent.setData(null);
    }
    @Override protected void onActivityResult(int request, int status, Intent data) {
        super.onActivityResult(request, status, data);
        if ((request == 16 || request == 24) && status == RESULT_OK && data != null) {
            org.json.JSONArray uris = new org.json.JSONArray();
            android.content.ClipData clips = data.getClipData();
            if (clips != null) {
                for (int i = 0; i < clips.getItemCount(); i++) {
                    android.net.Uri uri = clips.getItemAt(i).getUri();
                    if (uri != null) uris.put(uri.toString());
                }
            } else if (data.getData() != null) {
                uris.put(data.getDataString());
            }
            result(request, uris.toString());
            return;
        }
        result(request, status == RESULT_OK && data != null ? data.getDataString() : null);
    }
    @Override public void onRequestPermissionsResult(int request, String[] names, int[] grants) {
        super.onRequestPermissionsResult(request, names, grants);
        if (request != 4 || grants.length != 1) {
            result(request, null);
            return;
        }
        boolean granted = grants[0] == android.content.pm.PackageManager.PERMISSION_GRANTED;
        result(request, granted ? "granted" :
            shouldShowRequestPermissionRationale(android.Manifest.permission.RECORD_AUDIO)
                ? "denied" : "settings");
    }

    // Resolve only the package-managed native directory of our matching signed add-on.
    private String engineDirectory() {
        android.content.pm.PackageManager pm = getPackageManager();
        try {
            String id = getPackageName() + ".engine";
            android.content.pm.PackageInfo engine = pm.getPackageInfo(id, 0);
            if (pm.checkSignatures(getPackageName(), id) != android.content.pm.PackageManager.SIGNATURE_MATCH)
                return "untrusted";
            if (engine.getLongVersionCode() != pm.getPackageInfo(getPackageName(), 0).getLongVersionCode())
                return "mismatch";
            if (engine.applicationInfo == null || !engine.applicationInfo.enabled) return "";
            return engine.applicationInfo.nativeLibraryDir;
        } catch (android.content.pm.PackageManager.NameNotFoundException absent) {
            return "";
        }
    }

    // OS APIs without NDK equivalents. All flow state stays in Rust.
    public String bridge(int op, String arg) throws Exception {
        switch (op) {
            case 41:
                startActivity(new Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                    android.net.Uri.fromParts("package", getPackageName(), null)));
                break;
            case 40:
                runOnUiThread(() -> setModal("open".equals(arg)));
                return "";
            case 21: return getCacheDir().getAbsolutePath();
            case 18: return engineDirectory();
            case 42:
                startActivity(new Intent(android.app.DownloadManager.ACTION_VIEW_DOWNLOADS));
                break;
            case 19: return getFilesDir().getAbsolutePath();
            case 1: case 2: case 5: case 13: case 14: case 15: case 16: case 17: case 20: case 23: case 24: case 25: case 26: case 27: case 28: case 29: case 30: case 31: case 32: case 33:
                Intent pick = new Intent(op == 5 || op == 13 || op == 17 || op == 30 || op == 33 ? Intent.ACTION_CREATE_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType(op == 20 || op >= 25 ? "*/*" : op == 1 || op == 16 || op == 24 ? "audio/*" : op == 2 ? "application/zip" : op == 13 ? "audio/wav" : op >= 14 ? "application/json" : "text/plain");
                // Providers often classify audio-only WebM and Ogg by container.
                if (op == 1 || op == 16 || op == 24) {
                    pick.setType("*/*");
                    pick.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"audio/*", "video/webm", "application/ogg"});
                }
                if (op == 16 || op == 24) pick.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
                if (op == 33) {
                    pick.setType("application/octet-stream");
                    pick.putExtra(Intent.EXTRA_TITLE, arg);
                }
                if (op == 30) {
                    pick.setType("application/vnd.android.package-archive");
                    pick.putExtra(Intent.EXTRA_TITLE, arg);
                }
                if (op == 17) pick.putExtra(Intent.EXTRA_TITLE, arg);
                if (op == 13) pick.putExtra(Intent.EXTRA_TITLE, "3Yiddish.wav");
                if (op == 5) {
                    pick.putExtra(Intent.EXTRA_TITLE, arg);
                    if (arg.endsWith(".vtt")) pick.setType("text/vtt");
                    if (arg.endsWith(".srt")) pick.setType("application/x-subrip");
                    if (arg.endsWith(".md")) pick.setType("text/markdown");
                }
                startActivityForResult(pick, op);
                break;
            case 3:
                startActivity(new Intent(Intent.ACTION_VIEW, android.net.Uri.parse(arg)));
                break;
            case 4:
                String mic = android.Manifest.permission.RECORD_AUDIO;
                if (checkSelfPermission(mic) == 0) return "granted";
                runOnUiThread(() -> requestPermissions(new String[]{mic}, 4));
                break;
            case 6:
                getSystemService(android.content.ClipboardManager.class)
                    .setPrimaryClip(android.content.ClipData.newPlainText("3Yiddish", arg));
                break;
            case 7: case 8:
                try (android.os.ParcelFileDescriptor file = getContentResolver()
                        .openFileDescriptor(android.net.Uri.parse(arg), op == 7 ? "r" : "wt")) {
                    return Integer.toString(file.detachFd());
                }
            case 9:
                try (android.database.Cursor c = getContentResolver().query(android.net.Uri.parse(arg),
                        new String[]{android.provider.OpenableColumns.DISPLAY_NAME},null,null,null)) {
                    if (c != null && c.moveToFirst()) return c.getString(0);
                }
                break;
            case 10: case 11: case 12:
                return session(op, arg, false);
            case 34: case 35: case 36:
                return session(op - 24, arg, true);
        }
        return "";
    }

    private String session(int op, String value, boolean pending) throws Exception {
        android.content.SharedPreferences prefs = getSharedPreferences(pending ? "pending-login" : "worker", MODE_PRIVATE);
        if (op == 12) {
            if (!prefs.edit().clear().commit()) throw new java.io.IOException();
            return "";
        }
        String alias = pending ? "worker-pending-login" : "worker-session";
        if (op == 10 && !prefs.contains("token")) return "";
        java.security.KeyStore keys = java.security.KeyStore.getInstance("AndroidKeyStore");
        keys.load(null);
        if (!keys.containsAlias(alias) && op == 11) {
            javax.crypto.KeyGenerator gen = javax.crypto.KeyGenerator.getInstance("AES", "AndroidKeyStore");
            gen.init(new android.security.keystore.KeyGenParameterSpec.Builder(alias,
                android.security.keystore.KeyProperties.PURPOSE_ENCRYPT | android.security.keystore.KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(256).setBlockModes("GCM").setEncryptionPaddings("NoPadding").build());
            gen.generateKey();
        }
        java.security.Key key = keys.getKey(alias,null);
        javax.crypto.Cipher cipher = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding");
        if (op == 10) {
            cipher.init(javax.crypto.Cipher.DECRYPT_MODE,key,new javax.crypto.spec.GCMParameterSpec(128,
                java.util.Base64.getDecoder().decode(prefs.getString("iv",""))));
            return new String(cipher.doFinal(java.util.Base64.getDecoder().decode(prefs.getString("token",""))), "UTF-8");
        }
        cipher.init(javax.crypto.Cipher.ENCRYPT_MODE,key);
        byte[] encrypted = cipher.doFinal(value.getBytes("UTF-8"));
        if (!prefs.edit().putString("iv",java.util.Base64.getEncoder().encodeToString(cipher.getIV()))
            .putString("token",java.util.Base64.getEncoder().encodeToString(encrypted)).commit())
            throw new java.io.IOException();
        return "";
    }
}
