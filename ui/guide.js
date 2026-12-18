/* OpenAmika — First-Time Free Setup Guide page (/guide). */
(function () {
  "use strict";
  const { nav, footer, toast, getJSON, postAction, el } = window.OA;
  nav("guide");
  footer();

  const $ = (id) => document.getElementById(id);

  function pill(level, title, detail) {
    return el(
      "div",
      { class: "guide-pill" },
      el("span", { class: "dot " + level }),
      el("div", { class: "meta" }, el("b", { text: title }), el("span", { text: detail }))
    );
  }

  async function refreshStatus() {
    try {
      const [g, ttsProbe, pre] = await Promise.all([
        getJSON("/api/guide/status"),
        getJSON("/api/tts_probe").catch(() => ({ ok: false })),
        getJSON("/api/preflight").catch(() => ({ summary: {} })),
      ]);

      const grid = $("guideStatusGrid");
      const brainOk = !!(g.compat_key_saved || g.openrouter_key_saved || g.ollama_models > 0);
      const brainDesc = g.compat_key_saved
        ? "OpenAI-compat key saved"
        : g.openrouter_key_saved
        ? "OpenRouter key saved"
        : g.ollama_models > 0
        ? `${g.ollama_models} Ollama model(s)`
        : "Paste a free API key below";

      const browserTtsOn = !!g.browser_tts;
      const ttsOk = !!ttsProbe.ok || browserTtsOn;
      const ttsDesc = (g.tts_url && ttsProbe.ok)
        ? `${ttsProbe.character || "Amika"} GPU online` + (browserTtsOn ? " + Instant fallback" : "")
        : browserTtsOn
        ? "Zero-GPU Instant (<0.2s · Unlimited)"
        : g.tts_url
        ? "GPU URL offline — click 1-Click Instant Voice below"
        : "Off · Enable 1-Click Instant Voice below";

      const visionDesc = g.vision_enabled
        ? `${g.vision_model || "enabled"} (${g.vision_mode || "turn"})`
        : "Disabled (turn on below if needed)";

      const preOk = (pre.summary && pre.summary.err === 0) ? "ok" : "warn";

      grid.replaceChildren(
        pill(brainOk ? "ok" : "err", "Brain (LLM)", brainDesc),
        pill(ttsOk ? "ok" : "warn", "Voice (TTS)", ttsDesc),
        pill(g.vision_enabled ? "ok" : "warn", "Vision (Eyes)", visionDesc),
        pill(g.avatar_count > 0 ? "ok" : "err", "Live2D Body", g.avatar_count > 0 ? `${g.avatar_count} model(s)` : "No model in avatar/models/"),
        pill(g.pet_installed ? "ok" : "warn", "Companion Pet", g.pet_installed ? "Ready (openamika-pet)" : "Browser launcher missing"),
        pill(preOk, "Pre-flight", pre.summary ? `${pre.summary.ok || 0} ok · ${pre.summary.err || 0} err` : "Checked")
      );

      $("gBrowserTtsToggle").dataset.enabled = browserTtsOn ? "1" : "0";
      $("gBrowserTtsToggle").textContent = browserTtsOn
        ? "Disable Zero-GPU Instant Voice"
        : "1-Click Enable Instant Voice";
      $("gBrowserTtsToggle").classList.toggle("primary", !browserTtsOn);
      $("gBrowserTtsStatus").textContent = browserTtsOn
        ? "Active ✓ (<0.2s · Phone + PC · Unlimited)"
        : "Off (click button for instant zero-GPU voice)";

      if (!$("gCompatUrl").value.trim()) {
        $("gCompatUrl").value = g.compat_base_url || "https://api.groq.com/openai/v1";
      }
      if (!$("gTtsUrl").value.trim() && g.tts_url) {
        $("gTtsUrl").value = g.tts_url;
      }
      $("gTtsStatus").textContent = g.tts_url
        ? ttsProbe.ok
          ? `Online ✓ (${ttsProbe.character || "MekaHime_Amika"})`
          : "Saved, waiting for Kaggle/Colab tunnel"
        : "Optional (Zero-GPU voice works without it)";

      $("gOrStatus").textContent = g.openrouter_key_saved ? "Saved ✓" : "Not set";
      $("gVisionEnabled").checked = !!g.vision_enabled;
      if (!$("gVisionModel").value.trim()) {
        $("gVisionModel").value = g.vision_model || "qwen/qwen3.8-27b";
      }
      $("gVisionMode").value = g.vision_mode === "live" ? "live" : "turn";
      $("gVisionStatus").textContent = g.vision_enabled
        ? `Enabled (${g.vision_model || "unset"} · ${g.vision_mode || "turn"})`
        : "Currently disabled";

      try {
        const c = await getJSON("/api/build_f/compat");
        const models = c.models || [];
        const sel = $("gCompatModel");
        const cur = (c.in_use && (c.in_use.deep || c.in_use.surface)) || "";
        sel.replaceChildren(
          ...(models.length
            ? models.map((m) => el("option", { value: m.name, text: m.name }))
            : [el("option", { value: "", text: "— click Save & Detect Models first —" })])
        );
        if (cur) sel.value = cur;
        $("gCompatUse").disabled = !models.length;
        $("gCompatStatus").textContent = c.reachable
          ? `Connected · ${models.length} model(s)` + (cur ? ` · active: ${cur}` : "")
          : g.compat_key_saved
          ? "Key saved — click Save & Detect Models"
          : "Paste a free Groq or Gemini key";
      } catch (_) {}
    } catch (err) {
      toast("Failed to load guide status: " + (err.message || err), true);
    }
  }

  $("presetGroqBtn").addEventListener("click", () => {
    $("gCompatUrl").value = "https://api.groq.com/openai/v1";
    $("gCompatKey").focus();
    toast("Groq URL filled. Paste your gsk_... key and click Save & Detect Models.");
  });

  $("presetGeminiBtn").addEventListener("click", () => {
    $("gCompatUrl").value = "https://generativelanguage.googleapis.com/v1beta/openai";
    $("gCompatKey").focus();
    toast("Gemini URL filled. Paste your AIza... key and click Save & Detect Models.");
  });

  $("gCompatConnect").addEventListener("click", async () => {
    const base_url = $("gCompatUrl").value.trim();
    const api_key = $("gCompatKey").value.trim();
    if (!base_url) {
      toast("Enter a provider base URL first.", true);
      return;
    }
    $("gCompatConnect").disabled = true;
    $("gCompatStatus").textContent = "Connecting & detecting models…";
    try {
      const r = await postAction("/api/build_f/compat/detect", "compat-detect", { base_url, api_key });
      $("gCompatKey").value = "";
      const models = r.models || [];
      if (models.length) {
        const names = models.map((m) => m.name);
        const preferred =
          names.find((n) => n.includes("gpt-oss-20b") || n.includes("gemini-2.5-flash")) ||
          names.find((n) => n.includes("gpt-oss-120b") || n.includes("llama-3.3-70b")) ||
          names[0];
        await postAction("/api/build_f/compat/use", "compat-use", { model: preferred }).catch(() => {});
        toast(`Connected! ${models.length} models detected, activated ${preferred}.`);
      } else {
        toast("Connected, but no chat models returned.", true);
      }
      await refreshStatus();
    } catch (err) {
      $("gCompatStatus").textContent = String(err.message || err);
      toast("Provider check failed: " + (err.message || err), true);
    } finally {
      $("gCompatConnect").disabled = false;
    }
  });

  $("gCompatUse").addEventListener("click", async () => {
    const model = $("gCompatModel").value;
    if (!model) return;
    $("gCompatUse").disabled = true;
    try {
      await postAction("/api/build_f/compat/use", "compat-use", { model });
      toast("Activated model: " + model);
      await refreshStatus();
    } catch (err) {
      toast(String(err.message || err), true);
    } finally {
      $("gCompatUse").disabled = false;
    }
  });

  $("gOrSave").addEventListener("click", async () => {
    const key = $("gOrKey").value.trim();
    if (!key) {
      toast("Paste your OpenRouter key first (sk-or-...).", true);
      return;
    }
    $("gOrSave").disabled = true;
    try {
      const r = await postAction("/api/build_f/openrouter_key", "openrouter-key", { key });
      $("gOrKey").value = "";
      toast(r.note || "OpenRouter key saved.");
      await refreshStatus();
    } catch (err) {
      toast(String(err.message || err), true);
    } finally {
      $("gOrSave").disabled = false;
    }
  });

  $("guideOllamaDetect").addEventListener("click", async () => {
    $("guideOllamaDetect").disabled = true;
    try {
      const r = await postAction("/api/build_f/ollama/detect", "ollama-detect", { base_url: "http://127.0.0.1:11434" });
      const models = r.models || [];
      if (models.length) {
        await postAction("/api/build_f/ollama/use", "ollama-use", { model: models[0].name });
        toast(`Local Ollama active with ${models[0].name}.`);
      } else {
        toast("Ollama is running, but no models are pulled yet (run: ollama pull qwen2.5:3b).", true);
      }
      await refreshStatus();
    } catch (err) {
      toast("Ollama not running at http://127.0.0.1:11434 — install from ollama.com first.", true);
    } finally {
      $("guideOllamaDetect").disabled = false;
    }
  });

  function speakGuideSample() {
    if (!("speechSynthesis" in window)) {
      toast("Browser speech synthesis is unavailable on this browser.", true);
      return false;
    }
    try {
      window.speechSynthesis.cancel();
      const u = new SpeechSynthesisUtterance("Hi! Main Amika hoon, zero-GPU instant voice is ready on your device.");
      u.lang = "en-IN";
      u.rate = 1.04;
      u.pitch = 1.08;
      window.speechSynthesis.speak(u);
      return true;
    } catch (_) {
      return false;
    }
  }

  $("gBrowserTtsToggle").addEventListener("click", async () => {
    const next = $("gBrowserTtsToggle").dataset.enabled !== "1";
    $("gBrowserTtsToggle").disabled = true;
    try {
      await postAction("/api/guide/save", "guide-save", { browser_tts: next });
      if (next) {
        speakGuideSample();
        toast("Zero-GPU Instant Voice enabled (<0.2s · Unlimited)!");
      } else {
        if ("speechSynthesis" in window) window.speechSynthesis.cancel();
        toast("Zero-GPU Instant Voice disabled.");
      }
      await refreshStatus();
    } catch (err) {
      toast(String(err.message || err), true);
    } finally {
      $("gBrowserTtsToggle").disabled = false;
    }
  });

  $("gBrowserTtsTest").addEventListener("click", () => {
    if (speakGuideSample()) toast("Playing Zero-GPU browser voice sample…");
  });

  $("gTtsSave").addEventListener("click", async () => {
    const tts_url = $("gTtsUrl").value.trim();
    $("gTtsSave").disabled = true;
    $("gTtsStatus").textContent = "Saving & probing voice…";
    try {
      await postAction("/api/guide/save", "guide-save", { tts_url });
      const probe = await getJSON("/api/tts_probe").catch(() => ({ ok: false }));
      toast(
        !tts_url
          ? "Saved empty TTS URL (silent Live2D mode)."
          : probe.ok
          ? `Voice connected ✓ (${probe.character || "MekaHime_Amika"})!`
          : "URL saved, but Colab server did not respond yet.",
        Boolean(tts_url && !probe.ok)
      );
      await refreshStatus();
    } catch (err) {
      toast(String(err.message || err), true);
    } finally {
      $("gTtsSave").disabled = false;
    }
  });

  $("gVisionSave").addEventListener("click", async () => {
    const vision_enabled = $("gVisionEnabled").checked;
    const vision_model = $("gVisionModel").value.trim() || "qwen/qwen3.8-27b";
    const vision_mode = $("gVisionMode").value;
    $("gVisionSave").disabled = true;
    try {
      const res = await postAction("/api/guide/save", "guide-save", {
        vision_enabled,
        vision_backend: vision_enabled ? "openai" : "disabled",
        vision_model,
        vision_mode,
      });
      toast(
        res.needs_restart
          ? "Vision settings saved to settings.json — restart ./run.sh once to apply new model/mode."
          : "Vision settings saved."
      );
      await refreshStatus();
    } catch (err) {
      toast(String(err.message || err), true);
    } finally {
      $("gVisionSave").disabled = false;
    }
  });

  async function completeGuide() {
    try {
      await postAction("/api/guide/save", "guide-save", { guide_done: true });
      window.location.href = "/use";
    } catch (err) {
      toast("Could not save guide state: " + (err.message || err), true);
    }
  }

  $("guideCompleteBtn").addEventListener("click", completeGuide);
  $("guideCompleteTop").addEventListener("click", completeGuide);
  $("guideRefresh").addEventListener("click", refreshStatus);

  refreshStatus();
})();
