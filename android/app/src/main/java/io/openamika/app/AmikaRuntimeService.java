package io.openamika.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.PrintWriter;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArraySet;

/**
 * Foreground service hosting the bundled pure-Rust `libopenamika.so` runtime so
 * local chat, memory, and setup APIs keep answering when switching apps briefly.
 */
public final class AmikaRuntimeService extends Service {
    public static final String ACTION_START = "io.openamika.app.ACTION_START";
    public static final String ACTION_STOP = "io.openamika.app.ACTION_STOP";
    public static final String BASE_URL = "http://127.0.0.1:53000";

    private static final String CHANNEL_ID = "openamika_runtime";
    private static final int NOTIFICATION_ID = 1001;

    public interface StatusListener {
        void onStatus(State state, String message);
    }

    public enum State {
        STOPPED,
        STARTING,
        READY,
        ERROR
    }

    private static volatile State currentState = State.STOPPED;
    private static volatile String currentMessage = "Stopped";
    private static final CopyOnWriteArraySet<StatusListener> LISTENERS = new CopyOnWriteArraySet<>();

    private volatile Process runtimeProcess;
    private volatile boolean stopping = false;
    private Thread supervisorThread;

    public static void addListener(StatusListener listener) {
        LISTENERS.add(listener);
        listener.onStatus(currentState, currentMessage);
    }

    public static void removeListener(StatusListener listener) {
        LISTENERS.remove(listener);
    }

    public static State state() {
        return currentState;
    }

