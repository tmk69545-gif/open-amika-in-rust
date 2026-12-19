package io.openamika.app;

import android.content.Context;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.speech.tts.Voice;
import android.webkit.JavascriptInterface;
import android.webkit.WebView;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.Locale;
import java.util.Set;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Bridges WebView's missing `window.speechSynthesis` API to an embedded
 * offline `Sherpa-ONNX` Piper neural voice when bundled, falling back cleanly
 * to Android's built-in `TextToSpeech` engine.
 */
final class AmikaTtsBridge implements TextToSpeech.OnInitListener {
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final WebView webView;
    private final AtomicInteger pendingCount = new AtomicInteger(0);
    private final SherpaOfflineTts sherpaTts;
    private volatile boolean ready = false;
    private volatile boolean speaking = false;
    private TextToSpeech tts;

    AmikaTtsBridge(Context context, WebView webView) {
        this.webView = webView;
        this.sherpaTts = new SherpaOfflineTts(context);
        this.tts = new TextToSpeech(context.getApplicationContext(), this);
        this.sherpaTts.warmUpAsync(() -> mainHandler.post(() -> webView.evaluateJavascript(
                "if(window.__openamikaTtsNotifyVoices){window.__openamikaTtsNotifyVoices();}", null)));
    }

    @Override
    public void onInit(int status) {
        if (status != TextToSpeech.SUCCESS || tts == null) {
            return;
        }
        tts.setOnUtteranceProgressListener(new UtteranceProgressListener() {
            @Override
            public void onStart(String utteranceId) {
                speaking = true;
                emitEvent(utteranceId, "start");
            }

            @Override
            public void onDone(String utteranceId) {
                decrementPending();
                emitEvent(utteranceId, "end");
            }

            @Deprecated
            @Override
            public void onError(String utteranceId) {
                decrementPending();
                emitEvent(utteranceId, "error");
            }

            @Override
            public void onError(String utteranceId, int errorCode) {
                decrementPending();
                emitEvent(utteranceId, "error");
            }

            @Override
            public void onStop(String utteranceId, boolean interrupted) {
                decrementPending();
                emitEvent(utteranceId, "end");
            }
        });
        ready = true;
        mainHandler.post(() -> webView.evaluateJavascript(
                "if(window.__openamikaTtsNotifyVoices){window.__openamikaTtsNotifyVoices();}", null));
    }

    private void decrementPending() {
        int left = pendingCount.decrementAndGet();
        if (left <= 0) {
            pendingCount.set(0);
            speaking = false;
        }
    }

    private void emitEvent(String utteranceId, String kind) {
        String safeId = JSONObject.quote(utteranceId == null ? "" : utteranceId);
        String safeKind = JSONObject.quote(kind);
        mainHandler.post(() -> webView.evaluateJavascript(
                "if(window.__openamikaTtsEvent){window.__openamikaTtsEvent(" + safeId + "," + safeKind + ");}",
                null));
    }

    @JavascriptInterface
    public String getVoicesJson() {
        JSONArray arr = new JSONArray();
        try {
            if (sherpaTts.isAvailable()) {
                JSONObject neural = new JSONObject();
                neural.put("name", SherpaOfflineTts.VOICE_ID);
                neural.put("voiceURI", SherpaOfflineTts.VOICE_LABEL);
                neural.put("lang", "en-US");
                neural.put("localService", true);
                neural.put("default", true);
                arr.put(neural);
            }
            if (ready && tts != null) {
                Set<Voice> voices = tts.getVoices();
                if (voices != null) {
                    for (Voice v : voices) {
                        if (v == null) continue;
                        JSONObject obj = new JSONObject();
                        obj.put("name", v.getName());
                        obj.put("voiceURI", v.getName());
                        Locale loc = v.getLocale();
                        obj.put("lang", loc != null ? loc.toLanguageTag() : "en-US");
                        obj.put("localService", !v.isNetworkConnectionRequired());
                        obj.put("default", false);
                        arr.put(obj);
                    }
                }
            }
        } catch (Exception ignored) {
        }
        return arr.toString();
    }

