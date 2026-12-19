package io.openamika.app;

import android.app.ActivityManager;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.SharedPreferences;
import android.webkit.JavascriptInterface;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedInputStream;
import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Native Android GGUF mobile model download manager exposed to `/setup` as
 * `window.AndroidModels`. Downloads quantized mobile-friendly models directly
 * into app storage and launches an optional bundled `libllama-server.so`.
 */
final class AmikaModelsBridge {
    private static final int LOCAL_LLM_PORT = 8080;
    private static final String PREFS = "openamika_android";
    private static final String KEY_LAST_LOCAL_MODEL = "last_local_model_id";

    static final class ModelSpec {
        final String id;
        final String name;
        final String fileName;
        final String quant;
        final String ramHint;
        final String tag;
        final String ollamaCmd;
        final long approxBytes;
        final String url;

        ModelSpec(String id, String name, String fileName, String quant, String ramHint,
                  String tag, String ollamaCmd, long approxBytes, String url) {
            this.id = id;
            this.name = name;
            this.fileName = fileName;
            this.quant = quant;
            this.ramHint = ramHint;
            this.tag = tag;
            this.ollamaCmd = ollamaCmd;
            this.approxBytes = approxBytes;
            this.url = url;
        }
    }

    private static final List<ModelSpec> CATALOG = Arrays.asList(
            new ModelSpec(
                    "qwen2.5-0.5b",
                    "Qwen2.5 0.5B Instruct",
                    "Qwen2.5-0.5B-Instruct-Q4_K_M.gguf",
                    "Q4_K_M",
                    "4 GB+ RAM · Ultra-light",
                    "Fastest",
                    "ollama pull qwen2.5:0.5b",
                    491_000_000L,
                    "https://huggingface.co/bartowski/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/Qwen2.5-0.5B-Instruct-Q4_K_M.gguf?download=true"
            ),
            new ModelSpec(
                    "qwen2.5-1.5b",
                    "Qwen2.5 1.5B Instruct",
                    "Qwen2.5-1.5B-Instruct-Q4_K_M.gguf",
                    "Q4_K_M",
                    "6–8 GB RAM · Balanced",
                    "Recommended",
                    "ollama pull qwen2.5:1.5b",
                    986_000_000L,
                    "https://huggingface.co/bartowski/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/Qwen2.5-1.5B-Instruct-Q4_K_M.gguf?download=true"
            ),
            new ModelSpec(
                    "gemma-3-1b",
                    "Gemma 3 1B IT",
                    "google_gemma-3-1b-it-Q4_K_M.gguf",
                    "Q4_K_M",
                    "6 GB+ RAM · Natural chat",
                    "Compact",
                    "ollama pull gemma3:1b",
                    806_000_000L,
                    "https://huggingface.co/bartowski/google_gemma-3-1b-it-GGUF/resolve/main/google_gemma-3-1b-it-Q4_K_M.gguf?download=true"
            ),
            new ModelSpec(
                    "qwen2.5-3b",
                    "Qwen2.5 3B Instruct",
                    "Qwen2.5-3B-Instruct-Q4_K_M.gguf",
                    "Q4_K_M",
                    "8 GB+ RAM · Richer depth",
                    "Higher Quality",
                    "ollama pull qwen2.5:3b",
                    1_930_000_000L,
                    "https://huggingface.co/bartowski/Qwen2.5-3B-Instruct-GGUF/resolve/main/Qwen2.5-3B-Instruct-Q4_K_M.gguf?download=true"
            )
    );

    private final Context context;
    private final File modelsDir;
    private final AtomicBoolean cancelFlag = new AtomicBoolean(false);
    private volatile Thread downloadThread;
    private volatile String activeId = "";
    private volatile long downloadedBytes = 0L;
    private volatile long totalBytes = 0L;
    private volatile String state = "idle"; // idle | downloading | done | error | cancelled
    private volatile String lastError = "";
    private volatile Process llamaProcess;
    private volatile String runningModelId = "";
    private volatile String engineState = "stopped"; // stopped | starting | ready | error
    private volatile String engineError = "";

    AmikaModelsBridge(Context context) {
        this.context = context.getApplicationContext();
        this.modelsDir = new File(AssetExtractor.runtimeRoot(this.context), "models");
        if (!this.modelsDir.exists()) {
            //noinspection ResultOfMethodCallIgnored
            this.modelsDir.mkdirs();
        }
    }

    private ModelSpec find(String id) {
        for (ModelSpec m : CATALOG) {
            if (m.id.equals(id)) {
                return m;
            }
        }
        return null;
    }

    private File llamaBinary() {
        return new File(context.getApplicationInfo().nativeLibraryDir, "libllama-server.so");
    }