    public static void startService(Context context) {
        Intent intent = new Intent(context, AmikaRuntimeService.class);
        intent.setAction(ACTION_START);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            context.startForegroundService(intent);
        } else {
            context.startService(intent);
        }
    }

    public static void stopService(Context context) {
        Intent intent = new Intent(context, AmikaRuntimeService.class);
        intent.setAction(ACTION_STOP);
        context.startService(intent);
    }

    private static void publish(State state, String message) {
        currentState = state;
        currentMessage = message;
        for (StatusListener l : LISTENERS) {
            l.onStatus(state, message);
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        ensureChannel();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent != null ? intent.getAction() : ACTION_START;
        if (ACTION_STOP.equals(action)) {
            shutdownProcess();
            stopForeground(STOP_FOREGROUND_REMOVE);
            stopSelf();
            return START_NOT_STICKY;
        }

        startInForeground("Starting local Rust server...");
        Process alive = runtimeProcess;
        if (alive != null && alive.isAlive()) {
            // Never perform network I/O on the main thread (fixes NetworkOnMainThreadException).
            new Thread(() -> {
                if (isHealthy()) {
                    publish(State.READY, "OpenAmika is running locally.");
                    updateNotification("Running locally at 127.0.0.1:53000");
                }
            }, "openamika-health-check").start();
            return START_STICKY;
        }
        startRuntimeThread();
        return START_STICKY;
    }

    private void startInForeground(String statusText) {
        Notification notification = buildNotification(statusText);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } else {
            startForeground(NOTIFICATION_ID, notification);
        }
    }

    private void ensureChannel() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            return;
        }
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm == null) {
            return;
        }
        NotificationChannel ch = new NotificationChannel(
                CHANNEL_ID,
                "OpenAmika Local Runtime",
                NotificationManager.IMPORTANCE_LOW
        );
        ch.setDescription("Keeps OpenAmika's local pure-Rust server running.");
        ch.setShowBadge(false);
        nm.createNotificationChannel(ch);
    }

    private Notification buildNotification(String text) {
        Intent openIntent = new Intent(this, MainActivity.class);
        openIntent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent openPending = PendingIntent.getActivity(
                this,
                0,
                openIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        Intent stopIntent = new Intent(this, AmikaRuntimeService.class);
        stopIntent.setAction(ACTION_STOP);
        PendingIntent stopPending = PendingIntent.getService(
                this,
                1,
                stopIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        Notification.Builder builder = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? new Notification.Builder(this, CHANNEL_ID)
                : new Notification.Builder(this);

        return builder
                .setSmallIcon(R.mipmap.ic_launcher)
                .setContentTitle("OpenAmika")
                .setContentText(text)
                .setContentIntent(openPending)
                .setOngoing(true)
                .addAction(new Notification.Action.Builder(null, "Stop", stopPending).build())
                .build();
    }

    private void updateNotification(String text) {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            nm.notify(NOTIFICATION_ID, buildNotification(text));
        }
    }

    private synchronized void startRuntimeThread() {
        if (supervisorThread != null && supervisorThread.isAlive()) {
            return;
        }
        stopping = false;
        publish(State.STARTING, "Starting OpenAmika engine...");
        supervisorThread = new Thread(this::runServerLoop, "openamika-runtime");
        supervisorThread.start();
    }

    private void runServerLoop() {
        File root = AssetExtractor.runtimeRoot(this);
        File bin = new File(getApplicationInfo().nativeLibraryDir, "libopenamika.so");
        File logFile = AssetExtractor.logFile(this);

        if (!bin.exists()) {
            publish(State.ERROR, "Bundled binary missing: " + bin.getAbsolutePath());
            updateNotification("Startup error: binary missing");
            return;
        }

        if (isHealthy()) {
            publish(State.READY, "OpenAmika is ready.");
            updateNotification("Running locally at 127.0.0.1:53000");
            return;
        }

        try {
            ProcessBuilder pb = new ProcessBuilder(
                    bin.getAbsolutePath(),
                    "--root", root.getAbsolutePath(),
                    "--no-browser"
            );
            pb.directory(root);
            pb.redirectErrorStream(true);
            Map<String, String> env = pb.environment();
            env.put("HOME", AssetExtractor.homeDir(this).getAbsolutePath());
            env.put("TMPDIR", getCacheDir().getAbsolutePath());
            env.put("XDG_CACHE_HOME", getCacheDir().getAbsolutePath());
            env.put("PWD", root.getAbsolutePath());

            Process proc = pb.start();
            runtimeProcess = proc;

            Thread logger = new Thread(() -> streamLogs(proc, logFile), "openamika-log");
            logger.setDaemon(true);
            logger.start();

            long deadline = System.currentTimeMillis() + 30_000L;
            boolean ready = false;
            while (!stopping && proc.isAlive() && System.currentTimeMillis() < deadline) {
                if (isHealthy()) {
                    ready = true;
                    break;
                }
                Thread.sleep(250L);
            }

            if (ready) {
                publish(State.READY, "OpenAmika is ready.");
                updateNotification("Running locally at 127.0.0.1:53000");
                int code = proc.waitFor();
                if (!stopping) {
                    publish(State.ERROR, "Server exited unexpectedly (code " + code + ").");
                    updateNotification("Stopped (exit " + code + ")");
                }
            } else if (!stopping) {
                String msg = proc.isAlive()
                        ? "Server did not answer on port 53000 within 30s."
                        : "Server exited during startup (code " + proc.exitValue() + ").";
                publish(State.ERROR, msg);
                updateNotification(msg);
            }
        } catch (IOException | InterruptedException ex) {
            if (!stopping) {
                publish(State.ERROR, "Failed to launch engine: " + ex.getMessage());
                updateNotification("Failed to launch engine");
            }
            if (ex instanceof InterruptedException) {
                Thread.currentThread().interrupt();
            }
        } finally {
            runtimeProcess = null;
            if (stopping) {
                publish(State.STOPPED, "Stopped.");
            }
        }
    }

    private void streamLogs(Process proc, File logFile) {
        try (BufferedReader reader = new BufferedReader(
                new InputStreamReader(proc.getInputStream(), StandardCharsets.UTF_8));
             PrintWriter writer = new PrintWriter(new FileOutputStream(logFile, false), true, StandardCharsets.UTF_8)) {
            String line;
            int lines = 0;
            while ((line = reader.readLine()) != null) {
                if (lines < 5000) {
                    writer.println(line);
                    lines++;
                }
            }
        } catch (IOException ignored) {
        }
    }

    private void shutdownProcess() {
        stopping = true;
        Process proc = runtimeProcess;
        if (proc != null) {
            proc.destroy();
            try {
                for (int i = 0; i < 15 && proc.isAlive(); i++) {
                    Thread.sleep(200L);
                }
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
            if (proc.isAlive()) {
                proc.destroyForcibly();
            }
            runtimeProcess = null;
        }
        publish(State.STOPPED, "Stopped.");
    }

    private static boolean isHealthy() {
        HttpURLConnection conn = null;
        try {
            URL url = new URL(BASE_URL + "/health");
            conn = (HttpURLConnection) url.openConnection();
            conn.setConnectTimeout(600);
            conn.setReadTimeout(600);
            conn.setRequestMethod("GET");
            return conn.getResponseCode() == 200;
        } catch (IOException ex) {
            return false;
        } finally {
            if (conn != null) {
                conn.disconnect();
            }
        }
    }

    @Override
    public void onDestroy() {
        shutdownProcess();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
