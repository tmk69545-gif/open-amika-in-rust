package io.openamika.app;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ContentValues;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Message;
import android.provider.MediaStore;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.WindowInsets;
import android.webkit.ConsoleMessage;
import android.webkit.PermissionRequest;
import android.webkit.URLUtil;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONObject;

import java.io.BufferedInputStream;
import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

/**
 * Main Android shell hosting OpenAmika's pure-Rust local server in a foreground
 * service and rendering the OpenAmika UI inside a hardware-accelerated WebView.
 */
public final class MainActivity extends Activity implements AmikaRuntimeService.StatusListener {
    private static final String TAG = "OpenAmika";
    private static final int REQ_MEDIA_PERMS = 4001;
    private static final int REQ_NOTIF_PERM = 4002;
    private static final int BG_COLOR = Color.parseColor("#0E0A12");
    private static final int CARD_COLOR = Color.parseColor("#181220");
    private static final int ACCENT_COLOR = Color.parseColor("#E87AA4");
    private static final int TEXT_PRIMARY = Color.parseColor("#F3EEF6");
    private static final int TEXT_MUTED = Color.parseColor("#A799B3");

    private FrameLayout rootLayout;
    private WebView webView;
    private AmikaTtsBridge ttsBridge;
    private AmikaModelsBridge modelsBridge;

    private LinearLayout overlay;
    private TextView statusTitle;
    private TextView statusDetail;
    private ProgressBar progressBar;
    private LinearLayout buttonRow;
    private Button primaryBtn;
    private Button secondaryBtn;
    private TextView logView;

    private PermissionRequest pendingWebPermission;
    private boolean webLoaded = false;
    private boolean avatarPromptDismissed = false;
    private boolean downloadingAvatar = false;