    @JavascriptInterface
    public String getStateJson() {
        JSONObject out = new JSONObject();
        try {
            ActivityManager am = (ActivityManager) context.getSystemService(Context.ACTIVITY_SERVICE);
            ActivityManager.MemoryInfo mi = new ActivityManager.MemoryInfo();
            if (am != null) {
                am.getMemoryInfo(mi);
            }
            long totalMb = mi.totalMem / (1024L * 1024L);
            long availMb = mi.availMem / (1024L * 1024L);
            String recId = totalMb >= 9200 ? "qwen2.5-3b" : totalMb >= 5600 ? "qwen2.5-1.5b" : "qwen2.5-0.5b";

            out.put("total_ram_mb", totalMb);
            out.put("avail_ram_mb", availMb);
            out.put("recommended_id", recId);
            out.put("models_dir", modelsDir.getAbsolutePath());
            boolean alive = llamaProcess != null && llamaProcess.isAlive();
            out.put("engine_bundled", llamaBinary().exists());
            out.put("engine_running", alive);
            out.put("engine_state", alive ? engineState : ("error".equals(engineState) ? "error" : "stopped"));
            out.put("engine_error", engineError);
            out.put("running_model_id", alive ? runningModelId : "");
            out.put("engine_url", "http://127.0.0.1:" + LOCAL_LLM_PORT + "/v1");
            out.put("download_state", state);
            out.put("active_id", activeId);
            out.put("downloaded_bytes", downloadedBytes);
            out.put("total_bytes", totalBytes);
            out.put("last_error", lastError);

            JSONArray arr = new JSONArray();
            int savedCount = 0;
            long savedBytes = 0L;
            java.util.Set<String> knownFiles = new java.util.HashSet<>();
            for (ModelSpec m : CATALOG) {
                knownFiles.add(m.fileName);
                File f = new File(modelsDir, m.fileName);
                boolean dl = f.isFile() && f.length() > 10_000_000L;
                long sz = f.isFile() ? f.length() : 0L;
                if (dl) {
                    savedCount++;
                    savedBytes += sz;
                }
                JSONObject obj = new JSONObject();
                obj.put("id", m.id);
                obj.put("name", m.name);
                obj.put("file_name", m.fileName);
                obj.put("quant", m.quant);
                obj.put("ram_hint", m.ramHint);
                obj.put("tag", m.tag);
                obj.put("ollama_cmd", m.ollamaCmd);
                obj.put("approx_bytes", m.approxBytes);
                obj.put("url", m.url);
                obj.put("downloaded", dl);
                obj.put("size_bytes", sz);
                obj.put("recommended", m.id.equals(recId));
                arr.put(obj);
            }
            // Detect any extra .gguf files dropped into modelsDir as well.
            File[] extras = modelsDir.listFiles();
            if (extras != null) {
                for (File f : extras) {
                    if (f.isFile() && f.getName().endsWith(".gguf") && !knownFiles.contains(f.getName()) && f.length() > 10_000_000L) {
                        savedCount++;
                        savedBytes += f.length();
                    }
                }
            }
            out.put("saved_count", savedCount);
            out.put("saved_bytes", savedBytes);
            out.put("models", arr);
        } catch (Exception ignored) {
        }
        return out.toString();
    }

    @JavascriptInterface
    public synchronized boolean startDownload(String id) {
        ModelSpec spec = find(id);
        if (spec == null) {
            return false;
        }
        if (downloadThread != null && downloadThread.isAlive()) {
            return false;
        }
        cancelFlag.set(false);
        activeId = spec.id;
        downloadedBytes = 0L;
        totalBytes = spec.approxBytes;
        state = "downloading";
        lastError = "";

        downloadThread = new Thread(() -> runDownload(spec), "openamika-gguf-dl");
        downloadThread.start();
        return true;
    }

