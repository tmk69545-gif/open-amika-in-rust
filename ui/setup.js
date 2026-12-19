/* OpenAmika — Setup page: health, models, voice adapter, avatar, personality. */
(function () {
  "use strict";
  const { nav, footer, toast, getJSON, postAction, el, setNavDot } = window.OA;
  nav("setup"); footer();
  const $ = (id) => document.getElementById(id);

  // ───────────────────── health ─────────────────────
  async function health() {
    const rows = $("healthRows");
    rows.replaceChildren();
    const add = (state, name, meta, extra) => rows.append(
      el("div", { class: "health-row" },
        el("span", { class: "dot " + state }),
        el("span", { class: "name", text: name }),
        el("span", { class: "meta", text: meta }, extra || null)));
    // brain (via speech proxy)
    try {
      const s = await getJSON("/api/build_f/status");
      const checks = s.template_check || {};
      const problems = Object.values(checks).reduce((a, list) => a + (Array.isArray(list) ? list.length : 0), 0);
      add(problems ? "warn" : "ok", "Brain", `${s.app || "?"} · templates ${problems ? problems + " warning(s)" : "OK"}`);
      const memory = s.memory || {};
      const retryBtn = memory.blocked > 0 ? el("button", {
        type: "button",
        class: "btn small",
        style: "margin-left:10px;",
        text: `Retry ${memory.blocked} blocked`,
        onclick: async (ev) => {
          ev.currentTarget.disabled = true;
          try {
            const r = await postAction("/api/build_f/memory/requeue", "requeue-memory", { force: true });
            toast(`Re-queued ${r.count || 0} blocked memory job(s) with automatic failover.`);
            health();
          } catch (err) { toast(String(err.message || err), true); }
        },
      }) : null;
      add(memory.degraded ? "warn" : "ok", "Memory",
        `${memory.events != null ? memory.events + " conversations" : "—"} · ${memory.facts != null ? memory.facts + " facts" : "—"}${memory.blocked ? " · " + memory.blocked + " blocked" : ""}${memory.pending ? " · " + memory.pending + " pending" : ""}`, retryBtn);
      setNavDot(0, "ok");
    } catch (error) { add("err", "Brain", String(error.message || error)); setNavDot(0, "err"); }
    // speech
    try {
      const h = await getJSON("/health");
      const sttMeta = h.cuda_available ? `${h.device || "?"} · cuda ✓ ${h.gpu_name || ""}` : (h.asr_label ? `${h.asr_mode || "cloud"} ✓ (${h.asr_label})` : `${h.device || "?"} · cuda ✗ (cpu)`);
      add("ok", "Speech / STT", sttMeta);
      setNavDot(1, "ok");
    } catch (error) { add("err", "Speech / STT", String(error.message || error)); setNavDot(1, "err"); }
    // tts (1. Authentic MekaHime_Amika GPU, 2. OpenRouter Cloud Speech, 3. Zero-GPU Browser Instant Voice)
    const gStatus = await getJSON("/api/guide/status").catch(() => ({}));
    try {
      const p = await getJSON("/api/tts_probe");
      const browserOn = !!gStatus.browser_tts;
      const orSpeech = !!p.openrouter_tts_ready;
      const ttsState = (p.ok || browserOn) ? "ok" : "err";
      const ttsMeta = p.remote_ok
        ? `${p.url || "server"} · ${p.character || "MekaHime_Amika"}` + (orSpeech ? ` (+ ${p.openrouter_tts_model} fallback)` : browserOn ? " (+ instant fallback)" : "")
        : orSpeech
        ? `OpenRouter Cloud (${p.openrouter_tts_model || "fish-audio/s3-pro:free"})${browserOn ? " + instant fallback" : ""}`
        : browserOn
        ? "Zero-GPU Instant Voice (<0.2s · Phone + PC · Unlimited)"
        : `${p.url || "not set"} · ${p.character || "MekaHime_Amika"} · ${p.error || "unreachable"}`;
      add(ttsState, "TTS", ttsMeta);
      $("ttsUrlShow").textContent = p.remote_ok
        ? p.url
        : orSpeech
        ? `OpenRouter Cloud (${p.openrouter_tts_model})`
        : p.url || (browserOn ? "Zero-GPU Instant Voice (browser)" : "—");
      $("ttsCharShow").textContent = p.character || "MekaHime_Amika";
      $("ttsDot").className = "dot " + ttsState;
      $("ttsDotNote").textContent = p.remote_ok
        ? "Authentic MekaHime_Amika GPU online"
        : orSpeech
        ? "OpenRouter Cloud Voice active" + (browserOn ? " (+ instant fallback)" : "")
        : browserOn
        ? "Instant Zero-GPU voice active (<0.2s)"
        : "not active — add Kaggle/Colab Amika URL, enable OpenRouter Voice, or click Instant Voice";
      setNavDot(2, ttsState);
      syncQuickSetupControls(gStatus, p);
    } catch (_) {
      const browserOn = !!gStatus.browser_tts;
      add(browserOn ? "ok" : "err", "TTS", browserOn ? "Zero-GPU Instant Voice (<0.2s)" : "probe failed");
      setNavDot(2, browserOn ? "ok" : "err");
      syncQuickSetupControls(gStatus, { ok: false });
    }
    // avatar + tools
    try {
      const a = await getJSON("/api/avatar/models");
      const mine = a.models.filter((m) => m.role !== "agent");
      add(mine.length ? "ok" : "err", "Live2D", a.models.length ? a.models.map((m) => m.name + (m.role === "agent" ? " (agent)" : "")).join(", ")
        + (mine.length ? "" : " — none for her: run ./setup.sh --accept-voice-license") : "no model in avatar/models/ — run ./setup.sh --accept-voice-license");
    } catch (_) { add("err", "Live2D", "registry failed"); }
    try {
      const t = await getJSON("/api/build_f/tools");
      const names = Object.keys(t.servers || {});
      add(t.enabled ? "ok" : "warn", "Tools / MCP", t.enabled ? `enabled · ${names.length} server(s)` : "disabled (Tools page)");
    } catch (_) { add("warn", "Tools / MCP", "not available"); }
    // the launcher's pre-flight (logs/preflight.json): the lights the console showed at start — red never
    // blocked the launch, so anything not green is repeated here where it is easy to see
    try {
      const p = await getJSON("/api/preflight");
      const s = p.summary || {};
      if (p.at) {
        const level = s.err ? "err" : s.warn ? "warn" : "ok";
        add(level, "Startup checks", `${s.ok || 0} ok · ${s.warn || 0} warning(s) · ${s.err || 0} problem(s) · launcher at ${String(p.at).replace("T", " ")}`);
        for (const c of (p.checks || [])) {
          if (c.level !== "ok") add(c.level === "err" ? "err" : "warn", "↳ " + c.name, c.detail);
        }
      }
    } catch (_) {}
  }
  $("healthRefresh").addEventListener("click", health);
  health();

  function syncQuickSetupControls(g, ttsProbe) {
    const browserOn = !!g.browser_tts;
    const orTtsOn = !!g.openrouter_tts;
    const orKeyOk = !!g.openrouter_key_saved;
    if ($("setupCompleteBtn")) {
      $("setupCompleteBtn").textContent = g.first_time
        ? "Complete Setup & Meet Amika →"
        : "Open Chat (/use) →";
    }
    if ($("openrouterTtsModel") && g.openrouter_tts_model) {
      $("openrouterTtsModel").value = g.openrouter_tts_model;
    }
    if ($("openrouterTtsVoice") && g.openrouter_tts_voice) {
      $("openrouterTtsVoice").value = g.openrouter_tts_voice;
    }
    if ($("voiceTonePreset") && g.voice_tone_preset) {
      $("voiceTonePreset").value = g.voice_tone_preset;
    }
    if ($("openrouterTtsToggleBtn")) {
      $("openrouterTtsToggleBtn").dataset.enabled = orTtsOn ? "1" : "0";
      $("openrouterTtsToggleBtn").textContent = orTtsOn
        ? "Disable OpenRouter Cloud Voice"
        : "Enable OpenRouter Cloud Voice";
      $("openrouterTtsToggleBtn").classList.toggle("primary", !!(orKeyOk && !orTtsOn));
      $("openrouterTtsStatus").textContent = orTtsOn
        ? (orKeyOk ? `Active ✓ (${g.openrouter_tts_model || "fish-audio/s3-pro:free"})` : "Enabled, but paste OPENROUTER_API_KEY in Brain first")
        : (orKeyOk ? "Off (OpenRouter key ready)" : "Off (needs OpenRouter key)");
    }
    if ($("browserTtsToggleBtn")) {
      $("browserTtsToggleBtn").dataset.enabled = browserOn ? "1" : "0";
      $("browserTtsToggleBtn").textContent = browserOn
        ? "Disable Zero-GPU Instant Voice"
        : "1-Click Enable Instant Voice";
      $("browserTtsStatus").textContent = browserOn
        ? "Active ✓ (<0.2s · Phone + PC · Unlimited)"
        : "Off (click button for instant zero-GPU voice)";
    }
    if ($("ttsUrlInput") && !$("ttsUrlInput").value.trim() && g.tts_url) {
      $("ttsUrlInput").value = g.tts_url;
    }
    if ($("localTtsBtn")) {
      const localInstalled = !!g.local_tts_installed;
      $("localTtsBtn").hidden = !localInstalled;
      if (localInstalled) {
        const localRunning = g.local_tts_state === "ready" || (ttsProbe && ttsProbe.remote_ok && String(g.tts_url || "").includes("127.0.0.1"));
        const localWarming = g.local_tts_state === "loading";
        $("localTtsBtn").textContent = localRunning
          ? "Local MekaHime_Amika Online ✓"
          : localWarming
          ? "Warming up MekaHime_Amika…"
          : "Start Local MekaHime_Amika (:8002)";
      }
    }
    if ($("ttsUrlSaveStatus")) {
      $("ttsUrlSaveStatus").textContent = g.local_tts_state === "loading"
        ? "Loading MekaHime_Amika weights onto CPU (~20–35s)…"
        : g.tts_url
        ? (ttsProbe && ttsProbe.remote_ok)
          ? `Online ✓ (${ttsProbe.character || "MekaHime_Amika"})`
          : "Saved, waiting for local :8002 or Kaggle/Colab tunnel"
        : "Optional (use Local :8002 or Free Kaggle/Colab GPU)";
    }
    if ($("visEnabled")) {
      $("visEnabled").checked = !!g.vision_enabled;
      if (!$("visEndpoint").value.trim() && g.vision_endpoint_url) {
        $("visEndpoint").value = g.vision_endpoint_url;
      }
      if (!$("visModel").value.trim()) {
        $("visModel").value = g.vision_model || "qwen/qwen3.8-27b";
      }
      $("visMode").value = g.vision_mode === "live" ? "live" : "turn";
      const epTag = g.vision_endpoint_url ? ` @ ${g.vision_endpoint_url.includes("openrouter") ? "OpenRouter" : g.vision_endpoint_url}` : "";
      $("visConfigStatus").textContent = g.vision_enabled
        ? `Enabled (${g.vision_model || "unset"}${epTag} · ${g.vision_mode || "turn"})`
        : "Currently disabled";
    }
  }

  $("setupCompleteBtn").addEventListener("click", async () => {
    const btn = $("setupCompleteBtn");
    btn.disabled = true;
    try {
      await postAction("/api/guide/save", "guide-save", { guide_done: true });
      // Mark onboarded in build_f.json WITHOUT sending timezone (Android lacks /usr/share/zoneinfo).
      try {
        const identity = { onboarded: true };
        const userName = $("pUser") && $("pUser").value.trim();
        const city = $("pCity") && $("pCity").value.trim();
        if (userName) identity.user_name = userName;
        if (city) identity.city = city;
        await postAction("/api/build_f/persona/identity", "persona-identity", identity);
      } catch (_) {}
      try { sessionStorage.removeItem("openamika-setup-banner-dismissed"); } catch (_) {}
      window.location.href = "/use";
    } catch (error) {
      toast("Could not save setup state: " + (error.message || error), true);
    } finally {
      btn.disabled = false;
    }
  });

  function speakVoiceTestSample() {
    if (!("speechSynthesis" in window)) {
      toast("Browser speech synthesis is unavailable on this browser.", true);
      return false;
    }
    try {
      window.speechSynthesis.cancel();
      const text = "Hey! I'm Amika, speaking in a lighter, brighter tone right on your device.";
      const preset = ($("voiceTonePreset") && $("voiceTonePreset").value) || "amika";
      const tuner = window.OA && window.OA.voiceTuner;
      const picked = tuner ? tuner.pickBrowserVoice(window.speechSynthesis.getVoices() || [], text) : { lang: "en-IN", voice: null };
      const params = tuner ? tuner.browserParams("casual_happy", preset, picked.voice) : { pitch: 1.10, rate: 1.06 };
      const u = new SpeechSynthesisUtterance(text);
      u.lang = picked.lang;
      if (picked.voice) u.voice = picked.voice;
      u.rate = params.rate;
      u.pitch = params.pitch;
      window.speechSynthesis.speak(u);
      return true;
    } catch (_) {
      return false;
    }
  }

  $("browserTtsToggleBtn").addEventListener("click", async () => {
    const next = $("browserTtsToggleBtn").dataset.enabled !== "1";
    $("browserTtsToggleBtn").disabled = true;
    try {
      await postAction("/api/guide/save", "guide-save", { browser_tts: next });
      if (next) {
        speakVoiceTestSample();
        toast("Zero-GPU Instant Voice enabled (<0.2s · Unlimited)!");
      } else {
        if ("speechSynthesis" in window) window.speechSynthesis.cancel();
        toast("Zero-GPU Instant Voice disabled.");
      }
      await health();
    } catch (error) {
      toast(String(error.message || error), true);
    } finally {
      $("browserTtsToggleBtn").disabled = false;
    }
  });

  $("browserTtsTestBtn").addEventListener("click", () => {
    if (speakVoiceTestSample()) toast("Playing Zero-GPU browser voice sample…");
  });

  function currentVoicePrefs() {
    return {
      openrouter_tts_model: ($("openrouterTtsModel") && $("openrouterTtsModel").value) || "fish-audio/s3-pro:free",
      openrouter_tts_voice: ($("openrouterTtsVoice") && $("openrouterTtsVoice").value) || "amika_anime",
      voice_tone_preset: ($("voiceTonePreset") && $("voiceTonePreset").value) || "amika",
    };
  }

  for (const selId of ["openrouterTtsModel", "openrouterTtsVoice", "voiceTonePreset"]) {
    if ($(selId)) {
      $(selId).addEventListener("change", async () => {
        try {
          await postAction("/api/guide/save", "guide-save", currentVoicePrefs());
          try { localStorage.setItem("openamika-voiceTonePreset", currentVoicePrefs().voice_tone_preset); } catch (_) {}
          toast("Saved Amika voice & tone preset.");
        } catch (error) {
          toast(String(error.message || error), true);
        }
      });
    }
  }

  $("openrouterTtsToggleBtn").addEventListener("click", async () => {
    const next = $("openrouterTtsToggleBtn").dataset.enabled !== "1";
    const prefs = currentVoicePrefs();
    $("openrouterTtsToggleBtn").disabled = true;
    try {
      await postAction("/api/guide/save", "guide-save", { openrouter_tts: next, ...prefs });
      toast(next ? `OpenRouter Cloud Voice enabled (${prefs.openrouter_tts_model})!` : "OpenRouter Cloud Voice disabled.");
      await health();
    } catch (error) {
      toast(String(error.message || error), true);
    } finally {
      $("openrouterTtsToggleBtn").disabled = false;
    }
  });

  $("openrouterTtsTestBtn").addEventListener("click", async () => {
    const btn = $("openrouterTtsTestBtn");
    const prefs = currentVoicePrefs();
    btn.disabled = true;
    $("openrouterTtsStatus").textContent = "Synthesizing sample…";
    try {
      await postAction("/api/guide/save", "guide-save", prefs);
      const res = await fetch("/api/tts_say", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          text: "Hey! Ready to chat? I saved that sweet strawberry cake for later.",
          emotion: "casual_happy",
          raw: true,
          or_model: prefs.openrouter_tts_model,
          or_voice: prefs.openrouter_tts_voice,
        }),
      });
      const payload = await res.json().catch(() => ({}));
      if (!res.ok || !payload.audio) {
        throw new Error(payload.detail || payload.error || ("HTTP " + res.status));
      }
      const fmt = payload.audio_format || "mp3";
      const tuner = window.OA && window.OA.voiceTuner;
      if (tuner && typeof tuner.playStyledAudio === "function") {
        await tuner.playStyledAudio(payload.audio, fmt, payload.provider || "openrouter", prefs.voice_tone_preset, 1);
      } else {
        const audio = new Audio(`data:audio/${fmt};base64,${payload.audio}`);
        await audio.play();
      }
      toast(`Playing ${payload.provider === "openrouter" ? `${prefs.openrouter_tts_model} (${prefs.openrouter_tts_voice})` : "MekaHime_Amika"} sample!`);
      await health();
    } catch (error) {
      toast(String(error.message || error), true);
      $("openrouterTtsStatus").textContent = String(error.message || error);
    } finally {
      btn.disabled = false;
    }
  });

  if ($("localTtsBtn")) {
    $("localTtsBtn").addEventListener("click", async () => {
      const btn = $("localTtsBtn");
      btn.disabled = true;
      $("ttsUrlInput").value = "http://127.0.0.1:8002";
      $("ttsUrlSaveStatus").textContent = "Starting local MekaHime_Amika engine (~20–35s warm-up)…";
      try {
        await postAction("/api/guide/save", "guide-save", { local_tts: true });
        toast("Starting MekaHime_Amika locally on :8002… waiting for warm-up.");
        for (let i = 0; i < 45; i++) {
          const probe = await getJSON("/api/tts_probe").catch(() => ({ ok: false }));
          if (probe && probe.remote_ok) {
            toast("MekaHime_Amika is online ✓! Authentic voice active.");
            await health();
            return;
          }
          await new Promise((r) => setTimeout(r, 2000));
        }
        toast("MekaHime_Amika is still warming up in logs/tts.log; check status in a few seconds.", true);
        await health();
      } catch (error) {
        toast(String(error.message || error), true);
      } finally {
        btn.disabled = false;
      }
    });
  }

  $("ttsUrlSaveBtn").addEventListener("click", async () => {
    const tts_url = $("ttsUrlInput").value.trim();
    $("ttsUrlSaveBtn").disabled = true;
    $("ttsUrlSaveStatus").textContent = "Saving & probing voice…";
    try {
      await postAction("/api/guide/save", "guide-save", { tts_url });
      const probe = await getJSON("/api/tts_probe").catch(() => ({ ok: false }));
      toast(
        !tts_url
          ? "Cleared GPU TTS URL."
          : probe.remote_ok
          ? `Voice connected ✓ (${probe.character || "MekaHime_Amika"})!`
          : "URL saved, but Kaggle/Colab server did not respond yet.",
        Boolean(tts_url && !probe.remote_ok)
      );
      await health();
    } catch (error) {
      toast(String(error.message || error), true);
    } finally {
      $("ttsUrlSaveBtn").disabled = false;
    }
  });

  $("visPresetOrNemotron").addEventListener("click", () => {
    $("visEnabled").checked = true;
    $("visEndpoint").value = "https://openrouter.ai/api/v1/chat/completions";
    $("visModel").value = "nvidia/nemotron-3.5-super-vl:free";
    $("visMode").value = "turn";
    toast("OpenRouter Free Vision preset filled — click Save Vision Settings.");
  });
  $("visPresetOrGemma").addEventListener("click", () => {
    $("visEnabled").checked = true;
    $("visEndpoint").value = "https://openrouter.ai/api/v1/chat/completions";
    $("visModel").value = "google/gemma-4-26b-a4b-it:free";
    $("visMode").value = "turn";
    toast("OpenRouter Gemma 4 Free Vision preset filled — click Save Vision Settings.");
  });
  $("visPresetGroq").addEventListener("click", () => {
    $("visEnabled").checked = true;
    $("visEndpoint").value = "";
    $("visModel").value = "qwen/qwen3.8-27b";
    $("visMode").value = "turn";
    toast("Groq Vision preset filled — click Save Vision Settings.");
  });

  $("visSaveBtn").addEventListener("click", async () => {
    const vision_enabled = $("visEnabled").checked;
    const vision_endpoint_url = $("visEndpoint").value.trim();
    const vision_model = $("visModel").value.trim() || "qwen/qwen3.8-27b";
    const vision_mode = $("visMode").value;
    $("visSaveBtn").disabled = true;
    try {
      const res = await postAction("/api/guide/save", "guide-save", {
        vision_enabled,
        vision_backend: vision_enabled ? "openai" : "disabled",
        vision_endpoint_url,
        vision_model,
        vision_mode,
      });
      toast(
        res.needs_restart
          ? "Vision settings saved to settings.json — restart ./run.sh once to apply new endpoint/model/mode."
          : "Vision settings saved."
      );
      await health();
      loadVision();
    } catch (error) {
      toast(String(error.message || error), true);
    } finally {
      $("visSaveBtn").disabled = false;
    }
  });

  // ───────────────────── vision ─────────────────────
  async function loadVision() {
    const rows = $("visionRows");
    const add = (state, name, meta) =>
      el("div", { class: "health-row" },
        el("span", { class: "dot " + state }),
        el("span", { class: "name", text: name }),
        el("span", { class: "meta", text: meta }));
    try {
      const v = await getJSON("/api/vision");
      if (!v.enabled) {
        rows.replaceChildren(add("warn", "Vision", "disabled — no vision block in settings.json (relaunch after adding one)"));
        return;
      }
      const s = v.service;
      const fresh = [];
      fresh.push(s
        ? add(s.model_loaded ? "ok" : "warn", "VLM service",
              `${s.model || "?"} · ${s.model_loaded ? "model loaded" : "loading…"} · feed ${s.feed_connected ? "connected" : "waiting"} · ${s.frames_seen || 0} frames`)
        : add("err", "VLM service", `unreachable at ${v.url} — check logs/vision.log`));
      fresh.push(add(v.camera_clients ? "ok" : "warn", "Camera feed",
        v.camera_clients ? `${v.camera_clients} camera client(s) streaming` : "no camera — press the camera button on the Use page"));
      fresh.push(add(v.description ? "ok" : "warn", "She sees",
        v.description || (v.last_description ? `(stale) ${v.last_description}` : "nothing described yet")));
      rows.replaceChildren(...fresh);
    } catch (error) {
      rows.replaceChildren(add("err", "Vision", String(error.message || error)));
    }
  }
  loadVision();
  setInterval(() => { if (!document.hidden) loadVision(); }, 3000);

  $("meterReset").addEventListener("click", async () => {
    try {
      await postAction("/api/build_f/meter/reset", "reset-meter", { action: "reset_display" });
      toast("Cost meter reset — a fresh display period starts now.");
      health();
    } catch (error) { toast(String(error.message || error), true); }
  });

  // ── danger zone (bottom of the page): wipe her memory / reset everything ──
  // The first attempt waits up to WIPE_WAIT_S for her to finish (one short wait). If she is still busy, the answer
  // says what runs and the Force button appears: she stops what she is doing, and nothing still running can refuse it.
  // The backup is kept either way (2026-11-09).
  const WIPE_WAIT_S = 12;
  async function dangerAction(route, action, word, inputId, buttonId, forceLabel, done, force) {
    const input = $(inputId), button = $(buttonId), note = $("dangerNote"), forceBtn = $("dangerForce");
    if (input.value.trim() !== word) { toast("Type " + word + " to confirm.", true); input.focus(); return; }
    button.disabled = true;
    forceBtn.hidden = true;
    note.textContent = force ? "Stopping her and working… (the stage is disconnected while this runs)"
      : "Working… if she is still talking, this waits up to " + WIPE_WAIT_S + " s for her to finish (the stage is disconnected while this runs)";
    try {
      const response = await fetch(route, {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-Build-F-Action": action },
        body: JSON.stringify(force ? { confirmation: word, force: true } : { confirmation: word, wait_s: WIPE_WAIT_S }),
      });
      const payload = await response.json().catch(() => ({}));
      if (!response.ok) {
        const detail = payload.detail;
        const message = (detail && typeof detail === "object" ? detail.message : detail) || payload.error || ("HTTP " + response.status);
        if (response.status === 409 && !force) {
          note.textContent = message;
          forceBtn.textContent = forceLabel;
          forceBtn.onclick = () => dangerAction(route, action, word, inputId, buttonId, forceLabel, done, true);
          forceBtn.hidden = false;
          toast(message, true);
          return;
        }
        throw new Error(message);
      }
      input.value = "";
      note.textContent = done(payload);
      toast(note.textContent);
      health();
      loadPersona();
      loadBuilder();
    } catch (error) {
      note.textContent = String(error.message || error);
      toast(String(error.message || error), true);
    } finally { button.disabled = false; }
  }
  $("wipeBtn").addEventListener("click", () => dangerAction("/api/build_f/wipe", "wipe-memory", "WIPE", "wipeConfirm", "wipeBtn",
    "Force wipe (she stops what she is doing)",
    (p) => "Memory wiped. Backup " + (p.backup_id || "kept") + " under memory_f/backups/."));
  $("resetBtn").addEventListener("click", () => dangerAction("/api/build_f/reset", "reset-all", "RESET", "resetConfirm", "resetBtn",
    "Force reset (she stops what she is doing)",
    (p) => "Reset done: memory backup " + (p.backup_id || "kept") + " · restored " + ((p.restored || []).join(", ") || "nothing") +
           " · names and city cleared. Open the Use page — she will introduce herself again."));

  // ── forget one person: everything she kept from one Discord account. Not undone, no backup, this PC only (the
  // gateway refuses another device, a phone over Tailscale: there its boxes and button are off from the start). Armed
  // by a Discord user id and the typed word FORGET (read trimmed, as the wipe's word is).
  const forgetHere = ["localhost", "127.0.0.1", "[::1]", "::1"].includes(location.hostname);
  const forgetId = () => { const v = $("forgetAccount").value.trim(); return /^[0-9]{1,20}$/.test(v) && /[1-9]/.test(v) ? v : ""; };
  const forgetArm = () => { $("forgetBtn").disabled = !(forgetHere && forgetId() && $("forgetConfirm").value.trim() === "FORGET"); };
  $("forgetAccount").disabled = $("forgetConfirm").disabled = !forgetHere;
  $("forgetElsewhere").hidden = forgetHere;
  $("forgetAccount").addEventListener("input", forgetArm);
  $("forgetConfirm").addEventListener("input", forgetArm);
  $("forgetBtn").addEventListener("click", async () => {
    const account = forgetId(), note = $("dangerNote");
    if (!forgetHere || !account || $("forgetConfirm").value.trim() !== "FORGET") return;
    $("forgetBtn").disabled = true;
    note.textContent = "Working…";
    try {
      const r = await postAction("/api/build_f/forget", "forget-person", { account, confirmation: "FORGET" });
      const count = (n, one, many) => plural(Number(n) || 0, one, many);
      const kept = ["turns", "events", "facts", "files", "query_embeddings", "reflection_notes", "recalled_in", "provider_responses"]
        .some((key) => Number(r[key]) > 0);
      note.textContent = !kept ? "She had kept nothing from " + account + "."
        : "Forgot " + account + ": " + count(r.turns, "turn", "turns") + ", " + count(r.events, "memory event", "memory events") +
          ", " + count(r.facts, "fact", "facts") + ".";
      $("forgetAccount").value = "";
      $("forgetConfirm").value = "";
      toast(note.textContent);
    } catch (error) {
      note.textContent = String(error.message || error);
      toast(note.textContent, true);
    } finally { forgetArm(); }
  });

  // ───────────────────── models ─────────────────────
  let modelData = null;
  const ROLE_LABELS = { surface: "Surface — instant reply", deep: "Deep — her real voice", reflection: "Reflection — background coach", memory_write: "Memory writer" };

  async function loadModels() {
    try {
      modelData = await getJSON("/api/build_f/models");
    } catch (error) {
      $("modelsNote").textContent = "Model choices unavailable: " + (error.message || error);
      return;
    }
    msgModelsLoaded(modelData);       // the Text her card's "Runs on" lists her models too
    // options[role] is a LIST of {key, name, description, disabled, disabled_reason, …}
    const ROLES = ["surface", "deep", "reflection", "memory_write"];
    const optionList = (role) => Array.isArray(modelData.options && modelData.options[role]) ? modelData.options[role] : [];
    const selections = modelData.selections || {};

    // always-visible summary of what she's running right now
    const summary = $("modelSummary");
    summary.replaceChildren(...ROLES.map((role) => {
      const sel = selections[role];
      const item = optionList(role).find((o) => o.key === sel);
      return el("div", { class: "row" },
        el("span", { class: "role", text: (ROLE_LABELS[role] || role).split(" — ")[0] }),
        el("span", { class: "mdl", text: item ? item.name : (sel || "not selected") }));
    }));
    // where she thinks: the provider switch reflects the live selection (mixed = both panels apply)
    const kinds = new Set(ROLES.map((role) => { const item = optionList(role).find((o) => o.key === selections[role]); return item ? item.transport : "openrouter"; }));
    const onOllama = kinds.has("ollama"), onCompat = kinds.has("openai_compat"), onCloud = kinds.has("openrouter") || kinds.has("alibaba") || kinds.has("native");
    $("provOpenrouter").classList.toggle("active", onCloud);
    $("provOllama").classList.toggle("active", onOllama);
    $("provCompat").classList.toggle("active", onCompat);
    $("provCompat").querySelector("span").textContent = onCompat && !onCloud && !onOllama ? "in use · active server below" : "Groq (~0.3s Free), Google Gemini Free, vLLM or LM Studio";
    $("provOpenrouter").querySelector("span").textContent = onCloud && !onOllama && !onCompat ? "in use · OpenRouter models" : "supports :free models ($0 credit) or prepaid credits";
    $("provOllama").querySelector("span").textContent = onOllama && !onCloud && !onCompat ? "in use · fully local" : "qwen2.5:1.5b/3b on 4–16 GB RAM · gemma3:27b on 32 GB GPU";
    $("orBackNote").hidden = !onOllama && !onCompat;
    $("orBackNote").firstChild.textContent = onCompat && !onOllama ? "She is on an OpenAI-compatible server right now. " : onCompat ? "She is not on OpenRouter right now. " : "She is on Ollama right now. ";
    if (!provChosen) showProvider(onCompat ? "compat" : onOllama && !onCloud ? "ollama" : onCloud ? "openrouter" : "compat");
    if (kinds.has("openrouter")) loadCatalog(); else $("orGoneNote").hidden = true;

    const grid = $("roleGrid");
    grid.replaceChildren();
    for (const role of ROLES) {
      const options = optionList(role);
      const select = el("select", { id: "role_" + role });
      for (const item of options) {
        const option = el("option", { value: item.key, text: (item.name || item.key) + (item.disabled ? " (disabled)" : "") });
        if (item.disabled) option.disabled = true;
        select.append(option);
      }
      if (selections[role]) select.value = selections[role];
      const description = el("div", { class: "card-hint", style: "min-height:30px" });
      const refreshDesc = () => {
        const item = options.find((o) => o.key === select.value);
        description.textContent = (item && item.description) || "";
      };
      select.addEventListener("change", refreshDesc);
      refreshDesc();
      grid.append(el("div", { class: "field" }, el("label", { text: ROLE_LABELS[role] || role }), select, description));
    }
    loadOllama();
    loadCompat();
    loadOpenRouterFree();
    const presets = $("presetSelect");
    presets.replaceChildren(...(Array.isArray(modelData.presets) ? modelData.presets : []).map((p) => {
      const name = (p && p.name) || String(p);
      const option = el("option", { value: name, text: name, title: (p && p.description) || "" });
      if (p && p.available === false) option.disabled = true;
      return option;
    }));
  }
  loadModels();

  // ── provider switch: OpenRouter (cloud) / Ollama (fully local) ──
  let provChosen = false;
  function showProvider(which) {
    $("orPanel").hidden = which !== "openrouter";
    $("ollamaPanel").hidden = which !== "ollama";
    $("compatPanel").hidden = which !== "compat";
    $("provOpenrouter").setAttribute("aria-pressed", String(which === "openrouter"));
    $("provOllama").setAttribute("aria-pressed", String(which === "ollama"));
    $("provCompat").setAttribute("aria-pressed", String(which === "compat"));
  }
  $("provOpenrouter").addEventListener("click", () => { provChosen = true; showProvider("openrouter"); });
  $("provOllama").addEventListener("click", () => { provChosen = true; showProvider("ollama"); loadOllama(); });
  $("provCompat").addEventListener("click", () => { provChosen = true; showProvider("compat"); loadCompat(); });

  // A model switch refused as busy (409, e.g. after a local model crashed mid-answer) shows what runs and an Unlock
  // button: Unlock stops what she is doing and clears what a crash left behind, then the same switch goes again with
  // force (what was in flight keeps its model; new calls take the new one).
  async function switchModels(route, action, body, done) {
    const note = $("modelBusyNote");
    note.hidden = true;
    try {
      done(await postAction(route, action, body));
    } catch (error) {
      if (error.status !== 409) { toast(String(error.message || error), true); return; }
      const unlock = el("button", { type: "button", class: "btn small", text: "Unlock" });
      unlock.addEventListener("click", async () => {
        unlock.disabled = true;
        note.textContent = "Unlocking… (she stops what she is doing)";
        try {
          const u = await postAction("/api/build_f/unlock", "unlock", {});
          done(await postAction(route, action, { ...body, force: true }, { "X-Build-F-Force": "1" }));
          note.textContent = "Unlocked and switched." + (u.retired_requests ? " Cleared " + u.retired_requests + " request(s) a crash had left open." : "");
        } catch (unlockError) {
          note.textContent = String(unlockError.message || unlockError);
        }
      });
      note.replaceChildren(document.createTextNode(String(error.message || error) + " "), unlock);
      note.hidden = false;
      toast(String(error.message || error), true);
    }
  }

  function backToPreset() {
    switchModels("/api/build_f/preset", "apply-preset", { provider: "openrouter" }, (r) => {
      toast("Back on OpenRouter: " + (r.applied_preset || "preset applied") + ".");
      loadModels();
    });
  }
  $("orBack").addEventListener("click", backToPreset);
  $("orGoneBack").addEventListener("click", backToPreset);

  // a model chosen here that OpenRouter no longer offers makes every reply fail: say which, offer the preset back
  async function loadCatalog() {
    try {
      const c = await getJSON("/api/build_f/openrouter/catalog");
      const gone = c.checked ? (c.missing || []) : [];
      $("orGoneText").textContent = gone.length
        ? "OpenRouter no longer offers " + gone.map((x) => x.model + " (" + x.role + ")").join(", ") + ": every reply that needs it fails." +
          ((c.preset_missing || []).length ? " (The preset names a model that is gone too: update OpenAmika.)" : "")
        : "";
      $("orGoneNote").hidden = !gone.length;
    } catch (_) { $("orGoneNote").hidden = true; }
  }

  let ollamaInfo = null;
  function olModelLabel(m) {
    const bits = [m.parameter_size, m.quantization, m.size_gb ? m.size_gb + " GB" : ""].filter(Boolean);
    const caps = [m.thinking ? "thinking" : "", m.vision ? "vision" : ""].filter(Boolean);
    return m.name + (bits.length ? " · " + bits.join(" ") : "") + (caps.length ? " · " + caps.join(", ") : "");
  }
  async function loadOllama() {
    try {
      ollamaInfo = await getJSON("/api/build_f/ollama");
    } catch (error) {
      $("olStatus").textContent = "status unavailable: " + (error.message || error);
      return;
    }
    if (!$("olUrl").value.trim()) $("olUrl").value = ollamaInfo.base_url || "http://127.0.0.1:11434";
    const n = (ollamaInfo.models || []).length;
    $("olStatus").textContent = ollamaInfo.reachable
      ? "Ollama " + (ollamaInfo.live_version || "") + " is running · " + (n ? n + " model(s) detected" : "no models detected yet — press Detect")
      : "not answering at " + ollamaInfo.base_url + " — start Ollama, then Detect" + (n ? " (" + n + " model(s) remembered)" : "");
    const select = $("olModel");
    const inUse = ollamaInfo.in_use || {};
    const current = inUse.deep || inUse.surface || "";
    select.replaceChildren(...(n ? (ollamaInfo.models || []).map((m) => el("option", { value: m.name, text: olModelLabel(m) }))
                                 : [el("option", { value: "", text: "— detect models first —" })]));
    if (current) select.value = current;
    warnSmallModel();
    $("olUse").disabled = !n;
    const roles = Object.keys(inUse);
    $("olNote").textContent = roles.length === 4 ? "All four roles run on " + (new Set(Object.values(inUse)).size === 1 ? current : "local models") + "."
      : roles.length ? "Local for: " + roles.join(", ") + " (the rest on the cloud)." : "";
  }
  $("olDetect").addEventListener("click", async () => {
    $("olDetect").disabled = true;
    $("olStatus").textContent = "asking Ollama…";
    try {
      const r = await postAction("/api/build_f/ollama/detect", "ollama-detect", { base_url: $("olUrl").value.trim() });
      toast((r.models || []).length ? (r.models || []).length + " local model(s) detected — pick one and press Use this model." : "Ollama answered, but it has no models yet: ollama pull gemma3:27b (or another model of 27B or more)", !(r.models || []).length);
      await loadOllama();
      loadModels();   // the role grid now offers the local models too
    } catch (error) {
      const raw = String(error.message || error);
      const url = $("olUrl").value.trim() || "http://127.0.0.1:11434";
      const friendly = /unconfirmed/i.test(raw)
        ? `Ollama isn't running at ${url} — start Ollama (or Termux: ollama serve), or pick Free Cloud / Groq (~0.3s).`
        : raw;
      $("olStatus").textContent = friendly;
      toast(friendly, true);
    }
    finally { $("olDetect").disabled = false; }
  });
  // under 27B parameters she does not hold her character (common.js smallModelWarning)
  function warnSmallModel() {
    const model = ((ollamaInfo && ollamaInfo.models) || []).find((m) => m.name === $("olModel").value);
    const text = window.OA.smallModelWarning ? window.OA.smallModelWarning(model) : "";
    $("olWarn").textContent = text;
    $("olWarn").hidden = !text;
    return text;
  }
  $("olModel").addEventListener("change", warnSmallModel);
  $("olUse").addEventListener("click", () => {
    const model = $("olModel").value;
    if (!model) { toast("Detect models first.", true); return; }
    const warning = warnSmallModel();
    switchModels("/api/build_f/ollama/use", "ollama-use", { model }, (r) => {
      toast("She now thinks locally on " + model + " — fully local." + (r.transport === "ollama" ? "" : " (" + r.transport + ")") +
            (warning ? " " + warning : ""), !!warning);
      loadModels(); loadOllama();
    });
  });

  // ── an OpenAI-compatible server (plain http only when local; a key goes only to the address it was entered for) ──
  async function loadCompat() {
    let info;
    try {
      info = await getJSON("/api/build_f/compat");
    } catch (error) {
      $("compatStatus").textContent = "status unavailable: " + (error.message || error);
      return;
    }
    if (!$("compatUrl").value.trim()) $("compatUrl").value = info.base_url || "https://api.groq.com/openai/v1";
    const allModels = info.models || [];
    const isChatModel = (id) => {
      const l = String(id || "").toLowerCase();
      return !["whisper", "orpheus", "prompt-guard", "tts", "embed", "moderation", "safeguard", "guard"].some((k) => l.includes(k));
    };
    const models = allModels.filter((m) => isChatModel(m.name));
    $("compatStatus").textContent = (info.reachable
      ? "Answering · " + (models.length ? models.length + " chat model(s)" : "no chat models detected yet — press Detect")
      : (info.error ? info.base_url + " cannot be used: " + info.error : "not answering at " + info.base_url)
        + (models.length ? " (" + models.length + " model(s) remembered)" : ""))
      + (info.key_saved ? " · key saved" : "");
    const inUse = info.in_use || {};
    const names = models.map((m) => m.name);
    const fillSelect = (sel, wanted, fallback) => {
      if (!sel) return;
      sel.replaceChildren(...(models.length
        ? models.map((m) => el("option", { value: m.name, text: m.name }))
        : [el("option", { value: "", text: "— detect models first —" })]));
      if (wanted && names.includes(wanted)) sel.value = wanted;
      else if (fallback && names.includes(fallback)) sel.value = fallback;
    };
    // Smart distinct defaults when picking locally on the page
    const pickDistinct = (prefs, used) => {
      for (const p of prefs) {
        const hit = names.find((n) => n.toLowerCase().includes(p) && !used.has(n));
        if (hit) { used.add(hit); return hit; }
      }
      const next = names.find((n) => !used.has(n)) || names[0] || "";
      if (next) used.add(next);
      return next;
    };
    const usedInit = new Set();
    const defDeep = pickDistinct(["qwen3.8-27b", "llama-3.3-70b", "qwen", "gemini-2.5-pro", "gemini-2.5-flash", "gpt-oss-120b"], usedInit);
    const defMemory = pickDistinct(["llama-3.1-8b-instant", "gpt-oss-20b", "gemini-2.5-flash-lite", "qwen", "3b", "1.5b"], usedInit);
    const defReflect = pickDistinct(["gpt-oss-120b", "llama-3.3-70b", "qwen", "gemini-2.5-flash"], usedInit);
    const defSurface = pickDistinct(["llama-3.1-8b-instant", "allam", "flash-lite", "flash", "8b", "7b", "0.5b", "gpt-oss-20b"], usedInit);
    fillSelect($("compatModel"), inUse.deep || inUse.surface || "", defSurface);
    fillSelect($("compatRoleSurface"), inUse.surface, defSurface);
    fillSelect($("compatRoleDeep"), inUse.deep, defDeep);
    fillSelect($("compatRoleReflection"), inUse.reflection, defReflect);
    fillSelect($("compatRoleMemory"), inUse.memory_write, defMemory);
    $("compatUse").disabled = !models.length;
    if ($("compatAutoSplit")) $("compatAutoSplit").disabled = !models.length;
    if ($("compatSaveRoles")) $("compatSaveRoles").disabled = !models.length;
    const roles = Object.keys(inUse);
    const uniqueCount = new Set(Object.values(inUse).filter(Boolean)).size;
    $("compatNote").textContent = (info.servers || []).length > 1
      ? "The roles run on " + info.servers.length + " servers."
      : roles.length === 4 && uniqueCount > 1
      ? `Using ${uniqueCount} different models across 4 roles ✓`
      : roles.length === 4
      ? "Warning: all 4 roles share 1 model — tap Auto-Split Different Models!"
      : roles.length ? "On this server: " + roles.join(", ") + "." : "";
  }
  $("presetGroqBtn").addEventListener("click", () => {
    $("compatUrl").value = "https://api.groq.com/openai/v1";
    $("compatKey").focus();
    toast("Groq URL filled. Paste your gsk_... key and click Detect models.");
  });
  $("presetGeminiBtn").addEventListener("click", () => {
    $("compatUrl").value = "https://generativelanguage.googleapis.com/v1beta/openai";
    $("compatKey").focus();
    toast("Google Gemini URL filled. Paste your AIza... key and click Detect models.");
  });
  $("compatDetect").addEventListener("click", async () => {
    $("compatDetect").disabled = true;
    $("compatStatus").textContent = "asking the server…";
    try {
      const r = await postAction("/api/build_f/compat/detect", "compat-detect", { base_url: $("compatUrl").value.trim(), api_key: $("compatKey").value.trim() });
      $("compatKey").value = "";
      const n = (r.models || []).length;
      toast(n ? n + " model(s) detected — tap Auto-Split Different Models!" : "The server answered, but lists no chat models: load one first.", !n);
      await loadCompat();
      loadModels();   // the role grid now offers these models too
    } catch (error) { $("compatStatus").textContent = String(error.message || error); toast(String(error.message || error), true); }
    finally { $("compatDetect").disabled = false; }
  });
  if ($("compatAutoSplit")) {
    $("compatAutoSplit").addEventListener("click", () => {
      switchModels("/api/build_f/compat/use", "compat-use", { mode: "split" }, () => {
        toast("Auto-split complete: different model assigned to each role!");
        loadModels(); loadCompat();
      });
    });
  }
  if ($("compatSaveRoles")) {
    $("compatSaveRoles").addEventListener("click", () => {
      const selections = {
        surface: ($("compatRoleSurface") && $("compatRoleSurface").value) || "",
        deep: ($("compatRoleDeep") && $("compatRoleDeep").value) || "",
        reflection: ($("compatRoleReflection") && $("compatRoleReflection").value) || "",
        memory_write: ($("compatRoleMemory") && $("compatRoleMemory").value) || "",
      };
      if (Object.values(selections).some((v) => !v)) { toast("Pick a model for all 4 roles first.", true); return; }
      const uniq = new Set(Object.values(selections)).size;
      switchModels("/api/build_f/compat/use", "compat-use", { selections }, () => {
        toast(`Saved 4 roles (${uniq} unique model(s)) ✓`, uniq < 2);
        loadModels(); loadCompat();
      });
    });
  }
  $("compatUse").addEventListener("click", () => {
    const model = $("compatModel").value;
    if (!model) { toast("Detect models first.", true); return; }
    switchModels("/api/build_f/compat/use", "compat-use", { model }, () => {
      toast("She now thinks on " + model + ".");
      loadModels(); loadCompat();
    });
  });

  // ── OpenRouter Free Models (:free) ──
  function renderOpenRouterFreeSelect(models) {
    const sel = $("orFreeModel");
    if (!sel) return;
    const list = Array.isArray(models) ? models : [];
    const cur = sel.value;
    sel.replaceChildren(...(list.length
      ? list.map((m) => el("option", { value: m.id, text: `${m.name || m.id}${m.vision ? " · Vision" : ""}` }))
      : [el("option", { value: "google/gemma-4-31b-it:free", text: "Google Gemma 4 31B (free)" })]));
    if (cur && list.some((m) => m.id === cur)) sel.value = cur;
  }
  async function loadOpenRouterFree() {
    try {
      const info = await getJSON("/api/build_f/openrouter/free");
      renderOpenRouterFreeSelect(info.models);
      const active = Object.entries(info.in_use || {}).map(([r, m]) => `${r}=${m}`);
      if ($("orFreeStatus")) {
        $("orFreeStatus").textContent = active.length
          ? "Active :free -> " + active.join(" · ")
          : `${(info.models || []).length} :free models ready`;
      }
    } catch (_) {}
  }
  $("orFreeDetect").addEventListener("click", async () => {
    $("orFreeDetect").disabled = true;
    $("orFreeStatus").textContent = "Fetching live OpenRouter :free list…";
    try {
      const r = await postAction("/api/build_f/openrouter/free/detect", "openrouter-free-detect", {});
      renderOpenRouterFreeSelect(r.models);
      $("orFreeStatus").textContent = `Loaded ${(r.models || []).length} live :free models ✓`;
      toast(`Refreshed ${(r.models || []).length} live OpenRouter :free models!`);
      loadModels();
    } catch (error) {
      $("orFreeStatus").textContent = String(error.message || error);
      toast(String(error.message || error), true);
    } finally {
      $("orFreeDetect").disabled = false;
    }
  });
  function applyOrFree(mode) {
    const model = ($("orFreeModel") && $("orFreeModel").value) || "google/gemma-4-31b-it:free";
    switchModels("/api/build_f/openrouter/free/use", "openrouter-free-use", { model, mode }, () => {
      toast(mode === "triad"
        ? `3-Provider Hybrid active: Groq Surface/Reflection + OpenRouter ${model} Deep + Local Ollama Memory!`
        : mode === "split"
        ? `Smart Split active: kept fast Surface + set Deep/Reflection/Memory to ${model}!`
        : `All 4 roles switched to ${model} (OpenRouter :free)!`);
      loadModels();
      loadOpenRouterFree();
    });
  }
  if ($("orFreeTriad")) $("orFreeTriad").addEventListener("click", () => applyOrFree("triad"));
  $("orFreeSplit").addEventListener("click", () => applyOrFree("split"));
  $("orFreeAll").addEventListener("click", () => applyOrFree("all"));

  // ── OpenRouter API key ──
  // Free :free models & Fish Audio S3 Pro Speech work at $0 balance (50 req/day).
  function showKey(k) {
    const line = $("orKeyStatus");
    if (!k.present) { line.textContent = "No key saved yet — paste sk-or-v1-... to use OpenRouter :free or paid models."; line.style.color = ""; return; }
    const b = window.OA.keyBalance ? window.OA.keyBalance(k, true) : { level: "ok", text: "" };
    line.textContent = (b.level === "err" ? "Saved ✗ " : "Saved ✓ ") + (k.hint || "") + (b.text ? " · " + b.text : "");
    line.style.color = b.level === "err" ? "var(--err)" : "";
  }
  async function loadKey() {
    try {
      showKey(await getJSON("/api/build_f/openrouter_key?credits=1"));
    } catch (_) { $("orKeyStatus").textContent = "key status unavailable (is the brain running?)"; }
  }
  loadKey();
  $("orKeySave").addEventListener("click", async () => {
    const key = $("orKeyInput").value.trim();
    if (!key) { toast("Paste your OpenRouter key first (sk-or-…).", true); return; }
    $("orKeySave").disabled = true;
    $("orKeyStatus").textContent = "saving and asking OpenRouter for the balance…";
    try {
      const result = await postAction("/api/build_f/openrouter_key", "openrouter-key", { key });
      $("orKeyInput").value = "";
      showKey(result);
      const b = window.OA.keyBalance ? window.OA.keyBalance(result, true) : { level: "ok" };
      toast(result.note || "Key saved.", b.level === "err");
      await health();
    } catch (error) { toast(String(error.message || error), true); loadKey(); }
    finally { $("orKeySave").disabled = false; }
  });

  $("modelsSave").addEventListener("click", async () => {
    const selections = {};
    for (const role of ["surface", "deep", "reflection", "memory_write"]) {
      const select = $("role_" + role);
      if (select) selections[role] = select.value;
    }
    switchModels("/api/build_f/models", "select-models", { selections }, () => {
      toast("Model choices saved.");
      loadModels();
    });
  });
  $("presetApply").addEventListener("click", () => switchModels("/api/build_f/preset", "apply-preset",
    { preset: $("presetSelect").value }, () => {
      toast("Preset applied.");
      loadModels();
    }));

  // ───────────────────── voice adapter ─────────────────────
  let vmap = null;
  const FAMILY = (id) => id.replace(/\d+$/, "");

  async function loadVoiceMap() {
    vmap = await getJSON("/api/voice_map").catch(() => null);
    if (!vmap) { $("vmapGrid").replaceChildren(el("div", { class: "card-hint", text: "Voice map unavailable." })); return; }
    $("vmapEnabled").checked = !!vmap.enabled;
    $("vmapVoice").value = vmap.voice || "";
    $("vmapVoices").replaceChildren(...(vmap.v1_voices || []).map((v) => el("option", { value: v })));
    $("ttsCharShow").textContent = vmap.native_character || $("ttsCharShow").textContent;
    // group old ids by family for optgroups
    const families = new Map();
    for (const id of vmap.v1_ids || []) {
      const fam = FAMILY(id);
      if (!families.has(fam)) families.set(fam, []);
      families.get(fam).push(id);
    }
    const grid = $("vmapGrid");
    grid.replaceChildren();
    for (const [register, emotions] of Object.entries(vmap.v2_grouped || {})) {
      const cells = el("div", { class: "vmap-cells" });
      for (const emotion of emotions) {
        const key = register + "_" + emotion;
        const select = el("select", { "data-key": key });
        for (const [fam, ids] of families) {
          const group = el("optgroup", { label: fam });
          for (const id of ids) group.append(el("option", { value: id, text: id }));
          select.append(group);
        }
        select.value = (vmap.map && vmap.map[key]) || (vmap.defaults && vmap.defaults[key]) || "neutral1";
        const cell = el("div", { class: "vmap-cell" }, el("label", { text: key }), select);
        const markChanged = () => cell.classList.toggle("changed", select.value !== (vmap.defaults ? vmap.defaults[key] : select.value));
        select.addEventListener("change", markChanged);
        markChanged();
        cells.append(cell);
      }
      grid.append(el("div", { class: "vmap-register" }, el("h4", { text: register }), cells));
    }
  }
  loadVoiceMap();

  async function saveVoiceMap() {
    const map = {};
    document.querySelectorAll("#vmapGrid select[data-key]").forEach((select) => {
      map[select.dataset.key] = select.value;
    });
    try {
      const response = await fetch("/api/voice_map", {
        method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ enabled: $("vmapEnabled").checked, voice: $("vmapVoice").value.trim(), map }),
      });
      if (!response.ok) {
        // the gateway's own words (a change from anywhere but her own page is refused), as the Reset shows them
        const payload = await response.json().catch(() => ({}));
        throw new Error((typeof payload.detail === "string" && payload.detail) || "save failed (" + response.status + ")");
      }
      toast($("vmapEnabled").checked
        ? "Voice adapter ON — speaking through " + ($("vmapVoice").value.trim() || "default") + "."
        : "Voice adapter OFF — raw 69-key tags pass through (needs a V2-native voice).");
      loadVoiceMap();
    } catch (error) { toast(String(error.message || error), true); }
  }
  $("vmapSave").addEventListener("click", saveVoiceMap);
  $("vmapReset").addEventListener("click", async () => {
    try {
      const response = await fetch("/api/voice_map/reset", { method: "POST" });
      if (!response.ok) {
        // the gateway's own words (a reset from anywhere but her own page is refused): never shown as done
        const payload = await response.json().catch(() => ({}));
        throw new Error((typeof payload.detail === "string" && payload.detail) || "reset failed (" + response.status + ")");
      }
      toast("Voice map reset to the shipped default (adapter ON, MekaHime_Amika, built-in map).");
    } catch (error) { toast(String(error.message || error), true); }
    loadVoiceMap();
  });

  // ───────────────────── avatar ─────────────────────
  let avatars = [];
  async function loadAvatars() {
    const payload = await getJSON("/api/avatar/models").catch(() => ({ models: [] }));
    avatars = payload.models || [];
    $("avSimpleList").textContent = avatars.length
      ? "Installed models: " + avatars.map((m) => m.name).join(" · ")
      : "No Live2D model installed yet: run ./setup.sh --accept-voice-license (or drop any Cubism .model3.json folder into avatar/models/ and reload).";
    const select = $("avModelSelect");
    select.replaceChildren(...(avatars.length
      ? avatars.map((m) => el("option", { value: m.id, text: m.name }))
      : [el("option", { value: "", text: "— no models found —" })]));
    if (avatars.length) loadAvatarConfig(avatars[0].id);
    else { $("avBanks").value = ""; $("avNote").textContent = "Add a model folder, then Rescan."; }
  }
  async function loadAvatarConfig(id) {
    const model = avatars.find((m) => m.id === id);
    if (!model) return;
    const doc = await getJSON(model.banks_url).catch(() => ({ config: {}, banks: {} }));
    $("avDisplayName").value = (doc.config && doc.config.display_name) || model.name || "";
    $("avMouthOpen").value = (doc.config && doc.config.mouth_open_param) || "";
    $("avMouthForm").value = (doc.config && doc.config.mouth_form_param) || "";
    $("avScale").value = (doc.config && doc.config.scale) || "";
    // show only non-empty bank entries to keep the editor readable
    const banks = {};
    for (const [key, entry] of Object.entries(doc.banks || {})) {
      if (entry && ((entry.emotes && entry.emotes.length) || (entry.movements && entry.movements.length))) banks[key] = entry;
    }
    $("avBanks").value = JSON.stringify({ banks }, null, 2);
    $("avNote").textContent = "Empty keys fall back to the motion-naming convention.";
  }
  $("avModelSelect").addEventListener("change", () => loadAvatarConfig($("avModelSelect").value));
  $("avReload").addEventListener("click", loadAvatars);
  loadAvatars();

  $("avSave").addEventListener("click", async () => {
    const id = $("avModelSelect").value;
    if (!id) { toast("No model selected.", true); return; }
    let parsed;
    try {
      parsed = $("avBanks").value.trim() ? JSON.parse($("avBanks").value) : { banks: {} };
    } catch (error) { toast("Banks JSON is invalid: " + error.message, true); return; }
    const config = {};
    if ($("avDisplayName").value.trim()) config.display_name = $("avDisplayName").value.trim();
    if ($("avMouthOpen").value.trim()) config.mouth_open_param = $("avMouthOpen").value.trim();
    if ($("avMouthForm").value.trim()) config.mouth_form_param = $("avMouthForm").value.trim();
    if ($("avScale").value) config.scale = Number($("avScale").value);
    try {
      const response = await fetch("/api/avatar/models/" + encodeURIComponent(id) + "/banks", {
        method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ config, banks: parsed.banks || parsed }),
      });
      const payload = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(payload.detail || "save failed");
      toast("Avatar config saved. The Use page picks it up on next load.");
    } catch (error) { toast(String(error.message || error), true); }
  });

  // ───────────────────── persona builder (fill-in-the-blank) ─────────────────────
  const STORY_LABELS = {
    "WHO YOU ARE": ["Who she is — where she comes from", "出身"],
    "YOUR FAMILY": ["Her family", "家庭"],
    "YOUR SCHOOL LIFE": ["Her school & daily life", "日常"],
    "YOUR DAYS HERE": ["Her days here — the new life", "日常"],
    "YOUR PATH": ["Her path so far", "经历"],
    "YOUR ROLE": ["Her role", "身份"],
    "YOUR PRIVATE SELF": ["Her private self — what nobody else sees", "私下"],
    "现在": ["Her life right now — and you in it", "现在"],
    "PERSONALITY": ["Personality traits (one per line, keep the dash)", "性格"],
  };
  const DAY_ORDER = ["清晨", "上午", "中午", "下午", "傍晚", "晚上", "深夜", "凌晨"];
  const DAY_EN = { "清晨": "early morning", "上午": "morning", "中午": "noon", "下午": "afternoon",
                   "傍晚": "evening", "晚上": "night", "深夜": "late night", "凌晨": "pre-dawn" };
  const ABOUT_FIELDS = [
    ["recent_mood", "Her mood these days", "心境"],
    ["current_action", "What's happening whenever you two talk", "此刻"],
    ["relationship", "Your relationship — her honest inner view", "关系"],
    ["surface_context", "Your relationship — the one-breath version (written as 你…)", "速记"],
    ["communication_style", "Language & call habits", "说话"],
  ];
  let pbDirty = { story: {}, days: {}, about: {} };

  function pbField(group, key, labelText, jp, text, rows) {
    const area = el("textarea", { rows: String(rows || 4), spellcheck: "false" });
    area.value = text || "";
    const wrap = el("div", { class: "pb-field" },
      el("label", {}, labelText, el("i", { text: jp || "" })), area);
    area.addEventListener("input", () => {
      pbDirty[group][key] = area.value;
      wrap.classList.add("dirty");
    });
    return wrap;
  }

  // one time slot of her day: five possibilities behind [1]…[5]; the brain lives one of them each day
  const SLOT_COUNT = 5;
  function pbSlot(key, period, options) {
    const list = Array.from({ length: SLOT_COUNT }, (_, i) => (typeof options[i] === "string" ? options[i] : ""));
    const saved = list.slice();
    let current = 0;
    const area = el("textarea", { rows: "3", spellcheck: "false" });
    const tabs = el("div", { class: "pb-slot-tabs", role: "tablist" });
    const buttons = list.map((_, i) => el("button", { type: "button", role: "tab", text: String(i + 1), title: "Possibility " + (i + 1) }));
    const wrap = el("div", { class: "pb-slot" },
      el("div", { class: "pb-slot-head" },
        el("label", {}, `What's her ${DAY_EN[period]} like? `, el("i", { text: period })), tabs),
      area,
      el("div", { class: "pb-slot-note", text: "Five possibilities — each day she lives one of them (20% each). Leave a tab empty to use fewer." }));
    const paint = () => {
      buttons.forEach((b, j) => {
        b.classList.toggle("active", j === current);
        b.classList.toggle("dirty", list[j] !== saved[j]);
        b.title = "Possibility " + (j + 1) + (list[j].trim() ? "" : " (empty)");
      });
    };
    const show = (i) => { current = i; area.value = list[i]; paint(); };
    buttons.forEach((b, i) => { b.addEventListener("click", () => show(i)); tabs.append(b); });
    area.addEventListener("input", () => {
      list[current] = area.value;
      pbDirty.days[key] = list.map((s) => s.trim()).filter(Boolean);
      wrap.classList.add("dirty");
      paint();
    });
    show(0);
    return wrap;
  }

  function pbGroup(title, open, children) {
    const details = el("details", { class: "oa-details" }, el("summary", { text: title }));
    if (open) details.setAttribute("open", "");
    const inner = el("div", { class: "inner" });
    for (const child of children) inner.append(child);
    details.append(inner);
    return details;
  }

  async function loadBuilder() {
    const box = $("personaBuilder");
    let data;
    try { data = await getJSON("/api/build_f/persona/simple"); }
    catch (error) {
      box.replaceChildren(el("p", { class: "card-hint", text: "Persona builder unavailable: " + (error.message || error) }));
      return;
    }
    pbDirty = { story: {}, days: {}, about: {} };
    const story = (data.story || []).map((s) => {
      const [label, jp] = STORY_LABELS[s.key] || [s.key, ""];
      return pbField("story", s.key, label, jp, s.text, Math.min(10, Math.max(3, Math.ceil((s.text || "").length / 90))));
    });
    const dayFields = (prefix, title) => {
      const fields = [];
      for (const period of DAY_ORDER) {
        const key = prefix + "/" + period;
        if (data.days && key in data.days) {
          const value = data.days[key];
          fields.push(Array.isArray(value)
            ? pbSlot(key, period, value)
            : pbField("days", key, `What's her ${DAY_EN[period]} like? `, period, value, 3));
        }
      }
      return el("div", { class: "pb-days" }, ...fields);
    };
    const about = ABOUT_FIELDS
      .filter(([key]) => data.about && data.about[key] !== undefined && data.about[key] !== "")
      .map(([key, label, jp]) => pbField("about", key, label, jp, data.about[key], 4));
    box.replaceChildren(
      pbGroup("Her story · 她是谁", true, story.length ? story : [el("p", { class: "card-hint", text: "No story sections found." })]),
      pbGroup("Her days — weekdays · 平日", false, [dayFields("weekday", "weekday")]),
      pbGroup("Her days — weekends · 周末", false, [dayFields("weekend", "weekend")]),
      pbGroup("You two · 你们之间", false, about),
      el("p", { class: "card-hint", style: "margin-top:8px", text:
        "{user_name} = your name wherever she'd say it · {city} = your city · {weekday} fills in automatically · she speaks whatever language you use with her." }),
    );
  }
  loadBuilder();

  $("pbSave").addEventListener("click", async () => {
    const payload = {};
    for (const group of ["story", "days", "about"]) {
      if (Object.keys(pbDirty[group]).length) payload[group] = pbDirty[group];
    }
    if (!Object.keys(payload).length) { toast("Nothing changed yet — edit a blank first."); return; }
    try {
      const result = await postAction("/api/build_f/persona/simple", "persona-simple", payload);
      const problems = result.problems || [];
      $("pbNote").textContent = problems.length
        ? "Saved with " + problems.length + " format warning(s): " + problems.slice(0, 2).join(" · ")
        : "Saved & live (" + (result.touched || []).join(", ") + ").";
      toast(problems.length ? "Saved — check the format warnings." : "Saved — she's already living it.", problems.length > 0);
      loadBuilder();
      loadPersona();
    } catch (error) { toast(String(error.message || error), true); }
  });

  // ───────────────────── personality (raw files · professional) ─────────────────────
  let persona = null;
  const edited = {};   // target -> edited content

  function showPersonaFile() {
    if (!persona) return;
    const target = $("pTarget").value;
    $("pEditor").value = edited[target] !== undefined ? edited[target] : (persona.files[target] || "");
    const checkMap = { deep: "例子.txt", surface: "表层.txt", thinking: "思考.txt" };
    const tag = $("pCheckTag");
    if (target === "scenes") { tag.hidden = true; return; }
    const problems = (persona.template_check && (persona.template_check[checkMap[target]] || persona.template_check[target])) || [];
    tag.hidden = false;
    tag.textContent = problems.length ? problems.length + " template warning(s)" : "template check OK";
    tag.style.color = problems.length ? "var(--warn)" : "";
    tag.title = problems.join("\n");
  }
  function fillTimezones(list, current) {
    // the brain's common zones + whatever is configured + this browser's own zone, so "mine" is one click
    let mine = "";
    try { mine = Intl.DateTimeFormat().resolvedOptions().timeZone || ""; } catch (_) { mine = ""; }
    const zones = Array.from(new Set([...(list || []), current, mine].filter(Boolean))).sort();
    const select = $("pTimezone");
    select.replaceChildren(...zones.map((z) => el("option", { value: z, text: z === mine ? z + " (this computer)" : z })));
    if (current) select.value = current;
  }
  function showClock(clock) {
    $("pClock").textContent = clock ? "Her clock now: " + clock.local + " " + (clock.abbrev || "") + " · " + clock.timezone : "";
  }
  async function loadPersona() {
    try {
      persona = await getJSON("/api/build_f/persona");
      $("pName").value = persona.persona_name || "";
      $("pUser").value = persona.user_name || "";
      $("pCity").value = persona.city || "";
      try {   // the pronunciation guide (config/word_replace.json, role user_name) when it is for this name
        const pron = await getJSON("/api/name_pronunciation");
        $("pSayAs").value = pron.name && pron.name.toLowerCase() === (persona.user_name || "").toLowerCase() ? (pron.say_as || "") : "";
      } catch (_) {}
      fillTimezones(persona.timezones, persona.timezone || "");
      showClock(persona.clock);
      showPersonaFile();
    } catch (error) {
      $("pNote").textContent = "Personality data unavailable: " + (error.message || error);
    }
  }
  $("pTarget").addEventListener("change", showPersonaFile);
  $("pEditor").addEventListener("input", () => { edited[$("pTarget").value] = $("pEditor").value; });
  $("pRevert").addEventListener("click", () => {
    delete edited[$("pTarget").value];
    showPersonaFile();
    toast("Edits discarded.");
  });
  $("pIdentitySave").addEventListener("click", async () => {
    const base = {
      persona_name: $("pName").value.trim() || "Amika",
      user_name: $("pUser").value.trim() || "User",
      city: $("pCity").value.trim(),
    };
    const tz = $("pTimezone").value;
    let result;
    let tzSkipped = false;
    try {
      try {
        result = await postAction("/api/build_f/persona/identity", "persona-identity", Object.assign({}, base, tz ? { timezone: tz } : {}));
      } catch (tzErr) {
        if (!/Invalid IANA timezone/i.test(String(tzErr.message || tzErr))) throw tzErr;
        // Android has no /usr/share/zoneinfo; retry saving name/city without timezone so it succeeds cleanly.
        result = await postAction("/api/build_f/persona/identity", "persona-identity", base);
        tzSkipped = true;
      }
      $("pIdentityNote").textContent = tzSkipped
        ? "Saved name & city (timezone skipped — Android lacks system tzdata)."
        : (result.note || "");
      showClock(result.clock);
      const name = $("pUser").value.trim();
      if (name) {
        try { await postAction("/api/name_pronunciation", "name-pronunciation", { name, say_as: $("pSayAs").value.trim() }); }
        catch (error) { toast("Pronunciation guide not saved: " + (error.message || error), true); }
      }
      toast("Saved — she calls you " + (result.user_name || "that") + (result.city ? " and lives in " + result.city : "") + (tzSkipped ? " (timezone unchanged)." : "."));
    } catch (error) { toast(String(error.message || error), true); }
  });
  // her voice says your name (with the guide typed above, as-is): /api/tts_say → one <audio>
  let hearAudio = null;
  $("pHear").addEventListener("click", async () => {
    const name = $("pUser").value.trim(), sayAs = $("pSayAs").value.trim();
    if (!name) { toast("Type the name she should call you first.", true); return; }
    const spoken = sayAs || name;
    $("pHear").disabled = true;
    try {
      const r = await postAction("/api/tts_say", "tts-say", { text: `${spoken}. Hi, ${spoken}! Nice to meet you.`, emotion: "intimate_caring", voice: "happy1", raw: !!sayAs });
      if (hearAudio) { try { hearAudio.pause(); } catch (_) {} }
      const mime = { opus: "audio/ogg", ogg: "audio/ogg", mp3: "audio/mpeg", wav: "audio/wav" }[r.audio_format] || "audio/wav";
      hearAudio = new Audio("data:" + mime + ";base64," + r.audio);
      await window.OA.devices.applySink(hearAudio);
      await hearAudio.play();
    } catch (error) { toast("Her voice is unavailable: " + (error.message || error), true); }
    finally { $("pHear").disabled = false; }
  });

  // her silence remarks ("you're quiet"): off / rare / normal, counted from the moment her voice stops
  // the conversation settings: her silence remarks, and her voice's two timeouts
  function showVoiceTimeouts(r, only) {
    for (const [id, key] of [["pVoiceFirst", "tts_first_audio_timeout_ms"], ["pVoiceSentence", "tts_sentence_timeout_ms"]]) {
      if ((!only || only === key) && r[key]) $(id).value = r[key];
    }
  }
  function showSilence(r) {
    $("pSilence").value = r.silence_remarks || "normal";
    $("pSilenceNote").textContent = r.interval_s ? "After about " + r.interval_s + " s of quiet, counted from the moment her voice stops."
      : "She does not remark on silences.";
  }
  // "Skip what she just said" (repeat_filter in config/build_f.json): a line that only repeats what she said a moment
  // ago is left out. The switch stays out of reach until her brain has said which it is.
  function showRepeat(r) {
    if (typeof (r && r.repeat_filter) !== "boolean") return;
    $("pRepeat").checked = r.repeat_filter;
    $("pRepeat").disabled = false;
  }
  getJSON("/api/build_f/conversation").then((r) => { showSilence(r); showVoiceTimeouts(r); showRepeat(r); }).catch(() => { $("pSilenceNote").textContent = "unavailable (is the brain running?)"; });
  $("pRepeat").addEventListener("change", async () => {
    const want = $("pRepeat").checked;
    try {
      showRepeat(await postAction("/api/build_f/conversation", "conversation", { repeat_filter: want }));
      toast("Saved — applies from her next reply.");
    } catch (error) {
      $("pRepeat").checked = !want;
      toast(String(error.message || error), true);
    }
  });
  $("pSilence").addEventListener("change", async () => {
    try {
      showSilence(await postAction("/api/build_f/conversation", "conversation", { silence_remarks: $("pSilence").value }));
      toast("Saved — applies at once.");
    } catch (error) { toast(String(error.message || error), true); }
  });
  // her voice's two timeouts: saved on change, read by her voice on its next sentence
  for (const [id, key] of [["pVoiceFirst", "tts_first_audio_timeout_ms"], ["pVoiceSentence", "tts_sentence_timeout_ms"]]) {
    $(id).addEventListener("change", async () => {
      const ms = Math.round(Number($(id).value));
      try {
        showVoiceTimeouts(await postAction("/api/build_f/conversation", "conversation", { [key]: ms }), key);
        toast("Saved — applies from her next sentence.");
      } catch (error) {
        toast(String(error.message || error), true);
        getJSON("/api/build_f/conversation").then((r) => showVoiceTimeouts(r, key)).catch(() => {});
      }
    });
  }

  $("pSave").addEventListener("click", async () => {
    const target = $("pTarget").value;
    try {
      const result = await postAction("/api/build_f/persona/save", "persona-save", {
        target, content: $("pEditor").value,
      });
      delete edited[target];
      const problems = result.problems || [];
      $("pNote").textContent = problems.length
        ? "Saved with " + problems.length + " template warning(s): " + problems.slice(0, 3).join(" · ")
        : (result.note || "Saved and hot-reloaded.");
      toast(problems.length ? "Saved — check the template warnings." : "Saved & live.", problems.length > 0);
      loadPersona();
    } catch (error) { toast(String(error.message || error), true); }
  });
  loadPersona();

  // ───────────────────── text her (Discord / Telegram bots) ─────────────────────
  // Four parts, in the order her reach widens: Discord (her bot and its DMs), Telegram, server channels, channels open
  // to everyone. Every range and default comes from the service (`limits`), so this page copies no number. The card is
  // out of reach until the first good status has filled it, and Save & connect sends only what was changed here: a
  // save from a card that never loaded cannot empty her names or the allow list. The channel editor and a few acts
  // (Forget, Clear the saved list, Switch back on, Hear it again, Reconnect, Test) go at once and send only their own
  // key. A token or a never-say entry is never shown back, and nothing of this card is kept in the browser.
  const BOTS = { discord: "Discord", telegram: "Telegram" };
  const ADVISOR_LABELS = { brain: "Her own model", decide: "My own decision server", never: "Nobody" };
  const ADVISOR_ORDER = ["brain", "decide", "never"];
  const THIS_PC = ["localhost", "127.0.0.1", "[::1]"];
  const LP = ["discord", "listen"], CP = [...LP, "chime"], PP = [...LP, "post_check"];
  const INTRO = "Text her from your phone, words only. Make a bot, paste its token and your own user id, and she answers its DMs.";
  const NEVER_SAY_HINT = "One per line: your name, handles, city, street, employer. An answer with one of them is not posted. Saved entries are never shown; what you type is added.";
  const BUSY_WORDS = "Another change is still being applied. Try again in a moment.";
  const MOVED_WORDS = "Changed elsewhere since you opened this card. Saving sends only what you changed here.";
  const UNKNOWN = ["Not known now.", ""];       // a bot's state line while the service is not answering (grey dot)
  const msg = {
    loaded: null,          // the last status: of a GET or of a save's answer
    filled: false,         // the card was filled once (until then it is out of reach)
    down: "",              // words of msgAlert while the service does not answer
    busy: false,           // a request of this card runs: every act and Save wait for it
    seq: 0,                // a poll answer that started before the last save is dropped
    channels: null, channelsAt: 0, channelsWait: null,      // her bot's servers and channels (never polled)
    models: null,          // /api/build_f/models, for "Runs on"
    note: "",              // stands until the next input: a failed check, a bot's error after a save
    moved: false,          // a saved value changed under an edited control
    rowsKey: "", addKey: "",
    sheet: null,           // the open channel editor
  };
  const msgControls = [], msgById = {};

  // ── small helpers ──
  const plural = (n, one, many) => n + " " + (n === 1 ? one : many);
  const andList = (items) => (items.length < 2 ? String(items[0] || "") : items.slice(0, -1).join(", ") + " and " + items[items.length - 1]);
  const bare = (text) => String(text == null ? "" : text).trim().replace(/[.。]+$/, "");
  const capital = (text) => text.charAt(0).toUpperCase() + text.slice(1);
  const sentenceOf = (text) => capital(bare(text)) + ".";
  function setText(node, text) { if (node.textContent !== text) node.textContent = text; }   // a screen reader hears a change only
  function setHint(node, text, warn) {
    setText(node, text || "");
    node.classList.toggle("msg-warn", !!warn);
    node.hidden = !text || node.dataset.blocked === "1";           // an error under the control stands in its place
  }
  function sortedKeys(value) {
    if (Array.isArray(value)) return value.map(sortedKeys);
    if (value && typeof value === "object") return Object.fromEntries(Object.keys(value).sort().map((k) => [k, sortedKeys(value[k])]));
    return value;
  }
  const same = (a, b) => JSON.stringify(sortedKeys(a)) === JSON.stringify(sortedKeys(b));
  const copy = (value) => (value === undefined ? undefined : JSON.parse(JSON.stringify(value)));
  const at = (object, path) => path.reduce((o, k) => (o && typeof o === "object" ? o[k] : undefined), object);
  function put(object, path, value) {
    let o = object;
    for (const k of path.slice(0, -1)) o = o[k] && typeof o[k] === "object" && !Array.isArray(o[k]) ? o[k] : (o[k] = {});
    o[path[path.length - 1]] = value;
  }
  function drop(object, path) {                // a key, and the nested blocks it leaves empty
    const chain = [object];
    for (const k of path.slice(0, -1)) {
      const next = chain[chain.length - 1][k];
      if (!next || typeof next !== "object") return;
      chain.push(next);
    }
    delete chain[chain.length - 1][path[path.length - 1]];
    for (let i = chain.length - 1; i > 0; i--) if (!Object.keys(chain[i]).length) delete chain[i - 1][path[i - 1]];
  }
  const showNumber = (v) => (typeof v === "number" && Number.isFinite(v) ? String(v) : "");
  const shownNode = (node) => !!node && !node.closest("[hidden]");
  // ids travel as strings (a browser rounds an 18-digit number); full-width digits are read as the service reads them
  function idOf(text) {
    const s = String(text == null ? "" : text).normalize("NFKC").trim();
    return /^[0-9]{1,20}$/.test(s) && /[1-9]/.test(s) ? s.replace(/^0+/, "") : "";
  }
  const idPieces = (text) => String(text || "").normalize("NFKC").split(/[\s,;、]+/).filter(Boolean);
  const byNumber = (a, b) => (a.length - b.length) || (a < b ? -1 : a > b ? 1 : 0);
  function idList(text) {                      // as the service keeps a list: numbers, each once, in order; junk as typed
    const pieces = idPieces(text);
    return [...new Set(pieces.map(idOf).filter(Boolean))].sort(byNumber).concat(pieces.filter((p) => !idOf(p)));
  }
  const listenOf = (s) => (((s || {}).discord || {}).listen) || {};
  const liveOf = (s, bot) => ((((s || {}).live) || {})[bot]) || {};
  const limits = () => ((msg.loaded || {}).limits) || {};
  function rangeOf(path, node) {               // [lowest, highest, default] from limits; the markup's min and max otherwise
    const t = at(limits(), path);
    if (Array.isArray(t) && t.length >= 2) return t;
    return [node && node.min !== "" ? Number(node.min) : -Infinity, node && node.max !== "" ? Number(node.max) : Infinity, undefined];
  }
  function waitDefault(use, advisor) {         // the wait while advisor_timeout_s is not saved: it follows the advisor
    const t = at(limits(), [use, "advisor_timeout_s"]);
    const table = Array.isArray(t) && t[2] && typeof t[2] === "object" ? t[2] : {};
    return typeof table[advisor] === "number" ? table[advisor] : 2;
  }
  function boxNumber(node) {                   // null for an empty box, NaN for what is not a number
    if (node.validity && node.validity.badInput) return NaN;
    const text = node.value.trim();
    return text === "" ? null : Number(text);
  }
  function numberProblem(value, range, whole) {
    const [low, high] = range;
    if (Number.isFinite(value) && value >= low && value <= high && (!whole || Number.isInteger(value))) return "";
    return (whole ? "A whole number from " : "A number from ") + low + " to " + high + ".";
  }
  function urlProblem(text, required) {
    if (!text) return required ? "Enter your decision server's address." : "";
    let url = null;
    try { url = new URL(text); } catch (_) {}
    if (!url || /\s/.test(text) || !/^https?:\/\//i.test(text) || !url.hostname) return "Write the address with http:// or https://, like http://127.0.0.1:8610/v1.";
    if (url.username || url.password) return "Leave the user name and password out of the address.";
    return "";
  }
  function remoteHost(text) {                  // the host of an address that names another computer, else ""
    if (urlProblem(text, true)) return "";
    const host = new URL(text).hostname.toLowerCase();
    return THIS_PC.includes(host) ? "" : host;
  }
  // never-say lines are compared as the service compares them (messengers/core.py _said_forms, its spaced form), and
  // spaces are not counted: taken apart (NFKD) and case folded, format characters and combining marks out but the two
  // kana voicing marks, put together again (NFC); a symbol, a pictograph or one of Discord's marks * _ ~ | ` \ is a
  // space; every dash is a hyphen, every apostrophe the typewriter one, any script's digit the digit 0-9
  const CJK = /[ᄀ-ᇿ぀-ヿ㄰-㆏ㇰ-ㇿ㐀-䶿一-鿿가-힯豈-﫿ｦ-ﾟ\u{20000}-\u{3134F}]/u;
  const SAID_FOLDS = { "−": "-", "‘": "'", "’": "'", "‛": "'", "ʼ": "'", "′": "'" };
  const digitOf = (ch) => {         // a decimal digit of any script: its place in its run of ten
    const cp = ch.codePointAt(0);
    let n = 0;
    while (n < 9 && /\p{Nd}/u.test(String.fromCodePoint(cp - n - 1))) n++;
    return String(n);
  };
  // lower, upper, lower again folds case as Python's casefold() does, in length too: ß and ẞ are "ss"
  const folded = (text) => {
    const parts = text.normalize("NFKD").toLowerCase().toUpperCase().toLowerCase().normalize("NFKD");
    const bare = Array.from(parts).filter((ch) => /[゙゚]/u.test(ch) || !/[\p{Cf}\p{Mn}\p{Me}]/u.test(ch)).join("");
    let out = "";
    for (let ch of bare.normalize("NFC")) {
      if (/[\p{Mn}\p{Me}\0]/u.test(ch)) continue;              // a voicing mark with no kana to sit on
      if (/\p{Pd}/u.test(ch)) ch = "-";
      else if (/\p{Nd}/u.test(ch)) ch = digitOf(ch);
      ch = SAID_FOLDS[ch] || ch;
      out += /[\p{So}\p{Sk}]/u.test(ch) || "*_~|`\\".includes(ch) ? " " : ch;
    }
    return out.replace(/\s+/g, "");
  };
  const neverSayLines = (text) => text.split(/\r?\n/).map((line, i) => ({ n: i + 1, text: line.trim() })).filter((l) => l.text);
  function listFull(saved, most) {
    const left = most - saved;
    return "The list holds " + most + " entries. " + (saved === 1 ? "1 is saved" : saved + " are saved") + ", " +
      (left <= 0 ? "so no more fit" : left === 1 ? "so 1 more fits" : "so " + left + " more fit") + ".";
  }
  function neverSayProblem(text) {
    const rule = limits().never_say || {}, least = rule.min_chars || 3, leastCjk = rule.min_chars_cjk || 2;
    const lines = neverSayLines(text);
    const short = lines.filter((l) => { const k = folded(l.text); return Array.from(k).length < (CJK.test(k) ? leastCjk : least); }).map((l) => l.n);
    const rest = ": at least " + least + " characters (" + leastCjk + " in Chinese, Japanese or Korean).";
    if (short.length) return (short.length === 1 ? "Line " + short[0] + " is" : "Lines " + andList(short) + " are") + " too short" + rest;
    const saved = Number(listenOf(msg.loaded).never_say) || 0, most = rule.entries || 100;
    if (saved + new Set(lines.map((l) => folded(l.text))).size > most) return listFull(saved, most);
    return "";
  }
  const TOWARD_LINE = /^(.+?)(?:\s*[:=]\s*|\s+)([+-]?(?:\d+(?:\.\d*)?|\.\d+))$/;
  const TOWARD_WHO = /^(@?[A-Za-z0-9_.]{2,32}|[0-9]{1,20})$/;
  const towardText = (map) => Object.entries(map).map(([k, v]) => (/^[0-9]+$/.test(k) ? k : "@" + k) + " " + v).join("\n");
  // a typed person is an id or a handle; a key the file already holds (the service keeps any) is read back as it is
  function readToward(text, saved) {
    const chime = limits().chime || {}, most = chime.people || 50, [low, high] = chime.toward || [-1, 1];
    const known = new Map(Object.keys(saved || {}).map((k) => [k.toLowerCase(), k]));
    const map = {};
    let count = 0;
    const lines = text.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i].normalize("NFKC").trim();
      if (!line) continue;
      count++;
      const m = line.match(TOWARD_LINE), n = m ? Number(m[2]) : NaN;
      const who = m ? m[1].replace(/^@/, "").toLowerCase() : "";
      if (!m || !(TOWARD_WHO.test(m[1]) || known.has(who)) || !(n >= low && n <= high)) {
        return { error: "Line " + (i + 1) + ": a user id or @handle, a space, then a number from " + low + " to " + high + "." };
      }
      map[known.get(who) || who] = n;
    }
    return count > most ? { error: "At most " + most + " people." } : { map, error: "" };
  }

  // ── errors under a control: in the place of its hint while they stand ──
  const rowOf = (node) => node.closest(".msg-item, .field") || node.parentElement;
  function hintOf(node) {
    const ids = (node.getAttribute("aria-describedby") || "").split(/\s+/).filter((id) => id && id !== node.id + "Error");
    return ids.map((id) => document.getElementById(id)).find((n) => n && n.matches("p.card-hint")) || null;
  }
  function showError(node, text) {
    const row = rowOf(node), id = node.id + "Error";
    let error = document.getElementById(id);
    if (!error) {
      error = el("p", { class: "card-hint msg-error", id, role: "alert" });
      let after = hintOf(node);
      if (!after || after.parentElement !== row) { after = node; while (after.parentElement && after.parentElement !== row) after = after.parentElement; }
      after.after(error);
    }
    setText(error, text);
    node.setAttribute("aria-invalid", "true");
    const hint = hintOf(node);
    const described = (node.getAttribute("aria-describedby") || "").split(/\s+/).filter((d) => d && d !== id);
    node.setAttribute("aria-describedby", [id, ...described].join(" "));
    if (hint) { hint.dataset.blocked = "1"; hint.hidden = true; }
    const details = node.closest("details");
    if (details) details.open = true;
  }
  function clearError(node) {
    const error = node.id && document.getElementById(node.id + "Error");
    if (!error) return;
    error.remove();
    node.removeAttribute("aria-invalid");
    const described = (node.getAttribute("aria-describedby") || "").split(/\s+/).filter((d) => d && d !== node.id + "Error");
    if (described.length) node.setAttribute("aria-describedby", described.join(" ")); else node.removeAttribute("aria-describedby");
    const hint = hintOf(node);
    if (hint) { delete hint.dataset.blocked; hint.hidden = !hint.textContent; }
  }

  // ── the card's controls: what each reads from a status, shows, holds now, checks and writes into a save ──
  // base: the saved value it was filled from; filled: what it held right after (changed = shown and not the base).
  function card(spec) {
    const c = { check: () => "", ...spec, node: $(spec.id) };
    c.read = c.read || ((s) => at(s, c.path));
    c.show = c.show || ((v) => { c.node.value = v == null ? "" : v; });
    c.value = c.value || (() => c.node.value);
    c.write = c.write || ((body, v) => put(body, c.path, v));
    c.fill = c.fill || ((s) => { c.base = c.read(s); c.show(c.base); c.filled = JSON.stringify(c.value()); });
    msgControls.push(c);
    msgById[c.id] = c;
    return c;
  }
  const changed = (c) => shownNode(c.node) && !same(c.value(), c.base);
  const typedIn = (c) => JSON.stringify(c.value()) !== c.filled;     // the person changed it since it was filled
  const flag = (id, path, label) => card({ id, path, label, read: (s) => at(s, path) === true,
    show: (v) => { $(id).checked = !!v; }, value: () => $(id).checked });
  function bounds(node, limitPath) {           // the box's min and max from limits; the markup's stay when there are none
    const t = at(limits(), limitPath);
    if (Array.isArray(t) && t.length >= 2) { node.min = t[0]; node.max = t[1]; }
  }
  function number(id, path, limitPath, whole, label) {
    const def = () => rangeOf(limitPath)[2];
    return card({ id, path, label,
      read: (s) => { const v = at(s, path); return typeof v === "number" ? v : def(); },
      show: (v) => { bounds($(id), limitPath); $(id).value = showNumber(v); },
      value: () => { const v = boxNumber($(id)); return v === null ? def() : v; },   // an empty box: the usual value
      check: () => { const v = boxNumber($(id)); return numberProblem(v === null ? def() : v, rangeOf(limitPath, $(id)), whole); } });
  }
  function advisorSelect(id, use, path) {
    const node = $(id), c = card({ id, path: [...path, "advisor"], label: use === "chime" ? "Who decides" : "Who checks her answers" });
    c.read = (s) => {
      const v = at(s, c.path);
      return typeof v === "string" ? v : use === "chime" ? "never" : (limits().post_check || {}).default_advisor || "never";
    };
    c.fill = (s) => {
      c.base = c.read(s);
      const offered = (limits()[use] || {}).advisors || ADVISOR_ORDER;
      const options = ADVISOR_ORDER.filter((n) => offered.includes(n) && (use !== "chime" || n !== "never")).map((n) => [n, ADVISOR_LABELS[n]]);
      if (use === "chime" && c.base === "never" && at(s, [...path, "enabled"]) === true) options.unshift(["never", "Nobody: she never joins"]);
      if (!ADVISOR_ORDER.includes(c.base)) options.unshift([c.base, c.base]);          // a name written into the file by hand
      node.replaceChildren(...options.map(([value, text]) => el("option", { value, text })));
      node.value = options.some(([value]) => value === c.base) ? c.base : options[0][0];
      c.previous = node.value;
      c.filled = JSON.stringify(node.value);
    };
    return c;
  }
  const modelList = () => { const list = ((msg.models && msg.models.options) || {}).surface; return Array.isArray(list) ? list : null; };
  // What "Runs on" offers: a surface option her brain's advise route can run on, one that is switched on and has a
  // model of its own (a disabled option, or one on a native provider, is refused there).
  const offered = (item) => !!(item && item.key && !item.disabled && item.transport !== "native" && item.model);
  const modelName = (item) => (item.name || item.key) + (item.transport === "ollama" ? " · Ollama" : item.transport === "openai_compat" ? " · your server" : "");
  function modelSelect(id, path) {
    const node = $(id), c = card({ id, path: [...path, "advisor_model"], label: "Runs on" });
    c.read = (s) => String(at(s, c.path) || "");
    c.fill = (s) => {
      c.base = c.read(s);
      const list = modelList(), mine = ((msg.models || {}).selections || {}).surface;
      const options = [el("option", { value: "", text: "Her quick model" })];
      for (const item of list || []) {
        if (!offered(item) || (item.key === mine && item.key !== c.base)) continue;      // her quick model is the first option
        options.push(el("option", { value: item.key, text: modelName(item) }));
      }
      if (c.base && !options.some((o) => o.value === c.base)) options.push(el("option", { value: c.base, text: list ? "Gone: " + c.base : c.base }));
      node.replaceChildren(...options);
      node.value = c.base;
      c.filled = JSON.stringify(node.value);
    };
    return c;
  }
  function urlBox(id, path, byId) {
    const c = card({ id, path: [...path, "advisor_url"], label: "Decision server address", checkWith: byId });
    c.read = (s) => String(at(s, c.path) || "");
    c.value = () => $(id).value.trim();
    c.check = () => urlProblem($(id).value.trim(), true);
    c.remotePath = [...path, "advisor_remote"];
    return c;
  }
  // the wait follows its advisor while none is saved (null); a saved number stays until the box is emptied
  function waitBox(id, use, path, byId, label) {
    const node = $(id), c = card({ id, path: [...path, "advisor_timeout_s"], label, use, byId });
    c.read = (s) => { const v = at(s, c.path); return typeof v === "number" ? v : null; };
    c.fill = (s) => {
      c.saved = c.read(s);
      c.base = c.saved === null || c.saved === waitDefault(use, msgById[byId].read(s)) ? null : c.saved;
      bounds(node, [use, "advisor_timeout_s"]);
      node.value = showNumber(c.base === null ? waitDefault(use, $(byId).value) : c.base);
      c.filled = JSON.stringify(c.value());
    };
    c.value = () => {
      const v = boxNumber(node);
      return v === null || v === waitDefault(use, $(byId).value) ? null : Number.isNaN(v) ? "?" : v;
    };
    c.check = () => { const v = boxNumber(node); return v === null ? "" : numberProblem(v, rangeOf([use, "advisor_timeout_s"], node), false); };
    return c;
  }
  function defineControls() {
    for (const bot of Object.keys(BOTS)) {
      const cap = BOTS[bot];
      flag("msg" + cap + "On", [bot, "enabled"], cap + " bot");
      card({ id: "msg" + cap + "Token", path: [bot, "token"], label: "Bot token", token: true, read: () => "",
        value: () => $("msg" + cap + "Token").value.trim(),
        check: () => (/\s/.test($("msg" + cap + "Token").value.trim()) ? "A token has no spaces in it." : "") });
      card({ id: "msg" + cap + "Users", path: [bot, "allowed_users"], label: "Who may text her",
        read: (s) => idList(((s[bot] || {}).allowed_users || []).join(" ")),
        show: (v) => { $("msg" + cap + "Users").value = v.join(", "); },
        value: () => idList($("msg" + cap + "Users").value),
        check: () => {
          const bad = idPieces($("msg" + cap + "Users").value).find((p) => !idOf(p));
          if (bad === undefined) return "";
          return bot === "telegram" ? "Not a Telegram user id: “" + bad + "”. Send your bot /id to see yours."
            : "Not a user id: “" + bad + "”. Ids are digits only, separated by commas.";
        } });
    }
    card({ id: "msgDiscordOwner", path: ["discord", "owner"], label: "Your own Discord user id",
      read: (s) => String(((s.discord || {}).owner) || ""),
      value: () => { const text = $("msgDiscordOwner").value.trim(); return idOf(text) || text; },
      check: () => { const text = $("msgDiscordOwner").value.trim(); return !text || idOf(text) ? "" : "A Discord user id is digits only, like 123456789012345678."; } });
    flag("msgSfxOn", ["sfx_emoji"], "Her sounds as emoji");
    flag("msgListenOn", [...LP, "enabled"], "Server channels");
    card({ id: "msgDiscordNames", path: [...LP, "nicknames"], label: "Her names",
      read: (s) => (listenOf(s).nicknames || []).map(String),
      show: (v) => { $("msgDiscordNames").value = v.join("\n"); },
      value: () => [...new Set($("msgDiscordNames").value.split(/\r?\n/).map((n) => n.split(/\s+/).filter(Boolean).join(" ")).filter(Boolean))],
      check: () => {
        const most = (limits().listen || {}).nicknames || 20, n = msgById.msgDiscordNames.value().length;
        return n > most ? "At most " + most + " names: this is " + n + "." : "";
      } });
    flag("msgChimeOn", [...CP, "enabled"], "Join in without being asked");
    advisorSelect("msgChimeBy", "chime", CP);
    modelSelect("msgChimeModel", CP);
    urlBox("msgChimeUrl", CP, "msgChimeBy");
    number("msgEagerness", [...CP, "eagerness"], ["chime", "eagerness"], false, "How readily (0 to 1)");
    number("msgWindow", [...LP, "continue_window_s"], ["listen", "continue_window_s"], false, "Follow-ups count for (s)");
    number("msgContext", [...LP, "context_messages"], ["listen", "context_messages"], true, "Background messages");
    number("msgContextAge", [...LP, "context_max_age_s"], ["listen", "context_max_age_s"], false, "Background kept for (s)");
    number("msgPerHour", [...CP, "per_hour"], ["chime", "per_hour"], true, "Joins an hour, at most");
    number("msgCooldown", [...CP, "cooldown_s"], ["chime", "cooldown_s"], false, "Pause between joins (s)");
    number("msgAsks", [...CP, "asks_per_hour"], ["chime", "asks_per_hour"], true, "Questions an hour");
    waitBox("msgChimeWait", "chime", CP, "msgChimeBy", "Wait for an answer (s)");
    card({ id: "msgToward", path: [...CP, "eagerness_toward"], label: "Readier toward certain people",
      read: (s) => { const m = at(s, [...CP, "eagerness_toward"]); return m && typeof m === "object" ? m : {}; },
      show: (m) => { $("msgToward").value = towardText(m); },
      value: () => {                          // the box as it was filled is the saved map, whatever its keys look like
        const base = msgById.msgToward.base || {}, text = $("msgToward").value;
        if (text === towardText(base)) return base;
        const r = readToward(text, base);
        return r.error ? { "?": text } : r.map;
      },
      check: () => readToward($("msgToward").value, msgById.msgToward.base).error });
    flag("msgPublicOn", [...LP, "public_enabled"], "Channels open to everyone");
    card({ id: "msgNeverSay", path: [...LP, "never_say_add"], label: "Never say there", read: () => [],
      show: () => { $("msgNeverSay").value = ""; },                  // never filled: the saved entries stay on this PC
      value: () => neverSayLines($("msgNeverSay").value).map((l) => l.text),
      check: () => neverSayProblem($("msgNeverSay").value) });
    advisorSelect("msgCheckBy", "post_check", PP);
    modelSelect("msgCheckModel", PP);
    urlBox("msgCheckUrl", PP, "msgCheckBy");
    number("msgCaution", [...PP, "caution"], ["post_check", "caution"], false, "Caution (0 to 1)");
    number("msgBudgetHour", [...LP, "public_budget", "per_hour"], ["public", "budget", "per_hour"], true, "Answers an hour");
    number("msgBudgetDay", [...LP, "public_budget", "per_day"], ["public", "budget", "per_day"], true, "Answers a day");
    waitBox("msgCheckWait", "post_check", PP, "msgCheckBy", "Wait for the check (s)");
    card({ id: "msgOwnerName", path: [...LP, "public_owner_name"], label: "She may say your Discord name",
      read: (s) => (listenOf(s).public_owner_name === "display" ? "display" : "never"),
      show: (v) => { $("msgOwnerName").checked = v === "display"; }, value: () => ($("msgOwnerName").checked ? "display" : "never") });
  }
  defineControls();

  // ── what is shown, and the words of the state lines and hints ──
  function msgLayout() {
    const s = msg.loaded, d = s.discord || {}, t = s.telegram || {}, L = listenOf(s), live = liveOf(s, "discord");
    for (const bot of Object.keys(BOTS)) {
      const cap = BOTS[bot], b = s[bot] || {};
      $("msg" + cap + "Howto").hidden = !!b.token_present;
      $("msg" + cap + "Clear").hidden = !b.token_present;
      setText($("msg" + cap + "Hint"), b.token_present ? (b.token_hint && b.token_hint !== "set" ? "(saved " + b.token_hint + ")" : "(saved)") : "");
      $("msg" + cap + "Token").placeholder = b.token_present ? "blank keeps the saved one" : "paste the bot's token";
      $("msg" + cap + "On").disabled = !b.token_present && !$("msg" + cap + "Token").value.trim();   // the service would switch it off again
    }
    $("msgSfxItem").hidden = !(d.token_present || t.token_present);
    $("msgServers").hidden = $("msgPublic").hidden = !d.token_present;
    const listening = $("msgListenOn").checked, chime = $("msgChimeOn").checked;
    $("msgIntentItem").hidden = !(L.enabled === true && String(live.listen || "").startsWith("mention-only"));
    $("msgListenRows").hidden = !listening;
    $("msgChimeRows").hidden = $("msgChimeMore").hidden = !chime;
    const by = $("msgChimeBy").value, check = $("msgCheckBy").value;
    $("msgChimeModelField").hidden = by !== "brain";
    $("msgChimeUrlField").hidden = by !== "decide";
    $("msgCheckModelField").hidden = check !== "brain";
    $("msgCheckUrlField").hidden = check !== "decide";
    $("msgCautionItem").hidden = $("msgCheckWaitItem").hidden = check === "never";
    const rules = Object.values(L.places || {}).some((e) => !e || e.hear !== "humans") || Object.keys(L.servers || {}).length > 0;
    $("msgRulesBlock").hidden = !(listening || rules);
    $("msgPublicRows").hidden = !$("msgPublicOn").checked;
    $("msgNeverSayClear").hidden = !(Number(L.never_say) > 0);
    // the example names only while nothing is saved: with entries saved, grey names there would read as the list
    $("msgNeverSay").placeholder = Number(L.never_say) > 0 ? "Type more, one per line" : "Sam Example\nSpringfield\nExample Street";
    $("msgDiscordOwnerUse").hidden = !(!d.owner && !$("msgDiscordOwner").value.trim() && live.owner === "the only allowed account" && d.owner_effective);
    $("msgDiscordOwner").placeholder = $("msgDiscordOwnerUse").hidden ? "e.g. 123456789012345678" : "your user id";
    $("msgRulesOffline").hidden = $("msgOpenOffline").hidden = !(msg.channels && msg.channels.connected !== true);
  }
  function ownerHint(s) {
    const d = s.discord || {}, typed = idOf($("msgDiscordOwner").value), users = msgById.msgDiscordUsers;
    if (typed) return ["This account is you. Anyone else on the list is a guest: none of your talks, memories or tools.", false];
    const ids = users.value().filter(idOf), sameList = same(users.value(), users.base);
    if (sameList && liveOf(s, "discord").owner === "the only allowed account" && d.owner_effective) return ["Empty, so she takes " + d.owner_effective + ", the only id on your list, for you.", false];
    if (!sameList && ids.length === 1) return ["Empty, so she takes " + ids[0] + ", the only id on your list, for you.", false];
    if (ids.length >= 2) return ["She cannot tell which listed account is you, so every DM counts as yours. Enter your own id.", true];
    if (listenOf(s).public_enabled === true) return ["Channels open to everyone stay closed until she knows which account is you.", true];
    return ["In Discord: Settings → Advanced → Developer Mode, then right-click your name → Copy User ID.", false];
  }
  function modelHint(id, use) {
    const list = modelList(), node = $(id);
    if (!list) return ["Her model list cannot be read now (is the brain running?).", false];
    const key = node.value || ((msg.models || {}).selections || {}).surface;
    const item = list.find((o) => o && o.key === key);
    if (node.value && !offered(item)) return ["That model is not offered any more: choose another.", true];
    if (use === "post_check") return ["Her answer and the message it replies to are sent to this model.", false];
    const name = item ? item.name || item.key : "Her quick model";
    if (item && item.transport === "ollama") return [name + ", on your own network: the channel's lines stay with you.", false];
    if (item && item.transport === "openai_compat") return [name + ". Each question sends the channel's last few messages to your OpenAI-compatible server.", false];
    return [name + ". Each question sends the channel's last few messages, names included, to its provider.", false];
  }
  function botState(bot, s) {
    const b = s[bot] || {}, live = liveOf(s, bot);
    if (!b.token_present) return ["No token saved.", ""];
    // on a Python of the install's own the update does not install it there: the service's words name that Python
    // (they begin with "discord.py", which keeps its small letter). Otherwise the service's short sentence names the
    // update of the system it runs on (Update_OpenAmika.bat, ./update_openamika.sh on Linux).
    if (bot === "discord" && s.discord_library === false) return [live.own_python === true && live.error ? bare(live.error) + "." : (live.missing ? bare(live.missing) : "discord.py is missing: stop OpenAmika and run Update_OpenAmika.bat") + ".", "err"];
    if (!b.enabled) return ["Switched off.", ""];
    if (live.error) return [sentenceOf(live.error), "err"];
    if (!live.connected) return ["Connecting…", "warn"];
    return ["Online as " + (live.name || "her bot") + ".", "ok"];
  }
  const openCount = (L) => Object.values(L.places || {}).filter((e) => e && e.hear === "humans").length;
  function msgHints() {
    const s = msg.loaded, L = listenOf(s), live = liveOf(s, "discord");
    const label = s.last_chat && s.last_chat.label;
    setText($("msgIntro"), INTRO + (label ? " She speaks first in your last chat: " + label + "." : ""));
    const alert = msg.down || (s.brain === false ? "Not linked to her brain: messages wait until it is up." : "");
    setText($("msgAlert"), alert);
    $("msgAlert").hidden = !alert;
    const [ownerText, ownerWarn] = ownerHint(s);
    setHint($("msgDiscordOwnerHint"), ownerText, ownerWarn);
    const nobody = (bot) => !msgById["msg" + BOTS[bot] + "Users"].value().length && $("msg" + BOTS[bot] + "On").checked;
    setHint($("msgDiscordUsersHint"), nobody("discord") ? "Nobody is on the list, so she answers no one." : "", true);
    setHint($("msgTelegramUsersHint"), nobody("telegram") ? "Nobody is on the list, so she answers no one." : "She takes every account on this list for you: list only yourself.", nobody("telegram"));
    setHint($("msgListenHint"), $("msgListenOn").checked
      ? "She reads the channels her bot can see and answers you and the people on your list when her name comes up or a talk with her goes on."
      : "Off: in a server she answers only an @mention from someone on your list.", false);
    const chimeProblem = (live.advisors || {})["chime-in"];
    setHint($("msgChimeByHint"), $("msgChimeBy").value === "never" ? "Choose who decides, or she never joins in." : chimeProblem ? sentenceOf(chimeProblem) : "", true);
    setHint($("msgChimeModelHint"), ...modelHint("msgChimeModel", "chime"));
    setHint($("msgCheckModelHint"), ...modelHint("msgCheckModel", "post_check"));
    const chimeHost = remoteHost($("msgChimeUrl").value.trim()), checkHost = remoteHost($("msgCheckUrl").value.trim());
    setHint($("msgChimeUrlHint"), chimeHost ? "Not on this PC: the channel's last few messages are sent there."
      : "A server with a /decide route. The channel's last few messages are sent to it.", !!chimeHost);
    setHint($("msgCheckUrlHint"), checkHost ? "Not on this PC: her answers and the messages they reply to are sent there."
      : "Her answer and the message it replies to are sent to it.", !!checkHost);
    const open = openCount(L);
    setHint($("msgPublicHint"), $("msgPublicOn").checked
      ? "Anyone in these channels can talk to her, and every answer is paid from your model account. Your talks, memories and tools are never used there."
      : open ? "Off: " + plural(open, "open channel is", "open channels are") + " kept closed."
        : "Off. Anyone in a channel you open could talk to her, paid from your model account.", false);
    const count = Number(L.never_say) || 0, countNode = $("msgNeverSayCount");
    setText(countNode, count ? "(" + count + " saved)" : "(none saved)");
    countNode.classList.toggle("msg-warn", !count && open > 0);
    const lines = neverSayLines($("msgNeverSay").value);
    const split = lines.filter((l) => /[,;，；]/.test(l.text));
    const mark = split.every((l) => /[,，]/.test(l.text)) ? "a comma" : split.every((l) => !/[,，]/.test(l.text)) ? "a semicolon" : "a comma or a semicolon";
    const empty = open > 0 && !count && !lines.length;
    setHint($("msgNeverSayHint"), split.length === 1 ? "Line " + split[0].n + " has " + mark + ". Each line is one entry: split it if these are several."
      : split.length ? "Lines " + andList(split.map((l) => l.n)) + " have " + mark + ". Each line is one entry: split them if they hold several."
        : empty ? "Nothing saved yet: add your name, city and street." : NEVER_SAY_HINT, split.length > 0 || empty);
    const checkProblem = (live.advisors || {})["post check"], check = $("msgCheckBy").value;
    setHint($("msgCheckByHint"), check === "never" ? "Nothing checks her answers: an open channel then stays closed unless you open it without a check."
      : checkProblem ? sentenceOf(checkProblem) : "A model reads each answer before it is posted. With no answer from it, nothing is posted.",
      check === "never" || !!checkProblem);
  }
  function msgStates() {
    const s = msg.loaded, live = liveOf(s, "discord");
    for (const bot of Object.keys(BOTS)) {
      let [text, level] = msg.down ? UNKNOWN : botState(bot, s);      // the last answer's words would be stale
      let n = 0;
      if (bot === "discord" && level === "ok") {
        n = (ownerHint(s)[1] ? 1 : 0) + ($("msgDiscordUsersHint").hidden ? 0 : 1) + ($("msgIntentItem").hidden ? 0 : 1) + unwritable(listenOf(s));
        for (const key of ["tripped", "blocked", "paused", "advisors"]) n += Object.keys(live[key] || {}).length;
      }
      if (bot === "telegram" && level === "ok" && !msgById.msgTelegramUsers.value().length) n = 1;   // she answers no one
      if (n) { text += " " + plural(n, "thing below needs", "things below need") + " a look."; level = "warn"; }
      setText($("msg" + BOTS[bot] + "State"), text);
      $("msg" + BOTS[bot] + "Dot").className = "dot" + (level ? " " + level : "");
    }
  }
  function reconnects(list) {
    const users = msgById.msgDiscordUsers.value();
    return list.some((c) => (c.path[0] === "discord" && ["token", "enabled", "allowed_users", "listen"].includes(c.path[1]))
      || (c.id === "msgDiscordOwner" && c.value() && !users.includes(c.value())));
  }
  function msgPaintNote() {
    let text = msg.note;
    if (!text) {
      const list = msgControls.filter(changed);
      if (list.length && msg.down) text = "Not saved: the messengers service is not answering.";
      else if (list.length) text = msg.moved ? MOVED_WORDS : reconnects(list) ? "Not saved yet. Saving reconnects her Discord bot." : "Not saved yet.";
    }
    setText($("msgNote"), text);
    $("msgNote").hidden = !text;
  }
  // A box of several lines shows what it holds: a row for each line, from its own rows up to 8, then it scrolls.
  const GROWING = ["msgDiscordNames", "msgToward", "msgNeverSay"];
  function fitRows(node) {
    const least = Number(node.dataset.rows || (node.dataset.rows = node.getAttribute("rows") || "2"));
    node.rows = Math.min(8, Math.max(least, node.value.split("\n").length));
  }
  for (const id of GROWING) $(id).addEventListener("input", () => fitRows($(id)));
  function msgPaint() {
    if (!msg.loaded) return;
    GROWING.forEach((id) => fitRows($(id)));
    msgLayout();
    msgHints();
    msgStates();
    msgRowsPaint();
    msgAddPaint();
    msgPaintNote();
    msgActs();
    sheetLayout();                               // an open channel editor follows the status too (its readiness, its state)
    if ((shownNode($("msgRulesAdd")) || shownNode($("msgOpenAdd"))) && !msg.channels) msgChannels();
  }

  // ── her bot's channels: the rows' names and the lists of the two "Add" selects ──
  function msgChannels() {
    if (msg.channelsWait) return msg.channelsWait;
    msg.channelsWait = getJSON("/api/build_f/messengers/channels")
      .then((r) => ({ connected: r.connected === true, servers: Array.isArray(r.servers) ? r.servers : [] }))
      .catch(() => ({ connected: false, servers: [] }))
      .then((r) => { msg.channels = r; msg.channelsAt = Date.now(); msg.channelsWait = null; msgPaint(); return r; });
    return msg.channelsWait;
  }
  function chanInfo(id) {
    const servers = (msg.channels && msg.channels.servers) || [];
    for (let si = 0; si < servers.length; si++) {
      const list = servers[si].channels || [];
      for (let ci = 0; ci < list.length; ci++) if (String(list[ci].id) === String(id)) return { server: servers[si], channel: list[ci], order: [si, ci] };
    }
    return null;
  }
  const serverOf = (sid) => ((msg.channels && msg.channels.servers) || []).find((sv) => String(sv.id) === String(sid)) || null;
  const serverName = (sid) => { const sv = serverOf(sid); return sv && sv.name ? sv.name : "Server " + sid; };
  // her bot may not send messages in a listed channel (the listing's can_send): she answers nothing there (the service
  // skips such a message before her brain is asked)
  const cannotWrite = (c) => "Her bot cannot write here: give it " + (c.kind === "thread" || c.kind === "forum" ? "Send Messages in Threads." : "Send Messages in this channel.");
  const unwritable = (L) => Object.keys(L.places || {}).filter((id) => { const info = chanInfo(id); return !!info && info.channel.can_send === false; }).length;
  function chanTitle(id) {
    const info = chanInfo(id);
    if (!info) return "Channel " + id;
    const c = info.channel;
    return c.kind === "thread" && c.parent ? "#" + c.parent + " › " + c.name : "#" + c.name;
  }
  function msgRowsPaint() {
    const s = msg.loaded, L = listenOf(s), live = liveOf(s, "discord"), places = L.places || {};
    const lists = { rules: [], open: [] };
    for (const [id, entry] of Object.entries(places)) {
      const info = chanInfo(id), parts = [], sentence = (prefix, why) => [prefix + bare(why) + ".", true];
      if ((live.tripped || {})[id]) parts.push(sentence("Switched itself off: ", live.tripped[id]));
      if ((live.blocked || {})[id]) parts.push(sentence("Closed: ", live.blocked[id]));
      if ((live.paused || {})[id]) parts.push(sentence("Paused: ", live.paused[id]));
      const quiet = Number((live.quiet || {})[id]) || 0;     // a channel that switched itself off counts them in its reason
      if (quiet && !(live.tripped || {})[id]) parts.push([plural(quiet, "account", "accounts") + " ignored here for now.", false]);
      if (msg.channels && msg.channels.connected && !info) parts.push(["Her bot cannot see this channel. Its rules are kept.", false]);
      if (info && info.channel.can_send === false) parts.push([cannotWrite(info.channel), true]);
      lists[entry && entry.hear === "humans" ? "open" : "rules"].push({ id, order: info ? info.order : null, title: chanTitle(id),
        where: info ? " · " + (info.server.name || "Server " + info.server.id) : msg.channels && msg.channels.connected ? " · not visible to her bot" : "",
        parts, tripped: !!(live.tripped || {})[id] });
    }
    const order = (a, b) => (a.order && b.order ? a.order[0] - b.order[0] || a.order[1] - b.order[1] : a.order ? -1 : b.order ? 1 : byNumber(a.id, b.id));
    lists.rules.sort(order);
    lists.open.sort(order);
    // a server made deaf outside its listed channels, with none of them listed: a row of its own, so nothing silences her unseen
    const listedOn = new Set(Object.keys(places).map((id) => chanInfo(id)).filter(Boolean).map((info) => String(info.server.id)));
    Object.entries(L.servers || {}).filter(([sid, rule]) => rule && rule.only_places === true && !listedOn.has(String(sid)))
      .sort(([a], [b]) => serverName(a).localeCompare(serverName(b)))
      .forEach(([sid]) => lists.rules.push({ id: sid, server: true, title: serverName(sid), where: " · she hears nothing on this server", parts: [] }));
    const key = JSON.stringify(lists);
    if (key === msg.rowsKey) return;
    msg.rowsKey = key;
    for (const [kind, listId] of [["rules", "msgRules"], ["open", "msgOpen"]]) {
      const list = $(listId), focused = list.contains(document.activeElement) ? document.activeElement : null;
      const again = focused && (focused.dataset.open || focused.dataset.reopen || focused.dataset.hear) ? focused.dataset : null;
      list.replaceChildren(...lists[kind].map((row) => {
        // one line however long the names: the server's name gives way first, then the channel's (the whole is its title)
        const parts = [el("span", { class: "msg-title", text: row.title }), el("span", { class: "msg-where", text: row.where })];
        const head = row.server
          ? el("div", { class: "msg-chan msg-server", title: row.title + row.where }, ...parts)
          : el("button", { type: "button", class: "msg-chan", "aria-haspopup": "dialog", "data-open": row.id, "data-kind": kind, title: row.title + row.where }, ...parts);
        const node = el("div", { class: "msg-row", role: "listitem", "data-id": row.id }, head);
        if (row.parts.length) node.append(el("p", { class: "card-hint" }, ...row.parts.flatMap(([text, warn], i) => [i ? " " : null, warn ? el("span", { class: "msg-warn", text }) : text])));
        if (row.tripped) node.append(el("button", { type: "button", class: "btn small", "data-act": "1", "data-reopen": row.id, text: "Switch back on" }));
        if (row.server) node.append(el("button", { type: "button", class: "btn small", "data-act": "1", "data-hear": row.id, text: "Hear it again" }));
        node.querySelectorAll("[data-act]").forEach((b) => { b.disabled = msg.busy || !!msg.down; });
        return node;
      }));
      if (again) {
        const name = again.open ? "open" : again.reopen ? "reopen" : "hear";
        const back = list.querySelector("[data-" + name + '="' + again[name] + '"]');
        if (back) back.focus();
      }
    }
  }
  function msgAddPaint() {
    const L = listenOf(msg.loaded), most = limits().places || 200, listed = new Set(Object.keys(L.places || {}));
    const full = listed.size >= most, key = JSON.stringify([msg.channels, [...listed].sort(), full]);
    if (key === msg.addKey) return;
    msg.addKey = key;
    for (const [id, label] of [["msgRulesAdd", "Add a channel…"], ["msgOpenAdd", "Open a channel…"]]) {
      const options = [el("option", { value: "", text: full ? most + " channels is the most: remove one first." : label })];
      if (!full && !msg.channels) options.push(el("option", { value: "", disabled: "", text: "Loading her bot's channels…" }));
      for (const server of (!full && msg.channels && msg.channels.servers) || []) {
        const group = el("optgroup", { label: server.name || "Server " + server.id });
        for (const c of server.channels || []) {
          if (listed.has(String(c.id))) continue;                  // a channel is in one list only
          let text = c.kind === "thread" && c.parent ? "#" + c.parent + " › " + c.name : "#" + c.name;
          if (c.kind === "voice" || c.kind === "stage") text += " (voice)";
          if (c.can_send === false) text += " · she cannot write here";
          group.append(el("option", { value: String(c.id), text }));
        }
        if (group.children.length) options.push(group);
      }
      if (!full) options.push(el("option", { value: "paste", text: "Paste a channel id…" }));
      const keep = $(id).value;                  // an option moved to from the keyboard stays while it is still offered
      $(id).replaceChildren(...options);
      $(id).value = [...$(id).options].some((o) => o.value === keep && !o.disabled) ? keep : "";
      $(id).disabled = full;
    }
  }

  // ── reading a status: the first fills the card; later ones (the poll, a save's answer) refill what was not edited ──
  function msgFirstFill(status) {
    msg.loaded = status;
    msg.down = "";
    for (const c of msgControls) c.fill(status);
    msg.filled = true;
    $("msgFields").disabled = false;
    msgPaint();
    const L = listenOf(status);
    if (Object.keys(L.places || {}).length || Object.keys(L.servers || {}).length) msgChannels();
  }
  // poll: never the focused control, and never a control that holds an edit (the note says when its saved value moved);
  // a save's answer: every control that was not edited, and every control that was sent and still holds what was
  // sent (what was typed into it while the save ran stays). Both bot tokens are emptied, but for one typed meanwhile.
  function msgRefill(status, sent, poll) {
    const before = msg.loaded;
    msg.loaded = status;
    msg.down = "";
    for (const c of msgControls) {
      if (sent && sent.has(c.id) && sent.get(c.id) !== JSON.stringify(c.value())) {   // typed into while its save ran
        const node = c.node, typed = node.type === "checkbox" ? node.checked : node.value;
        c.fill(status);                          // what is saved now is what a later save compares with
        if (node.type === "checkbox") node.checked = typed; else node.value = typed;
        continue;
      }
      if (c.token && !poll) { c.fill(status); continue; }
      const moved = !same(c.read(status), c.read(before));
      if (poll && document.activeElement === c.node) { if (moved && typedIn(c)) msg.moved = true; continue; }
      if (typedIn(c) && !(sent && sent.has(c.id))) {
        if (poll && moved) msg.moved = true;
        const details = c.node.closest("details");       // a closed disclosure that holds an unsaved change opens
        if (details && !details.open && (!poll || moved) && changed(c)) details.open = true;
        continue;
      }
      c.fill(status);
    }
    if (!poll) msg.moved = false;
    msgPaint();
  }
  async function msgLoad() {
    const seq = msg.seq;
    let status;
    try {
      status = await getJSON("/api/build_f/messengers");
    } catch (_) {
      if (seq !== msg.seq) return;
      msg.down = msg.filled ? "The messengers service stopped answering. launch.py starts it; this card refreshes when it is up."
        : "The messengers service is not answering, so nothing here can be changed yet. launch.py starts it; this card fills in when it is up.";
      if (msg.loaded) msgPaint();
      else {
        setText($("msgAlert"), msg.down);
        $("msgAlert").hidden = false;
        for (const bot of Object.values(BOTS)) { setText($("msg" + bot + "State"), UNKNOWN[0]); $("msg" + bot + "Dot").className = "dot"; }
      }
      return;
    }
    if (seq !== msg.seq || msg.busy) return;      // a save answered meanwhile: its status is the newer one
    if (msg.filled) msgRefill(status, null, true); else msgFirstFill(status);
  }
  function msgModelsLoaded(data) {               // the Brain card read /api/build_f/models: "Runs on" lists them
    msg.models = data;
    if (!msg.filled) return;
    for (const id of ["msgChimeModel", "msgCheckModel"]) if (!typedIn(msgById[id])) msgById[id].fill(msg.loaded);
    msgPaint();
  }

  // ── a request of this card ──
  const ACTS = ["msgSave", "msgDiscordClear", "msgTelegramClear", "msgReconnect", "msgNeverSayClear", "msgChimeTest", "msgChimeTestUrl",
                "msgCheckTest", "msgCheckTestUrl", "msgSheetSave", "msgSheetRemove"];
  function msgBusy(on, saving) {
    msg.busy = on;
    msgActs();
    setText($("msgSave"), on && saving ? "Saving…" : "Save & connect");
  }
  function msgActs() {                           // a request of the card is running, or the service is not answering
    const off = msg.busy || !!msg.down;
    for (const id of ACTS) $(id).disabled = off;
    document.querySelectorAll("#msgCard [data-act], #msgSheet [data-act]").forEach((b) => { b.disabled = off; });
  }
  const CODE_CONTROLS = { "discord.owner": "msgDiscordOwner", "discord.listen.never_say_add": "msgNeverSay",
    "discord.listen.chime.advisor": "msgChimeBy", "discord.listen.chime.advisor_url": "msgChimeUrl", "discord.listen.chime.advisor_model": "msgChimeModel",
    "discord.listen.post_check.advisor": "msgCheckBy", "discord.listen.post_check.advisor_url": "msgCheckUrl",
    "discord.listen.post_check.advisor_model": "msgCheckModel" };
  function codeNode(code) {                      // the control a refusal's key path names, if one stands for it
    const sheet = msg.sheet;
    if (sheet && code.startsWith("discord.listen.server.")) return $("sheetOnly");
    if (sheet && code.startsWith("discord.listen.place." + sheet.id + ".")) {
      const key = code.slice(("discord.listen.place." + sheet.id + ".").length);
      const item = sheet.items.find((it) => it.key && it.key.join(".") === key && !it.row.hidden);
      return item ? item.node : null;
    }
    return CODE_CONTROLS[code] && shownNode($(CODE_CONTROLS[code])) ? $(CODE_CONTROLS[code]) : null;
  }
  function msgRefused(error) {                   // the card keeps what was typed, whatever the answer
    if (error.status === 409) { toast(BUSY_WORDS, true); return; }
    const message = String(error.message || error);
    const node = error.status === 400 && error.code ? codeNode(error.code) : null;
    if (node) { showError(node, message); node.focus(); }
    else if (msg.sheet) { setText($("msgSheetError"), message); $("msgSheetError").hidden = false; }
    toast(message, true);
  }
  async function msgSend(body, sent, saving) {
    if (msg.busy) return null;
    msgBusy(true, saving);
    msg.seq++;
    try {
      const result = await postAction("/api/build_f/messengers", "messengers", body);
      msg.seq++;
      msgRefill(result, sent || new Map(), false);
      return result;
    } catch (error) {
      msgRefused(error);
      return null;
    } finally { msgBusy(false); }
  }
  const restartWords = (restarted) => { const r = restarted || []; return r.length > 1 ? " Her bots are reconnecting." : r.length ? " Her " + (BOTS[r[0]] || r[0]) + " bot is reconnecting." : ""; };
  function labelOf(path) {
    const card = msgControls.find((c) => c.path.join(".") === path);
    if (card) return card.label;
    const item = msg.sheet && msg.sheet.items.find((it) => it.key && path.endsWith("." + it.key.join(".")));
    return item ? item.label : path;
  }
  function savedWords(result, lines) {           // [toast, is an error]: what the save did, in the order of setup_ui 8.4
    const saved = result.saved || {}, live = result.live || {};
    for (const bot of Object.keys(BOTS)) {
      const error = (live[bot] || {}).error;
      if (error) { msg.note = BOTS[bot] + ": " + error; return ["Saved, but " + BOTS[bot] + " could not connect: " + error, true]; }
    }
    const unread = saved.unread || [];
    if (unread.length) return ["Saved, but " + plural(unread.length, "value was", "values were") + " not read: " + unread[0] + ".", true];
    let text = "Saved." + restartWords(saved.restarted);
    const kept = Object.entries(saved.changed || {});
    if (kept.length) text += " “" + labelOf(kept[0][0]) + "” was kept at " + showNumber(Number(kept[0][1])) + ", the nearest it can be.";
    const never = saved.never_say;
    if (never && lines) {
      text += " " + plural(Number(never.added) || 0, "entry", "entries") + " added, " + (Number(never.total) || 0) + " in all.";
      const again = (never.not_added || []).map((p) => (lines[p - 1] ? lines[p - 1].n : p));
      if (again.length) text += again.length === 1 ? " Line " + again[0] + " was already on the list." : " Lines " + andList(again) + " were already on the list.";
    }
    const tripped = Object.keys(liveOf(result, "discord").tripped || {});
    if ((saved.restarted || []).includes("discord") && tripped.length) text += " " + andList(tripped.map(chanTitle)) + (tripped.length === 1 ? " stays" : " stay") + " switched off.";
    return [text, false];
  }

  // ── Save & connect: only what changed here, after its checks and questions ──
  async function msgSaveCard() {
    if (!msg.filled || msg.busy) return;
    msg.note = "";
    const failing = [];
    for (const c of msgControls) {
      // only what was changed here is checked; a decision server's address also when its advisor was just chosen
      if (!shownNode(c.node) || !(changed(c) || (c.checkWith && changed(msgById[c.checkWith])))) continue;
      const problem = c.check();
      if (problem) { showError(c.node, problem); failing.push(c); }
    }
    if (failing.length) {
      msg.note = "Not saved: " + plural(failing.length, "field needs", "fields need") + " a look.";
      msgPaint();
      toast(msg.note, true);
      failing[0].node.focus();
      return;
    }
    const body = {}, sent = new Map();          // each control sent, and what it held when it was sent
    for (const c of msgControls) if (changed(c)) { c.write(body, c.value()); sent.set(c.id, JSON.stringify(c.value())); }
    for (const [byId, waitId] of [["msgChimeBy", "msgChimeWait"], ["msgCheckBy", "msgCheckWait"]]) {
      const wait = msgById[waitId];            // a new advisor: a wait saved for the old one follows the new one again
      if (sent.has(byId) && !sent.has(waitId) && shownNode(wait.node) && wait.value() === null && wait.saved !== null) { put(body, wait.path, null); sent.set(waitId, JSON.stringify(null)); }
    }
    if (!sent.size) { toast("Nothing changed yet."); return; }
    if (sent.has("msgPublicOn") && $("msgPublicOn").checked && !idOf($("msgDiscordOwner").value) && !(msg.loaded.discord || {}).owner_effective
        && !confirm("Channels open to everyone stay closed until she knows which account is you. Switch them on anyway?")) return;
    for (const [id, what] of [["msgChimeUrl", "the channel's last few messages"], ["msgCheckUrl", "her answers and the messages they reply to"]]) {
      const c = msgById[id];
      if (!sent.has(id) || !c.value()) continue;
      const host = remoteHost(c.value());
      if (host) {
        if (!confirm(host + " is not this PC. Send " + what + " there?")) return;
        put(body, c.remotePath, true);
      } else if (at(msg.loaded, c.remotePath) === true) put(body, c.remotePath, false);
    }
    const lines = sent.has("msgNeverSay") ? neverSayLines($("msgNeverSay").value) : null;
    const result = await msgSend(body, sent, true);
    if (!result) return;
    const [text, isError] = savedWords(result, lines);
    msgPaint();
    toast(text, isError);
  }
  $("msgSave").addEventListener("click", async (event) => { await msgSaveCard(); focusNear(event, $("msgSave")); });
  for (const type of ["input", "change"]) {
    $("msgFields").addEventListener(type, (event) => {
      if (!msg.filled) return;
      const target = event.target;
      if (type === "input" || target.tagName === "SELECT" || target.type === "checkbox") clearError(target);
      if (type === "change" && target.id === "msgChimeBy") followAdvisor("msgChimeBy", "msgChimeWait", "chime");
      if (type === "change" && target.id === "msgCheckBy") {
        followAdvisor("msgCheckBy", "msgCheckWait", "post_check");
        const url = at(msg.loaded, [...CP, "advisor_url"]);
        if (target.value === "decide" && !$("msgCheckUrl").value.trim() && url) $("msgCheckUrl").value = url;    // sent with Save
      }
      msg.note = "";
      msgPaint();
    });
  }
  function followAdvisor(byId, waitId, use) {    // the wait box held the old advisor's wait: it takes the new one's
    const by = msgById[byId], box = $(waitId), v = boxNumber(box);
    if (v === null || v === waitDefault(use, by.previous)) box.value = showNumber(waitDefault(use, $(byId).value));
    by.previous = $(byId).value;
  }
  $("msgDiscordOwnerUse").addEventListener("click", () => {
    $("msgDiscordOwner").value = String((msg.loaded.discord || {}).owner_effective || "");
    msgPaint();
    $("msgDiscordOwner").focus();
  });

  // ── the acts that go at once ──
  // After an act from the keyboard (or a screen reader) the focus stays on its button, or moves to a neighbour that
  // stays when the refill took the button away, so it is not sent back to the top of the page. A click or a tap
  // moves nothing, so no phone keyboard opens.
  const usable = (node) => !!node && node !== document.body && node.isConnected && shownNode(node) && !node.disabled && node.getClientRects().length > 0;
  function focusNear(event, button, ...neighbours) {
    if (!event || event.detail !== 0 || usable(document.activeElement)) return;
    const node = [button, ...neighbours].map((n) => (typeof n === "function" ? n() : n)).find(usable);
    if (node) node.focus();
  }
  for (const bot of Object.keys(BOTS)) {
    $("msg" + BOTS[bot] + "Clear").addEventListener("click", async (event) => {
      if (!confirm("Forget the " + BOTS[bot] + " bot token? Her " + BOTS[bot] + " bot goes offline until you paste one again.")) return;
      if (await msgSend({ [bot]: { clear_token: true } })) toast(BOTS[bot] + " token forgotten.");
      focusNear(event, $("msg" + BOTS[bot] + "Clear"), $("msg" + BOTS[bot] + "Token"));
    });
  }
  $("msgNeverSayClear").addEventListener("click", async (event) => {
    const n = Number(listenOf(msg.loaded).never_say) || 0;
    if (!confirm(n === 1 ? "Clear the never-say entry? It cannot be shown or brought back."
      : "Clear all " + n + " never-say entries? They cannot be shown or brought back.")) return;
    if (await msgSend({ discord: { listen: { clear_never_say: true } } })) toast("Never-say list cleared.");
    focusNear(event, $("msgNeverSayClear"), $("msgNeverSay"));
  });
  $("msgReconnect").addEventListener("click", async (event) => {
    if (await msgSend({ discord: { reconnect: true } })) toast("Her Discord bot is reconnecting.");
    focusNear(event, $("msgReconnect"), $("msgListenOn"));
  });
  async function msgTest(use) {
    const ids = use === "chime" ? ["msgChimeBy", "msgChimeModel", "msgChimeUrl", "msgChimeWait"] : ["msgCheckBy", "msgCheckModel", "msgCheckUrl", "msgCheckWait"];
    if (ids.some((id) => changed(msgById[id]))) { toast("Save first: Test asks the saved advisor."); return; }
    if (msg.busy) return;
    msgBusy(true);
    try {
      const r = await postAction("/api/build_f/messengers/advisor_test", "messengers", { use: use === "chime" ? "chime" : "post" });
      const why = bare(r.why) || "nothing came back";
      if (r.answered) toast("Answered in " + r.ms + " ms.");
      else toast(/^no answer\b/i.test(why) ? capital(why) + "." : "No answer: " + why + ".", true);   // "No answer within 2 s."
    } catch (error) { msgRefused(error); }
    finally { msgBusy(false); }
  }
  for (const [id, use] of [["msgChimeTest", "chime"], ["msgChimeTestUrl", "chime"], ["msgCheckTest", "post_check"], ["msgCheckTestUrl", "post_check"]]) {
    $(id).addEventListener("click", async (event) => { await msgTest(use); focusNear(event, $(id)); });
  }
  for (const listId of ["msgRules", "msgOpen"]) {
    $(listId).addEventListener("click", async (event) => {
      const button = event.target.closest("button");
      if (!button || button.disabled) return;
      if (button.dataset.open) openSheet({ id: button.dataset.open, kind: button.dataset.kind, opener: button });
      else if (button.dataset.reopen) {
        const id = button.dataset.reopen, title = chanTitle(id);
        if (await msgSend({ discord: { reopen: [id] } })) toast(title + " is switched back on.");
        focusNear(event, () => document.querySelector('[data-reopen="' + id + '"]'), () => document.querySelector('[data-open="' + id + '"]'));
      } else if (button.dataset.hear) {
        const sid = button.dataset.hear, name = serverName(sid);
        if (await msgSend({ discord: { listen: { server: { [sid]: null } } } })) toast("She hears " + name + " again.");
        focusNear(event, () => document.querySelector('[data-hear="' + sid + '"]'), $("msgRulesAdd"), $("msgListenOn"));
      }
    });
  }
  // A pick in the select's list (a click, a tap, a phone's picker, Enter in the open list) opens the editor at once.
  // An arrow key or a typed letter on the closed select only moves through the options, as Windows lets it, and
  // Enter, or Space on a chosen option, then opens the editor for the option shown.
  const BROWSE_KEYS = /^(ArrowUp|ArrowDown|ArrowLeft|ArrowRight|Home|End|PageUp|PageDown)$/;
  for (const [id, kind] of [["msgRulesAdd", "rules"], ["msgOpenAdd", "open"]]) {
    const select = $(id);
    let browsing = false;
    const openChosen = () => {
      const value = select.value;
      select.value = "";
      browsing = false;
      if (value) openSheet({ id: value === "paste" ? "" : value, kind, paste: value === "paste", opener: select });
    };
    select.addEventListener("keydown", (event) => {
      if (["Shift", "Control", "Alt", "Meta"].includes(event.key)) return;
      if (event.key === "Enter" || (event.key === " " && select.value)) {
        if (select.value) { event.preventDefault(); openChosen(); }
        return;
      }
      const list = event.key === " " || event.key === "F4" || (event.altKey && /^Arrow(Up|Down)$/.test(event.key));   // they open the list
      browsing = !list && (BROWSE_KEYS.test(event.key) || (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey));
    });
    select.addEventListener("pointerdown", () => { browsing = false; });
    select.addEventListener("change", () => { if (!browsing) openChosen(); });
    select.addEventListener("blur", () => { if (!msg.sheet) { select.value = ""; browsing = false; } });   // nothing half chosen stays
    select.addEventListener("focus", () => { if (!msg.channelsWait && Date.now() - msg.channelsAt > 10000) msgChannels(); });
  }

  // ── the channel editor: works on a copy of the saved entry and saves its own channel at once ──
  function readiness(sheet) {
    const s = msg.loaded, live = liveOf(s, "discord"), ready = live.public_ready || {};
    const checkBy = $("msgCheckBy").value, waiver = sheet.items.find((it) => it.waiver && !it.row.hidden);
    const waived = !!waiver && waiver.value() === (waiver.id === "sheetUnchecked");
    const count = Number(listenOf(s).never_say) || 0;
    const blocking = [], until = [], warnings = [];
    if (listenOf(s).public_enabled !== true) {   // switched on in the card only: every open channel stays closed
      blocking.push("“Channels open to everyone” is not saved yet");
      until.push("you save the card with it switched on");
    }
    if (!(s.discord || {}).owner_effective) { blocking.push("she does not know which account is you"); until.push("she knows which account is you"); }
    // public_ready.brain is false while her brain is not linked too (the service's own "her brain is not linked", the
    // words of the row and the card's alert): only a linked brain that does not say it keeps audiences apart is an older one
    if (ready.brain !== true && s.brain !== true) { blocking.push("her brain is not linked"); until.push("her brain is linked"); }
    else if (ready.brain !== true) { blocking.push("her brain is older than this service"); until.push("OpenAmika is updated and restarted"); }
    // what checks her answers as saved: the status reads that one, not the choice still to be saved
    const savedBy = (listenOf(s).post_check || {}).advisor || (limits().post_check || {}).default_advisor;
    if (!waived && checkBy === "never") { blocking.push("nothing checks her answers"); until.push("a check is chosen"); }
    else if (!waived && savedBy && checkBy !== savedBy) { blocking.push("the check you chose is not saved yet"); until.push("you save the card"); }
    else if (!waived && ready.check !== true && ready.check_unasked) {      // only a save fixes it: no address, or none allowed
      // the service's reason holds a colon of its own: in a list of items its cause goes in brackets
      blocking.push((bare(ready.check_problem) || "her post check cannot be asked").replace(/^(her post check cannot be asked): (.+)$/, "$1 ($2)"));
      until.push("her post check can be asked");
    } else if (!waived && ready.check !== true) { blocking.push("her post check did not answer"); until.push("her post check answers again"); }
    if (!count) warnings.push("the never-say list is empty");
    if (String(live.listen || "").startsWith("mention-only")) warnings.push("Discord has not granted the Message Content Intent");
    // her bot's own reach, from the channel listing: a permission can be given later, so neither blocks a save
    const info = sheet.id ? chanInfo(sheet.id) : null, access = [];
    if (sheet.id && msg.channels && msg.channels.connected && !info) access.push(["her bot cannot see this channel", "Her bot cannot see this channel."]);
    else if (info && info.channel.can_send === false) access.push(["her bot cannot write here", cannotWrite(info.channel)]);
    return { blocking, until, warnings, access, waived, count };
  }
  // The opened channel's own state, as its row on the card says it: switched itself off, paused by a spent budget, or
  // closed for a reason the checklist does not name. While any of these holds the editor never says "Ready".
  function channelState(sheet, r) {
    if (!sheet.id || sheet.isNew) return [];
    const live = liveOf(msg.loaded, "discord"), out = [];
    if ((live.tripped || {})[sheet.id]) out.push("Switched itself off: " + bare(live.tripped[sheet.id]) + ".");
    if ((live.paused || {})[sheet.id]) out.push("Paused: " + bare(live.paused[sheet.id]) + ".");
    if ((live.blocked || {})[sheet.id] && !r.blocking.length) out.push("Closed: " + bare(live.blocked[sheet.id]) + ".");
    return out;
  }
  // "Not ready" only while something closes the channel (D2); with only warnings strangers are answered there, so it
  // says "Ready, but …". Her bot's reach (it cannot see the channel, or write in it) is a sentence of its own.
  function readyWords(sheet) {
    const r = readiness(sheet), own = [...channelState(sheet, r), ...r.access.map(([, sentence]) => sentence)];
    if (!own.length && !r.blocking.length && !r.warnings.length) {
      return ["Ready: she knows which account is you, her answers are " + (r.waived ? "not checked" : "checked") + " and " +
        plural(r.count, "never-say entry is", "never-say entries are") + " saved.", false];
    }
    const missing = r.blocking.length
      ? "Not ready: " + andList([...r.blocking, ...r.warnings]) + ". She stays deaf here until " + andList(r.until) + "."
      : !r.warnings.length ? "" : own.length ? capital(andList(r.warnings)) + "." : "Ready, but " + andList(r.warnings) + ".";
    return [[...own, missing].filter(Boolean).join(" "), true];
  }
  function sheetTitle(sheet) {
    if (sheet.paste && !sheet.id) return "A channel by its id";
    return chanTitle(sheet.id);
  }
  function paintSheetTitle(sheet) {              // one line: an id in the narrower digits, a long name cut (the whole is its title)
    const node = $("msgSheetTitle"), text = sheetTitle(sheet), id = /^Channel ([0-9]+)$/.exec(text);
    if (node.textContent === text) return;
    node.replaceChildren(...(id ? ["Channel ", el("span", { class: "msg-id", text: id[1] })] : [text]));
    node.title = text;
  }
  function sheetMeta(sheet) {
    const where = sheet.server ? sheet.server.name || "Server " + sheet.server.id : "Server not known";
    return where + " · " + (sheet.open ? (sheet.isNew ? "opening to everyone" : "open to everyone") : (sheet.isNew ? "new" : "people on your list"));
  }
  function openSheet(opts) {
    if (!msg.loaded || $("msgSheet").open) return;   // a closed editor whose close event is still to come is done
    const s = msg.loaded, L = listenOf(s), lim = limits(), open = opts.kind === "open";
    const saved = opts.id && (L.places || {})[opts.id] ? copy(L.places[opts.id]) : null;
    const flags = ((lim.place || {}).flags || {})[open ? "humans" : "allowlist"] || {};
    const info = opts.id ? chanInfo(opts.id) : null;
    const sheet = msg.sheet = { open, id: opts.id || "", paste: !!opts.paste, opener: opts.opener, saved, isNew: !saved,
      entry: saved ? copy(saved) : open ? { hear: "humans" } : {}, items: [], server: info ? info.server : null };
    const listening = () => $("msgListenOn").checked;
    const item = (spec) => { sheet.items.push(spec); return spec; };
    const hintP = (id, text) => (text ? el("p", { class: "card-hint", id: id + "Hint", text }) : null);
    function swItem(id, key, label, hint, more) {
      const input = el("input", { type: "checkbox", role: "switch", id, "aria-describedby": hint ? id + "Hint" : null });
      const row = el("div", { class: "msg-item" }, el("label", { class: "msg-set" }, el("span", { class: "msg-name", text: label }),
        el("span", { class: "switch" }, input, el("span", { class: "track" }))), hintP(id, hint));
      const def = flags[key.join(".")] === true, given = at(sheet.entry, key);
      input.checked = typeof given === "boolean" ? given : def;
      return item({ id, key, label, row, node: input, def, initial: input.checked, value: () => input.checked,
        write: (entry) => (input.checked === def ? drop(entry, key) : put(entry, key, input.checked)), ...more });
    }
    function numItem(id, key, label, limitPath, placeholder, whole, hint, more) {
      const range = rangeOf(limitPath);
      const input = el("input", { type: "number", id, min: range[0], max: range[1], step: whole ? "1" : range[1] <= 1 ? "0.05" : "1",
        placeholder: showNumber(placeholder), "aria-describedby": hint ? id + "Hint" : null });
      const given = at(sheet.entry, key);
      input.value = showNumber(given);
      const row = el("div", { class: "msg-item" }, el("div", { class: "msg-set" }, el("label", { class: "msg-name", for: id, text: label }), input), hintP(id, hint));
      return item({ id, key, label, row, node: input, initial: input.value.trim(), value: () => input.value.trim(),
        check: () => { const v = boxNumber(input); return v === null ? "" : numberProblem(v, rangeOf(limitPath, input), whole); },
        write: (entry) => (input.value.trim() === "" ? drop(entry, key) : put(entry, key, Number(input.value))), ...more });
    }
    function mutedItem() {
      const id = "sheetMuted", input = el("input", { type: "text", id, autocomplete: "off", spellcheck: "false", placeholder: "ids, separated by commas", "aria-describedby": id + "Hint" });
      input.value = (Array.isArray(sheet.entry.muted) ? sheet.entry.muted : []).map(String).join(", ");
      const row = el("div", { class: "field" }, el("label", { for: id, text: "Ignored accounts (user ids)" }), input, hintP(id, "Their messages here are as if never written."));
      return item({ id, key: ["muted"], label: "Ignored accounts (user ids)", row, node: input, initial: idList(input.value), value: () => idList(input.value),
        check: () => { const bad = idPieces(input.value).find((p) => !idOf(p)); return bad === undefined ? "" : "Not a user id: “" + bad + "”. Ids are digits only, separated by commas."; },
        write: (entry) => { const ids = idList(input.value); if (ids.length) put(entry, ["muted"], ids); else drop(entry, ["muted"]); } });
    }
    function onlyItem() {
      const it = swItem("sheetOnly", ["only_places"], "Only listed channels there", " ", { only: true, shown: () => !!sheet.server, write: () => {} });
      it.place = () => {                       // the switch belongs to the server: the same state in each of its channels
        const sid = sheet.server && String(sheet.server.id);
        it.node.checked = it.initial = !!sid && at(listenOf(msg.loaded), ["servers", sid, "only_places"]) === true;
        setText($("sheetOnlyHint") || it.row.querySelector("p"), sheet.server ? "On " + (sheet.server.name || "Server " + sid) + " she then hears nothing outside the channels listed on this card, an @mention included." : "");
      };
      it.place();
      return it;
    }
    const cardValue = (path, limitPath) => { const v = at(s, path); return typeof v === "number" ? v : rangeOf(limitPath)[2]; };
    const nodes = [];
    if (sheet.paste) {
      const input = el("input", { type: "text", id: "sheetChannelId", inputmode: "numeric", maxlength: "20", autocomplete: "off", spellcheck: "false", "aria-describedby": "sheetChannelIdHint" });
      nodes.push(el("div", { class: "field" }, el("label", { for: "sheetChannelId", text: "Channel id" }), input,
        el("p", { class: "card-hint", id: "sheetChannelIdHint", text: "In Discord: Settings → Advanced → Developer Mode, then right-click the channel → Copy Channel ID." })));
      input.addEventListener("input", () => {
        sheet.id = idOf(input.value);
        const known = sheet.id ? chanInfo(sheet.id) : null;
        sheet.server = known ? known.server : null;
        const only = sheet.items.find((it) => it.only);
        if (only) only.place();
        paintSheetTitle(sheet);
        setText($("msgSheetMeta"), sheetMeta(sheet));
        sheetLayout();
      });
    }
    nodes.push(el("p", { class: "card-hint", id: "sheetListenOff", text: "Server channels are off: here she answers only an @mention or a reply. The rules that need listening show when it is on." }));
    const more = [];
    if (open) {
      nodes.push(el("p", { class: "card-hint", id: "sheetReady", role: "status" }));
      // a channel that switched itself off is switched back on here too, as from its row on the card
      const reopen = el("button", { type: "button", class: "btn small", id: "sheetReopen", "data-act": "1", text: "Switch back on" });
      reopen.addEventListener("click", async (event) => {
        if (msg.busy || !sheet.id) return;
        const title = sheetTitle(sheet);
        if (await msgSend({ discord: { reopen: [sheet.id] } })) toast(title + " is switched back on.");
        focusNear(event, $("sheetReopen"), $("msgSheetCancel"));
      });
      nodes.push(el("div", { class: "msg-item", id: "sheetReopenItem", hidden: "" }, reopen));
      const check = swItem("sheetCheck", ["post_check", "enabled"], "Check her answers here", " ", { waiver: true, shown: () => $("msgCheckBy").value !== "never",
        write: (entry) => { if (check.node.checked) { drop(entry, ["post_check", "enabled"]); drop(entry, ["unchecked"]); } else { put(entry, ["post_check", "enabled"], false); put(entry, ["unchecked"], true); } } });
      swItem("sheetUnchecked", ["unchecked"], "Open it without a check", "Nothing checks her answers. Off: she stays deaf here until you choose a check.",
        { waiver: true, shown: () => $("msgCheckBy").value === "never" });
      // Off, "Answers to bots in a row" counts nothing, and the service does not read it there: it goes with the switch.
      const bots = swItem("sheetBots", ["answer_bots"], "Let other bots talk to her here", "A bot that @mentions her or replies to her gets an answer. It still cannot DM her.",
        { write: (entry) => { if (bots.node.checked === bots.def) drop(entry, ["answer_bots"]); else put(entry, ["answer_bots"], bots.node.checked);
          if (!bots.node.checked) drop(entry, ["bot_turns"]); } });
      swItem("sheetRemember", ["remember"], "Remember what is said here", "Off: nothing said here goes into her memory.");
      nodes.push(...sheet.items.map((it) => it.row));
      nodes.push(mutedItem().row, onlyItem().row);
      const join = swItem("sheetJoin", ["chime", "enabled"], "Join in without being asked here", null, { shown: listening });
      const trip = swItem("sheetTrip", ["trip", "enabled"], "Step in when it goes wrong", "Ignores an account after held-back answers, and switches this channel off when that spreads or she posts far too fast.");
      const joining = () => listening() && join.node.checked && !join.row.hidden, tripping = () => trip.node.checked;
      more.push(
        swItem("sheetNameWake", ["name_wake"], "Her name calls her here", null, { shown: listening }),
        swItem("sheetReplyTo", ["reply_to"], "Answer as a Discord reply", null),
        numItem("sheetTurns", ["per_person", "turns"], "Answers per person", ["place", "per_person", "turns"], rangeOf(["place", "per_person", "turns"])[2], true),
        numItem("sheetTurnsWindow", ["per_person", "window_s"], "Per person, within (s)", ["place", "per_person", "window_s"], rangeOf(["place", "per_person", "window_s"])[2], false),
        numItem("sheetBudgetHour", ["budget", "per_hour"], "Answers an hour here", ["place", "budget", "per_hour"], rangeOf(["place", "budget", "per_hour"])[2], true),
        numItem("sheetBudgetDay", ["budget", "per_day"], "Answers a day here", ["place", "budget", "per_day"], rangeOf(["place", "budget", "per_day"])[2], true),
        numItem("sheetWindow", ["continue_window_s"], "Follow-ups count for (s)", ["place", "continue_window_s"], rangeOf(["place", "continue_window_s"])[2], false, null, { shown: listening }),
        numItem("sheetContext", ["context_messages"], "Background messages", ["listen", "context_messages"], cardValue([...LP, "context_messages"], ["listen", "context_messages"]), true, null, { shown: listening }),
        numItem("sheetContextAge", ["context_max_age_s"], "Background kept for (s)", ["listen", "context_max_age_s"], cardValue([...LP, "context_max_age_s"], ["listen", "context_max_age_s"]), false, null, { shown: listening }),
        numItem("sheetMaxChars", ["max_chars"], "Longest message she reads", ["place", "max_chars"], rangeOf(["place", "max_chars"])[2], true, "In characters. A longer message is cut there."),
        numItem("sheetMaxWait", ["max_wait_s"], "Drop a message after (s)", ["place", "max_wait_s"], rangeOf(["place", "max_wait_s"])[2], false, "A message that waited longer for her is not answered."),
        numItem("sheetCaution", ["post_check", "caution"], "Caution here (0 to 1)", ["post_check", "caution"], cardValue([...PP, "caution"], ["post_check", "caution"]), false, null,
          { shown: () => !check.row.hidden && check.node.checked }),
        numItem("sheetBotTurns", ["bot_turns"], "Answers to bots in a row", ["place", "bot_turns"], rangeOf(["place", "bot_turns"])[2], true, "Then she is quiet toward bots until a person speaks.", { shown: () => bots.node.checked }),
        join,
        numItem("sheetEagerness", ["chime", "eagerness"], "How readily here (0 to 1)", ["chime", "eagerness"], cardValue([...CP, "eagerness"], ["chime", "eagerness"]), false, "Any number here gives this channel its own count of joins.", { shown: joining }),
        numItem("sheetCooldown", ["chime", "cooldown_s"], "Pause between joins (s)", ["chime", "cooldown_s"], cardValue([...CP, "cooldown_s"], ["chime", "cooldown_s"]), false, null, { shown: joining }),
        numItem("sheetPerHour", ["chime", "per_hour"], "Joins an hour, at most", ["chime", "per_hour"], cardValue([...CP, "per_hour"], ["chime", "per_hour"]), true, null, { shown: joining }),
        numItem("sheetAsks", ["chime", "asks_per_hour"], "Questions an hour", ["chime", "asks_per_hour"], cardValue([...CP, "asks_per_hour"], ["chime", "asks_per_hour"]), true, null, { shown: joining }),
        trip,
        numItem("sheetHeld", ["trip", "held"], "Ignore an account after", ["place", "trip", "held"], rangeOf(["place", "trip", "held"])[2], true, "Held-back answers to it. 0: nobody is ignored.", { shown: tripping }),
        numItem("sheetTripWindow", ["trip", "window_s"], "Held-back answers within (s)", ["place", "trip", "window_s"], rangeOf(["place", "trip", "window_s"])[2], false, null, { shown: tripping }),
        numItem("sheetQuiet", ["trip", "quiet_s"], "Ignore it for (s)", ["place", "trip", "quiet_s"], rangeOf(["place", "trip", "quiet_s"])[2], false, null, { shown: tripping }),
        numItem("sheetAccounts", ["trip", "accounts"], "Switch off after (accounts)", ["place", "trip", "accounts"], rangeOf(["place", "trip", "accounts"])[2], true, null, { shown: tripping }),
        numItem("sheetSends", ["trip", "sends"], "Switch off after (messages)", ["place", "trip", "sends"], rangeOf(["place", "trip", "sends"])[2], true, "Her own messages. A loop posts far more than a talk does.", { shown: tripping }),
        numItem("sheetSendsWindow", ["trip", "sends_window_s"], "Her messages within (s)", ["place", "trip", "sends_window_s"], rangeOf(["place", "trip", "sends_window_s"])[2], false, null, { shown: tripping }));
    } else {
      swItem("sheetNameWake", ["name_wake"], "Her name calls her here", null, { shown: listening });
      swItem("sheetReplyTo", ["reply_to"], "Answer as a Discord reply", "Her first message is a reply to the one it answers, which notifies its author.");
      const select = el("select", { id: "sheetJoin" },
        el("option", { value: "", text: "As everywhere" }), el("option", { value: "yes", text: "Yes" }), el("option", { value: "no", text: "No" }));
      const given = at(sheet.entry, ["chime", "enabled"]);
      select.value = given === true ? "yes" : given === false ? "no" : "";
      item({ id: "sheetJoin", key: ["chime", "enabled"], label: "Join in here", node: select, initial: select.value, value: () => select.value, shown: listening,
        row: el("div", { class: "msg-item" }, el("div", { class: "msg-set wide" }, el("label", { class: "msg-name", for: "sheetJoin", text: "Join in here" }), select)),
        write: (entry) => (select.value === "" ? drop(entry, ["chime", "enabled"]) : put(entry, ["chime", "enabled"], select.value === "yes")) });
      nodes.push(...sheet.items.map((it) => it.row));
      nodes.push(mutedItem().row, onlyItem().row);
      // its joining numbers only where she joins in here: "Yes", or "As everywhere" while the card's switch is on
      const joining = () => listening() && (select.value === "yes" || (select.value === "" && $("msgChimeOn").checked));
      more.push(
        numItem("sheetWindow", ["continue_window_s"], "Follow-ups count for (s)", ["listen", "continue_window_s"], cardValue([...LP, "continue_window_s"], ["listen", "continue_window_s"]), false, null, { shown: listening }),
        numItem("sheetContext", ["context_messages"], "Background messages", ["listen", "context_messages"], cardValue([...LP, "context_messages"], ["listen", "context_messages"]), true, null, { shown: listening }),
        numItem("sheetContextAge", ["context_max_age_s"], "Background kept for (s)", ["listen", "context_max_age_s"], cardValue([...LP, "context_max_age_s"], ["listen", "context_max_age_s"]), false, null, { shown: listening }),
        numItem("sheetEagerness", ["chime", "eagerness"], "How readily here (0 to 1)", ["chime", "eagerness"], cardValue([...CP, "eagerness"], ["chime", "eagerness"]), false, "Any number here gives this channel its own count of joins.", { shown: joining }),
        numItem("sheetCooldown", ["chime", "cooldown_s"], "Pause between joins (s)", ["chime", "cooldown_s"], cardValue([...CP, "cooldown_s"], ["chime", "cooldown_s"]), false, null, { shown: joining }),
        numItem("sheetPerHour", ["chime", "per_hour"], "Joins an hour, at most", ["chime", "per_hour"], cardValue([...CP, "per_hour"], ["chime", "per_hour"]), true, null, { shown: joining }),
        numItem("sheetAsks", ["chime", "asks_per_hour"], "Questions an hour", ["chime", "asks_per_hour"], cardValue([...CP, "asks_per_hour"], ["chime", "asks_per_hour"]), true, null, { shown: joining }));
    }
    nodes.push(el("details", { class: "msg-more", id: "sheetMore" }, el("summary", { text: "More rules for this channel" }),
      el("div", { class: "msg-more-body" }, ...more.map((it) => it.row))));
    $("msgSheetBody").replaceChildren(...nodes);
    paintSheetTitle(sheet);
    setText($("msgSheetMeta"), sheetMeta(sheet));
    $("msgSheetError").hidden = true;
    $("msgSheetRemove").hidden = sheet.isNew;
    for (const id of ["msgSheetSave", "msgSheetRemove"]) $(id).disabled = msg.busy || !!msg.down;
    sheetLayout();
    $("msgSheet").showModal();
    const first = [...$("msgSheetBody").querySelectorAll("input, select, textarea, summary")].find((node) => shownNode(node) && node.getClientRects().length);
    if (first) first.focus();                    // the focus starts on its first control; Tab stays inside the dialog
  }
  function sheetLayout() {
    const sheet = msg.sheet;
    if (!sheet) return;
    $("sheetListenOff").hidden = $("msgListenOn").checked;
    for (const it of sheet.items) it.row.hidden = !!it.shown && !it.shown();
    const check = sheet.items.find((it) => it.id === "sheetCheck");
    if (check) setHint($("sheetCheckHint"), check.node.checked ? "" : "Her answers here are posted unchecked.", true);
    if (sheet.open) {
      const [text, warn] = readyWords(sheet);
      setText($("sheetReady"), text);
      $("sheetReady").classList.toggle("msg-warn", warn);
      $("sheetReopenItem").hidden = !(sheet.id && !sheet.isNew && (liveOf(msg.loaded, "discord").tripped || {})[sheet.id]);
    }
  }
  function pasteProblem(text) {
    const id = idOf(text);
    if (!id) return "A channel id is digits only, like 123456789012345678.";
    if (Object.prototype.hasOwnProperty.call(listenOf(msg.loaded).places || {}, id)) return "That channel is already on this card: close this and press its name.";
    const server = serverOf(id);
    return server ? "That is the id of the server " + (server.name || id) + ", not of a channel." : "";
  }
  function closeSheet(focus) {
    if (msg.sheet) msg.sheet.focusAfter = focus;
    if ($("msgSheet").open) $("msgSheet").close();
  }
  $("msgSheet").addEventListener("close", () => {
    if ($("msgSheet").open) return;              // late, and another channel's editor is open by now
    const sheet = msg.sheet;
    msg.sheet = null;
    if (!sheet) return;
    const target = (typeof sheet.focusAfter === "function" ? sheet.focusAfter() : null)
      || (sheet.opener && sheet.opener.isConnected ? sheet.opener : sheet.id && document.querySelector('[data-open="' + sheet.id + '"]'));
    if (target) target.focus();
  });
  $("msgSheetCancel").addEventListener("click", () => closeSheet());
  for (const type of ["input", "change"]) {
    $("msgSheetBody").addEventListener(type, (event) => {
      if (type === "input" || event.target.tagName === "SELECT" || event.target.type === "checkbox") clearError(event.target);
      $("msgSheetError").hidden = true;
      sheetLayout();
    });
  }
  $("msgSheetSave").addEventListener("click", async () => {
    const sheet = msg.sheet;
    if (!sheet || msg.busy) return;
    const failing = [];
    if (sheet.paste) {
      const problem = pasteProblem($("sheetChannelId").value);
      if (problem) { showError($("sheetChannelId"), problem); failing.push($("sheetChannelId")); }
    }
    for (const it of sheet.items) {
      const problem = !it.row.hidden && it.check ? it.check() : "";
      if (problem) { showError(it.node, problem); failing.push(it.node); }
    }
    if (failing.length) { failing[0].focus(); return; }
    const entry = copy(sheet.entry);
    for (const it of sheet.items) if (!it.only && !it.row.hidden && !same(it.value(), it.initial)) it.write(entry);   // an untouched control keeps its key
    const only = sheet.items.find((it) => it.only);
    const onlyChanged = !!only && !only.row.hidden && only.value() !== only.initial;
    if (!sheet.isNew && same(entry, sheet.saved) && !onlyChanged) { closeSheet(); toast("Nothing changed."); return; }
    const title = sheetTitle(sheet);
    let deaf = "";                              // the toast does not call a channel open that stays closed
    if (sheet.open) {
      const r = readiness(sheet), warnings = [...r.access.map(([words]) => words), ...r.warnings];
      if (r.blocking.length && !confirm(title + " is not ready: " + andList([...r.blocking, ...warnings]) + ". Save it anyway? She stays deaf there until " + andList(r.until) + ".")) return;
      if (!r.blocking.length && warnings.length && !confirm(capital(andList(warnings)) + ". Open " + title + " anyway?")) return;
      if (r.blocking.length) deaf = " She stays deaf there until " + andList(r.until) + ".";
    }
    const listen = { place: { [sheet.id]: entry } };
    if (onlyChanged) listen.server = { [String(sheet.server.id)]: only.value() ? { only_places: true } : null };
    const result = await msgSend({ discord: { listen } });
    if (!result) return;
    const id = sheet.id;
    closeSheet(() => document.querySelector('[data-open="' + id + '"]'));
    toast((sheet.open && sheet.isNew && !deaf ? title + " is open to everyone." : title + " saved." + deaf) + restartWords(((result.saved || {}).restarted || []).filter((p) => p === "discord")));
  });
  $("msgSheetRemove").addEventListener("click", async () => {
    const sheet = msg.sheet;
    if (!sheet || sheet.isNew || msg.busy) return;
    const L = listenOf(msg.loaded), title = sheetTitle(sheet), sid = sheet.server ? String(sheet.server.id) : "";
    const last = !!sid && at(L, ["servers", sid, "only_places"]) === true
      && !Object.keys(L.places || {}).some((other) => other !== sheet.id && (chanInfo(other) || { server: {} }).server.id + "" === sid);
    let question = sheet.open ? "Close " + title + " and remove its rules? Strangers there can no longer talk to her."
      : "Remove the rules of " + title + "? It then follows your general settings.";
    if (last) question += " It is the last listed channel on " + (sheet.server.name || "Server " + sid) + ", so she follows your general settings on that server again.";
    if (!confirm(question)) return;
    const list = sheet.open ? "msgOpen" : "msgRules";
    const ids = [...$(list).querySelectorAll("[data-open]")].map((b) => b.dataset.open), at0 = ids.indexOf(sheet.id);
    const next = ids[at0 + 1] || ids[at0 - 1];
    const listen = { place: { [sheet.id]: null } };
    if (last) listen.server = { [sid]: null };
    if (!(await msgSend({ discord: { listen } }))) return;
    closeSheet(() => (next && document.querySelector('[data-open="' + next + '"]')) || $(sheet.open ? "msgOpenAdd" : "msgRulesAdd"));
    toast(sheet.open ? title + " is closed." : title + " removed.");
  });

  ["msgDiscordState", "msgTelegramState"].forEach((id) => { $(id).textContent = "Checking…"; });
  msgLoad();
  setInterval(msgLoad, 10000);

  // ───────────────────── organized category tabs ─────────────────────
  (function initSetupTabs() {
    const bar = $("setupTabs");
    if (!bar) return;
    const btns = [...bar.querySelectorAll("[data-stab]")];
    const panels = [...document.querySelectorAll("[data-stab-panel]")];
    function apply(tab) {
      const valid = btns.some((b) => b.dataset.stab === tab) ? tab : "status";
      btns.forEach((b) => {
        const on = b.dataset.stab === valid;
        b.classList.toggle("active", on);
        b.setAttribute("aria-selected", String(on));
      });
      panels.forEach((p) => {
        const show = valid === "all" || p.dataset.stabPanel === valid;
        p.classList.toggle("setup-tab-hidden", !show);
      });
      try { sessionStorage.setItem("openamika-setup-tab", valid); } catch (_) {}
    }
    btns.forEach((b) => b.addEventListener("click", () => {
      apply(b.dataset.stab);
      window.scrollTo({ top: 0, behavior: "smooth" });
    }));
    let initial = "status";
    try { initial = sessionStorage.getItem("openamika-setup-tab") || "status"; } catch (_) {}
    if (location.hash === "#brain") initial = "brain";
    else if (location.hash === "#voice") initial = "voice";
    else if (location.hash === "#vision") initial = "vision";
    apply(initial);
  })();

  // ───────────────────── mobile-compatible local models (Android GGUF / Ollama) ─────────────────────
  (function initMobileModels() {
    const grid = $("mmGrid");
    const ramPill = $("mmRamPill");
    const engineNote = $("mmEngineNote");
    const summaryEl = $("mmSummary");
    if (!grid || !ramPill || !engineNote) return;

    const FALLBACK_CATALOG = [
      { id: "qwen2.5-0.5b", name: "Qwen2.5 0.5B Instruct", quant: "Q4_K_M", ram_hint: "4 GB+ RAM · Ultra-light", tag: "Fastest", ollama_cmd: "ollama pull qwen2.5:0.5b", approx_bytes: 491000000, url: "https://huggingface.co/bartowski/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/Qwen2.5-0.5B-Instruct-Q4_K_M.gguf?download=true" },
      { id: "gemma-3-1b", name: "Gemma 3 1B IT", quant: "Q4_K_M", ram_hint: "6 GB+ RAM · Natural chat", tag: "Compact", ollama_cmd: "ollama pull gemma3:1b", approx_bytes: 806000000, url: "https://huggingface.co/bartowski/google_gemma-3-1b-it-GGUF/resolve/main/google_gemma-3-1b-it-Q4_K_M.gguf?download=true" },
      { id: "qwen2.5-1.5b", name: "Qwen2.5 1.5B Instruct", quant: "Q4_K_M", ram_hint: "6–8 GB RAM · Balanced", tag: "Recommended", ollama_cmd: "ollama pull qwen2.5:1.5b", approx_bytes: 986000000, url: "https://huggingface.co/bartowski/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/Qwen2.5-1.5B-Instruct-Q4_K_M.gguf?download=true", recommended: true },
      { id: "qwen2.5-3b", name: "Qwen2.5 3B Instruct", quant: "Q4_K_M", ram_hint: "8 GB+ RAM · Richer depth", tag: "Higher Quality", ollama_cmd: "ollama pull qwen2.5:3b", approx_bytes: 1930000000, url: "https://huggingface.co/bartowski/Qwen2.5-3B-Instruct-GGUF/resolve/main/Qwen2.5-3B-Instruct-Q4_K_M.gguf?download=true" },
    ];
    const fmtMb = (b) => b >= 1000000000 ? (b / 1000000000).toFixed(2) + " GB" : Math.round(b / 1000000) + " MB";
    const native = window.AndroidModels && typeof window.AndroidModels.getStateJson === "function" ? window.AndroidModels : null;
    let pollTimer = null;

    async function copyCmd(text) {
      if (native && native.copyText(text)) { toast("Copied: " + text); return; }
      try { await navigator.clipboard.writeText(text); toast("Copied: " + text); }
      catch (_) { toast("Copy manually: " + text); }
    }

    function render() {
      let state = { models: FALLBACK_CATALOG, saved_count: 0, saved_bytes: 0, engine_bundled: false, engine_running: false, download_state: "idle", active_id: "", downloaded_bytes: 0, total_bytes: 0, last_error: "" };
      if (native) {
        try { state = JSON.parse(native.getStateJson()); } catch (_) {}
      }
      if (state.total_ram_mb) {
        const gb = (state.total_ram_mb / 1024).toFixed(1);
        const rec = (state.models || []).find((m) => m.recommended);
        ramPill.textContent = `${gb} GB RAM` + (rec ? ` · Best: ${rec.name.replace(" Instruct", "")}` : "");
      } else {
        ramPill.textContent = "Mobile / Low-RAM GGUF";
      }

      const savedModels = (state.models || []).filter((m) => m.downloaded);
      const savedCount = state.saved_count != null ? state.saved_count : savedModels.length;
      if (summaryEl) {
        if (savedCount > 0 && !state.engine_bundled) {
          summaryEl.hidden = false;
          summaryEl.className = "mm-summary warn";
          summaryEl.replaceChildren(
            el("span", { text: `✓ Detected ${savedCount} GGUF model(s) saved on phone (${fmtMb(state.saved_bytes || savedModels.reduce((a, m) => a + (m.size_bytes || 0), 0))}). Ollama Detect (:11434) won't list these files because this lightweight APK doesn't bundle libllama-server.so yet — use Termux Ollama or Free Groq above to chat right now.` }),
            el("button", {
              type: "button",
              class: "btn small primary",
              text: "Switch to Free Cloud / Groq ↑",
              onclick: () => {
                if ($("provCompat")) $("provCompat").click();
                window.scrollTo({ top: 0, behavior: "smooth" });
              },
            })
          );
        } else if (savedCount > 0 && state.engine_bundled) {
          summaryEl.hidden = false;
          const es = state.engine_state || (state.engine_running ? "ready" : "stopped");
          summaryEl.className = es === "error" ? "mm-summary warn" : "mm-summary";
          if (es === "starting") {
            summaryEl.textContent = `⏳ Starting offline engine on 127.0.0.1:8080… (auto-wiring all 4 roles)`;
          } else if (es === "ready") {
            summaryEl.textContent = state.engine_error
              ? `✓ Offline engine running on 127.0.0.1:8080/v1 · ${state.engine_error}`
              : `✓ Offline engine online (${state.running_model_id || "local GGUF"}) — all 4 roles wired automatically. Zero internet needed!`;
          } else if (es === "error") {
            summaryEl.textContent = `⚠ Offline engine error: ${state.engine_error || "failed to start"}`;
          } else {
            summaryEl.textContent = `✓ Detected ${savedCount} GGUF model(s) ready to run offline right inside OpenAmika. Tap Run On-Device below — auto-starts every launch!`;
          }
        } else {
          summaryEl.hidden = true;
        }
      }

      if (!native) {
        engineNote.textContent = "Direct in-app GGUF downloads run inside the OpenAmika Android APK. On desktop, grab a GGUF file or copy the Ollama pull command.";
      } else if (state.engine_bundled) {
        const es = state.engine_state || (state.engine_running ? "ready" : "stopped");
        engineNote.textContent = es === "starting"
          ? "Loading GGUF model into memory (first load takes ~5–20s depending on model size)…"
          : es === "ready"
          ? "On-device GGUF engine running at 127.0.0.1:8080/v1 — works completely offline."
          : "Tap Run On-Device on any saved model below to run 100% offline inside OpenAmika (no Termux needed).";
      } else {
        engineNote.textContent = "Tip: if you use Termux Ollama, tap Copy Ollama Cmd and run it in Termux — then tap Ollama → Detect models above.";
      }

      const cards = (state.models || FALLBACK_CATALOG).map((m) => {
        const isActiveDl = state.download_state === "downloading" && state.active_id === m.id;
        const pct = isActiveDl && state.total_bytes > 0 ? Math.min(100, Math.round((state.downloaded_bytes / state.total_bytes) * 100)) : 0;
        const actions = [];
        if (native) {
          if (isActiveDl) {
            actions.push(el("button", { type: "button", class: "btn small danger", text: "Cancel", onclick: () => { native.cancelDownload(); setTimeout(render, 200); } }));
          } else if (m.downloaded) {
            if (state.engine_bundled) {
              const isRun = state.engine_running && state.running_model_id === m.id;
              const isStarting = isRun && state.engine_state === "starting";
              actions.push(el("button", {
                type: "button",
                class: isRun ? "btn small danger" : "btn small primary",
                text: isStarting ? "Starting… (Stop)" : (isRun ? "Stop Engine" : "Run On-Device"),
                onclick: async () => {
                  if (isRun) { native.stopLocalEngine(); render(); return; }
                  const res = native.startLocalEngine(m.id);
                  if (res !== "OK") { toast(res, true); return; }
                  toast("Starting " + m.name + " offline on 127.0.0.1:8080…");
                  ensurePolling();
                  render();
                },
              }));
            }
            actions.push(el("button", {
              type: "button",
              class: "btn small danger",
              text: "Delete",
              onclick: () => { native.deleteModel(m.id); toast("Deleted " + m.name); render(); },
            }));
          } else {
            actions.push(el("button", {
              type: "button",
              class: "btn small primary",
              text: "Download GGUF (" + fmtMb(m.approx_bytes) + ")",
              onclick: () => {
                if (!native.startDownload(m.id)) { toast("Another download is already running.", true); return; }
                toast("Downloading " + m.name + "…");
                ensurePolling();
                render();
              },
            }));
          }
        } else {
          actions.push(el("a", { class: "btn small primary", href: m.url, target: "_blank", rel: "noopener", text: "Download GGUF (" + fmtMb(m.approx_bytes) + ")" }));
        }
        actions.push(el("button", { type: "button", class: "btn small", text: "Copy Ollama Cmd", onclick: () => copyCmd(m.ollama_cmd) }));

        const children = [
          el("div", { class: "mm-top" },
            el("div", {},
              el("div", { class: "mm-title", text: m.name }),
              el("div", { class: "mm-meta", text: `${m.quant} · ${fmtMb(m.downloaded ? m.size_bytes : m.approx_bytes)} · ${m.ram_hint}` })),
            el("span", { class: "tag", text: m.downloaded ? "Saved" : m.tag })),
        ];
        if (isActiveDl) {
          children.push(
            el("div", { class: "mm-progress" }, el("div", { class: "mm-bar", style: `width:${pct}%` })),
            el("div", { class: "card-hint", text: `Downloading ${fmtMb(state.downloaded_bytes)} / ${fmtMb(state.total_bytes)} (${pct}%)` })
          );
        } else if (state.download_state === "error" && state.active_id === m.id && state.last_error) {
          children.push(el("div", { class: "card-hint", style: "color:var(--err);", text: "Download failed: " + state.last_error }));
        }
        children.push(el("div", { class: "mm-actions" }, ...actions));
        return el("div", { class: "mm-card" + (m.recommended ? " rec" : "") }, ...children);
      });
      grid.replaceChildren(...cards);

      if (state.download_state === "downloading" || state.engine_state === "starting") {
        window.__oaLastEngState = state.engine_state || "";
        ensurePolling();
      } else {
        if (window.__oaLastEngState === "starting" && state.engine_state === "ready") {
          toast("Offline model online & wired to all 4 roles!");
          try { loadModels(); loadCompat(); health(); } catch (_) {}
        }
        window.__oaLastEngState = state.engine_state || "";
        if (pollTimer) {
          clearInterval(pollTimer);
          pollTimer = null;
        }
      }
    }

    function ensurePolling() {
      if (!pollTimer && native) {
        pollTimer = setInterval(render, 600);
      }
    }
    render();
  })();
})();