    @SuppressLint("SetJavaScriptEnabled")
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        rootLayout = new FrameLayout(this);
        rootLayout.setBackgroundColor(BG_COLOR);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            rootLayout.setFitsSystemWindows(false);
            rootLayout.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets bars = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.ime());
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                return WindowInsets.CONSUMED;
            });
        } else {
            rootLayout.setFitsSystemWindows(true);
        }

        webView = new WebView(this);
        webView.setBackgroundColor(BG_COLOR);
        configureWebView(webView);
        rootLayout.addView(webView, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
        ));

        buildOverlay();
        rootLayout.addView(overlay, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
        ));

        setContentView(rootLayout);

        ttsBridge = new AmikaTtsBridge(this, webView);
        webView.addJavascriptInterface(ttsBridge, "AndroidTTS");
        modelsBridge = new AmikaModelsBridge(this);
        webView.addJavascriptInterface(modelsBridge, "AndroidModels");

        maybeRequestNotificationPermission();
        AmikaRuntimeService.addListener(this);
        bootstrapAndLaunch();
    }

    private void buildOverlay() {
        overlay = new LinearLayout(this);
        overlay.setOrientation(LinearLayout.VERTICAL);
        overlay.setGravity(Gravity.CENTER);
        GradientDrawable auroraBg = new GradientDrawable(
                GradientDrawable.Orientation.TL_BR,
                new int[]{Color.parseColor("#180C22"), Color.parseColor("#0B0711"), Color.parseColor("#141226")}
        );
        overlay.setBackground(auroraBg);
        int pad = dp(24);
        overlay.setPadding(pad, pad, pad, pad);

        LinearLayout card = new LinearLayout(this);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setGravity(Gravity.CENTER_HORIZONTAL);
        card.setPadding(dp(24), dp(28), dp(24), dp(26));
        GradientDrawable bg = new GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                new int[]{Color.parseColor("#CC261831"), Color.parseColor("#B8160F1F")}
        );
        bg.setCornerRadius(dp(28));
        bg.setStroke(dp(1), Color.parseColor("#47FFFFFF"));
        card.setBackground(bg);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            card.setElevation(dp(16));
        }

        TextView brand = new TextView(this);
        brand.setText("OpenAmika");
        brand.setTextColor(Color.parseColor("#F5D0E6"));
        brand.setTextSize(TypedValue.COMPLEX_UNIT_SP, 30);
        brand.setTypeface(Typeface.SERIF, Typeface.ITALIC);
        brand.setGravity(Gravity.CENTER);
        card.addView(brand);

        statusTitle = new TextView(this);
        statusTitle.setText("Preparing local runtime...");
        statusTitle.setTextColor(TEXT_PRIMARY);
        statusTitle.setTextSize(TypedValue.COMPLEX_UNIT_SP, 17);
        statusTitle.setTypeface(Typeface.DEFAULT_BOLD);
        statusTitle.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams titleLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        titleLp.topMargin = dp(10);
        card.addView(statusTitle, titleLp);

        statusDetail = new TextView(this);
        statusDetail.setText("Extracting UI templates and starting pure-Rust server.");
        statusDetail.setTextColor(TEXT_MUTED);
        statusDetail.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
        statusDetail.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams detailLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        detailLp.topMargin = dp(8);
        card.addView(statusDetail, detailLp);

        progressBar = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        progressBar.setIndeterminate(true);
        LinearLayout.LayoutParams pbLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, dp(6));
        pbLp.topMargin = dp(18);
        card.addView(progressBar, pbLp);

        buttonRow = new LinearLayout(this);
        buttonRow.setOrientation(LinearLayout.VERTICAL);
        buttonRow.setVisibility(View.GONE);
        LinearLayout.LayoutParams brLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        brLp.topMargin = dp(18);
        card.addView(buttonRow, brLp);

        primaryBtn = makeButton(true);
        secondaryBtn = makeButton(false);
        buttonRow.addView(primaryBtn, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
        LinearLayout.LayoutParams secLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        secLp.topMargin = dp(10);
        buttonRow.addView(secondaryBtn, secLp);

        ScrollView scroll = new ScrollView(this);
        logView = new TextView(this);
        logView.setTextColor(Color.parseColor("#D5C9E0"));
        logView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11);
        logView.setTypeface(Typeface.MONOSPACE);
        logView.setVisibility(View.GONE);
        scroll.addView(logView);
        LinearLayout.LayoutParams scrollLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, dp(160));
        scrollLp.topMargin = dp(12);
        card.addView(scroll, scrollLp);

        overlay.addView(card, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
    }

    private Button makeButton(boolean primary) {
        Button b = new Button(this);
        b.setAllCaps(false);
        b.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14.5f);
        b.setPadding(dp(18), dp(14), dp(18), dp(14));
        GradientDrawable d = new GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                primary
                        ? new int[]{Color.parseColor("#F2A8C9"), Color.parseColor("#C98EE0")}
                        : new int[]{Color.parseColor("#38FFFFFF"), Color.parseColor("#18FFFFFF")}
        );
        d.setCornerRadius(dp(999));
        if (primary) {
            d.setStroke(dp(1), Color.parseColor("#88FFFFFF"));
            b.setTextColor(Color.parseColor("#160A1C"));
            b.setTypeface(Typeface.DEFAULT_BOLD);
        } else {
            d.setStroke(dp(1), Color.parseColor("#44FFFFFF"));
            b.setTextColor(TEXT_PRIMARY);
        }
        b.setBackground(d);
        return b;
    }

    private void bootstrapAndLaunch() {
        new Thread(() -> {
            try {
                AssetExtractor.ensureExtracted(getApplicationContext(), getVersionCode(),
                        (done, total, currentFile) -> runOnUiThread(() -> {
                            if (currentFile.startsWith("avatar/models/")) {
                                statusTitle.setText("Preparing Amika avatar...");
                            } else if (currentFile.startsWith("tts/")) {
                                statusTitle.setText("Preparing offline neural voice...");
                            }
                            statusDetail.setText("Extracting files (" + done + " / " + total + ")...");
                        }));
                runOnUiThread(() -> {
                    statusTitle.setText("Starting OpenAmika...");
                    statusDetail.setText("Booting pure-Rust server on 127.0.0.1:53000...");
                    AmikaRuntimeService.startService(MainActivity.this);
                });
            } catch (IOException ex) {
                Log.e(TAG, "Asset extraction failed", ex);
                runOnUiThread(() -> showError("Could not extract app files", ex.getMessage()));
            }
        }, "openamika-bootstrap").start();
    }

    private int getVersionCode() {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                return (int) getPackageManager().getPackageInfo(getPackageName(), 0).getLongVersionCode();
            }
            //noinspection deprecation
            return getPackageManager().getPackageInfo(getPackageName(), 0).versionCode;
        } catch (PackageManager.NameNotFoundException ex) {
            return 1;
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private void configureWebView(WebView wv) {
        WebSettings s = wv.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setDatabaseEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        s.setSupportMultipleWindows(true);
        s.setLoadWithOverviewMode(true);
        s.setUseWideViewPort(true);
        s.setJavaScriptCanOpenWindowsAutomatically(false);
        s.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);

        wv.setLayerType(View.LAYER_TYPE_HARDWARE, null);

        wv.setDownloadListener((url, userAgent, contentDisposition, mimetype, contentLength) -> {
            if (url == null || url.isEmpty()) {
                return;
            }
            Uri uri = Uri.parse(url);
            if (isLocalUri(uri)) {
                downloadLocalFileToDownloads(url, contentDisposition, mimetype);
            } else {
                openExternal(uri);
            }
        });

        wv.setWebViewClient(new WebViewClient() {
            @Override
            public void onPageStarted(WebView view, String url, android.graphics.Bitmap favicon) {
                view.evaluateJavascript(AmikaTtsBridge.polyfillJs(), null);
                super.onPageStarted(view, url, favicon);
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                view.evaluateJavascript(AmikaTtsBridge.polyfillJs(), null);
                super.onPageFinished(view, url);
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri uri = request.getUrl();
                if (isLocalUri(uri)) {
                    return false;
                }
                openExternal(uri);
                return true;
            }
        });

        wv.setWebChromeClient(new WebChromeClient() {
            @Override
            public void onPermissionRequest(PermissionRequest request) {
                runOnUiThread(() -> handleWebPermissionRequest(request));
            }

            @Override
            public boolean onCreateWindow(WebView view, boolean isDialog, boolean isUserGesture, Message resultMsg) {
                WebView temp = new WebView(MainActivity.this);
                temp.setWebViewClient(new WebViewClient() {
                    @Override
                    public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest req) {
                        Uri u = req.getUrl();
                        if (isLocalUri(u)) {
                            webView.loadUrl(u.toString());
                        } else {
                            openExternal(u);
                        }
                        v.destroy();
                        return true;
                    }
                });
                WebView.WebViewTransport transport = (WebView.WebViewTransport) resultMsg.obj;
                transport.setWebView(temp);
                resultMsg.sendToTarget();
                return true;
            }

            @Override
            public boolean onConsoleMessage(ConsoleMessage consoleMessage) {
                if (consoleMessage.messageLevel() == ConsoleMessage.MessageLevel.ERROR) {
                    Log.e("OpenAmikaWeb", consoleMessage.message() + " (" + consoleMessage.sourceId() + ":" + consoleMessage.lineNumber() + ")");
                }
                return super.onConsoleMessage(consoleMessage);
            }
        });
    }

    private void handleWebPermissionRequest(PermissionRequest request) {
        String[] resources = request.getResources();
        List<String> needed = new ArrayList<>();
        for (String res : resources) {
            if (PermissionRequest.RESOURCE_AUDIO_CAPTURE.equals(res)
                    && checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
                needed.add(Manifest.permission.RECORD_AUDIO);
            } else if (PermissionRequest.RESOURCE_VIDEO_CAPTURE.equals(res)
                    && checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
                needed.add(Manifest.permission.CAMERA);
            }
        }
        if (needed.isEmpty()) {
            request.grant(resources);
            return;
        }
        if (pendingWebPermission != null) {
            pendingWebPermission.deny();
        }
        pendingWebPermission = request;
        requestPermissions(needed.toArray(new String[0]), REQ_MEDIA_PERMS);
    }

    private void maybeRequestNotificationPermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, REQ_NOTIF_PERM);
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        if (requestCode == REQ_MEDIA_PERMS && pendingWebPermission != null) {
            PermissionRequest req = pendingWebPermission;
            pendingWebPermission = null;
            List<String> grantedResources = new ArrayList<>();
            for (String res : req.getResources()) {
                if (PermissionRequest.RESOURCE_AUDIO_CAPTURE.equals(res)
                        && checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
                    grantedResources.add(res);
                } else if (PermissionRequest.RESOURCE_VIDEO_CAPTURE.equals(res)
                        && checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                    grantedResources.add(res);
                }
            }
            if (grantedResources.isEmpty()) {
                req.deny();
                Toast.makeText(this, "Mic / camera permission denied.", Toast.LENGTH_SHORT).show();
            } else {
                req.grant(grantedResources.toArray(new String[0]));
            }
            return;
        }
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
    }

    private static boolean isLocalUri(Uri uri) {
        if (uri == null || uri.getHost() == null) {
            return false;
        }
        String host = uri.getHost();
        return "127.0.0.1".equals(host) || "localhost".equals(host);
    }

    private void openExternal(Uri uri) {
        try {
            Intent i = new Intent(Intent.ACTION_VIEW, uri);
            startActivity(i);
        } catch (Exception ex) {
            Toast.makeText(this, "No browser found for " + uri, Toast.LENGTH_SHORT).show();
        }
    }

    @Override
    public void onStatus(AmikaRuntimeService.State state, String message) {
        runOnUiThread(() -> {
            if (downloadingAvatar) {
                return;
            }
            switch (state) {
                case STARTING:
                    if (!webLoaded) {
                        overlay.setVisibility(View.VISIBLE);
                        statusTitle.setText("Starting OpenAmika...");
                        statusDetail.setText(message);
                        progressBar.setVisibility(View.VISIBLE);
                        buttonRow.setVisibility(View.GONE);
                        logView.setVisibility(View.GONE);
                    }
                    break;
                case READY:
                    if (modelsBridge != null) {
                        modelsBridge.autoStartIfSaved();
                    }
                    if (!avatarPromptDismissed && !AssetExtractor.hasLive2dModel(AssetExtractor.runtimeRoot(this))) {
                        showAvatarDownloadPrompt();
                    } else {
                        loadUiIfNeeded();
                    }
                    break;
                case ERROR:
                    showError("Local server error", message);
                    break;
                case STOPPED:
                    if (!webLoaded) {
                        overlay.setVisibility(View.VISIBLE);
                        statusTitle.setText("OpenAmika stopped");
                        statusDetail.setText("Tap Start to launch the local engine.");
                        progressBar.setVisibility(View.GONE);
                        buttonRow.setVisibility(View.VISIBLE);
                        primaryBtn.setText("Start OpenAmika");
                        primaryBtn.setOnClickListener(v -> AmikaRuntimeService.startService(this));
                        secondaryBtn.setVisibility(View.GONE);
                    }
                    break;
            }
        });
    }

    private void showAvatarDownloadPrompt() {
        overlay.setVisibility(View.VISIBLE);
        statusTitle.setText("Download Amika Live2D Avatar?");
        statusDetail.setText(
                "Optional ~90 MB download under the MekaHime personal 18+ hobby license. "
                        + "By tapping Download you accept the license. Or skip to open Setup right away."
        );
        progressBar.setVisibility(View.GONE);
        buttonRow.setVisibility(View.VISIBLE);
        logView.setVisibility(View.GONE);
        primaryBtn.setEnabled(true);
        primaryBtn.setText("Accept 18+ License & Download (~90 MB)");
        primaryBtn.setOnClickListener(v -> startAvatarDownload());
        secondaryBtn.setVisibility(View.VISIBLE);
        secondaryBtn.setEnabled(true);
        secondaryBtn.setText("Skip for now · Open Amika");
        secondaryBtn.setOnClickListener(v -> {
            avatarPromptDismissed = true;
            loadUiIfNeeded();
        });
    }

    private void startAvatarDownload() {
        downloadingAvatar = true;
        statusTitle.setText("Downloading Live2D avatar...");
        statusDetail.setText("Connecting to Hugging Face (pure Rust · WebPKI TLS)...");
        progressBar.setVisibility(View.VISIBLE);
        buttonRow.setVisibility(View.GONE);
        logView.setVisibility(View.VISIBLE);
        logView.setText("");

        new Thread(() -> {
            File root = AssetExtractor.runtimeRoot(this);
            File scriptsBin = new File(getApplicationInfo().nativeLibraryDir, "libopenamika-scripts.so");
            try {
                ProcessBuilder pb = new ProcessBuilder(
                        scriptsBin.getAbsolutePath(),
                        "setup-tts",
                        "--root", root.getAbsolutePath(),
                        "--assets-only",
                        "--accept-voice-license"
                );
                pb.directory(root);
                pb.redirectErrorStream(true);
                Map<String, String> env = pb.environment();
                env.put("HOME", AssetExtractor.homeDir(this).getAbsolutePath());
                env.put("TMPDIR", getCacheDir().getAbsolutePath());
                Process p = pb.start();
                StringBuilder tail = new StringBuilder();
                try (BufferedReader r = new BufferedReader(
                        new InputStreamReader(p.getInputStream(), StandardCharsets.UTF_8))) {
                    String line;
                    while ((line = r.readLine()) != null) {
                        final String last = line;
                        if (tail.length() > 1800) {
                            tail.delete(0, tail.length() - 1200);
                        }
                        tail.append(line).append('\n');
                        final String snapshot = tail.toString();
                        runOnUiThread(() -> {
                            statusDetail.setText(last);
                            logView.setText(snapshot);
                        });
                    }
                }
                int code = p.waitFor();
                runOnUiThread(() -> {
                    downloadingAvatar = false;
                    if (code == 0 && AssetExtractor.hasLive2dModel(root)) {
                        avatarPromptDismissed = true;
                        Toast.makeText(this, "Live2D avatar installed!", Toast.LENGTH_SHORT).show();
                        loadUiIfNeeded();
                    } else {
                        statusTitle.setText("Avatar download interrupted");
                        statusDetail.setText("Exit code " + code + ". You can retry or continue to Setup.");
                        progressBar.setVisibility(View.GONE);
                        buttonRow.setVisibility(View.VISIBLE);
                        primaryBtn.setText("Retry Download");
                        primaryBtn.setOnClickListener(v -> startAvatarDownload());
                        secondaryBtn.setVisibility(View.VISIBLE);
                        secondaryBtn.setText("Continue to Setup");
                        secondaryBtn.setOnClickListener(v -> {
                            avatarPromptDismissed = true;
                            loadUiIfNeeded();
                        });
                    }
                });
            } catch (Exception ex) {
                runOnUiThread(() -> {
                    downloadingAvatar = false;
                    statusTitle.setText("Avatar download failed");
                    statusDetail.setText(String.valueOf(ex.getMessage()));
                    progressBar.setVisibility(View.GONE);
                    buttonRow.setVisibility(View.VISIBLE);
                    primaryBtn.setText("Retry Download");
                    primaryBtn.setOnClickListener(v -> startAvatarDownload());
                    secondaryBtn.setVisibility(View.VISIBLE);
                    secondaryBtn.setText("Continue to Setup");
                    secondaryBtn.setOnClickListener(v -> {
                        avatarPromptDismissed = true;
                        loadUiIfNeeded();
                    });
                });
            }
        }, "openamika-avatar-dl").start();
    }

    private void showError(String title, String message) {
        overlay.setVisibility(View.VISIBLE);
        statusTitle.setText(title);
        statusDetail.setText(message != null ? message : "Unknown error");
        progressBar.setVisibility(View.GONE);
        buttonRow.setVisibility(View.VISIBLE);
        primaryBtn.setText("Retry");
        primaryBtn.setOnClickListener(v -> {
            webLoaded = false;
            statusTitle.setText("Preparing local runtime...");
            statusDetail.setText("Verifying extracted files and restarting server...");
            progressBar.setVisibility(View.VISIBLE);
            buttonRow.setVisibility(View.GONE);
            logView.setVisibility(View.GONE);
            bootstrapAndLaunch();
        });
        secondaryBtn.setVisibility(View.VISIBLE);
        secondaryBtn.setText("Stop Server");
        secondaryBtn.setOnClickListener(v -> AmikaRuntimeService.stopService(this));
        String tail = readLogTail(AssetExtractor.logFile(this));
        if (!tail.isEmpty()) {
            logView.setVisibility(View.VISIBLE);
            logView.setText(tail);
        }
    }

    private void downloadLocalFileToDownloads(String urlStr, String contentDisposition, String mimetype) {
        String guessed = URLUtil.guessFileName(urlStr, contentDisposition, mimetype);
        if (urlStr.contains("colab-notebook") || guessed == null || guessed.isEmpty() || guessed.endsWith(".bin")) {
            guessed = "OpenAmika_Free_GPU_Voice.ipynb";
        }
        final String fileName = guessed.replaceAll("[\\\\/:*?\"<>|]", "_");
        final String safeMime = (mimetype != null && !mimetype.isEmpty() && !mimetype.equals("application/octet-stream"))
                ? mimetype
                : (fileName.endsWith(".ipynb") ? "application/x-ipynb+json" : "application/octet-stream");
        Toast.makeText(this, "Downloading " + fileName + "…", Toast.LENGTH_SHORT).show();
        new Thread(() -> {
            HttpURLConnection conn = null;
            try {
                conn = (HttpURLConnection) new URL(urlStr).openConnection();
                conn.setConnectTimeout(10_000);
                conn.setReadTimeout(20_000);
                int code = conn.getResponseCode();
                if (code != 200) {
                    throw new IOException("HTTP " + code);
                }
                try (InputStream in = new BufferedInputStream(conn.getInputStream())) {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                        ContentValues cv = new ContentValues();
                        cv.put(MediaStore.Downloads.DISPLAY_NAME, fileName);
                        cv.put(MediaStore.Downloads.MIME_TYPE, safeMime);
                        cv.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
                        cv.put(MediaStore.Downloads.IS_PENDING, 1);
                        Uri item = getContentResolver().insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, cv);
                        if (item == null) {
                            throw new IOException("Could not create file in Downloads");
                        }
                        try (OutputStream out = getContentResolver().openOutputStream(item)) {
                            if (out == null) {
                                throw new IOException("Could not open Downloads stream");
                            }
                            byte[] buf = new byte[16 * 1024];
                            int n;
                            while ((n = in.read(buf)) >= 0) {
                                out.write(buf, 0, n);
                            }
                        }
                        ContentValues done = new ContentValues();
                        done.put(MediaStore.Downloads.IS_PENDING, 0);
                        getContentResolver().update(item, done, null, null);
                    } else {
                        File dlDir = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS);
                        //noinspection ResultOfMethodCallIgnored
                        dlDir.mkdirs();
                        File dst = new File(dlDir, fileName);
                        try (OutputStream out = new FileOutputStream(dst)) {
                            byte[] buf = new byte[16 * 1024];
                            int n;
                            while ((n = in.read(buf)) >= 0) {
                                out.write(buf, 0, n);
                            }
                        }
                    }
                }
                runOnUiThread(() -> Toast.makeText(
                        this,
                        "Saved " + fileName + " to Downloads!",
                        Toast.LENGTH_LONG
                ).show());
            } catch (Exception ex) {
                Log.e(TAG, "Local download failed for " + urlStr, ex);
                runOnUiThread(() -> Toast.makeText(
                        this,
                        "Download failed: " + ex.getMessage(),
                        Toast.LENGTH_LONG
                ).show());
            } finally {
                if (conn != null) {
                    conn.disconnect();
                }
            }
        }, "openamika-local-dl").start();
    }

    private boolean isOnboarded() {
        File cfg = new File(AssetExtractor.runtimeRoot(this), "config/build_f.json");
        if (!cfg.isFile()) {
            return false;
        }
        try (FileInputStream in = new FileInputStream(cfg)) {
            byte[] data = new byte[(int) Math.min(cfg.length(), 64 * 1024)];
            int read = 0;
            int n;
            while (read < data.length && (n = in.read(data, read, data.length - read)) >= 0) {
                read += n;
            }
            JSONObject obj = new JSONObject(new String(data, 0, read, StandardCharsets.UTF_8));
            return obj.optBoolean("onboarded", false);
        } catch (Exception ex) {
            return false;
        }
    }

    private void loadUiIfNeeded() {
        overlay.setVisibility(View.GONE);
        if (!webLoaded) {
            webLoaded = true;
            // Single unified setup page on first launch; go straight to /use once onboarded.
            String target = isOnboarded() ? "/use" : "/setup";
            webView.loadUrl(AmikaRuntimeService.BASE_URL + target);
        }
    }

    private static String readLogTail(File f) {
        if (!f.isFile()) {
            return "";
        }
        try (BufferedReader r = new BufferedReader(
                new InputStreamReader(new FileInputStream(f), StandardCharsets.UTF_8))) {
            List<String> lines = new ArrayList<>();
            String line;
            while ((line = r.readLine()) != null) {
                lines.add(line);
                if (lines.size() > 35) {
                    lines.remove(0);
                }
            }
            StringBuilder sb = new StringBuilder();
            for (String l : lines) {
                sb.append(l).append('\n');
            }
            return sb.toString();
        } catch (IOException ex) {
            return "";
        }
    }

    private int dp(int value) {
        return (int) TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP, value, getResources().getDisplayMetrics());
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (webView != null && webView.canGoBack()) {
            webView.goBack();
        } else {
            moveTaskToBack(true);
        }
    }

    @Override
    protected void onDestroy() {
        AmikaRuntimeService.removeListener(this);
        if (modelsBridge != null) {
            modelsBridge.destroy();
            modelsBridge = null;
        }
        if (ttsBridge != null) {
            ttsBridge.destroy();
            ttsBridge = null;
        }
        if (webView != null) {
            webView.destroy();
            webView = null;
        }
        super.onDestroy();
    }
}