    @JavascriptInterface
    public void speak(String id, String text, String lang, String voiceName, double rate, double pitch, double volume) {
        if (text == null || text.trim().isEmpty()) {
            emitEvent(id, "start");
            emitEvent(id, "end");
            return;
        }
        // Prefer embedded offline Sherpa-ONNX neural TTS whenever bundled & speaking English (or default).
        String normLang = lang == null ? "" : lang.trim().toLowerCase(Locale.ROOT);
        boolean sherpaEligible = sherpaTts.isAvailable()
                && (normLang.isEmpty() || normLang.startsWith("en") || SherpaOfflineTts.VOICE_ID.equals(voiceName));
        if (sherpaEligible) {
            pendingCount.incrementAndGet();
            boolean queued = sherpaTts.speak(id, text, rate, pitch, volume, new SherpaOfflineTts.Listener() {
                @Override
                public void onStart(String utteranceId) {
                    speaking = true;
                    emitEvent(utteranceId, "start");
                }

                @Override
                public void onEnd(String utteranceId) {
                    decrementPending();
                    emitEvent(utteranceId, "end");
                }

                @Override
                public void onError(String utteranceId) {
                    decrementPending();
                    emitEvent(utteranceId, "error");
                }
            });
            if (queued) {
                return;
            }
            decrementPending();
        }
        if (!ready || tts == null) {
            emitEvent(id, "error");
            return;
        }
        try {
            if (lang != null && !lang.trim().isEmpty()) {
                Locale loc = Locale.forLanguageTag(lang.trim());
                tts.setLanguage(loc);
            }
            if (voiceName != null && !voiceName.trim().isEmpty()) {
                Set<Voice> voices = tts.getVoices();
                if (voices != null) {
                    for (Voice v : voices) {
                        if (voiceName.equals(v.getName())) {
                            tts.setVoice(v);
                            break;
                        }
                    }
                }
            }
            float clampedRate = (float) Math.max(0.5, Math.min(2.0, rate > 0 ? rate : 1.0));
            float clampedPitch = (float) Math.max(0.5, Math.min(2.0, pitch > 0 ? pitch : 1.0));
            float clampedVol = (float) Math.max(0.0, Math.min(1.0, volume >= 0 ? volume : 1.0));
            tts.setSpeechRate(clampedRate);
            tts.setPitch(clampedPitch);
            Bundle params = new Bundle();
            params.putFloat(TextToSpeech.Engine.KEY_PARAM_VOLUME, clampedVol);
            pendingCount.incrementAndGet();
            int res = tts.speak(text, TextToSpeech.QUEUE_ADD, params, id);
            if (res != TextToSpeech.SUCCESS) {
                decrementPending();
                emitEvent(id, "error");
            }
        } catch (Exception ex) {
            decrementPending();
            emitEvent(id, "error");
        }
    }

    @JavascriptInterface
    public void cancel() {
        sherpaTts.cancel();
        if (tts != null) {
            try {
                tts.stop();
            } catch (Exception ignored) {
            }
        }
        pendingCount.set(0);
        speaking = false;
    }

    @JavascriptInterface
    public boolean isSpeaking() {
        return speaking || sherpaTts.isSpeaking() || (tts != null && tts.isSpeaking());
    }

    @JavascriptInterface
    public boolean isPending() {
        return pendingCount.get() > 0;
    }

    void destroy() {
        sherpaTts.destroy();
        if (tts != null) {
            try {
                tts.stop();
                tts.shutdown();
            } catch (Exception ignored) {
            }
            tts = null;
        }
    }

    static String polyfillJs() {
        return "(function(){"
                + "if(window.speechSynthesis && typeof window.speechSynthesis.speak==='function') return;"
                + "if(!window.AndroidTTS) return;"
                + "var seq=0, map={}, listeners={voiceschanged:[]};"
                + "function fire(ev){var list=listeners[ev]||[];for(var i=0;i<list.length;i++){try{list[i]();}catch(_){}}}"
                + "window.__openamikaTtsNotifyVoices=function(){fire('voiceschanged');};"
                + "window.__openamikaTtsEvent=function(id,kind){"
                + "  var u=map[id]; if(!u) return;"
                + "  if(kind==='start'){ if(typeof u.onstart==='function') u.onstart({}); }"
                + "  else if(kind==='end'){ delete map[id]; if(typeof u.onend==='function') u.onend({}); }"
                + "  else if(kind==='error'){ delete map[id]; if(typeof u.onerror==='function') u.onerror({}); }"
                + "};"
                + "window.SpeechSynthesisUtterance=function(text){"
                + "  this.text=text||''; this.lang=''; this.voice=null; this.rate=1; this.pitch=1; this.volume=1;"
                + "  this.onstart=null; this.onend=null; this.onerror=null;"
                + "};"
                + "window.speechSynthesis={"
                + "  get speaking(){try{return !!window.AndroidTTS.isSpeaking();}catch(_){return false;}},"
                + "  get pending(){try{return !!window.AndroidTTS.isPending();}catch(_){return false;}},"
                + "  paused:false,"
                + "  getVoices:function(){try{return JSON.parse(window.AndroidTTS.getVoicesJson()||'[]');}catch(_){return [];}},"
                + "  addEventListener:function(ev,fn){if(!listeners[ev])listeners[ev]=[];listeners[ev].push(fn);},"
                + "  removeEventListener:function(ev,fn){if(!listeners[ev])return;listeners[ev]=listeners[ev].filter(function(f){return f!==fn;});},"
                + "  cancel:function(){map={};try{window.AndroidTTS.cancel();}catch(_){}},"
                + "  speak:function(u){"
                + "    if(!u) return; var id='u'+(++seq); map[id]=u;"
                + "    var vname=(u.voice&&u.voice.name)?String(u.voice.name):'';"
                + "    try{window.AndroidTTS.speak(id,String(u.text||''),String(u.lang||''),vname,Number(u.rate||1),Number(u.pitch||1),u.volume===undefined?1:Number(u.volume));}"
                + "    catch(_){window.__openamikaTtsEvent(id,'error');}"
                + "  }"
                + "};"
                + "})();";
    }
}