    private void runDownload(ModelSpec spec) {
        File part = new File(modelsDir, spec.fileName + ".part");
        File dest = new File(modelsDir, spec.fileName);
        HttpURLConnection conn = null;
        try {
            String currentUrl = spec.url;
            int redirects = 0;
            while (true) {
                conn = (HttpURLConnection) new URL(currentUrl).openConnection();
                conn.setInstanceFollowRedirects(false);
                conn.setConnectTimeout(15_000);
                conn.setReadTimeout(30_000);
                conn.setRequestProperty("User-Agent", "OpenAmika-Android/1.1.5");
                int code = conn.getResponseCode();
                if ((code == 301 || code == 302 || code == 303 || code == 307 || code == 308) && redirects < 6) {
                    String loc = conn.getHeaderField("Location");
                    conn.disconnect();
                    if (loc == null || loc.isEmpty()) {
                        throw new IOException("Empty redirect location");
                    }
                    currentUrl = new URL(new URL(currentUrl), loc).toString();
                    redirects++;
                    continue;
                }
                if (code != 200) {
                    throw new IOException("HTTP " + code + " downloading model");
                }
                break;
            }
            long len = conn.getContentLengthLong();
            if (len > 0) {
                totalBytes = len;
            }
            byte[] buf = new byte[64 * 1024];
            long done = 0L;
            try (InputStream in = new BufferedInputStream(conn.getInputStream());
                 FileOutputStream out = new FileOutputStream(part, false)) {
                int n;
                while ((n = in.read(buf)) >= 0) {
                    if (cancelFlag.get()) {
                        //noinspection ResultOfMethodCallIgnored
                        part.delete();
                        state = "cancelled";
                        return;
                    }
                    out.write(buf, 0, n);
                    done += n;
                    downloadedBytes = done;
                }
            }
            if (dest.exists()) {
                //noinspection ResultOfMethodCallIgnored
                dest.delete();
            }
            if (!part.renameTo(dest)) {
                throw new IOException("Could not finalize downloaded file");
            }
            downloadedBytes = dest.length();
            state = "done";
        } catch (Exception ex) {
            //noinspection ResultOfMethodCallIgnored
            part.delete();
            lastError = String.valueOf(ex.getMessage());
            state = "error";
        } finally {
            if (conn != null) {
                conn.disconnect();
            }
        }
    }

    @JavascriptInterface
    public void cancelDownload() {
        cancelFlag.set(true);
    }

    @JavascriptInterface
    public boolean deleteModel(String id) {
        ModelSpec spec = find(id);
        if (spec == null) {
            return false;
        }
        if (id.equals(runningModelId)) {
            stopLocalEngine();
        }
        File f = new File(modelsDir, spec.fileName);
        File p = new File(modelsDir, spec.fileName + ".part");
        //noinspection ResultOfMethodCallIgnored
        p.delete();
        return !f.exists() || f.delete();
    }

    void autoStartIfSaved() {
        if (!llamaBinary().exists()) {
            return;
        }
        if (llamaProcess != null && llamaProcess.isAlive()) {
            return;
        }
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String savedId = prefs.getString(KEY_LAST_LOCAL_MODEL, "");
        if (savedId != null && !savedId.isEmpty()) {
            ModelSpec spec = find(savedId);
            if (spec != null && new File(modelsDir, spec.fileName).isFile()) {
                startLocalEngine(savedId);
            }
        }
    }

