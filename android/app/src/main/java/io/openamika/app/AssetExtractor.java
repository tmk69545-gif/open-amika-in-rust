package io.openamika.app;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.AssetManager;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/**
 * Extracts clean OpenAmika static UI, templates, and manifests from APK assets
 * into the app's private writable root directory while preserving user data.
 */
final class AssetExtractor {
    private static final String PREFS = "openamika_android";
    private static final String KEY_EXTRACTED_VERSION = "extracted_version_code";
    private static final String ASSET_PREFIX = "openamika/";
    private static final String MANIFEST_ASSET = "openamika/asset_manifest.txt";

    // Files that hold user-editable settings, provider configs, or persona edits.
    // Only seed them when absent so upgrades never wipe user configuration.
    private static final Set<String> PRESERVE_IF_EXISTS = new HashSet<>(Arrays.asList(
            "config/build_f.json",
            "config/llm_roles.json",
            "config/word_replace.json",
            "brain/scenes.json",
            "brain/例子.txt",
            "brain/思考.txt",
            "brain/表层.txt",
            "settings.json",
            "brain/.env"
    ));

    private AssetExtractor() {
    }

    static File runtimeRoot(Context context) {
        return new File(context.getFilesDir(), "openamika");
    }

    static File homeDir(Context context) {
        File dir = new File(context.getFilesDir(), "home");
        if (!dir.exists()) {
            //noinspection ResultOfMethodCallIgnored
            dir.mkdirs();
        }
        return dir;
    }

    static File logFile(Context context) {
        File logsDir = new File(runtimeRoot(context), "logs");
        if (!logsDir.exists()) {
            //noinspection ResultOfMethodCallIgnored
            logsDir.mkdirs();
        }
        return new File(logsDir, "android-launcher.log");
    }

    static boolean hasLive2dModel(File root) {
        File modelsDir = new File(root, "avatar/models");
        File[] children = modelsDir.listFiles();
        if (children == null) {
            return false;
        }
        for (File child : children) {
            if (!child.isDirectory()) {
                continue;
            }
            File[] files = child.listFiles();
            if (files == null) {
                continue;
            }
            for (File f : files) {
                if (f.getName().endsWith(".model3.json")) {
                    return true;
                }
            }
        }
        return false;
    }

    interface ProgressListener {
        void onProgress(int done, int total, String currentFile);
    }

    static void ensureExtracted(Context context, int versionCode) throws IOException {
        ensureExtracted(context, versionCode, null);
    }

    static void ensureExtracted(Context context, int versionCode, ProgressListener listener) throws IOException {
        File root = runtimeRoot(context);
        if (!root.exists() && !root.mkdirs()) {
            throw new IOException("Could not create runtime directory: " + root.getAbsolutePath());
        }
        new File(root, "logs").mkdirs();
        new File(root, "avatar/models").mkdirs();
        new File(root, "memory_f").mkdirs();

        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        int previous = prefs.getInt(KEY_EXTRACTED_VERSION, -1);
        boolean sentinelOk = new File(root, "ui/use.html").isFile()
                && new File(root, "settings.example.json").isFile()
                && new File(root, ".env.example").isFile()
                && new File(root, "scripts/OpenAmika_Free_GPU_Voice.ipynb").isFile();
        if (previous == versionCode && sentinelOk) {
            return;
        }

        AssetManager am = context.getAssets();
        List<String> entries = new ArrayList<>();
        try (InputStream listIn = am.open(MANIFEST_ASSET);
             BufferedReader reader = new BufferedReader(new InputStreamReader(listIn, StandardCharsets.UTF_8))) {
            String line;
            while ((line = reader.readLine()) != null) {
                line = line.trim();
                if (!line.isEmpty() && !line.contains("..")) {
                    entries.add(line);
                }
            }
        }

        byte[] buffer = new byte[32 * 1024];
        int total = entries.size();
        int done = 0;
        for (String line : entries) {
            done++;
            int sep = line.indexOf('|');
            String assetRel = sep >= 0 ? line.substring(0, sep) : line;
            String dstRel = sep >= 0 ? line.substring(sep + 1) : line;
            File dst = new File(root, dstRel);
            if (PRESERVE_IF_EXISTS.contains(dstRel) && dst.isFile()) {
                continue;
            }
            // Keep upgrades fast: skip pre-bundled Live2D avatar and offline TTS model files already extracted.
            if ((dstRel.startsWith("avatar/models/") || dstRel.startsWith("tts/")) && dst.isFile() && dst.length() > 0) {
                continue;
            }
            if (listener != null && (done == 1 || done == total || done % 15 == 0)) {
                listener.onProgress(done, total, dstRel);
            }
            File parent = dst.getParentFile();
            if (parent != null && !parent.exists() && !parent.mkdirs()) {
                throw new IOException("Could not create directory: " + parent.getAbsolutePath());
            }
            try (InputStream in = am.open(ASSET_PREFIX + assetRel);
                 FileOutputStream out = new FileOutputStream(dst)) {
                int n;
                while ((n = in.read(buffer)) >= 0) {
                    out.write(buffer, 0, n);
                }
            }
        }

        prefs.edit().putInt(KEY_EXTRACTED_VERSION, versionCode).apply();
    }
}
