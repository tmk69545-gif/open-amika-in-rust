package io.openamika.app;

import android.content.Context;
import android.content.res.AssetManager;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.util.Log;

import java.io.File;
import java.lang.reflect.Constructor;
import java.lang.reflect.Method;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Pure-Java reflective bridge to an optional bundled `sherpa-onnx` v1.12.x
 * offline neural TTS engine (`libsherpa-onnx-jni.so` + `app/libs/sherpa-onnx.jar`)
 * and extracted Piper VITS voice files under `files/openamika/tts/`.
 *
 * Keeps slim local builds compiling with zero compile-time dependency on
 * `sherpa-onnx.jar`, while CI-built offline APKs speak 100% locally in-app
 * without requiring internet or Google TTS voice packs.
 */
final class SherpaOfflineTts {
    private static final String TAG = "OpenAmikaTTS";
    static final String VOICE_ID = "openamika-offline-neural-amy";
    static final String VOICE_LABEL = "Amika Offline Neural (Amy · Local · No Internet)";

    interface Listener {
        void onStart(String utteranceId);
        void onEnd(String utteranceId);
        void onError(String utteranceId);
    }

    private final Context context;
    private final File ttsDir;
    private final ExecutorService executor = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "openamika-sherpa-tts");
        t.setDaemon(true);
        return t;
    });
    private final AtomicInteger generationToken = new AtomicInteger(0);
    private final AtomicBoolean speaking = new AtomicBoolean(false);
    private volatile boolean initAttempted = false;
    private volatile boolean ready = false;
    private volatile Object ttsInstance = null;
    private volatile Method generateMethod = null;
    private volatile Method releaseMethod = null;
    private volatile Method getSamplesMethod = null;
    private volatile Method getSampleRateMethod = null;
    private volatile AudioTrack currentTrack = null;

    SherpaOfflineTts(Context context) {
        this.context = context.getApplicationContext();
        this.ttsDir = new File(AssetExtractor.runtimeRoot(this.context), "tts");
    }

    private File findOnnxModel() {
        if (!ttsDir.isDirectory()) {
            return null;
        }
        File[] files = ttsDir.listFiles();
        if (files == null) {
            return null;
        }
        for (File f : files) {
            if (f.isFile() && f.getName().endsWith(".onnx") && f.length() > 1_000_000L) {
                return f;
            }
        }
        return null;
    }

    private boolean hasNativeAndModel() {
        File model = findOnnxModel();
        File tokens = new File(ttsDir, "tokens.txt");
        if (model == null || !tokens.isFile()) {
            return false;
        }
        try {
            Class.forName("com.k2fsa.sherpa.onnx.OfflineTts");
            return true;
        } catch (Throwable ignored) {
            return false;
        }
    }

    boolean isAvailable() {
        return hasNativeAndModel();
    }

    boolean isReady() {
        return ready && ttsInstance != null;
    }

    boolean isSpeaking() {
        return speaking.get();
    }

    void warmUpAsync(Runnable onReady) {
        if (initAttempted || !hasNativeAndModel()) {
            return;
        }
        executor.execute(() -> {
            if (ensureInitialized() && onReady != null) {
                onReady.run();
            }
        });
    }

    private synchronized boolean ensureInitialized() {
        if (ready && ttsInstance != null) {
            return true;
        }
        if (initAttempted) {
            return false;
        }
        initAttempted = true;
        File model = findOnnxModel();
        File tokens = new File(ttsDir, "tokens.txt");
        File espeakDir = new File(ttsDir, "espeak-ng-data");
        if (model == null || !tokens.isFile()) {
            return false;
        }
        try {
            Class<?> vitsCls = Class.forName("com.k2fsa.sherpa.onnx.OfflineTtsVitsModelConfig");
            Class<?> modelCls = Class.forName("com.k2fsa.sherpa.onnx.OfflineTtsModelConfig");
            Class<?> cfgCls = Class.forName("com.k2fsa.sherpa.onnx.OfflineTtsConfig");
            Class<?> ttsCls = Class.forName("com.k2fsa.sherpa.onnx.OfflineTts");
            Class<?> audioCls = Class.forName("com.k2fsa.sherpa.onnx.GeneratedAudio");

            Object vits = vitsCls.getDeclaredConstructor().newInstance();
            vitsCls.getMethod("setModel", String.class).invoke(vits, model.getAbsolutePath());
            vitsCls.getMethod("setTokens", String.class).invoke(vits, tokens.getAbsolutePath());
            if (espeakDir.isDirectory()) {
                vitsCls.getMethod("setDataDir", String.class).invoke(vits, espeakDir.getAbsolutePath());
            }
            vitsCls.getMethod("setNoiseScale", float.class).invoke(vits, 0.667f);
            vitsCls.getMethod("setNoiseScaleW", float.class).invoke(vits, 0.8f);
            vitsCls.getMethod("setLengthScale", float.class).invoke(vits, 0.96f);

            int threads = Math.max(2, Math.min(4, Runtime.getRuntime().availableProcessors() / 2));
            Object modelCfg = modelCls.getDeclaredConstructor().newInstance();
            modelCls.getMethod("setVits", vitsCls).invoke(modelCfg, vits);
            modelCls.getMethod("setNumThreads", int.class).invoke(modelCfg, threads);
            modelCls.getMethod("setDebug", boolean.class).invoke(modelCfg, false);
            modelCls.getMethod("setProvider", String.class).invoke(modelCfg, "cpu");

            Object cfg = cfgCls.getDeclaredConstructor().newInstance();
            cfgCls.getMethod("setModel", modelCls).invoke(cfg, modelCfg);
            cfgCls.getMethod("setMaxNumSentences", int.class).invoke(cfg, 1);

            Constructor<?> ctor = ttsCls.getConstructor(AssetManager.class, cfgCls);
            Object instance = ctor.newInstance(null, cfg);

            generateMethod = ttsCls.getMethod("generate", String.class, int.class, float.class);
            releaseMethod = ttsCls.getMethod("release");
            getSamplesMethod = audioCls.getMethod("getSamples");
            getSampleRateMethod = audioCls.getMethod("getSampleRate");
            ttsInstance = instance;
            ready = true;
            Log.i(TAG, "Initialized offline Sherpa-ONNX TTS: " + model.getName());
            return true;
        } catch (Throwable ex) {
            Log.e(TAG, "Failed to initialize Sherpa-ONNX offline TTS", ex);
            ready = false;
            ttsInstance = null;
            return false;
        }
    }

    boolean speak(String utteranceId, String text, double rate, double pitch, double volume, Listener listener) {
        if (!hasNativeAndModel()) {
            return false;
        }
        final int token = generationToken.get();
        final String clean = text == null ? "" : text.trim();
        if (clean.isEmpty()) {
            listener.onStart(utteranceId);
            listener.onEnd(utteranceId);
            return true;
        }
        executor.execute(() -> {
            if (token != generationToken.get()) {
                listener.onEnd(utteranceId);
                return;
            }
            if (!ensureInitialized()) {
                listener.onError(utteranceId);
                return;
            }
            AudioTrack track = null;
            try {
                // Keep bright, gentle anime pitch lift without sounding sped-up or robotic.
                float pitchLift = (float) Math.max(0.96, Math.min(1.10, pitch > 0 ? pitch : 1.05));
                float rawRate = (float) Math.max(0.70, Math.min(1.50, rate > 0 ? rate : 1.02));
                float synthSpeed = Math.max(0.72f, Math.min(1.45f, rawRate / pitchLift));

                Object audio = generateMethod.invoke(ttsInstance, clean, 0, synthSpeed);
                if (token != generationToken.get()) {
                    listener.onEnd(utteranceId);
                    return;
                }
                if (audio == null) {
                    listener.onError(utteranceId);
                    return;
                }
                float[] samples = (float[]) getSamplesMethod.invoke(audio);
                int baseRate = (Integer) getSampleRateMethod.invoke(audio);
                if (samples == null || samples.length == 0 || baseRate <= 0) {
                    listener.onError(utteranceId);
                    return;
                }
                int playRate = Math.max(8000, Math.min(48000, Math.round(baseRate * pitchLift)));
                float vol = (float) Math.max(0.0, Math.min(1.0, volume >= 0 ? volume : 1.0));
                short[] pcm = new short[samples.length];
                for (int i = 0; i < samples.length; i++) {
                    float s = samples[i] * vol;
                    if (s > 1.0f) s = 1.0f;
                    else if (s < -1.0f) s = -1.0f;
                    pcm[i] = (short) Math.round(s * 32767.0f);
                }

                int byteLen = pcm.length * 2;
                int minBuf = AudioTrack.getMinBufferSize(
                        playRate, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT);
                int bufSize = Math.max(minBuf, Math.min(byteLen, playRate * 2));
                track = new AudioTrack.Builder()
                        .setAudioAttributes(new AudioAttributes.Builder()
                                .setUsage(AudioAttributes.USAGE_ASSISTANT)
                                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                                .build())
                        .setAudioFormat(new AudioFormat.Builder()
                                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                                .setSampleRate(playRate)
                                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                                .build())
                        .setTransferMode(AudioTrack.MODE_STREAM)
                        .setBufferSizeInBytes(bufSize)
                        .build();

                currentTrack = track;
                speaking.set(true);
                listener.onStart(utteranceId);
                track.play();

                int offset = 0;
                int chunk = 2048;
                while (offset < pcm.length && token == generationToken.get()) {
                    int count = Math.min(chunk, pcm.length - offset);
                    int written = track.write(pcm, offset, count);
                    if (written <= 0) {
                        break;
                    }
                    offset += written;
                }
                listener.onEnd(utteranceId);
            } catch (Throwable ex) {
                Log.e(TAG, "Sherpa-ONNX synthesis error", ex);
                listener.onError(utteranceId);
            } finally {
                speaking.set(false);
                if (track != null) {
                    try {
                        track.stop();
                    } catch (Throwable ignored) {
                    }
                    try {
                        track.release();
                    } catch (Throwable ignored) {
                    }
                }
                if (currentTrack == track) {
                    currentTrack = null;
                }
            }
        });
        return true;
    }

    void cancel() {
        generationToken.incrementAndGet();
        AudioTrack t = currentTrack;
        if (t != null) {
            try {
                t.pause();
                t.flush();
                t.stop();
            } catch (Throwable ignored) {
            }
        }
        speaking.set(false);
    }

    void destroy() {
        cancel();
        executor.execute(() -> {
            Object inst = ttsInstance;
            ttsInstance = null;
            ready = false;
            if (inst != null && releaseMethod != null) {
                try {
                    releaseMethod.invoke(inst);
                } catch (Throwable ignored) {
                }
            }
        });
        executor.shutdown();
    }
}