    @JavascriptInterface
    public String startLocalEngine(String id) {
        ModelSpec spec = find(id);
        if (spec == null) {
            return "Unknown model.";
        }
        File bin = llamaBinary();
        if (!bin.exists()) {
            return "On-device GGUF runner (libllama-server.so) is not bundled in this APK build. Use Free Groq (~0.3s) or Termux Ollama.";
        }
        File model = new File(modelsDir, spec.fileName);
        if (!model.isFile()) {
            return "Model file not downloaded yet.";
        }
        stopLocalEngine();
        engineState = "starting";
        engineError = "";
        runningModelId = id;
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY_LAST_LOCAL_MODEL, id)
                .apply();
        try {
            int threads = Math.max(2, Math.min(4, Runtime.getRuntime().availableProcessors() / 2));
            ProcessBuilder pb = new ProcessBuilder(
                    bin.getAbsolutePath(),
                    "-m", model.getAbsolutePath(),
                    "--host", "127.0.0.1",
                    "--port", String.valueOf(LOCAL_LLM_PORT),
                    "-c", "2048",
                    "-t", String.valueOf(threads),
                    "--alias", spec.id
            );
            pb.directory(modelsDir);
            pb.redirectErrorStream(true);
            pb.environment().put("LD_LIBRARY_PATH", context.getApplicationInfo().nativeLibraryDir);
            final Process proc = pb.start();
            llamaProcess = proc;

            // Drain process output to logs/llama-server.log so startup never blocks or hides errors.
            File logFile = new File(new File(AssetExtractor.runtimeRoot(context), "logs"), "llama-server.log");
            new Thread(() -> {
                try (BufferedReader r = new BufferedReader(new InputStreamReader(proc.getInputStream(), StandardCharsets.UTF_8));
                     FileOutputStream out = new FileOutputStream(logFile, false)) {
                    String line;
                    while ((line = r.readLine()) != null) {
                        out.write((line + "\n").getBytes(StandardCharsets.UTF_8));
                        out.flush();
                    }
                } catch (IOException ignored) {
                }
            }, "openamika-llama-log").start();

            // Wait for /health and automatically wire OpenAmika's 4 roles to 127.0.0.1:8080/v1.
            new Thread(() -> awaitReadyAndWire(proc, spec), "openamika-llama-wire").start();
            return "OK";
        } catch (IOException ex) {
            engineState = "error";
            engineError = ex.getMessage() != null ? ex.getMessage() : "start failed";
            runningModelId = "";
            return "Failed to start local model engine: " + engineError;
        }
    }

    private void awaitReadyAndWire(Process proc, ModelSpec spec) {
        long deadline = System.currentTimeMillis() + 45_000L;
        while (System.currentTimeMillis() < deadline) {
            if (!proc.isAlive() || llamaProcess != proc) {
                engineState = "error";
                engineError = "llama-server exited early (check logs/llama-server.log)";
                return;
            }
            if (httpOk("http://127.0.0.1:" + LOCAL_LLM_PORT + "/health")) {
                break;
            }
            try {
                Thread.sleep(600L);
            } catch (InterruptedException ignored) {
                return;
            }
        }
        if (!httpOk("http://127.0.0.1:" + LOCAL_LLM_PORT + "/health")) {
            engineState = "error";
            engineError = "Local model timed out waiting on 127.0.0.1:" + LOCAL_LLM_PORT;
            return;
        }
        try {
            String detectBody = new JSONObject()
                    .put("base_url", "http://127.0.0.1:" + LOCAL_LLM_PORT + "/v1")
                    .put("api_key", "local")
                    .toString();
            String detectResp = postLocalJson(
                    AmikaRuntimeService.BASE_URL + "/api/build_f/compat/detect",
                    "compat-detect",
                    detectBody
            );
            JSONObject d = new JSONObject(detectResp);
            String modelName = spec.id;
            JSONArray models = d.optJSONArray("models");
            if (models != null && models.length() > 0) {
                JSONObject first = models.optJSONObject(0);
                if (first != null && !first.optString("name", "").isEmpty()) {
                    modelName = first.optString("name");
                } else {
                    String s = models.optString(0, "");
                    if (!s.isEmpty()) modelName = s;
                }
            }
            String useBody = new JSONObject().put("model", modelName).toString();
            postLocalJson(
                    AmikaRuntimeService.BASE_URL + "/api/build_f/compat/use",
                    "compat-use",
                    useBody
            );
            engineState = "ready";
            engineError = "";
        } catch (Exception ex) {
            engineState = "ready";
            engineError = "Engine running on 127.0.0.1:" + LOCAL_LLM_PORT + " (auto-wire note: " + ex.getMessage() + ")";
        }
    }

    private static boolean httpOk(String urlStr) {
        HttpURLConnection conn = null;
        try {
            conn = (HttpURLConnection) new URL(urlStr).openConnection();
            conn.setConnectTimeout(1500);
            conn.setReadTimeout(1500);
            return conn.getResponseCode() == 200;
        } catch (Exception ignored) {
            return false;
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    private static String postLocalJson(String urlStr, String action, String body) throws IOException {
        HttpURLConnection conn = (HttpURLConnection) new URL(urlStr).openConnection();
        try {
            conn.setRequestMethod("POST");
            conn.setConnectTimeout(5000);
            conn.setReadTimeout(10_000);
            conn.setDoOutput(true);
            conn.setRequestProperty("Content-Type", "application/json");
            conn.setRequestProperty("Origin", AmikaRuntimeService.BASE_URL);
            conn.setRequestProperty("Sec-Fetch-Site", "same-origin");
            conn.setRequestProperty("X-Build-F-Action", action);
            try (OutputStream out = conn.getOutputStream()) {
                out.write(body.getBytes(StandardCharsets.UTF_8));
            }
            int code = conn.getResponseCode();
            InputStream in = code >= 400 ? conn.getErrorStream() : conn.getInputStream();
            StringBuilder sb = new StringBuilder();
            if (in != null) {
                try (BufferedReader r = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8))) {
                    String line;
                    while ((line = r.readLine()) != null) sb.append(line);
                }
            }
            if (code >= 400) {
                throw new IOException("HTTP " + code + ": " + sb);
            }
            return sb.toString();
        } finally {
            conn.disconnect();
        }
    }

    @JavascriptInterface
    public void stopLocalEngine() {
        Process p = llamaProcess;
        if (p != null) {
            p.destroy();
            llamaProcess = null;
        }
        runningModelId = "";
        engineState = "stopped";
        engineError = "";
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .edit()
                .remove(KEY_LAST_LOCAL_MODEL)
                .apply();
    }

    @JavascriptInterface
    public boolean copyText(String text) {
        try {
            ClipboardManager cm = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm == null) {
                return false;
            }
            cm.setPrimaryClip(ClipData.newPlainText("OpenAmika", text == null ? "" : text));
            return true;
        } catch (Exception ex) {
            return false;
        }
    }

    void destroy() {
        cancelFlag.set(true);
        // Stop the child process on teardown WITHOUT erasing last_local_model_id so it auto-starts next launch.
        Process p = llamaProcess;
        if (p != null) {
            p.destroy();
            llamaProcess = null;
        }
        runningModelId = "";
        engineState = "stopped";
    }
}
