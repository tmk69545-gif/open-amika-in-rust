/* OpenAmika UI — shared chrome (nav, toast, fetch helpers). */
(function () {
  "use strict";
  document.documentElement.classList.add("js");

  const SAKURA = `<svg class="oa-sakura" viewBox="0 0 100 100" aria-hidden="true">
    <g fill="#f4a8c1">
      <ellipse cx="50" cy="26" rx="11" ry="17" transform="rotate(0 50 50)"/>
      <ellipse cx="50" cy="26" rx="11" ry="17" transform="rotate(72 50 50)"/>
      <ellipse cx="50" cy="26" rx="11" ry="17" transform="rotate(144 50 50)"/>
      <ellipse cx="50" cy="26" rx="11" ry="17" transform="rotate(216 50 50)"/>
      <ellipse cx="50" cy="26" rx="11" ry="17" transform="rotate(288 50 50)"/>
      <circle cx="50" cy="50" r="7" fill="#c8385a"/>
    </g></svg>`;

  // Simple / Professional UI mode — pure CSS gating via a class on <html>.
  function uiMode() {
    let mode = "simple";
    try { mode = localStorage.getItem("openamika-ui-mode") || "simple"; } catch (_) {}
    return mode === "pro" ? "pro" : "simple";
  }
  function applyMode(mode) {
    document.documentElement.classList.remove("mode-simple", "mode-pro");
    document.documentElement.classList.add("mode-" + mode);
    try { localStorage.setItem("openamika-ui-mode", mode); } catch (_) {}
    document.querySelectorAll(".oa-mode button").forEach((b) =>
      b.classList.toggle("active", b.dataset.mode === mode));
  }
  applyMode(uiMode());

  function nav(active) {
    const el = document.createElement("nav");
    el.className = "oa-nav";
    el.innerHTML = `
      <a class="oa-wordmark" href="/use" aria-label="OpenAmika home">
        ${SAKURA}
        <span class="mark-name">Open<em>Amika</em></span>
        <span class="mark-jp">オープン・アミカ</span>
      </a>
      <div class="oa-nav-links">
        <a href="/setup" data-page="setup">Setup</a>
        <a href="/tools" data-page="tools">Tools</a>
        <a href="/use" data-page="use">Use</a>
        <a href="/about" data-page="about" class="oa-nav-wide">About</a>
      </div>
      <div class="oa-nav-controls">
        <div class="oa-mode" title="Simple hides the expert controls; Professional shows everything">
          <button type="button" data-mode="simple">Simple</button>
          <button type="button" data-mode="pro">Professional</button>
        </div>
        <button type="button" class="oa-health" id="navHealth" aria-haspopup="true" aria-expanded="false" title="System health">
          <span class="light" id="navHealthLight"></span><span class="label" id="navHealthLabel">Checking…</span>
        </button>
      </div>`;
    el.querySelectorAll("a[data-page]").forEach((a) => {
      if (a.dataset.page === active) a.classList.add("active");
    });
    // on a phone only the current mode shows (one chip): tapping it switches to the other
    const compactMode = window.matchMedia("(max-width: 760px)");
    el.querySelectorAll(".oa-mode button").forEach((b) =>
      b.addEventListener("click", () => {
        applyMode(compactMode.matches && b.classList.contains("active")
          ? (b.dataset.mode === "pro" ? "simple" : "pro") : b.dataset.mode);
        fitNav();
      }));
    document.body.prepend(el);
    applyMode(uiMode());
    const brand = el.querySelector(".oa-wordmark"), links = el.querySelector(".oa-nav-links");
    const controls = el.querySelector(".oa-nav-controls");
    function fitNav() {
      const style = getComputedStyle(el), gap = parseFloat(style.columnGap) || 0;
      const available = el.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
      const visibleLinks = [...links.children].filter((a) => a.getBoundingClientRect().width);
      // The links container fills a row when wrapped; measure its contents to avoid a wrap/unwrap feedback loop.
      const linksWidth = visibleLinks.reduce((sum, a) => sum + a.getBoundingClientRect().width, 0)
        + (parseFloat(getComputedStyle(links).columnGap) || 0) * Math.max(0, visibleLinks.length - 1);
      const endsWidth = brand.getBoundingClientRect().width + controls.getBoundingClientRect().width;
      el.classList.toggle("oa-nav-wrapped", compactMode.matches && endsWidth + linksWidth + 2 * gap > available);
      el.classList.toggle("oa-nav-stacked", compactMode.matches && endsWidth + gap > available);
    }
    const navResize = new ResizeObserver(fitNav);
    [el, brand, controls, ...links.children].forEach((node) => navResize.observe(node));
    compactMode.addEventListener("change", fitNav);
    document.fonts.ready.then(fitNav);
    fitNav();
    startHealth();
  }

  function footer() {
    const el = document.createElement("footer");
    el.className = "oa-footer";
    el.innerHTML = `
      <div class="links">
        <a href="/setup">Setup</a>
        <a href="/tools">Tools</a>
        <a href="/use">Use</a>
        <a href="/flow">System flow</a>
        <a href="/about">About &amp; support</a>
        <a href="https://github.com/zeekk0/OpenAmika" rel="noopener" target="_blank">GitHub</a>
      </div>
      <p class="fine">OpenAmika · an open companion · locally yours</p>`;
    document.body.append(el);
  }

  // the toast's region is on the page, empty, before the first toast: a screen reader reads out a change to a live
  // region it already knows, so a region made and filled at once would leave a page's first toast unread
  let toastEl = null, toastTimer = null;
  function toastRegion() {
    if (!toastEl) {
      toastEl = document.createElement("div");
      toastEl.className = "oa-toast";
      toastEl.setAttribute("role", "status");     // read out by a screen reader, on every page
      document.body.append(toastEl);
    }
    return toastEl;
  }
  if (document.body) toastRegion(); else document.addEventListener("DOMContentLoaded", toastRegion);
  function toast(message, isError) {
    toastRegion();
    // in true fullscreen only the fullscreen element is drawn: the toast has to live inside it to be seen
    const host = document.fullscreenElement || document.body;
    if (toastEl.parentNode !== host) host.append(toastEl);
    toastEl.textContent = message;
    toastEl.classList.toggle("err", !!isError);
    toastEl.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove("show"), isError ? 6000 : 3200);
  }

  // a refusal's detail is a sentence, or {code, message} when the page should react to it (e.g. the IoT safety
  // statement: code "iot_disclaimer_required"); the Error carries .status and .code either way
  function refusal(payload, status, fallback) {
    const detail = payload && payload.detail;
    const structured = detail && typeof detail === "object";
    const error = new Error((structured ? detail.message : detail) || (payload && payload.error) || fallback);
    error.status = status;
    error.code = (structured && detail.code) || (payload && payload.code) || null;
    return error;
  }

  async function getJSON(url) {
    const response = await fetch(url, { cache: "no-store" });
    if (!response.ok) {
      let payload = null;
      try { payload = await response.json(); } catch (_) {}
      throw refusal(payload, response.status, `${url} → HTTP ${response.status}`);
    }
    return response.json();
  }

  // headers: extra request headers (the model switch after Unlock sends X-Build-F-Force: 1)
  async function postAction(url, action, body, headers) {
    const response = await fetch(url, {
      method: "POST",
      headers: { ...(headers || {}), "Content-Type": "application/json", "X-Build-F-Action": action },
      body: JSON.stringify(body || {}),
    });
    let payload = null;
    try { payload = await response.json(); } catch (_) {}
    if (!response.ok) throw refusal(payload, response.status, `HTTP ${response.status}`);
    return payload;
  }

  function el(tag, attrs, ...children) {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (k === "class") node.className = v;
      else if (k === "text") node.textContent = v;
      else if (k.startsWith("on") && typeof v === "function") node.addEventListener(k.slice(2), v);
      else if (v !== null && v !== undefined) node.setAttribute(k, v);
    }
    for (const child of children) {
      if (child === null || child === undefined) continue;
      node.append(child.nodeType ? child : document.createTextNode(String(child)));
    }
    return node;
  }

  // ── system health: the one light at the top right (green / yellow / breathing red), like the launcher's
  // console lights. Click it for the list of what is wrong. Every page shares this poll.
  const LEVEL_RANK = { ok: 0, warn: 1, err: 2 };
  const LEVEL_LABEL = { ok: "System Ready", warn: "Warnings", err: "System Failures" };
  const health = { level: null, items: [], listeners: new Set(), timer: null, pop: null };

  // The OpenRouter key's balance as one short phrase and a light: OpenRouter is prepaid, so a key on an account
  // without credits makes every reply fail ({credits} from /api/build_f/openrouter_key?credits=1 or the key save).
  function keyBalance(k, freeOnly) {
    const c = (k && k.credits) || null;
    if (!c) return { level: "ok", text: "" };
    if (!c.ok) return c.refused ? { level: "err", text: "OpenRouter refused this key (wrong or deleted): paste a new one" }
                                : { level: "ok", text: "balance not checked right now" };
    if (c.empty) {
      return freeOnly
        ? { level: "ok", text: "$0 paid credit · OK for :free models & Fish Audio S3 Pro (50 req/day)" }
        : { level: "warn", text: "$0 paid credit · works on :free models (paid models need credit)" };
    }
    if (typeof c.left === "number") return { level: "ok", text: "$" + c.left.toFixed(2) + " of credit left" };
    return { level: "ok", text: "" };
  }

  // Ollama models under 27B parameters do not hold her character (her prompts are long and Chinese): the wizard and
  // Setup → Brain warn before one is used. Gemma 4 26B (a mixture of experts) is the one tested exception, under
  // Ollama's tag (gemma4:26b) and under the names other servers give it (Gemma-4-26B, nvidia/Gemma-4-26B-A4B-NVFP4).
  const GEMMA4_26B = /(^|\/)gemma-?4[-_:]?26b/i;
  const SMALL_MODEL_WARNING = "She will not sound like herself. Use 27B or more, or the OpenRouter preset.";
  function modelBillions(model) {
    const m = String((model && (model.parameter_size || model.name)) || "").match(/(\d+(?:\.\d+)?)\s*([BbMm])\b/);
    if (!m) return null;
    return parseFloat(m[1]) / (m[2].toLowerCase() === "m" ? 1000 : 1);
  }
  function smallModelWarning(model) {
    if (!model) return "";
    if (GEMMA4_26B.test(String(model.name || ""))) return "";
    const b = modelBillions(model);
    return b !== null && b < 27 ? SMALL_MODEL_WARNING + " (" + model.name + " has about " + (Math.round(b * 10) / 10) + "B parameters.)" : "";
  }

  async function healthCheck() {
    const items = [];
    const add = (level, name, detail) => items.push({ level, name, detail });
    // brain (via the gateway's proxy): templates and memory
    try {
      const s = await getJSON("/api/build_f/status");
      const checks = s.template_check || {};
      const problems = Object.values(checks).reduce((a, list) => a + (Array.isArray(list) ? list.length : 0), 0);
      add(problems ? "warn" : "ok", "Brain", problems ? problems + " template warning(s) — Setup → Personality" : (s.app || "online"));
      const memory = s.memory || {};
      if (memory.degraded) {
        const reason = memory.blocked ? (memory.blocked + " blocked job(s) — Setup → Retry blocked") : "running degraded — see Setup → System health";
        add("warn", "Memory", reason);
      } else {
        add("ok", "Memory", (memory.events != null ? memory.events + " conversations" : "ready"));
      }
    } catch (error) { add("err", "Brain", "not answering — is OpenAmika running? (./run.sh)"); }
    // her brain's provider per role: a cloud role needs the OpenRouter key; a local role needs Ollama up
    let usesCloud = true, usesOnlyFreeOr = false, usesOllama = false, usesCompat = false, localModels = [];
    try {
      const m = await getJSON("/api/build_f/models");
      const roles = ["surface", "deep", "reflection", "memory_write"];
      const kinds = roles.map((role) => { const item = ((m.options || {})[role] || []).find((o) => o.key === (m.selections || {})[role]); return item ? item.transport : "openrouter"; });
      const orKeys = roles.filter((_, i) => kinds[i] === "openrouter").map((r) => String((m.selections || {})[r] || ""));
      usesCloud = kinds.includes("openrouter");
      usesOnlyFreeOr = usesCloud && orKeys.every((k) => k.endsWith(":free") || k.endsWith("openrouter/free"));
      usesOllama = kinds.includes("ollama");
      usesCompat = kinds.includes("openai_compat");
      localModels = roles.filter((_, i) => kinds[i] === "ollama").map((role) => { const item = (m.options[role] || []).find((o) => o.key === m.selections[role]); return item ? item.model : ""; });
    } catch (_) {}
    if (usesCloud) {
      try {
        const k = await getJSON("/api/build_f/openrouter_key?credits=1");
        const b = keyBalance(k, usesOnlyFreeOr);
        add(k.present ? b.level : "err", "OpenRouter key", k.present ? "saved " + (k.hint || "") + (b.text ? " · " + b.text : "")
                                                             : "no key saved — Setup → Brain (or switch to Ollama)");
      } catch (_) { /* the brain row already says it is down */ }
      // a chosen model that OpenRouter no longer offers makes every reply fail
      try {
        const c = await getJSON("/api/build_f/openrouter/catalog");
        if (c.checked && (c.missing || []).length) {
          add("err", "OpenRouter models", (c.missing || []).map((x) => x.model + " (" + x.role + ")").join(", ") +
            " no longer offered — Setup → Brain → Switch back to the OpenRouter preset");
        }
      } catch (_) { /* informational only */ }
    }
    if (usesOllama) {
      try {
        const o = await getJSON("/api/build_f/ollama");
        const have = new Set((o.models || []).map((x) => x.name));
        const missing = Array.from(new Set(localModels)).filter((name) => name && !have.has(name));
        if (!o.reachable) add("err", "Ollama (local brain)", "not answering at " + o.base_url + " — start Ollama");
        else if (missing.length) add("warn", "Ollama (local brain)", "model(s) no longer detected: " + missing.join(", ") + " — Setup → Brain → Detect");
        else add("ok", "Ollama (local brain)", (o.live_version ? "v" + o.live_version + " · " : "") + Array.from(new Set(localModels)).join(", "));
      } catch (_) { add("err", "Ollama (local brain)", "status unavailable"); }
    }
    if (usesCompat) {
      try {
        const c = await getJSON("/api/build_f/compat");
        for (const s of (c.servers && c.servers.length ? c.servers : [c])) {
          if (s.reachable) add("ok", "LLM server", s.base_url);
          else add("err", "LLM server", (s.error ? s.base_url + " cannot be used: " + s.error : "not answering at " + s.base_url) + " — Setup → Brain");
        }
      } catch (_) { add("err", "LLM server", "status unavailable"); }
    }
    // speech / STT
    try {
      const h = await getJSON("/health");
      const asrOk = !!(h.cuda_available || h.asr_ready || h.asr_mode === "cloud" || h.asr_mode === "http");
      add(asrOk ? "ok" : "warn", "Speech / STT", h.cuda_available ? (h.gpu_name || "cuda") : (h.asr_label || "running on CPU (slow)"));
    } catch (_) { add("err", "Speech / STT", "gateway not answering"); }
    // TTS
    try {
      const [p, g] = await Promise.all([
        getJSON("/api/tts_probe"),
        getJSON("/api/guide/status").catch(() => ({ browser_tts: false })),
      ]);
      const browserOn = !!g.browser_tts;
      const orSpeech = !!p.openrouter_tts_ready;
      add((p.ok || browserOn) ? "ok" : "err", "TTS (her voice)", p.remote_ok ? p.url
        : orSpeech ? ("OpenRouter Cloud (" + (p.openrouter_tts_model || "fish-audio/s3-pro:free") + ")")
        : browserOn ? "Zero-GPU Instant Voice (<0.2s · unlimited)"
        : "unreachable" + (p.url ? " at " + p.url : "") + " — configure Voice in Setup");
    } catch (_) { add("err", "TTS (her voice)", "probe failed"); }
    // her Live2D model: the Use page's stage needs one; scripts/setup_tts.py installs hers together with her voice
    try {
      const a = await getJSON("/api/avatar/models");
      const mine = (a.models || []).filter((m) => m.role !== "agent");
      add(mine.length ? "ok" : "err", "Live2D model", mine.length ? mine.map((m) => m.name).join(", ")
        : "none in avatar/models/ — run ./setup.sh (or openamika-scripts setup-tts --assets-only), then reload");
    } catch (_) { add("err", "Live2D model", "model list unavailable"); }
    // the launcher's pre-flight: whatever was not green when the stack started
    try {
      const p = await getJSON("/api/preflight");
      for (const c of (p.checks || [])) {
        if (c.level && c.level !== "ok") add(c.level === "err" ? "err" : "warn", "Startup: " + c.name, c.detail || "");
      }
      // the launcher says why the brain did not start (its "brain start" check): the Brain row says it too
      const why = (p.checks || []).find((c) => c.name === "brain start");
      const brain = items.find((it) => it.name === "Brain" && it.level === "err");
      if (why && brain) brain.detail = "not running: " + why.detail;
    } catch (_) {}
    // messengers (optional): only a configured bot that cannot connect is a warning
    try {
      const m = await getJSON("/api/build_f/messengers");
      for (const p of ["discord", "telegram"]) {
        const cfg = m[p] || {}, live = (m.live || {})[p] || {};
        if (cfg.enabled && cfg.token_present && live.error) add("warn", p[0].toUpperCase() + p.slice(1) + " bot", live.error);
      }
    } catch (_) {}
    let level = "ok";
    for (const it of items) if (LEVEL_RANK[it.level] > LEVEL_RANK[level]) level = it.level;
    health.level = level; health.items = items;
    renderHealth();
    for (const fn of health.listeners) { try { fn(level, items); } catch (_) {} }
    return { level, items };
  }

  function renderHealth() {
    const light = document.getElementById("navHealthLight"), label = document.getElementById("navHealthLabel");
    const button = document.getElementById("navHealth");
    if (!light || !label || !button) return;
    const level = health.level || "";
    light.className = "light " + level;
    label.textContent = level ? LEVEL_LABEL[level] : "Checking…";
    button.title = level === "ok" ? "System Ready" : "Click for details";
    if (health.pop) renderHealthPop();
  }

  function renderHealthPop() {
    const pop = health.pop;
    if (!pop) return;
    pop.replaceChildren();
    const level = health.level || "ok";
    pop.append(el("div", { class: "head " + level }, el("span", { class: "light " + level }), el("b", { text: LEVEL_LABEL[level] })));
    const bad = health.items.filter((it) => it.level !== "ok");
    if (!bad.length) {
      pop.append(el("p", { class: "fine", text: "Brain, speech, voice, Live2D model and the startup checks are all green." }));
    } else {
      pop.append(el("p", { class: "fine", text: level === "err" ? "Something she needs is down:" : "She works, but check these:" }));
      for (const it of bad) {
        pop.append(el("div", { class: "row" }, el("span", { class: "dot " + it.level }),
          el("span", { class: "name", text: it.name }), el("span", { class: "meta", text: it.detail || "" })));
      }
    }
    pop.append(el("div", { class: "foot" },
      el("a", { href: "/setup", text: "Open Setup →" }),
      el("button", { type: "button", class: "editorial-link", text: "Re-check", onclick: () => { healthCheck(); } })));
  }

  function toggleHealthPop(force) {
    const button = document.getElementById("navHealth");
    if (!button) return;
    const open = force !== undefined ? force : !health.pop;
    if (!open) {
      if (health.pop) health.pop.remove();
      health.pop = null;
      button.setAttribute("aria-expanded", "false");
      return;
    }
    health.pop = el("div", { class: "oa-health-pop", role: "dialog", "aria-label": "System health" });
    document.body.append(health.pop);
    button.setAttribute("aria-expanded", "true");
    renderHealthPop();
  }

  function startHealth() {
    const button = document.getElementById("navHealth");
    if (!button) return;
    button.addEventListener("click", (event) => { event.stopPropagation(); toggleHealthPop(); });
    document.addEventListener("click", (event) => {
      if (health.pop && !health.pop.contains(event.target)) toggleHealthPop(false);
    });
    document.addEventListener("keydown", (event) => { if (event.key === "Escape") toggleHealthPop(false); });
    const tick = () => {
      clearTimeout(health.timer);
      const run = document.hidden ? Promise.resolve() : healthCheck().catch(() => {});
      run.finally(() => { health.timer = setTimeout(tick, 15000); });
    };
    tick();
  }
  function onHealth(fn) { health.listeners.add(fn); if (health.level) fn(health.level, health.items); }

  // kept for older page scripts: the three dots became the one health light above
  function setNavDot() {}

  const fmt = {
    ms: (v) => (Number.isFinite(v) ? Math.round(v).toLocaleString() + " ms" : "—"),
    s1: (v) => (Number.isFinite(v) ? (v / 1000).toFixed(v >= 10000 ? 1 : 2) + " s" : "—"),
    usd: (v) => (Number.isFinite(v) ? "$" + (v >= 0.01 ? v.toFixed(3) : v.toFixed(4)) : "—"),
    int: (v) => (Number.isFinite(v) ? Math.round(v).toLocaleString() : "—"),
    pct: (v) => (Number.isFinite(v) ? (Math.round(v * 10) / 10) + "%" : "—"),
  };

  // ── the mic / camera / speaker picked on the Use page (per browser; "" = the system default) ──
  const DEVICE_KEYS = { mic: "openamika-micDevice", cam: "openamika-camDevice", speaker: "openamika-speakerDevice" };
  const devices = {
    get(kind) { try { return localStorage.getItem(DEVICE_KEYS[kind]) || ""; } catch (_) { return ""; } },
    set(kind, id) {
      try { id ? localStorage.setItem(DEVICE_KEYS[kind], id) : localStorage.removeItem(DEVICE_KEYS[kind]); } catch (_) {}
    },
    // her voice plays through an AudioContext, so both kinds of sink must be settable (Chromium yes; Firefox, Safari no)
    canPickSpeaker: typeof HTMLMediaElement !== "undefined" && "setSinkId" in HTMLMediaElement.prototype
      && typeof AudioContext !== "undefined" && "setSinkId" in AudioContext.prototype,
    // a plain <audio>: play through the picked speaker (a missing device leaves it on the default)
    async applySink(audio) {
      const id = devices.get("speaker");
      if (!id || !audio || typeof audio.setSinkId !== "function") return;
      try { await audio.setSinkId(id); } catch (_) {}
    },
  };

  // ── Amika voice-tone helper shared across /setup, /use, and live2d-engine ──
  const voiceTuner = {
    toneSpec(preset, provider) {
      if (provider === "sio" || preset === "raw") {
        return { preGain: 1.0, hpHz: 20, deMudDb: 0, presenceDb: 0, airDb: 0, lpHz: 22000, detuneCents: 0 };
      }
      if (preset === "soft") {
        return { preGain: 0.86, hpHz: 105, deMudDb: -2.0, presenceDb: 1.2, airDb: 0.5, lpHz: 11000, detuneCents: 0 };
      }
      return { preGain: 0.78, hpHz: 130, deMudDb: -3.2, presenceDb: 1.8, airDb: 0.9, lpHz: 10500, detuneCents: 0 };
    },
    createToneGraph(ctx, destNode) {
      const preGain = ctx.createGain();
      preGain.gain.value = 0.78;
      const hp = ctx.createBiquadFilter();
      hp.type = "highpass"; hp.frequency.value = 130; hp.Q.value = 0.7;
      const deMud = ctx.createBiquadFilter();
      deMud.type = "peaking"; deMud.frequency.value = 250; deMud.Q.value = 1.0;
      const presence = ctx.createBiquadFilter();
      presence.type = "peaking"; presence.frequency.value = 3100; presence.Q.value = 0.9;
      const air = ctx.createBiquadFilter();
      air.type = "peaking"; air.frequency.value = 6200; air.Q.value = 0.8;
      const lpf = ctx.createBiquadFilter();
      lpf.type = "lowpass"; lpf.frequency.value = 10500; lpf.Q.value = 0.55;
      const limiter = typeof ctx.createDynamicsCompressor === "function" ? ctx.createDynamicsCompressor() : null;
      if (limiter) {
        limiter.threshold.value = -6;
        limiter.knee.value = 10;
        limiter.ratio.value = 12;
        limiter.attack.value = 0.002;
        limiter.release.value = 0.10;
      }
      preGain.connect(hp);
      hp.connect(deMud);
      deMud.connect(presence);
      presence.connect(air);
      air.connect(lpf);
      if (limiter) { lpf.connect(limiter); limiter.connect(destNode); }
      else { lpf.connect(destNode); }
      return {
        input: preGain,
        apply(preset, provider) {
          const spec = voiceTuner.toneSpec(preset, provider);
          const t = ctx.currentTime || 0;
          const setParam = (p, v) => {
            if (!p) return;
            if (typeof p.setTargetAtTime === "function" && ctx.state === "running") {
              p.setTargetAtTime(v, t, 0.012);
            } else {
              p.value = v;
            }
          };
          setParam(preGain.gain, spec.preGain);
          setParam(hp.frequency, spec.hpHz);
          setParam(deMud.gain, spec.deMudDb);
          setParam(presence.gain, spec.presenceDb);
          setParam(air.gain, spec.airDb);
          setParam(lpf.frequency, spec.lpHz);
          return spec.detuneCents || 0;
        },
      };
    },
    pickBrowserVoice(voices, text) {
      const lang = /[\u0900-\u097F]/.test(text) ? "hi-IN"
        : /[\u3040-\u30FF\u4E00-\u9FFF]/.test(text) ? "ja-JP"
        : "en-IN";
      const prefix = lang.slice(0, 2);
      const listAll = Array.isArray(voices) ? voices : [];
      const prefixPool = listAll.filter((v) => String(v.lang || "").toLowerCase().startsWith(prefix));
      const pool = prefixPool.length ? prefixPool : listAll.filter((v) => String(v.lang || "").toLowerCase().startsWith("en"));
      const candidates = pool.length ? pool : listAll;
      const maleRe = /\b(male|man|david|mark|george|ryan|guy|ravi|madhur|prabhat|keita|yunxi|daniel|alex|james|liam|christopher|eric|andrew|brian|steffan|oliver|arthur)\b/i;
      const femaleRe = /(nanami|haruka|kyoko|neerja|swara|heera|aria|jenny|ava|emma|samantha|victoria|karen|zira|xiaoxiao|hsiaochen|female|girl|woman)/i;
      const scored = candidates.map((v) => {
        const name = String(v.name || "");
        let score = 0;
        if (femaleRe.test(name)) score += 60;
        if (/natural|neural|google/i.test(name)) score += 12;
        if (maleRe.test(name)) score -= 80;
        if (String(v.lang || "").toLowerCase() === lang.toLowerCase()) score += 8;
        return { v, score };
      }).sort((a, b) => b.score - a.score);
      return { lang, voice: scored.length ? scored[0].v : null };
    },
    browserParams(tone, preset, voice) {
      const t = String(tone || "").toLowerCase();
      const vName = String((voice && voice.name) || "");
      const knownNeural = /google|natural|neural|online|microsoft|apple|samantha|victoria|karen|kyoko|haruka|nanami|neerja|swara|aria|jenny/i.test(vName);
      const isEspeakLike = /espeak|speechd|festival|mbrola|rhvoice|pico|\+[a-z]+$/i.test(vName) || (!!voice && !!voice.localService && !knownNeural);
      const basicSynth = !voice || isEspeakLike;
      let p = 1.22, r = 1.04;
      if (preset === "raw") { p = 1.02; r = 1.01; }
      else if (preset === "soft") {
        if (/sad|tearful|sleepy|tired|worried/.test(t)) { p = 1.10; r = 0.96; }
        else if (/happy|playful|laughing|excited/.test(t)) { p = 1.18; r = 1.03; }
        else { p = 1.14; r = 1.00; }
      } else {
        if (/sad|tearful|sleepy|tired|worried/.test(t)) { p = 1.15; r = 0.97; }
        else if (/shy|embarrassed|caring|smile|whisper/.test(t)) { p = 1.20; r = 1.02; }
        else if (/happy|very_happy|playful|laughing|excited/.test(t)) { p = 1.25; r = 1.06; }
        else if (/angry|frustrated|cold|jealous/.test(t)) { p = 1.18; r = 1.04; }
      }
      if (isEspeakLike) {
        p = Math.min(p, preset === "raw" ? 1.0 : 1.06);
        r = Math.min(r, 0.98);
      } else if (basicSynth) {
        p = Math.min(p, preset === "raw" ? 1.02 : 1.10);
        r = Math.min(r, 1.01);
      }
      return { pitch: p, rate: r };
    },
    async playStyledAudio(b64, fmt, provider, preset, volume) {
      const Ctx = window.AudioContext || window.webkitAudioContext;
      if (!Ctx) {
        const audio = new Audio(`data:audio/${fmt || "mp3"};base64,${b64}`);
        await devices.applySink(audio);
        await audio.play();
        return;
      }
      const ctx = new Ctx();
      try {
        if (ctx.state === "suspended") await ctx.resume();
        const bin = atob(b64), bytes = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
        const ab = await ctx.decodeAudioData(bytes.buffer.slice(0));
        const src = ctx.createBufferSource();
        src.buffer = ab;
        const gain = ctx.createGain(); gain.gain.value = Number.isFinite(volume) ? volume : 1;
        gain.connect(ctx.destination);
        if (provider === "sio") {
          src.connect(gain);
        } else {
          const graph = voiceTuner.createToneGraph(ctx, gain);
          const detuneCents = graph.apply(preset, provider);
          if (detuneCents && src.detune && typeof src.detune.value === "number") {
            src.detune.value = detuneCents;
          }
          src.connect(graph.input);
        }
        await new Promise((resolve) => {
          src.onended = resolve;
          src.start(0);
        });
      } finally {
        try { await ctx.close(); } catch (_) {}
      }
    },
  };

  window.OA = { nav, footer, toast, getJSON, postAction, el, setNavDot, fmt, healthCheck, onHealth, devices, keyBalance, smallModelWarning, modelBillions, voiceTuner };
})();
