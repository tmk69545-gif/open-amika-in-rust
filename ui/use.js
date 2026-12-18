/* OpenAmika — Use page: dialog socket, mic, avatar feed, telemetry. */
(function () {
  "use strict";
  const { nav, footer, toast, getJSON, postAction, el, setNavDot, fmt, devices } = window.OA;
  // her desktop pet: this page in pet.py's window with ?pet=1 (<html class="pet">, set in use.html's head)
  const PET = document.documentElement.classList.contains("pet");
  if (!PET) { nav("use"); footer(); }

  const $ = (id) => document.getElementById(id);

  // ── desktop pet (?pet=1): her stage alone on a transparent, always-on-top window (pet.py, launch.py --pet). The
  // stage leaves the page layout (hidden by the CSS) before her model loads, so the renderer takes the window's size;
  // power and mic move into a small bar that shows on hover (a live mic stays visible), with "full page" and "close".
  // Dragging her moves the window and the wheel sizes it: pet.py does both (pywebview's drag region, its js_api).
  // Not here: the first-run wizard (meet her on the full page first), the subtitles, the background photo, the camera
  // and the paper doll; every handler below stays wired to the same elements.
  if (PET) {
    const stage = $("stageArea");
    document.body.prepend(stage);
    $("stageCanvas").classList.add("pywebview-drag-region");
    const host = (name, ...args) => {           // pet.py's js_api; false in a plain browser tab
      const api = window.pywebview && window.pywebview.api;
      if (!api || typeof api[name] !== "function") return false;
      Promise.resolve(api[name](...args)).catch(() => {});
      return true;
    };
    const icon = (title, svg, onclick) => {
      const button = el("button", { type: "button", class: "pet-btn", title, "aria-label": title, onclick });
      button.innerHTML = svg;
      return button;
    };
    const bar = el("div", { class: "pet-bar" }, $("powerBtn"), $("micBtn"), $("camBtn"),
      icon("Open the full page (closes this window)",
        '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></svg>',
        async () => {
          if (!host("full_page")) {
            window.open("/use", "_blank");
            try { await postAction("/api/pet/close", "close-pet", {}); } catch (_) {}
            window.close();
          }
        }),
      icon("Close her window (she keeps running)",
        '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>',
        async () => {
          if (!host("close")) {
            try { await postAction("/api/pet/close", "close-pet", {}); } catch (_) {}
            window.close();
          }
        }));
    stage.append(bar);
    // Linux (Qt WebEngine): the desktop moves her window while the button is held (pet.py start_move: the window
    // manager on X11, the compositor on Wayland, where a window may not move itself). This listener runs before
    // pywebview's own, which looks for the drag region on the body afterwards: without the class, that one leaves
    // this press alone. When the desktop says no, the drag region (Windows' way: pywebview moves the window from
    // here) comes back for the next press.
    let systemMove = true;
    $("stageCanvas").addEventListener("mousedown", (e) => {
      if (e.target && e.target.closest && e.target.closest(".pet-bar, button, a, input")) return;
      const bridge = window.pywebview, api = bridge && bridge.api;
      if (!systemMove || e.button !== 0 || !api || typeof api.start_move !== "function") return;
      const canvas = e.currentTarget;
      canvas.classList.remove("pywebview-drag-region");
      Promise.resolve(api.start_move()).then((moved) => moved === true, () => false).then((moved) => {
        if (!moved) { systemMove = false; canvas.classList.add("pywebview-drag-region"); }
      });
    });
    let lastZoom = 0;
    stage.addEventListener("wheel", (e) => {
      e.preventDefault();
      if (e.timeStamp - lastZoom < 60) return;     // a trackpad sends dozens of small steps
      lastZoom = e.timeStamp;
      host("zoom", e.deltaY < 0 ? 1.08 : 1 / 1.08);
    }, { passive: false });
  }

  // ── Support MekaHime popup (the same mechanics as OpenSakura's): the first ask comes 2 minutes after the page has
  // loaded, then every 30 minutes while the page is visible. Never in kiosk mode (?kiosk=1, for clean captures) and
  // never again after "never show this again" (stored per browser). Her first-run wizard is never covered: while it
  // is open the first ask waits and tries again every 30 s.
  const DONATE_FIRST_MS = 2 * 60 * 1000;
  const DONATE_EVERY_MS = 30 * 60 * 1000;
  const KIOSK = new URLSearchParams(location.search).has("kiosk");
  const donateModal = $("donate-modal");
  function donateNever() {
    try { return localStorage.getItem("openamika.donateNever") === "1"; } catch (_) { return false; }
  }
  function showDonate(why) {
    if (PET || KIOSK || donateNever() || !donateModal || !donateModal.hidden) return;
    if (document.querySelector(".oa-wizard-backdrop")) {
      if (why === "first") setTimeout(() => showDonate(why), 30 * 1000);
      return;
    }
    donateModal.hidden = false;
    donateModal.dataset.why = why;
    $("donate-later").focus();
  }
  function hideDonate() { if (donateModal) donateModal.hidden = true; }
  if (donateModal && !PET) {
    $("donate-close").addEventListener("click", hideDonate);
    $("donate-later").addEventListener("click", hideDonate);
    $("donate-never").addEventListener("click", () => {
      try { localStorage.setItem("openamika.donateNever", "1"); } catch (_) { /* private mode */ }
      hideDonate();
      toast("okay — we won't ask again");
    });
    donateModal.addEventListener("click", (e) => { if (e.target === donateModal) hideDonate(); });
    // this Escape is used up here (preventDefault): the stage's own Escape, below, would also leave Fill window
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && !donateModal.hidden) { e.preventDefault(); hideDonate(); }
    });
    const armDonate = () => setTimeout(() => showDonate("first"), DONATE_FIRST_MS);
    if (document.readyState === "complete") armDonate(); else window.addEventListener("load", armDonate, { once: true });
    setInterval(() => { if (!document.hidden) showDonate("interval"); }, DONATE_EVERY_MS);
  }
  const TARGET_SR = 16000;

  // ── avatar ──
  const avatar = window.OpenAmikaAvatar;
  let avatarReady = false;

  // her "loading" emote (owner's rule, 2026-10-24): on IF AND ONLY IF the surface handed the turn to the
  // deep layer (mode say+think / think), every surface TTS chunk has finished playing (none playing, none
  // queued, none still to come) and the deep's first TTS chunk has not started. Not when the surface merely
  // finished *generating* while its audio still plays. A helper (Hermes, nanoMuse) working on something is
  // the doll's business, not hers: it shows as the agent avatar "thinking", never as her icon (2026-10-23).
  // The speech layer marks the surface's last chunk (tts_audio.surface_last) or says at ai_surface_done that
  // no surface audio is still to come (surface_tts_done), so the gap is exact — never guessed from timing.
  let deepPending = false, deepTimer = null;
  const emote = { deepExpected: false, surfaceClosed: false, surfaceAudioDone: false, deepStarted: false,
                  queuedSurface: 0, queuedOther: 0, playingKind: null };
  function syncBusy() { if (avatarReady) avatar.setBusy(deepPending); }
  function setDeepPending(on) {
    clearTimeout(deepTimer);
    deepPending = !!on;
    if (deepPending) deepTimer = setTimeout(() => setDeepPending(false), 120000);   // safety net: no deep runs this long
    syncBusy();
  }
  function refreshEmote() {
    setDeepPending(emote.deepExpected && emote.surfaceAudioDone && !emote.deepStarted
      && emote.playingKind === null && emote.queuedSurface + emote.queuedOther === 0);
  }
  function surfaceClosed() {               // no further surface audio will arrive
    emote.surfaceClosed = true;
    if (emote.queuedSurface === 0 && emote.playingKind !== "surface") emote.surfaceAudioDone = true;
    refreshEmote();
  }
  function noteQueued(meta) {              // a chunk handed to the player (it reaches onChunkStart later)
    if (meta.kind === "surface") emote.queuedSurface++; else emote.queuedOther++;
    if (meta.surfaceLast) emote.surfaceClosed = true;
  }
  function resetEmote() {                  // a new turn, a barge-in, the end of a turn: nothing pending
    Object.assign(emote, { deepExpected: false, surfaceClosed: false, surfaceAudioDone: false, deepStarted: false,
                           queuedSurface: 0, queuedOther: 0, playingKind: null });
    setDeepPending(false);
  }

  async function initAvatar() {
    const result = await avatar.init({
      canvas: $("stageCanvas"),
      area: $("stageArea"),
      fixed: PET,                                 // the pet: she always fills her window, no drag/zoom of the model
      onProgress: (step) => {
        // These are loading stages, not measured download percentages.
        $("avatarLoadingText").textContent = step >= 80 ? "Preparing avatar…"
          : step >= 40 ? "Downloading avatar…" : "Loading avatar…";
      },
      onChunkStart: (meta, emotion) => {
        if (meta && meta.kind === "wizard") { if (meta.onstart) meta.onstart(); return; }   // her wizard lines: no turn bookkeeping
        const kind = (meta && meta.kind) || null;
        if (kind === "surface") emote.queuedSurface = Math.max(0, emote.queuedSurface - 1);
        else emote.queuedOther = Math.max(0, emote.queuedOther - 1);
        emote.playingKind = kind || "other";
        if (kind === "deep") emote.deepStarted = true;      // the deep answered: she is saying it
        setDeepPending(false);                              // never "loading" over her own voice
        if (meta && meta.ack && ws && ws.readyState === 1) {
          ws.send(JSON.stringify({ type: "tts_playing", turn_id: meta.turn_id, idx: meta.idx }));
        }
        if (meta && typeof meta.text === "string") {
          $("hudSay").innerHTML = "";
          if (emotion) $("hudSay").append(el("span", { class: "emo", text: emotion }));
          $("hudSay").append(document.createTextNode(meta.text));
        }
      },
      onChunkEnd: (meta) => {
        if (meta && meta.kind === "wizard") { if (meta.onend) meta.onend(); return; }
        emote.playingKind = null;
        if (meta && meta.kind === "surface" && emote.surfaceClosed && emote.queuedSurface === 0) emote.surfaceAudioDone = true;
        refreshEmote();                                     // the gap before the deep's first words starts here
        if (meta && meta.ack && ws && ws.readyState === 1) {
          ws.send(JSON.stringify({ type: "tts_finished", turn_id: meta.turn_id, idx: meta.idx }));
        }
      },
      onQueueEmpty: () => {
        if (browserTtsEnabled && deepFallbackLine && !serverKindsSeen.deep) {
          speakBrowserVoice(deepFallbackLine, null, true);
          deepFallbackLine = "";
        }
      },
    }).catch((error) => {
      console.warn("[avatar] startup failed:", error);
      return { ok: false, reason: "load-failed" };
    }).finally(() => { $("avatarLoading").hidden = true; });
    avatarReady = !!result.ok;
    syncBusy();
    if (!result.ok) {
      $("stageEmpty").hidden = false;
      if (result.reason !== "no-models") {
        $("stageEmpty").querySelector(".big").textContent = "Avatar couldn't load";
        $("stageEmpty").lastElementChild.textContent = "Reload the page to try again.";
      }
      return;
    }
    const select = $("modelSelect");
    select.hidden = avatar.models.length < 2;
    $("resetViewBtn").hidden = false;
    $("modelHead").hidden = false;
    select.replaceChildren(...avatar.models.map((m) =>
      el("option", { value: m.id, text: m.name, selected: m.id === avatar.currentId ? "" : null })));
    select.addEventListener("change", async () => {
      toast("Loading " + select.value + "…");
      const ok = await avatar.switchModel(select.value);
      toast(ok ? "Model ready." : "Model failed to load.", !ok);
    });
    $("resetViewBtn").addEventListener("click", () => avatar.resetView());
  }
  initAvatar();
  $("volSlider").addEventListener("input", () => avatar.setVolume($("volSlider").value));

  // ── stage scene: background photo + blur + fullscreen ──
  const stageArea = $("stageArea");
  function applyStage(state) {
    const bg = $("stageBg");
    bg.style.backgroundImage = state.background ? `url("${state.background}")` : "";
    bg.style.filter = state.blur ? `blur(${state.blur}px)` : "";
    $("bgBlur").value = state.blur;
    $("bgBlurVal").textContent = Math.round(state.blur) + "px";
    $("bgRemove").hidden = !state.background;
  }
  getJSON("/api/stage").then(applyStage).catch(() => {});

  async function postStage(payload) {
    const response = await fetch("/api/stage", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
    const state = await response.json().catch(() => null);
    if (!response.ok) throw new Error((state && state.detail) || "HTTP " + response.status);
    return state;
  }

  // the scene panel and the expand menu are popovers off the stage tools: one open at a time, closed by a tap on the
  // stage or Escape
  function closePopovers() {
    const voiceFocused = $("petVoice").contains(document.activeElement);
    $("expandMenu").hidden = true; $("fsBtn").setAttribute("aria-expanded", "false");
    $("scenePanel").hidden = true; $("sceneBtn").setAttribute("aria-expanded", "false");
    $("petSetup").hidden = true;
    $("petVoice").hidden = true;
    if (voiceFocused) $("fsBtn").focus();
  }
  $("sceneBtn").addEventListener("click", () => {
    const open = $("scenePanel").hidden;
    closePopovers();
    $("scenePanel").hidden = !open;
    $("sceneBtn").setAttribute("aria-expanded", String(open));
    if (open) $("bgBlur").focus();
  });
  // clicks/drags inside the controls must not grab or zoom the model (the engine listens on the whole stage)
  for (const box of document.querySelectorAll(".u-top, .u-menu, .u-panel, .u-dock, .u-drawer, .u-pip, .u-cam-badge, .pet-away-note")) {

    for (const evt of ["mousedown", "touchstart", "wheel"]) {
      box.addEventListener(evt, (e) => e.stopPropagation(), { passive: evt !== "wheel" });
    }
  }
  stageArea.addEventListener("pointerdown", (e) => {
    if (!e.target.closest(".u-menu, .u-panel, .u-tools")) closePopovers();
  });

  // ── lock: her position stays put — no drag, wheel or pinch moves her; on the page a finger or the wheel scrolls it ──
  const LOCK_KEY = "openamika-stageLocked";
  let locked = false;
  try { locked = localStorage.getItem(LOCK_KEY) === "1"; } catch (_) {}
  let lockHintTimer = null, lockHintAt = 0;
  function lockHint() {
    const now = Date.now();
    if (now - lockHintAt < 400) return;
    lockHintAt = now;
    $("lockHint").classList.add("show");
    clearTimeout(lockHintTimer);
    lockHintTimer = setTimeout(() => $("lockHint").classList.remove("show"), 1100);
  }
  function setLocked(on, quiet) {
    locked = !!on;
    try { localStorage.setItem(LOCK_KEY, locked ? "1" : "0"); } catch (_) {}
    if (avatar.setLocked) avatar.setLocked(locked);
    stageArea.classList.toggle("u-locked", locked);
    $("lockBtn").setAttribute("aria-pressed", String(locked));
    $("lockBtn").title = locked ? "Unlock her position (L)" : "Lock her position (L)";
    $("lockBtn").querySelector("use").setAttribute("href", locked ? "#i-lock" : "#i-unlock");
    $("resetViewBtn").disabled = locked;
    if (!quiet) toast(locked ? "Position locked — taps and scrolls won't move her." : "Unlocked — drag to move her, scroll or pinch to zoom.");
  }
  setLocked(locked, true);
  $("lockBtn").addEventListener("click", () => setLocked(!locked));
  // a press or a wheel on her while locked: say why nothing moves (a finger just scrolls the page, no note)
  stageArea.addEventListener("mousedown", () => { if (locked) lockHint(); });
  stageArea.addEventListener("wheel", () => { if (locked) lockHint(); }, { passive: true });

  $("bgFile").addEventListener("change", async () => {
    const file = $("bgFile").files && $("bgFile").files[0];
    if (!file) return;
    if (file.size > 25 * 1024 * 1024) { toast("That photo is over 25 MB.", true); return; }
    const form = new FormData();
    form.append("file", file, file.name);
    toast("Uploading background…");
    try {
      const response = await fetch("/api/stage/background", { method: "POST", body: form });
      const state = await response.json().catch(() => null);
      if (!response.ok) throw new Error((state && state.detail) || "HTTP " + response.status);
      applyStage(state);
      toast("Background set.");
    } catch (error) { toast(String(error.message || error), true); }
    $("bgFile").value = "";
  });

  let blurTimer = null;
  $("bgBlur").addEventListener("input", () => {
    const blur = Number($("bgBlur").value) || 0;
    $("stageBg").style.filter = blur ? `blur(${blur}px)` : "";
    $("bgBlurVal").textContent = blur + "px";
    clearTimeout(blurTimer);
    blurTimer = setTimeout(() => postStage({ blur }).catch(() => {}), 500);
  });

  $("bgRemove").addEventListener("click", async () => {
    try { applyStage(await postStage({ clear_background: true })); toast("Background removed."); }
    catch (error) { toast(String(error.message || error), true); }
  });

  // ── camera → she can see (frames go to /ws/camera; the local VLM describes them) ──
  // Front camera (and any desktop webcam): your self-view in the preview box. Back camera (phones): no self-view — the
  // feed becomes her background. Either way the frames she gets come off the same stream, unmirrored.
  let camWs = null, camStream = null, camVideo = null, camTimer = null, camPoll = null, camActive = false;
  let camStarting = false, camRequest = 0;
  let camFacing = null;          // asked for: null = the camera picked in Settings; "user" / "environment" after a flip
  let camLiveFacing = "";        // what the open camera reports it is ("" on desktop webcams)
  let camCanFlip = false;        // the open camera reports a facing mode: a phone / tablet with front + back cameras
  const camPip = $("camPip"), camPipVideo = $("camPipVideo"), stageCamVideo = $("stageCamVideo");

  function camShowFeed() {
    const back = camActive && camLiveFacing === "environment";
    camPipVideo.srcObject = camActive && !back ? camStream : null;
    stageCamVideo.srcObject = back ? camStream : null;
    if (camActive) (back ? stageCamVideo : camPipVideo).play().catch(() => {});
    camPip.hidden = !camActive || back;
    $("camBadge").hidden = !back;
    stageArea.classList.toggle("u-cam-back", back);
    stageArea.classList.toggle("cam-live", camActive);
    $("flipBtn").hidden = !(camActive && camCanFlip);
    $("flipBtn").title = back ? "Switch to front camera" : "Switch to back camera";
    const btn = $("camBtn");
    btn.setAttribute("aria-pressed", String(camActive));
    btn.querySelector("use").setAttribute("href", camActive ? "#i-cam" : "#i-cam-off");
    if (!camActive) btn.title = "Camera off — let her see you (C)";
    if (camActive && !back) requestAnimationFrame(placePip);
  }

  function camStop(silent) {
    camRequest++;
    camStarting = false;
    camActive = false;
    clearInterval(camTimer); camTimer = null;
    clearInterval(camPoll); camPoll = null;
    if (camWs) { try { camWs.close(); } catch (_) {} camWs = null; }
    if (camStream) { for (const t of camStream.getTracks()) t.stop(); camStream = null; }
    camVideo = null;
    camShowFeed();
    if (!silent) toast("Camera off — she can't see you anymore.");
  }

  // a phone's front or back camera by facing mode; "exact" first so a laptop never silently hands back its one webcam
  async function openFacing(facing, video) {
    let stream;
    try { stream = await navigator.mediaDevices.getUserMedia({ video: { ...video, facingMode: { exact: facing } }, audio: false }); }
    catch (error) {
      if (error.name !== "OverconstrainedError" && error.name !== "NotFoundError") throw error;
      stream = await navigator.mediaDevices.getUserMedia({ video: { ...video, facingMode: facing }, audio: false });
    }
    refreshDevices();
    return stream;
  }

  async function camStart() {
    if (camActive || camStarting) return;
    if (!wsWanted) connect();
    const request = ++camRequest;
    camStarting = true;
    let vision = null;
    try { vision = await getJSON("/api/vision"); } catch (_) {}
    if (request !== camRequest) return;
    if (vision && !vision.enabled) {
      camStarting = false;
      toast("Vision is disabled — add the vision block in settings.json and relaunch.", true);
      return;
    }
    const video = { width: { ideal: 640 }, height: { ideal: 480 } };
    let stream;
    try {
      stream = camFacing ? await openFacing(camFacing, video) : await openMedia("cam", { video, audio: false });
    } catch (_) {
      if (request === camRequest) { camStarting = false; toast("Camera unavailable or permission denied.", true); }
      return;
    }
    if (request !== camRequest) { stream.getTracks().forEach((t) => t.stop()); return; }
    camStream = stream;
    const track = camStream.getVideoTracks()[0];
    let caps = {}, settings = {};
    try { caps = (track && track.getCapabilities) ? track.getCapabilities() : {}; } catch (_) {}
    try { settings = (track && track.getSettings) ? track.getSettings() : {}; } catch (_) {}
    camLiveFacing = settings.facingMode || camFacing || "";
    camCanFlip = !!((Array.isArray(caps.facingMode) && caps.facingMode.length) || settings.facingMode);
    camVideo = document.createElement("video");
    camVideo.srcObject = camStream; camVideo.muted = true; camVideo.playsInline = true;
    try { await camVideo.play(); } catch (_) {}
    if (request !== camRequest) return;
    camStarting = false;
    const proto = location.protocol === "https:" ? "wss" : "ws";
    const socket = camWs = new WebSocket(`${proto}://${location.host}/ws/camera`);
    camWs.binaryType = "arraybuffer";
    camWs.onclose = () => { if (camWs === socket) camStop(true); };
    camActive = true;
    camShowFeed();                          // no second getUserMedia: the self-view / background play the same stream
    const canvas = document.createElement("canvas");
    camTimer = setInterval(() => {          // ~2 fps JPEG, plenty for scene description
      if (!camActive || !camWs || camWs.readyState !== 1 || !camVideo || camVideo.readyState < 2) return;
      const vw = camVideo.videoWidth || 640, vh = camVideo.videoHeight || 480;
      const w = 320, h = Math.max(1, Math.round((320 * vh) / vw));
      canvas.width = w; canvas.height = h;
      canvas.getContext("2d").drawImage(camVideo, 0, 0, w, h);
      canvas.toBlob((blob) => {
        if (blob && camWs === socket && socket.readyState === 1 && socket.bufferedAmount < 1000000) {
          blob.arrayBuffer().then((buf) => { if (camWs === socket) { try { socket.send(buf); } catch (_) {} } });
        }
      }, "image/jpeg", 0.7);
    }, 500);
    $("camBtn").title = "Camera on — she's looking… (C)";
    camPoll = setInterval(async () => {     // hover the button to read what she sees
      try {
        const v = await getJSON("/api/vision");
        if (camWs !== socket) return;
        $("camBtn").title = v.description ? "She sees: " + v.description : "Camera on — she's looking… (C)";
      } catch (_) {}
    }, 4000);
    if (!fellBack.has(camStream)) {         // else the "not connected" note stays up
      toast(camLiveFacing === "environment" ? "Back camera — she sees what you see." : "Camera on — she can see you now.");
    }
  }

  $("camBtn").addEventListener("click", () => {
    if (petBlocked()) return;
    if (camActive || camStarting) camStop(); else camStart();
  });
  $("flipBtn").addEventListener("click", () => {
    camFacing = camLiveFacing === "environment" ? "user" : "environment";
    camStop(true);
    camStart();
  });
  window.addEventListener("beforeunload", () => camStop(true));

  // ── your preview box: drag it anywhere between the top bar and the dock, tap it for Hide; hidden it is a small
  // pill (the camera stays on) that a tap brings back. Where it sits and whether it is hidden: per browser. ──
  const PIP_POS = "openamika-camPipPos", PIP_HIDDEN = "openamika-camPipHidden";
  let pipPos = null;                       // {fx, fy}: a share of the free space, so it survives resizes
  try { pipPos = JSON.parse(localStorage.getItem(PIP_POS) || "null"); } catch (_) {}
  function pipBounds() {
    const m = 10, s = stageArea.getBoundingClientRect();
    const top = document.querySelector(".u-top").getBoundingClientRect().bottom - s.top + 8;
    const dockTop = document.querySelector(".u-dock").getBoundingClientRect().top - s.top - 8;
    const minY = Math.min(top, Math.max(m, dockTop - camPip.offsetHeight));
    return { minX: m, minY, maxX: s.width - camPip.offsetWidth - m, maxY: Math.max(minY, dockTop - camPip.offsetHeight) };
  }
  function pipMoveTo(x, y) {
    const b = pipBounds();
    camPip.style.left = Math.max(b.minX, Math.min(b.maxX, x)) + "px";
    camPip.style.top = Math.max(b.minY, Math.min(b.maxY, y)) + "px";
  }
  function placePip() {
    if (camPip.hidden) return;
    const b = pipBounds();
    if (!pipPos) { pipMoveTo(12, b.minY); return; }
    pipMoveTo(b.minX + pipPos.fx * (b.maxX - b.minX), b.minY + pipPos.fy * (b.maxY - b.minY));
  }
  function savePip() {
    const b = pipBounds(), x = camPip.offsetLeft, y = camPip.offsetTop;
    pipPos = { fx: (x - b.minX) / Math.max(1, b.maxX - b.minX), fy: (y - b.minY) / Math.max(1, b.maxY - b.minY) };
    try { localStorage.setItem(PIP_POS, JSON.stringify(pipPos)); } catch (_) {}
  }
  function pipCollapse(on, quiet) {
    camPip.classList.toggle("collapsed", on);
    camPip.classList.remove("armed");
    try { localStorage.setItem(PIP_HIDDEN, on ? "1" : "0"); } catch (_) {}
    camPip.setAttribute("aria-label", on ? "Your camera preview is hidden; the camera is still on. Enter to show it; drag to move."
                                         : "Your camera preview. Drag or use arrow keys to move; Enter for options.");
    requestAnimationFrame(placePip);
    if (!quiet && on) toast("Preview hidden — she can still see you.");
  }
  let pipDisarm = null;
  function pipArm(on) {
    clearTimeout(pipDisarm);
    camPip.classList.toggle("armed", on);
    if (on) pipDisarm = setTimeout(() => camPip.classList.remove("armed"), 3500);
  }
  let pipWasHidden = false;
  try { pipWasHidden = localStorage.getItem(PIP_HIDDEN) === "1"; } catch (_) {}
  pipCollapse(pipWasHidden, true);
  let pipDrag = null;
  camPip.addEventListener("pointerdown", (e) => {
    if (e.target.closest("#pipHideBtn")) return;
    camPip.setPointerCapture(e.pointerId);
    pipDrag = { id: e.pointerId, sx: e.clientX, sy: e.clientY, ox: camPip.offsetLeft, oy: camPip.offsetTop, moved: false };
  });
  camPip.addEventListener("pointermove", (e) => {
    if (!pipDrag || e.pointerId !== pipDrag.id) return;
    const dx = e.clientX - pipDrag.sx, dy = e.clientY - pipDrag.sy;
    if (!pipDrag.moved && Math.hypot(dx, dy) < 6) return;      // under 6 px it's still a tap
    if (!pipDrag.moved) { pipDrag.moved = true; camPip.classList.add("moving"); pipArm(false); }
    pipMoveTo(pipDrag.ox + dx, pipDrag.oy + dy);
  });
  function pipUp(e) {
    if (!pipDrag || e.pointerId !== pipDrag.id) return;
    const tap = !pipDrag.moved && e.type === "pointerup";
    pipDrag = null;
    camPip.classList.remove("moving");
    if (!tap) { savePip(); return; }
    if (camPip.classList.contains("collapsed")) pipCollapse(false);
    else pipArm(!camPip.classList.contains("armed"));
  }
  camPip.addEventListener("pointerup", pipUp);
  camPip.addEventListener("pointercancel", pipUp);
  $("pipHideBtn").addEventListener("click", (e) => { e.stopPropagation(); pipCollapse(true); camPip.focus(); });
  camPip.addEventListener("keydown", (e) => {
    if (e.target !== camPip) return;
    const step = e.shiftKey ? 48 : 16;
    const d = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, -step], ArrowDown: [0, step] }[e.key];
    if (d) { e.preventDefault(); e.stopPropagation(); pipMoveTo(camPip.offsetLeft + d[0], camPip.offsetTop + d[1]); savePip(); return; }
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault(); e.stopPropagation();
      if (camPip.classList.contains("collapsed")) pipCollapse(false);
      else { pipArm(true); $("pipHideBtn").focus(); }
    }
  });
  stageArea.addEventListener("pointerdown", (e) => { if (!camPip.contains(e.target)) pipArm(false); });

  // ── go big: "Fill window" (the stage covers the tab, the browser stays — the only kind an iPhone allows) or real
  // fullscreen. Both keep the same dock, plus the transcript as a panel over the stage. ──
  let bigMode = null;                      // null | "window" | "fullscreen"
  const canFullscreen = document.fullscreenEnabled !== false && !!(stageArea.requestFullscreen || stageArea.webkitRequestFullscreen);
  $("fsOpt").hidden = !canFullscreen;
  function afterResize() {
    // let the layout settle, then resize the renderer + remap the model, and keep the preview inside the stage
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (avatar.notifyResize) avatar.notifyResize();
      placePip();
    }));
  }
  function setBig(mode) {
    bigMode = mode;
    stageArea.classList.toggle("u-big", !!mode);
    document.body.classList.toggle("u-big-open", !!mode);
    const btn = $("fsBtn");
    btn.querySelector("use").setAttribute("href", mode ? "#i-shrink" : "#i-expand");
    btn.title = mode ? "Exit (Esc)" : "Go big";
    btn.setAttribute("aria-haspopup", mode ? "false" : "menu");
    for (const outside of document.querySelectorAll(".oa-nav, .oa-footer, .u-side, .u-telemetry")) outside.inert = !!mode;
    if (!mode) drawerOpen(false);
    btn.focus();
    afterResize();
  }
  async function enterBig(mode) {
    closePopovers();
    if (mode === "fullscreen") {
      try { await (stageArea.requestFullscreen || stageArea.webkitRequestFullscreen).call(stageArea); }
      catch (_) { toast("Fullscreen was blocked — filling the window instead."); mode = "window"; }
    }
    setBig(mode);
  }
  function exitBig() {
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    setBig(null);
  }
  $("fsBtn").addEventListener("click", () => {
    if (bigMode) { exitBig(); return; }
    const open = $("expandMenu").hidden;
    closePopovers();
    $("expandMenu").hidden = !open;
    $("fsBtn").setAttribute("aria-expanded", String(open));
    if (open) $("expandMenu").querySelector(".u-opt").focus();
  });
  $("expandMenu").addEventListener("click", (e) => {
    const opt = e.target.closest("[data-mode]");
    if (opt) enterBig(opt.dataset.mode);
  });
  $("expandMenu").addEventListener("keydown", (e) => {
    const opts = [...$("expandMenu").querySelectorAll(".u-opt:not([hidden])")];
    const i = opts.indexOf(document.activeElement);
    if (e.key === "ArrowDown") { e.preventDefault(); opts[(i + 1) % opts.length].focus(); }
    if (e.key === "ArrowUp") { e.preventDefault(); opts[(i - 1 + opts.length) % opts.length].focus(); }
  });
  document.addEventListener("fullscreenchange", () => {
    if (!document.fullscreenElement && bigMode === "fullscreen") setBig(null);
    else afterResize();
  });
  window.addEventListener("resize", () => requestAnimationFrame(placePip));

  // big mode's transcript panel
  function drawerOpen(open) {
    $("drawer").hidden = !open;
    $("drawerBtn").setAttribute("aria-pressed", String(open));
    if (open) { const log = $("drawerLog"); log.scrollTop = log.scrollHeight; $("drawerClose").focus(); }
    else if ($("drawer").contains(document.activeElement)) $("drawerBtn").focus();
  }
  $("drawerBtn").addEventListener("click", () => drawerOpen($("drawer").hidden));
  $("drawerClose").addEventListener("click", () => drawerOpen(false));

  // keyboard: W fill window · F fullscreen · L lock · M mic · C camera · Esc closes / exits — never while typing
  document.addEventListener("keydown", (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey || e.defaultPrevented || e.isComposing) return;
    const t = e.target;
    if ((donateModal && !donateModal.hidden) || document.querySelector(".oa-wizard-backdrop")) return;
    const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if (key === "Escape") {
      if (!$("expandMenu").hidden || !$("scenePanel").hidden || !$("petSetup").hidden || !$("petVoice").hidden) {
        const trigger = !$("scenePanel").hidden ? $("sceneBtn") : $("fsBtn");
        closePopovers(); trigger.focus();
      }
      else if (camPip.classList.contains("armed")) { pipArm(false); camPip.focus(); }
      else if (!$("drawer").hidden) drawerOpen(false);
      else if (bigMode === "window") exitBig();
      return;
    }
    if (e.repeat || (t && t.closest && t.closest("input, select, textarea, [contenteditable]"))) return;
    // Keep power, mic and camera shortcuts active in Companion/Pet mode.
    if (PET && key !== "p" && key !== "m" && key !== "c") return;
    if (PET && key === "p") { $("powerBtn").click(); return; }
    if (key === "w") bigMode ? exitBig() : enterBig("window");
    else if (key === "f" && canFullscreen) bigMode ? exitBig() : enterBig("fullscreen");
    else if (key === "l") setLocked(!locked);
    else if (key === "m") $("micBtn").click();
    else if (key === "c") $("camBtn").click();
  });

  // ── SFX cache ──
  const sfx = { dir: "/static/sfx/", buffers: new Map() };
  getJSON("/sfx_manifest").then((m) => {
    sfx.dir = m.dir || sfx.dir;
    for (const file of m.files || []) {
      fetch(sfx.dir + encodeURIComponent(file)).then((r) => r.ok ? r.arrayBuffer() : null)
        .then((buf) => { if (buf) sfx.buffers.set(file, buf); }).catch(() => {});
    }
  }).catch(() => {});

  // ── chat log (the side panel's Transcript, mirrored in big mode's transcript panel) ──
  const chatLog = $("chatLog"), drawerLog = $("drawerLog");
  let chatEmpty = true;
  function chatAdd(kind, who, text, extra) {
    if (!text) return;
    if (chatEmpty) { chatLog.replaceChildren(); drawerLog.replaceChildren(); chatEmpty = false; }
    const line = el("div", { class: "chat-line " + kind },
      el("span", { class: "who", text: who }), text);
    if (extra) line.append(el("div", { class: "thought", text: extra }));
    chatLog.append(line);
    drawerLog.append(line.cloneNode(true));
    for (const log of [chatLog, drawerLog]) {
      while (log.children.length > 120) log.firstChild.remove();
      log.scrollTop = log.scrollHeight;
    }
  }

  // ── side panel tabs: Transcript · Settings · Helpers (Helpers only while a helper is set up or has work) ──
  const tabs = [...document.querySelectorAll(".u-tab")];
  function pickTab(tab) {
    for (const t of tabs) {
      const on = t === tab;
      t.setAttribute("aria-selected", String(on));
      t.tabIndex = on ? 0 : -1;
      $(t.getAttribute("aria-controls")).hidden = !on;
    }
    if (tab.id === "t-chat") chatLog.scrollTop = chatLog.scrollHeight;
  }
  tabs.forEach((tab) => {
    tab.addEventListener("click", () => pickTab(tab));
    tab.addEventListener("keydown", (e) => {
      const d = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
      if (!d) return;
      const shown = tabs.filter((t) => !t.hidden);
      const next = shown[(shown.indexOf(tab) + d + shown.length) % shown.length];
      pickTab(next); next.focus();
    });
  });
  let helpWaiting = 0;                       // approvals / questions waiting for you (set by the jobs card)
  function updateHelpTab() {
    const pro = document.documentElement.classList.contains("mode-pro");
    const jobs = !$("jobsCard").hidden, dialogue = !$("toolDialogCard").hidden && pro;
    const tab = $("t-help");
    tab.hidden = !jobs && !dialogue;
    $("helpEmpty").hidden = jobs || dialogue;
    $("helpCount").hidden = !helpWaiting;
    $("helpCount").textContent = String(helpWaiting);
    tab.title = helpWaiting ? helpWaiting + " waiting for your answer" : "";
    if (tab.hidden && tab.getAttribute("aria-selected") === "true") pickTab($("t-chat"));
  }

  // ── power / socket ──
  let ws = null, wsWanted = false, reconnectTimer = null;
  let micActive = false, micStream = null, micCtx = null, micSrc = null, micNode = null;
  let micStarting = false, micRequest = 0;
  let micShown = false;   // the status was last painted with the microphone live (a silent stop leaves it showing)
  let petAudioNames = null;
  // she is out in her desktop pet window (the "Desktop pet" button, below): this page rests until she is back
  let petOut = false;
  const offHint = () => (petOut ? "she is on your desktop" : "press power to connect");

  // current turn's id; audio tagged for another turn is dropped (classic-console guard)
  let ttsTurnBase = "";
  let browserTtsEnabled = false, browserVoiceEpoch = 0, serverTtsTurnSeen = "", browserSpeechUnlocked = false;
  let surfaceFallbackLine = "", surfaceFallbackTone = null, deepFallbackLine = "", voiceTonePreset = "amika", serverVoiceConfigured = false;
  let serverKindsSeen = { surface: false, deep: false }, ttsErrorToastTurn = "";
  function resetFallbackTurnState() {
    surfaceFallbackLine = "";
    surfaceFallbackTone = null;
    deepFallbackLine = "";
    serverKindsSeen = { surface: false, deep: false };
    ttsErrorToastTurn = "";
  }
  let cachedSpeechVoices = ("speechSynthesis" in window) ? (window.speechSynthesis.getVoices() || []) : [];
  if ("speechSynthesis" in window && typeof window.speechSynthesis.addEventListener === "function") {
    window.speechSynthesis.addEventListener("voiceschanged", () => {
      cachedSpeechVoices = window.speechSynthesis.getVoices() || [];
    });
  }

  function unlockBrowserSpeech() {
    if (browserSpeechUnlocked || !browserTtsEnabled || !("speechSynthesis" in window)) return;
    browserSpeechUnlocked = true;
    try {
      const u = new SpeechSynthesisUtterance("");
      u.volume = 0;
      window.speechSynthesis.speak(u);
    } catch (_) {}
  }

  function cleanSpokenText(raw) {
    return String(raw || "")
      .replace(/\[[^\]]{1,24}\]/g, " ")
      .replace(/\s+/g, " ")
      .trim();
  }

  function pickBrowserVoice(text) {
    const voices = (("speechSynthesis" in window) && window.speechSynthesis.getVoices()) || cachedSpeechVoices || [];
    if (window.OA && window.OA.voiceTuner) return window.OA.voiceTuner.pickBrowserVoice(voices, text);
    const lang = /[\u0900-\u097F]/.test(text) ? "hi-IN"
      : /[\u3040-\u30FF\u4E00-\u9FFF]/.test(text) ? "ja-JP"
      : "en-IN";
    return { lang, voice: voices[0] || null };
  }

  function stopBrowserVoice() {
    browserVoiceEpoch++;
    if ("speechSynthesis" in window) {
      try { window.speechSynthesis.cancel(); } catch (_) {}
    }
    avatar.setSpeechLipSync(false);
  }

  function speakBrowserVoice(text, tone, appendQueue) {
    if (!browserTtsEnabled || !$("voiceOutToggle").checked || !("speechSynthesis" in window)) return;
    const cleaned = cleanSpokenText(text);
    if (!cleaned) return;
    if (!appendQueue) stopBrowserVoice();
    const epoch = browserVoiceEpoch;
    const picked = pickBrowserVoice(cleaned);
    const params = (window.OA && window.OA.voiceTuner)
      ? window.OA.voiceTuner.browserParams(tone, voiceTonePreset, picked.voice)
      : { pitch: 1.12, rate: 1.06 };
    const u = new SpeechSynthesisUtterance(cleaned);
    u.lang = picked.lang;
    if (picked.voice) u.voice = picked.voice;
    u.rate = params.rate;
    u.pitch = params.pitch;
    const volEl = $("volSlider");
    const rawVol = volEl && volEl.value !== "" ? Number(volEl.value) : 1;
    u.volume = Number.isFinite(rawVol) ? Math.max(0, Math.min(1, rawVol)) : 1;
    u.onstart = () => {
      if (epoch !== browserVoiceEpoch) return;
      avatar.setSpeechLipSync(true);
      $("hudSay").textContent = cleaned;
    };
    u.onend = u.onerror = () => {
      if (epoch !== browserVoiceEpoch) return;
      if (!window.speechSynthesis.speaking && !window.speechSynthesis.pending) {
        avatar.setSpeechLipSync(false);
      }
    };
    if (tone) avatar.surfaceEmotion(tone);
    try { window.speechSynthesis.speak(u); } catch (_) {}
  }

  function setPowerUI(state, detail) {
    micShown = micActive;
    $("powerState").textContent = state;
    $("powerDetail").textContent = detail || "";
    const on = state === "Online" || state === "Listening";
    const power = $("powerBtn");
    power.setAttribute("aria-pressed", String(on || state === "Connecting"));
    power.classList.toggle("connecting", state === "Connecting");
    power.title = on || state === "Connecting" ? "Disconnect" : "Connect";
    if (PET && petAudioNames) power.title += " — Audio output: " + (petAudioNames.speaker || "System default");
    $("sessionDot").className = "dot " + (micActive && on ? "live" : on ? "ok" : state === "Connecting" ? "warn" : "");
    setNavDot(1, on ? "ok" : "err");
    $("sayBtn").disabled = !on || !$("sayInput").value.trim();
    $("stopBtn").disabled = !on;
    $("injectBtn").disabled = !on;
    $("ctxBtn").disabled = !on;
    setMicUI();
  }
  // the send arrow lights up only with something to send
  function syncSend() { $("sayBtn").disabled = !(ws && ws.readyState === 1) || !$("sayInput").value.trim(); }
  $("sayInput").addEventListener("input", syncSend);
  function setMicUI() {
    const btn = $("micBtn");
    btn.setAttribute("aria-pressed", String(micActive));
    btn.querySelector("use").setAttribute("href", PET || micActive ? "#i-mic" : "#i-mic-off");
    btn.title = micActive ? "Mic on — tap to mute (M)" : "Mic off — tap to talk (M)";
    if (PET && petAudioNames) btn.title += " — " + (micStream?.getAudioTracks()[0]?.label || petAudioNames.mic || "System default");
  }
  // the mic button's ring follows your voice level
  let micMeterRaf = 0;
  function micMeter(analyser) {
    const buf = new Float32Array(analyser.fftSize);
    const tick = () => {
      if (!micActive) { $("micBtn").style.setProperty("--lvl", 0); micMeterRaf = 0; return; }
      analyser.getFloatTimeDomainData(buf);
      let sum = 0;
      for (let i = 0; i < buf.length; i++) sum += buf[i] * buf[i];
      $("micBtn").style.setProperty("--lvl", Math.min(1, Math.sqrt(sum / buf.length) * 6).toFixed(3));
      micMeterRaf = requestAnimationFrame(tick);
    };
    cancelAnimationFrame(micMeterRaf);
    micMeterRaf = requestAnimationFrame(tick);
  }
  setPowerUI("Offline", "press power to connect");

  function wsURL() {
    // ?pet=1 tells the server that her desktop window holds the session (a browser tab then shows "on your desktop")
    return (location.protocol === "https:" ? "wss://" : "ws://") + location.host + "/ws/dialog" + (PET ? "?pet=1" : "");
  }

  function connect() {
    clearTimeout(reconnectTimer);
    wsWanted = true;
    setPowerUI("Connecting", "opening dialog socket…");
    const socket = ws = new WebSocket(wsURL());

    ws.binaryType = "arraybuffer";
    ws.onopen = () => {
      if (ws !== socket) return;
      setPowerUI("Online", "connected · " + (micActive ? "mic live" : "text & mic ready"));
      ws.send(JSON.stringify({ type: "settings", voice_output: $("voiceOutToggle").checked }));
      if (micActive && micCtx) {
        ws.send(JSON.stringify({ type: "hello", sample_rate: TARGET_SR, source_rate: micCtx.sampleRate }));
      }
      pollStatus();
    };
    ws.onclose = () => {
      if (ws !== socket) return;

      ws = null;
      stopMic(true);
      stopBrowserVoice();
      avatar.flush();
      resetEmote();
      if (wsWanted) {
        setPowerUI("Connecting", "reconnecting…");
        reconnectTimer = setTimeout(connect, 2500);
      } else {
        setPowerUI("Offline", offHint());
      }
    };
    ws.onerror = () => {};
    ws.onmessage = (event) => {
      if (ws !== socket) return;
      if (typeof event.data !== "string") return;
      let msg;
      try { msg = JSON.parse(event.data); } catch (_) { return; }
      handle(msg);
    };
  }

  function disconnect() {
    wsWanted = false;
    clearTimeout(reconnectTimer);
    stopMic(true);
    stopBrowserVoice();
    if (ws) { try { ws.close(); } catch (_) {} ws = null; }
    avatar.flush();
    resetEmote();  // the retired socket's onclose is ignored, so explicit disconnect owns this cleanup
    setPowerUI("Offline", offHint());

  }

  $("powerBtn").addEventListener("click", () => {
    if (petBlocked()) return;
    unlockBrowserSpeech();
    if (wsWanted) disconnect(); else connect();
  });

  // ── mic (AudioWorklet pcm-pusher, ported from the classic console) ──
  function workletURL() {
    const code = `
class PCMPusher extends AudioWorkletProcessor {
  constructor(opt){
    super();
    const o = (opt && opt.processorOptions) || {};
    this.srcRate = o.sourceRate || sampleRate;
    this.dstRate = o.targetRate || 16000;
    this.frameSize = o.frameSize || 512;
    this.ratio = this.srcRate / this.dstRate;
    this._out = new Int16Array(this.frameSize);
    this._outOff = 0;
    this._pos = 0;
    this._prev = 0;
    this._hasPrev = false;
  }
  _pushSample(f){
    let s = Math.max(-1, Math.min(1, f));
    this._out[this._outOff++] = s < 0 ? (s * 0x8000) | 0 : (s * 0x7FFF) | 0;
    if(this._outOff >= this.frameSize){
      const buf = this._out.slice().buffer;
      this.port.postMessage(buf, [buf]);
      this._outOff = 0;
    }
  }
  process(inputs){
    const input = inputs[0];
    if(!input || !input[0] || input[0].length === 0) return true;
    const ch = input[0];
    if(Math.abs(this.ratio - 1) < 1e-6){
      for(let i=0;i<ch.length;i++) this._pushSample(ch[i]);
      return true;
    }
    const step = this.ratio;
    let pos = this._pos;
    if(this._hasPrev){
      while(pos < 0){
        const frac = pos + 1;
        this._pushSample(this._prev * (1 - frac) + ch[0] * frac);
        pos += step;
      }
    } else {
      while(pos < 0) pos += step;
    }
    while(pos < ch.length - 1){
      const i = pos | 0;
      const frac = pos - i;
      this._pushSample(ch[i] * (1 - frac) + ch[i+1] * frac);
      pos += step;
    }
    this._prev = ch[ch.length - 1];
    this._hasPrev = true;
    this._pos = pos - ch.length;
    return true;
  }
}
registerProcessor('pcm-pusher', PCMPusher);`;
    return URL.createObjectURL(new Blob([code], { type: "application/javascript" }));
  }

  // A start that fails leaves no open microphone behind. After a silent stop (a device switch) the status still says
  // that the microphone is live, so it is painted again; a first start leaves the status as it is.
  function micFailed(message) {
    toast(message, true);
    stopMic(!micShown);
  }

  async function startMic(strictDevice = false) {
    if (micActive || micStarting) return;
    const request = ++micRequest;
    micStarting = true;
    if (!wsWanted) connect();
    let stream;
    try {
      stream = await openMedia("mic", {
        audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 },
      }, strictDevice);
    } catch (error) {
      if (request === micRequest) micFailed("Microphone was refused: " + error.message);
      return;
    }
    if (request !== micRequest) { stream.getTracks().forEach((t) => t.stop()); return; }
    micStream = stream;
    const moduleURL = workletURL();
    try {
      try { micCtx = new (window.AudioContext || window.webkitAudioContext)({ sampleRate: TARGET_SR }); }
      catch (_) { micCtx = new (window.AudioContext || window.webkitAudioContext)(); }
      if (micCtx.state === "suspended") {
        await micCtx.resume();
      }
      await micCtx.audioWorklet.addModule(moduleURL);
    } catch (error) {
      if (request === micRequest) micFailed("AudioWorklet failed: " + error.message);
      return;
    } finally { URL.revokeObjectURL(moduleURL); }
    if (request !== micRequest) return;
    try {
      micSrc = micCtx.createMediaStreamSource(micStream);
      micNode = new AudioWorkletNode(micCtx, "pcm-pusher", {
        processorOptions: { sourceRate: micCtx.sampleRate, targetRate: TARGET_SR, frameSize: 512 },
      });
      micNode.port.onmessage = (ev) => {
        if (ws && ws.readyState === 1) { try { ws.send(ev.data); } catch (_) {} }
      };
      micSrc.connect(micNode);
      const silent = micCtx.createGain();
      silent.gain.value = 0;
      micNode.connect(silent).connect(micCtx.destination);
      if (ws && ws.readyState === 1) {
        ws.send(JSON.stringify({ type: "hello", sample_rate: TARGET_SR, source_rate: micCtx.sampleRate }));
      }
    } catch (error) {
      micFailed("Microphone could not start: " + error.message);
      return;
    }
    micActive = true;
    micStarting = false;
    try { const analyser = micCtx.createAnalyser(); analyser.fftSize = 1024; micSrc.connect(analyser); micMeter(analyser); } catch (_) {}
    setPowerUI("Listening", "mic is live — just talk");
  }

  function stopMic(silent) {
    micRequest++;
    micStarting = false;
    if (micNode) { try { micNode.disconnect(); } catch (_) {} micNode = null; }
    if (micSrc) { try { micSrc.disconnect(); } catch (_) {} micSrc = null; }
    if (micCtx) { try { micCtx.close(); } catch (_) {} micCtx = null; }
    if (micStream) { for (const track of micStream.getTracks()) track.stop(); micStream = null; }
    micActive = false;
    if (!silent) setPowerUI(wsWanted ? "Online" : "Offline", wsWanted ? "mic off" : "press power to connect");
    setMicUI();
    $("sessionDot").classList.remove("live");
  }

  // ── mic / camera / speaker pickers (saved per browser; "" = the system default) ──
  const DEVICE_UI = [
    { kind: "mic", select: $("micSelect"), md: "audioinput", noun: "Microphone", hint: "turn the mic on once to list them" },
    { kind: "cam", select: $("camSelect"), md: "videoinput", noun: "Camera", hint: "turn the camera on once to list them" },
    { kind: "speaker", select: $("speakerSelect"), md: "audiooutput", noun: "Speaker", hint: "turn the mic on once to list them" },
  ];
  // getUserMedia on the picked device; one that is unplugged falls back to the default with a note
  const fellBack = new WeakSet();     // streams opened on the default because the picked device was missing
  async function openMedia(kind, constraints, strictDevice = false) {
    const key = kind === "mic" ? "audio" : "video", id = devices.get(kind);
    let stream = null;
    if (id) {
      try {
        stream = await navigator.mediaDevices.getUserMedia({ ...constraints, [key]: { ...constraints[key], deviceId: { exact: id } } });
      } catch (error) {
        if (strictDevice || (error.name !== "OverconstrainedError" && error.name !== "NotFoundError")) throw error;
        toast(`The ${kind === "mic" ? "microphone" : "camera"} you picked is not connected — using the system default.`, true);
      }
    }
    if (!stream) {
      stream = await navigator.mediaDevices.getUserMedia(constraints);
      if (id) fellBack.add(stream);
    }
    refreshDevices();     // names are only readable once a permission was granted
    return stream;
  }
  async function refreshDevices() {
    if (!navigator.mediaDevices || !navigator.mediaDevices.enumerateDevices) return;
    let list = [];
    try { list = await navigator.mediaDevices.enumerateDevices(); } catch (_) { return; }
    for (const ui of DEVICE_UI) {
      // Chromium's "default" / "communications" entries repeat a real device; "System default" stands for them
      const found = list.filter((d) => d.kind === ui.md && d.deviceId && d.deviceId !== "default" && d.deviceId !== "communications");
      const saved = devices.get(ui.kind);
      const opts = [el("option", { value: "", text: "System default" })];
      found.forEach((d, i) => opts.push(el("option", { value: d.deviceId, text: d.label || `${ui.noun} ${i + 1}` })));
      if (saved && !found.some((d) => d.deviceId === saved)) {
        opts.push(el("option", { value: saved, text: found.length ? "Picked device (not connected)" : "Your saved pick" }));
      }
      if (!found.length) opts.push(el("option", { value: "-", text: `(${ui.hint})`, disabled: "" }));
      ui.select.replaceChildren(...opts);
      ui.select.value = saved;
    }
  }
  $("speakerField").hidden = !devices.canPickSpeaker;
  $("micSelect").addEventListener("change", () => {
    devices.set("mic", $("micSelect").value);
    if (micActive || micStarting) { stopMic(true); startMic(); }
  });
  $("camSelect").addEventListener("change", () => {
    devices.set("cam", $("camSelect").value);
    camFacing = null;
    if (camActive || camStarting) { camStop(true); camStart(); }
  });
  $("speakerSelect").addEventListener("change", async () => {
    const id = $("speakerSelect").value;
    devices.set("speaker", id);
    if (!(await avatar.setOutputDevice(id))) toast("That speaker could not be used — check it is connected.", true);
  });
  if (navigator.mediaDevices) {
    navigator.mediaDevices.addEventListener("devicechange", refreshDevices);
    refreshDevices();
  }

  $("micBtn").addEventListener("click", () => {
    if (petBlocked()) return;
    if (micActive || micStarting) stopMic(); else startMic();
  });

  // IDs are private to a browser profile/origin. Transfer exact device names, then resolve this WebView's own IDs.
  // A pick that this browser cannot name now (not connected, or the names are hidden until a permission is given)
  // goes over as the system default, as it does for the microphone on this page; `missing` lists those picks.
  async function audioForPet() {
    const selections = { mic: devices.get("mic"), speaker: devices.get("speaker") };
    let list = [];
    if (Object.values(selections).some(Boolean)) {
      try { list = await navigator.mediaDevices.enumerateDevices(); } catch (_) {}
    }
    const audio = {}, missing = [];
    for (const [kind, id] of Object.entries(selections)) {
      audio[kind] = "";
      if (!id || id === "default") continue;
      const device = list.find(d => d.kind === (kind === "mic" ? "audioinput" : "audiooutput") && d.deviceId === id);
      if (device?.label && device.label.length <= 256) audio[kind] = device.label;
      else missing.push(kind === "mic" ? "microphone" : "speaker");
    }
    return { audio, missing };
  }

  async function applyPetAudio(audio) {
    const list = Object.values(audio).some(Boolean) ? await navigator.mediaDevices.enumerateDevices() : [];
    const selected = {};
    for (const kind of ["mic", "speaker"]) {
      if (!audio[kind]) { selected[kind] = ""; continue; }
      const found = list.filter(d => d.kind === (kind === "mic" ? "audioinput" : "audiooutput") &&
        d.label === audio[kind] && d.deviceId && !["default", "communications"].includes(d.deviceId));
      if (found.length !== 1) {
        throw new Error(`The selected ${kind === "mic" ? "microphone" : "audio output"} (${audio[kind]}) ${found.length ? "has more than one matching device" : "is unavailable in the desktop window"}.`);
      }
      selected[kind] = found[0].deviceId;
    }
    if (selected.speaker && !devices.canPickSpeaker) throw new Error("This desktop window cannot select an audio output device.");
    const previous = { mic: devices.get("mic"), speaker: devices.get("speaker") };
    try {
      devices.set("mic", selected.mic);
      devices.set("speaker", selected.speaker);
      await avatar.ensureAudio();
      if (!(await avatar.setOutputDevice(selected.speaker))) throw new Error("The selected audio output could not be opened in the desktop window.");
    } catch (error) {
      devices.set("mic", previous.mic); devices.set("speaker", previous.speaker);
      throw error;
    }
    petAudioNames = audio;
    setPowerUI("Offline", offHint());
  }

  // ── her desktop pet window, from this page: the "Desktop pet" button ──
  // GET /api/pet says whether this browser is on the PC she runs on (only there does the button show), whether her
  // window is open, and whether its one package is installed. Her dialog session is one at a time, so this page
  // closes its own socket first; her window then switches on what was on here (power, microphone). While she is out
  // the stage rests ("Amika is on your desktop"), and "Bring her back here" closes her window again.
  let petInfo = null, petTimer = null, petMisses = 0, petSeen = 0, petWorking = false, petMoving = false;
  const petHere = () => !!(petInfo && petInfo.supported && petInfo.local);

  function petBlocked() {
    if (petMoving) { toast("She is on her way to your desktop. One moment."); return true; }
    if (!petOut) return false;
    toast("She is on your desktop now. Press “Bring her back here” first.");
    return true;
  }

  // The install popover's words: use.html's own (Windows: pywebview, a few megabytes), or, when GET /api/pet names a
  // download (Linux: Qt6 WebEngine, download_mb), what it costs.
  const petSetupNote = $("petSetup").querySelector(".note");
  const petSetupWords = [$("petSetupTitle").textContent, petSetupNote.textContent];
  function petSetupText() {
    const mb = Number(petInfo && petInfo.download_mb) || 0;
    $("petSetupTitle").textContent = mb ? "A one-time download first" : petSetupWords[0];
    petSetupNote.textContent = mb
      ? `Her desktop window needs Qt6 WebEngine (pywebview and PyQt6-WebEngine): about ${mb} MB from PyPI into her ` +
        "brain environment, once. It can take several minutes."
      : petSetupWords[1];
  }

  function showPetSetup(open) {
    if (open) { closePopovers(); petSetupText(); }
    $("petSetup").hidden = !open;
    if (open) $("petInstallBtn").focus();
    else if ($("petSetup").contains(document.activeElement)) $("fsBtn").focus();
  }

  function showPetVoice(open) {
    if (open) closePopovers();
    $("petVoice").hidden = !open;
    if (open) $("petVoiceNo").focus();
    else if ($("petVoice").contains(document.activeElement)) $("fsBtn").focus();
  }

  function setPetOut(out) {
    if (petOut === out) return;
    petOut = out;
    stageArea.classList.toggle("pet-away", out);
    $("petAway").hidden = !out;
    $("petBtn").hidden = out || !petHere();
    for (const child of stageArea.children) if (child.id !== "petAway") child.inert = out;
    if (avatar.setPaused) avatar.setPaused(out);   // nothing of her is drawn here meanwhile
    clearInterval(petTimer);
    petTimer = null;
    if (out) {
      petMisses = 0;
      closePopovers();
      drawerOpen(false);
      if (camActive || camStarting) camStop(true); // also cancel a pending permission request
      $("petAwayTitle").focus();                   // not the button: a stray Space or Enter must not call her back
      petTimer = setInterval(() => refreshPet(true), 2500);     // her window can also close by itself
    } else $("fsBtn").focus();
    if (!wsWanted) setPowerUI("Offline", offHint());
  }

  function applyPet(info) {
    petInfo = info;
    if (!petHere() || !info.running) setPetOut(false);
    else if (!wsWanted && !petWorking) setPetOut(true);
    $("petBtn").hidden = petOut || !petHere();
  }

  async function refreshPet(force) {
    if (PET) return null;
    if (!force && Date.now() - petSeen < 2000) return petInfo;
    petSeen = Date.now();
    let info = null;
    try { info = await getJSON("/api/pet"); } catch (_) {}
    if (!info) {
      if (petOut && ++petMisses >= 3) setPetOut(false);         // the server has gone: nothing keeps her out there
      return null;
    }
    petMisses = 0;
    applyPet(info);
    return info;
  }

  // this page lets go of her session, her window opens and takes it over; when the window does not come she is back
  // here as she was
  async function sendToDesktop(enableVoice = false) {
    const voice_output = $("voiceOutToggle").checked || enableVoice;
    if (!voice_output) { showPetVoice(true); return; }
    const { audio, missing } = await audioForPet();
    const wasOn = wsWanted, wasMic = micActive || micStarting, wasCam = camActive || camStarting;
    closePopovers();
    if (bigMode) exitBig();
    petMoving = true;                              // power and the microphone wait here until she has arrived or not
    disconnect();
    setPowerUI("Offline", "opening her desktop window…");
    let result = null, failure = "";
    try { result = await postAction("/api/pet/open", "open-pet", { power: wasOn, mic: wasMic, camera: wasCam, voice_output, audio }); }
    catch (error) { failure = error.message; }
    petMoving = false;
    if (result && result.ok) {
      $("voiceOutToggle").checked = voice_output;  // commit the accepted choice only after a successful move
      if (petInfo) petInfo.running = true;
      setPetOut(true);
      if (missing.length) {
        toast(`The ${missing.join(" and ")} you picked ${missing.length > 1 ? "were" : "was"} not found — ` +
          "her desktop window uses the system default.", true);
      }
      return;
    }
    if (result && result.code === "not_installed") showPetSetup(true);
    else toast(failure || (result && result.reason) || "Her desktop window could not open.", true);
    setPowerUI("Offline", offHint());
    if (wasOn) { connect(); if (wasMic) startMic(); }
  }

  $("petBtn").addEventListener("click", async () => {
    if (petWorking || petOut) return;
    closePopovers();
    petWorking = true;
    $("petBtn").disabled = true;
    try {
      const info = await refreshPet(true);
      if (!info || !petHere()) toast("Her desktop window is not available right now.", true);
      else if (!info.installed && info.installing) { showPetSetup(true); await installAndOpen(); }  // Linux: it runs on
      else if (!info.installed) showPetSetup($("petSetup").hidden);      // a second click closes the popover again
      else await sendToDesktop();
    } finally {
      petWorking = false;
      $("petBtn").disabled = false;
    }
  });
  $("sceneBtn").addEventListener("click", () => showPetSetup(false));
  $("petInstallNo").addEventListener("click", () => showPetSetup(false));
  $("petVoiceNo").addEventListener("click", () => showPetVoice(false));
  $("petVoiceYes").addEventListener("click", async () => {
    if (petWorking || petOut) return;
    petWorking = true;
    $("petVoiceYes").disabled = true;
    try { await sendToDesktop(true); }
    finally { petWorking = false; $("petVoiceYes").disabled = false; }
  });
  // Linux: POST /api/pet/install answers at once and pip runs on in the server (about 220 MB can take longer than a
  // browser waits for one answer); GET /api/pet says how far it is (install_mb) and how it ended (install_error)
  async function petInstallEnded(button) {
    let misses = 0;
    for (;;) {
      await new Promise((resolve) => setTimeout(resolve, 2000));
      let info = null;
      try { info = await getJSON("/api/pet"); } catch (_) {}
      if (!info) {
        if (++misses >= 5) return { ok: false, reason: "OpenAmika stopped answering during the install." };
        continue;
      }
      misses = 0;
      applyPet(info);
      if (info.installing) {
        const mb = Math.round(Number(info.install_mb) || 0);
        button.textContent = mb ? `Installing… ${mb} MB` : "Installing…";
        continue;
      }
      return info.installed ? { ok: true } : { ok: false, reason: info.install_error || "The install did not work." };
    }
  }

  async function installAndOpen() {
    const button = $("petInstallBtn"), label = button.textContent;
    button.disabled = true;
    button.textContent = "Installing…";
    try {
      let result = null, failure = "";
      try { result = await postAction("/api/pet/install", "install-pet", {}); }
      catch (error) { failure = error.message; }
      if (result && result.ok && result.installing) result = await petInstallEnded(button);
      if (result && result.ok) await sendToDesktop();
      else toast(failure || (result && result.reason) || "The install did not work.", true);
    } finally {
      button.disabled = false;
      button.textContent = label;
    }
  }
  $("petInstallBtn").addEventListener("click", async () => {
    if (petWorking) return;
    petWorking = true;
    try { await installAndOpen(); }
    finally { petWorking = false; }
  });

  $("petBackBtn").addEventListener("click", async () => {
    if (petWorking) return;
    petWorking = true;
    avatar.ensureAudio();                          // inside the click: her voice may start here again
    $("petBackBtn").disabled = true;
    let result = null, failure = "";
    try { result = await postAction("/api/pet/close", "close-pet", {}); }
    catch (error) { failure = error.message; }
    $("petBackBtn").disabled = false;
    petWorking = false;
    if (!result || !result.ok) {
      toast(failure || (result && result.reason) || "Her window could not be closed.", true);
      return;
    }
    if (petInfo) petInfo.running = false;
    setPetOut(false);
    if (result.had_session) connect();             // she was on out there: she is on here again
  });

  if (!PET) {
    refreshPet(true);
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) {
        refreshPet(false);
        refreshVoiceModeState();
      }
    });
    window.addEventListener("focus", () => refreshPet(false));
  }

  // In her desktop window: take over what the page that sent her here had on. pet.py hands it over once, when its
  // bridge to this page is ready (PetApi.handover). An answer that comes back through that bridge counts as a click
  // for the browser, so her voice starts without one.
  if (PET) {
    const takeOver = async () => {
      let state = null;
      try { state = await window.pywebview.api.handover(); } catch (_) {}
      if (!state) return;
      if (typeof state.voice_output === "boolean") $("voiceOutToggle").checked = state.voice_output;
      const previousAudio = state.audio ? { mic: devices.get("mic"), speaker: devices.get("speaker") } : null;
      try {
        if (state.audio_error) throw new Error(state.audio_error);
        if (state.audio) await applyPetAudio(state.audio);
        if (state.power || state.mic) await avatar.ensureAudio();
        if (state.power && !wsWanted) connect();
        if (state.mic) {
          await startMic(!!state.audio);
          if (state.audio && (!micActive || fellBack.has(micStream))) throw new Error("The selected microphone could not be opened in the desktop window.");
        }
        if (state.camera && !camActive && !camStarting) camStart();
        if (state.audio) await window.pywebview.api.handover_done();
      } catch (error) {
        disconnect();
        if (previousAudio) { devices.set("mic", previousAudio.mic); devices.set("speaker", previousAudio.speaker); }
        if (state.audio) await window.pywebview.api.handover_done(error.message);
        else toast(error.message, true);
      }
    };
    const bridge = window.pywebview && window.pywebview.api;
    if (bridge && typeof bridge.handover === "function") takeOver();
    else {
      window.addEventListener("pywebviewready", takeOver, { once: true });
      const qp = new URLSearchParams(location.search);
      const qVoice = qp.get("voice");
      if (qVoice === "1" || qVoice === "0") $("voiceOutToggle").checked = qVoice === "1";
      const wantPower = qp.get("power") === "1";
      const wantMic = qp.get("mic") === "1";
      const wantCam = qp.get("cam") === "1";
      if (wantPower || wantMic || wantCam) {
        (async () => {
          try { await avatar.ensureAudio(); } catch (_) {}
          if (wantPower && !wsWanted) connect();
          if (wantMic && !micActive && !micStarting) startMic();
          if (wantCam && !camActive && !camStarting) camStart();
        })();
      }
    }

  }

  // ── outgoing text / controls ──
  $("sayForm").addEventListener("submit", (event) => {
    event.preventDefault();
    if (petBlocked()) return;
    unlockBrowserSpeech();
    const text = $("sayInput").value.trim();
    if (!text || !ws || ws.readyState !== 1) return;
    ws.send(JSON.stringify({ type: "text", text }));
    // the server echoes a `commit` for typed text — the chat line renders from that
    $("sayInput").value = "";
    syncSend();
  });
  $("stopBtn").addEventListener("click", () => {
    if (ws && ws.readyState === 1) ws.send(JSON.stringify({ type: "stop" }));
    stopBrowserVoice();
    avatar.flush();
    $("hudSay").textContent = "";
  });
  $("voiceOutToggle").addEventListener("change", () => {
    if (!$("voiceOutToggle").checked) stopBrowserVoice();
    if (ws && ws.readyState === 1) ws.send(JSON.stringify({ type: "settings", voice_output: $("voiceOutToggle").checked }));
  });
  if ($("browserTtsToggle")) {
    $("browserTtsToggle").addEventListener("change", async () => {
      const next = $("browserTtsToggle").checked;
      try {
        const res = await postAction("/api/guide/save", "guide-save", { browser_tts: next });
        browserTtsEnabled = !!(res && typeof res.browser_tts === "boolean" ? res.browser_tts : next);
        $("browserTtsToggle").checked = browserTtsEnabled;
        if (!browserTtsEnabled) stopBrowserVoice();
        else speakBrowserVoice("Instant zero-GPU voice ready.", null, false);
        refreshVoiceModeState();
        toast(browserTtsEnabled ? "Zero-GPU instant voice enabled (<0.2s)." : "Zero-GPU instant voice disabled.");
      } catch (err) {
        $("browserTtsToggle").checked = browserTtsEnabled;
        toast((err && err.message) || "Could not update voice mode.", true);
      }
    });
  }
  $("injectBtn").addEventListener("click", () => {
    const text = $("injectInput").value.trim();
    if (text && ws && ws.readyState === 1) {
      ws.send(JSON.stringify({ type: "inject", text }));   // rendered via the commit echo
      $("injectInput").value = "";
    }
  });
  $("ctxBtn").addEventListener("click", () => {
    const text = $("ctxInput").value.trim();
    if (text && ws && ws.readyState === 1) {
      ws.send(JSON.stringify({ type: "context_inject", text }));
      toast("Context queued for the next turn.");
      $("ctxInput").value = "";
    }
  });

  // ── incoming dialog events ──
  function handle(msg) {
    switch (msg.type) {
      case "ready":
        break;
      case "speech_start":
        // Barge-in (ported from the classic console): the server's gate confirmed the
        // user is really speaking and has already voided the turn + its TTS queue —
        // stop local playback NOW, with ack suppression for the killed chunk.
        stopBrowserVoice();
        avatar.flush();
        resetEmote();
        ttsTurnBase = "";
        serverTtsTurnSeen = "";
        resetFallbackTurnState();
        $("hudSay").textContent = "";
        $("hudHear").textContent = "…";
        break;
      case "partial":
        $("hudHear").textContent = msg.text || "";
        break;
      case "commit":
        if (msg.text) {
          chatAdd("you", msg.input === "inject" ? "Cue" : "You", msg.text);
          // turn change: adopt the new turn id; stop any leftover audio (safety net —
          // the voice path already stopped at speech_start)
          ttsTurnBase = msg.turn_id || "";
          serverTtsTurnSeen = "";
          resetFallbackTurnState();
          stopBrowserVoice();
          avatar.flush();
          resetEmote();
          $("hudSay").textContent = "";
        }
        $("hudHear").textContent = "";
        break;
      case "cancel":
        $("hudHear").textContent = "";
        break;
      case "ai_begin":
        // proactive turns (reflection 开口 / idle watcher) have no commit — adopt
        // their turn id so their audio passes the stale-turn guard
        if (msg.proactive && msg.turn_id) {
          ttsTurnBase = msg.turn_id;
          serverTtsTurnSeen = "";
          resetFallbackTurnState();
          stopBrowserVoice();
          avatar.flush();
          resetEmote();
        }
        if (msg.proactive) scheduleToolPoll(500);   // a helper's result is usually what she is about to relay
        break;
      case "ai_surface_done": {
        const line = msg.reply || msg.speech || "";
        if (line) {
          chatAdd("her", "Amika", line);
          surfaceFallbackLine = line;
          surfaceFallbackTone = msg.tone || null;
        }
        if (msg.tone) avatar.surfaceEmotion(msg.tone);
        emote.deepExpected = msg.mode === "say+think" || msg.mode === "think";   // the deep layer is up next
        if (msg.surface_tts_done) {
          surfaceClosed();                             // nothing more to play for the surface (maybe nothing at all)
          if (line && !serverKindsSeen.surface && !serverVoiceConfigured) {
            speakBrowserVoice(line, msg.tone || null, false);
            surfaceFallbackLine = "";
          }
        } else refreshEmote();                         // the last surface chunk is still coming: it will carry surface_last
        break;
      }
      case "ai_deep_done": {
        const spoken = Array.isArray(msg.segments)
          ? msg.segments.map((s) => s.text).join(" ")
          : (msg.speech || "");
        if (spoken) {
          chatAdd("her", "Amika", spoken, msg.thought ? "心想 · " + msg.thought : null);
          deepFallbackLine = spoken;
        }
        if (spoken && msg.deep_tts_done !== false && !serverKindsSeen.deep && !serverVoiceConfigured && emote.queuedOther === 0 && !emote.playingKind) {
          speakBrowserVoice(spoken, null, true);
          deepFallbackLine = "";
        }
        emote.deepExpected = false;                    // the deep has answered: her thinking is over, whatever the audio does
        setDeepPending(false);
        break;
      }
      case "tts_audio":
        if (ttsTurnBase && msg.turn_id && !String(msg.turn_id).startsWith(ttsTurnBase)) break; // stale turn
        if (!msg.audio_b64) break;
        serverTtsTurnSeen = ttsTurnBase || String(msg.turn_id || "active");
        if (msg.kind === "deep") serverKindsSeen.deep = true;
        else serverKindsSeen.surface = true;
        stopBrowserVoice();
        {
          const meta = { ack: true, turn_id: msg.turn_id, idx: msg.idx, text: msg.text || "", emotion: msg.emotion,
                         kind: msg.kind || null, provider: msg.provider || null, surfaceLast: !!msg.surface_last };
          noteQueued(meta);
          avatar.playChunk(msg.audio_b64, msg.emotion || null, msg.pause_after || 0, meta);
        }
        break;
      case "tts_sfx": {
        if (ttsTurnBase && msg.turn_id && !String(msg.turn_id).startsWith(ttsTurnBase)) break; // stale turn
        const buf = sfx.buffers.get(msg.file);
        if (buf) {
          const meta = { ack: true, turn_id: msg.turn_id, idx: msg.idx, text: null,
                         kind: msg.kind || null, surfaceLast: !!msg.surface_last };
          noteQueued(meta);
          avatar.playBuffer(buf, null, msg.pause_after || 0, meta);
        } else {
          if (ws && ws.readyState === 1) {
            // keep the server's playback accounting honest even when the wav is missing
            ws.send(JSON.stringify({ type: "tts_playing", turn_id: msg.turn_id, idx: msg.idx }));
            ws.send(JSON.stringify({ type: "tts_finished", turn_id: msg.turn_id, idx: msg.idx }));
          }
          if (msg.surface_last) surfaceClosed();     // nothing of the surface left to play
        }
        break;
      }
      case "ai_end":
        resetEmote();
        pollStatus();
        scheduleToolPoll(1500);                      // the clerk dispatches right after she finishes
        break;
      case "ai_error":
        resetEmote();
        // her desktop window holds her session: show "Amika is on your desktop", not a reconnect loop of errors
        // (on another device the stage has no such note: there the line below is all there is)
        if (msg.code === "pet_session" && !PET) {
          disconnect();
          refreshPet(true).then(() => { if (!petOut) toast(msg.message || "Amika is in her desktop window now.", true); });
          break;
        }
        // the provider's own first line ("OpenRouter (HTTP 402): Insufficient credits … — OpenRouter is prepaid: …")
        // stays in the chat log, where her reply would have been; the toast only points at it
        if (msg.message && /another tab/i.test(msg.message) && micActive) {
          stopMic(true);
        }
        chatAdd("sys", "Error", msg.message || "She hit an error.");
        toast(msg.provider ? "Her model provider refused the reply — see the chat." : (msg.message || "She hit an error."), true);
        break;
      case "stop_audio":
        // Unlock on the Setup page stopped what she was doing: her voice stops here too
        stopBrowserVoice();
        avatar.flush();
        resetEmote();
        $("hudSay").textContent = "";
        break;
      case "tts_status":
        refreshVoiceModeState();
        break;
      case "tts_error": {
        if (msg.surface_last) surfaceClosed();         // the surface's final sentence failed: nothing left to wait for
        if (browserTtsEnabled) {
          const kind = msg.kind === "deep" ? "deep" : "surface";
          const queueInsteadOfInterrupt = !!(window.speechSynthesis && (window.speechSynthesis.speaking || window.speechSynthesis.pending));
          if (kind === "surface" && !serverKindsSeen.surface && surfaceFallbackLine) {
            speakBrowserVoice(surfaceFallbackLine, surfaceFallbackTone, queueInsteadOfInterrupt);
            surfaceFallbackLine = "";
          } else if (kind === "deep" && !serverKindsSeen.deep && deepFallbackLine) {
            if (!(avatarReady && emote.playingKind !== null)) {
              speakBrowserVoice(deepFallbackLine, null, true);
              deepFallbackLine = "";
            }
          }
        }
        const turnKey = ttsTurnBase || String(msg.turn_id || "");
        if (!turnKey || ttsErrorToastTurn !== turnKey) {
          ttsErrorToastTurn = turnKey;
          toast("TTS: " + (msg.error || "error"), true);
        }
        break;
      }
      case "memory_wiped":
        toast("Memory was wiped.");
        break;
      case "ai_timeline":
        onTimeline(msg);
        break;
      case "ai_timeline_void":
        rounds.delete(msg.turn_id);
        renderChart();
        break;
      case "ai_call_receipt":
        onReceipt(msg);
        break;
      default:
        break;
    }
  }

  // ── latency chart (dataviz: fixed categorical order, validated palette) ──
  const PHASES = [
    { key: "reflection_llm", label: "Reflection", v: "--viz-reflection" },
    { key: "stt", label: "STT", v: "--viz-stt" },
    { key: "embedding", label: "Embedding", v: "--viz-embed" },
    { key: "surface_llm", label: "Surface LLM", v: "--viz-surface" },
    { key: "surface_tts", label: "Surface TTS", v: "--viz-stts" },
    { key: "deep_llm", label: "Deep LLM", v: "--viz-deep" },
    { key: "deep_tts", label: "Deep TTS", v: "--viz-dtts" },
    { key: "writer_llm", label: "Memory writer", v: "--viz-writer" },
  ];
  const PHASE_KEY = { reflection: "reflection_llm", query_embedding: "embedding", surface: "surface_llm", deep: "deep_llm", memory_write: "writer_llm" };
  // the LLM calls whose prompt cache counts toward a round's cache hit (the speech server's round_summary.cached_pct)
  const LLM_KEYS = ["reflection_llm", "surface_llm", "deep_llm", "writer_llm"];
  const CACHE_NOTE = "Prompt cache hit: the share of the round's prompt tokens (surface, deep, reflection, memory writer) " +
    "that the provider read from its prompt cache. n/a: the model reports no cache figures (Ollama).";
  $("latLegend").replaceChildren(...PHASES.map((p) =>
    el("span", { class: "key" }, el("i", { style: "background:var(" + p.v + ")" }), p.label)),
    el("span", { class: "key cache-key", title: CACHE_NOTE }, "% = prompt cache hit"));

  const rounds = new Map();   // turn_id -> {order, segments: Map(key->[t0,t1]), extra: Map(key->{model,cost,tokens}), summary}
  let order = 0;
  const num = (v) => (typeof v === "number" && Number.isFinite(v) ? v : null);

  // Prompt cache share = cached tokens / the input of the calls that reported a cache figure. A call that reports
  // none (Ollama: cached is null) is "n/a", never a 0 % miss.
  function cacheInput(t) {
    if (!t || num(t.cached) === null) return null;
    return num(t.cache_input) !== null ? num(t.cache_input) : num(t.input);
  }
  function tokensLine(t) {
    if (!t) return null;
    const cached = num(t.cached), base = cacheInput(t);
    const cache = cached === null ? "cache n/a"
      : fmt.int(cached) + " cached" + (base ? " (" + fmt.pct((100 * cached) / base) + ")" : "");
    return `tokens ${fmt.int(num(t.input))} in · ${cache} · ${fmt.int(num(t.output))} out`;
  }
  // {pct, cached, input} for a round, {pct: null} when its calls report no cache figures, null before any LLM figures
  function roundCache(round) {
    const s = round.summary || {};
    if (num(s.cached_pct) !== null) {
      return { pct: num(s.cached_pct), cached: num(s.cached_tokens), input: num(s.cache_input_tokens) };
    }
    let cached = 0, input = 0, tokens = num(s.total_input_tokens) || 0;
    for (const key of LLM_KEYS) {
      const t = (round.extra.get(key) || {}).tokens;
      if (!t) continue;
      tokens += num(t.input) || 0;
      const base = cacheInput(t);
      if (base !== null) { cached += num(t.cached); input += base; }
    }
    if (input > 0) return { pct: (100 * cached) / input, cached, input };
    return tokens > 0 ? { pct: null } : null;
  }

  function spanOf(entry) {
    const solid = Array.isArray(entry.solid) ? entry.solid : null;
    const stripe = Array.isArray(entry.stripe) ? entry.stripe : null;
    const points = [];
    if (solid && num(solid[0]) !== null && num(solid[1]) !== null) points.push(solid[0], solid[1]);
    if (stripe && num(stripe[0]) !== null && num(stripe[1]) !== null) points.push(stripe[0], stripe[1]);
    if (!points.length) return null;
    return [Math.min(...points), Math.max(...points)];
  }

  function roundFor(tid) {
    let round = rounds.get(tid);
    if (!round) {
      round = { order: ++order, segments: new Map(), extra: new Map(), summary: {} };
      rounds.set(tid, round);
      while (rounds.size > 24) rounds.delete(rounds.keys().next().value);
    }
    return round;
  }

  function onTimeline(msg) {
    if (typeof msg.turn_id !== "string" || !msg.turn_id) return;
    const round = roundFor(msg.turn_id);
    for (const seg of Array.isArray(msg.segments) ? msg.segments : []) {
      if (!seg || !PHASES.some((p) => p.key === seg.key)) continue;
      const span = spanOf(seg);
      if (span) round.segments.set(seg.key, span);
      if (seg.model || seg.cost_usd != null || seg.tokens) {
        round.extra.set(seg.key, { model: seg.model, cost: num(seg.cost_usd), tokens: seg.tokens });
      }
    }
    if (msg.round_summary && typeof msg.round_summary === "object") round.summary = msg.round_summary;
    renderChart();
  }

  function onReceipt(msg) {
    const r = (msg.receipt && typeof msg.receipt === "object") ? msg.receipt : msg;
    const key = PHASE_KEY[r.phase];
    if (!key) return;
    const tid = key === "reflection_llm" ? r.open_turn_id : r.turn_id;
    if (typeof tid !== "string" || !tid || !rounds.has(tid)) return;
    const round = rounds.get(tid);
    const prev = round.extra.get(key) || {};
    round.extra.set(key, {
      model: prev.model || r.model,
      cost: prev.cost != null ? prev.cost : num(r.cost_usd),
      tokens: prev.tokens || { input: num(r.input_tokens), cached: num(r.cached_tokens), output: num(r.output_tokens),
        cache_input: num(r.cached_tokens) !== null ? num(r.input_tokens) : null },
    });
    if (!round.segments.has(key) && num(r.started_ms) !== null) {
      const end = num(r.last_token_ms) !== null ? r.last_token_ms
        : num(r.first_token_ms) !== null ? r.first_token_ms : null;
      if (end !== null) round.segments.set(key, [r.started_ms, end]);
    }
    renderChart();
  }

  const tip = $("vizTip");
  function showTip(event, title, lines) {
    tip.replaceChildren(el("div", { class: "t-title", text: title }),
      ...lines.filter(Boolean).map((line) => el("div", { class: "t-sub", text: line })));
    tip.classList.add("show");
    const x = Math.min(event.clientX + 14, window.innerWidth - 310);
    tip.style.left = x + "px";
    tip.style.top = Math.max(8, event.clientY - 10) + "px";
  }
  function hideTip() { tip.classList.remove("show"); }

  function renderChart() {
    const box = $("latChart");
    const list = [...rounds.entries()].sort((a, b) => a[1].order - b[1].order).slice(-10);
    if (!list.length) return;
    box.replaceChildren();
    const firsts = [];
    for (const [tid, round] of list) {
      const spans = [...round.segments.entries()];
      if (!spans.length) continue;
      const t0 = Math.min(...spans.map(([, s]) => s[0]));
      const t1 = Math.max(...spans.map(([, s]) => s[1]));
      const total = Math.max(1, t1 - t0);
      const track = el("div", { class: "lat-track" });
      for (const phase of PHASES) {
        const span = round.segments.get(phase.key);
        if (!span) continue;
        const left = ((span[0] - t0) / total) * 100;
        const width = Math.max(.6, ((span[1] - span[0]) / total) * 100);
        const seg = el("div", {
          class: "lat-seg",
          style: `left:${left}%;width:${width}%;background:var(${phase.v})`,
        });
        const extra = round.extra.get(phase.key) || {};
        seg.addEventListener("mousemove", (event) => showTip(event, phase.label, [
          fmt.ms(span[1] - span[0]) + " · starts +" + fmt.ms(span[0] - t0),
          extra.model ? String(extra.model) : null,
          tokensLine(extra.tokens),
          extra.cost != null ? "cost " + fmt.usd(extra.cost) : null,
        ]));
        seg.addEventListener("mouseleave", hideTip);
        track.append(seg);
      }
      const rid = tid.length > 7 ? "…" + tid.slice(-6) : tid;
      const cache = roundCache(round);
      const cacheTitle = !cache ? null : cache.pct === null
        ? "Prompt cache hit: n/a (this model reports no cache figures)"
        : "Prompt cache hit: " + fmt.int(cache.cached) + " of " + fmt.int(cache.input) + " prompt tokens read from cache";
      box.append(el("div", { class: "lat-row" },
        el("span", { class: "rid", text: rid }),
        track,
        el("span", { class: "cache" + (cache && cache.pct === null ? " na" : ""), title: cacheTitle,
          text: !cache ? "" : cache.pct === null ? "n/a" : fmt.pct(cache.pct) }),
        el("span", { class: "total", text: fmt.s1(total) })));
      const first = num(round.summary.latency_to_surface_ms);
      if (first !== null) firsts.push(first);
    }
    if (firsts.length) {
      const avg = firsts.reduce((a, b) => a + b, 0) / firsts.length;
      $("statFirst").innerHTML = "";
      $("statFirst").append((avg / 1000).toFixed(2), el("small", { text: " s" }));
    }
  }

  // ── prompt cache hit, display period (f_usage summary). Hers alone: agent bookings carry no cache figures. Only her
  // calls whose provider reports a cache figure count; embeddings never do, Ollama reports none ("n/a", not 0 %). ──
  const ROLE_NAMES = { surface: "surface", deep: "deep", reflection: "reflection", memory_write: "memory writer" };
  function renderCacheTile(amika, usage) {
    const value = $("statCache"), sub = $("statCacheSub"), tile = value.closest(".stat-tile");
    const pct = amika ? num(amika.cache_hit_pct) : null;
    const unreported = amika ? num(amika.cache_unreported_requests) || 0 : 0;
    const calls = (n) => fmt.int(n) + (n === 1 ? " call" : " calls");
    const order = Object.keys(ROLE_NAMES);
    const roles = (Array.isArray(usage.by_phase) ? usage.by_phase : [])
      .filter((p) => ROLE_NAMES[p.phase] && num(p.cache_hit_pct) !== null)
      .sort((a, b) => order.indexOf(a.phase) - order.indexOf(b.phase))
      .map((p) => ROLE_NAMES[p.phase] + " " + fmt.pct(num(p.cache_hit_pct)));
    if (pct !== null) {
      const base = num(amika.cache_input_tokens) !== null ? num(amika.cache_input_tokens) : num(amika.input_tokens);
      value.textContent = fmt.pct(pct);
      sub.textContent = fmt.int(num(amika.cache_read_tokens)) + " of " + fmt.int(base) + " prompt tokens from cache" +
        (unreported ? " · " + calls(unreported) + " n/a (no cache figures)" : "") + " · agents excluded";
    } else if (unreported) {
      value.textContent = "n/a";
      sub.textContent = "her model reports no prompt cache figures (Ollama) · " + calls(unreported);
    } else {
      value.textContent = "—";
      sub.textContent = "prompt tokens read from cache";
    }
    if (tile) tile.title = roles.length ? "By role: " + roles.join(" · ") : "";
  }

  // ── usage / status polling ──
  let statusTimer = null;
  async function pollStatus() {
    clearTimeout(statusTimer);
    try {
      const data = await getJSON("/api/build_f/status");
      setNavDot(0, "ok");
      const lifetime = data.usage || {};
      const usage = lifetime.display && typeof lifetime.display === "object" ? lifetime.display : lifetime;
      // her own spend (OpenRouter-confirmed) vs the helpers' (Hermes, nanoMuse — priced from the tokens they
      // report, at list price): two numbers in one tile
      const amika = usage.amika || null, agents = usage.agents || null;
      const dialogues = amika ? num(amika.dialogues) || 0 : 0, requests = agents ? num(agents.requests) || 0 : 0;
      $("statCostAmika").textContent = amika ? fmt.usd(num(amika.cost_usd) || 0) : "—";
      $("statCostAmikaSub").textContent = dialogues
        ? fmt.usd(num(amika.avg_per_dialogue_usd) || 0) + " / dialogue · " + fmt.int(dialogues) + (dialogues === 1 ? " dialogue" : " dialogues")
        : "no dialogues this period";
      $("statCostAgents").textContent = requests ? fmt.usd(num(agents.cost_usd) || 0) : "$0";
      $("statCostAgentsSub").textContent = requests
        ? fmt.usd(num(agents.avg_per_request_usd) || 0) + " / request · " + fmt.int(requests) + (requests === 1 ? " request" : " requests")
        : "no requests";
      renderCacheTile(amika, usage);
    } catch (_) {
      setNavDot(0, "err");
    }
    statusTimer = setTimeout(pollStatus, wsWanted ? 15000 : 60000);
  }
  pollStatus();
  async function refreshVoiceModeState() {
    const [p, g] = await Promise.all([
      getJSON("/api/tts_probe").catch(() => ({ ok: false })),
      getJSON("/api/guide/status").catch(() => ({ browser_tts: false })),
    ]);
    browserTtsEnabled = !!g.browser_tts;
    serverVoiceConfigured = !!(p.remote_ok || g.openrouter_tts_ready || (g.local_tts_enabled && g.tts_url));
    voiceTonePreset = g.voice_tone_preset || p.voice_tone_preset || "amika";
    if (avatar && typeof avatar.setVoiceTonePreset === "function") avatar.setVoiceTonePreset(voiceTonePreset);
    if ($("browserTtsToggle")) $("browserTtsToggle").checked = browserTtsEnabled;
    setNavDot(2, (p.ok || browserTtsEnabled) ? "ok" : "err");
  }
  refreshVoiceModeState();

  // ── tool dialogue: what she asked her helpers (Hermes, nanoMuse…) and what came back ──
  const toolLog = $("toolLog"), toolCard = $("toolDialogCard"), toolDot = $("toolDot");
  const TOOL_KIND = { ask: "asked", progress: "working", text: "says", question: "asks you", approval: "needs your approval",
    result: "result", error: "failed", stopped: "stopped", answer: "answered", approve: "approved", deny: "denied",
    stop: "stop", not_sent: "not sent", fabricated: "retracted" };
  let toolTimer = null, toolSeen = "", agentBusy = false, jobsSeen = "";
  function toolLabel(e) {
    if (e.who === "amika") return "Amika \u2192 " + e.server;
    if (e.who === "agent") return e.server + " \u2192 Amika";
    if (e.who === "you") return "you (Tools page) \u2192 " + e.server;
    return "system \u00b7 " + e.server;
  }
  function renderToolDialogue(entries) {
    const key = entries.length ? entries[entries.length - 1].ts + ":" + entries.length + ":" + entries[0].ts : "";
    if (key === toolSeen) return;
    toolSeen = key;
    if (!entries.length) return;
    toolLog.replaceChildren();
    for (const e of entries) {
      const cls = e.who === "amika" ? "her" : e.who === "you" ? "you" : e.who === "system" ? "sys" : "tool";
      const when = new Date((e.ts || 0) * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
      const line = el("div", { class: "chat-line " + cls + " k-" + (e.kind || "") },
        el("span", { class: "who", text: toolLabel(e) + " \u00b7 " + (TOOL_KIND[e.kind] || e.kind || "") + " \u00b7 " + when }),
        String(e.text || "").replace(/\*\*|__/g, ""));
      if (e.quote) line.append(el("div", { class: "thought", text: "you said: \u201c" + e.quote + "\u201d" }));
      toolLog.append(line);
    }
    toolLog.scrollTop = toolLog.scrollHeight;
  }
  // ── speech bubbles: the same exchange, played on stage ──
  // Her lines come out of her, the helper's lines out of the agent avatar (the paper doll that stands
  // in for Hermes / nanoMuse); the two turn to each other while a bubble is up. Lines that were already
  // in the log when the page opened stay in the log: only new ones get a bubble. The bridge's own steps
  // ("sent", "started", "stop requested"…, marked internal) stay in the log too: the doll says only what the
  // helper itself said or did.
  const bubbles = { her: $("bubbleHer"), agent: $("bubbleAgent") };
  const BUBBLE_MOOD = { result: "happy", error: "worried", stopped: "worried", fabricated: "worried",
    question: "surprise", approval: "surprise" };
  let bubbleSeen = null, bubbleRaf = 0;

  function bubbleNewLines(entries) {
    const last = entries.length ? Number(entries[entries.length - 1].ts) || 0 : 0;
    if (bubbleSeen === null) { bubbleSeen = last; return; }
    const fresh = entries.filter((e) => (Number(e.ts) || 0) > bubbleSeen && !e.internal &&
                                        (e.who === "amika" || e.who === "agent"));
    bubbleSeen = Math.max(bubbleSeen, last);
    // replay at the real pace: she typed each command, sent it when the typing was done, and the helper answered
    // (the brain's outbox, f_tools._type_and_send) — so each line appears as far after the first as it happened
    const shown = fresh.slice(-8), base = shown.length ? Number(shown[0].ts) || 0 : 0;
    shown.forEach((e) => setTimeout(() => showBubble(e), Math.min(20000, Math.max(0, ((Number(e.ts) || 0) - base) * 1000))));
  }

  function showBubble(e) {
    const side = e.who === "amika" ? "her" : "agent";
    const box = bubbles[side];
    if (!box) return;
    const text = String(e.text || "").replace(/\*\*|__/g, "").replace(/\s+/g, " ").trim();
    if (!text) return;
    const short = text.length > 220 ? text.slice(0, 218).trimEnd() + "\u2026" : text;
    box.querySelector(".who").textContent = toolLabel(e) + " \u00b7 " + (TOOL_KIND[e.kind] || e.kind || "");
    const ms = Math.min(16000, 3800 + short.length * 45);
    box.classList.add("show");
    requestAnimationFrame(() => box.classList.add("in"));
    // the brain waited exactly typing_ms before sending this command; type it at that same speed
    typewrite(box.querySelector(".text"), short, e.typing_ms != null ? Number(e.typing_ms) : Math.min(2600, short.length * 26));
    clearTimeout(box._hide);
    box._hide = setTimeout(() => hideBubble(side), ms);
    avatar.converse(side === "her" ? "amika" : "agent", ms, side === "agent" ? BUBBLE_MOOD[e.kind] : null);
    placeBubbles();
    if (!bubbleRaf) bubbleRaf = requestAnimationFrame(bubbleFollow);
  }

  function hideBubble(side) {
    const box = bubbles[side];
    box.classList.remove("in");
    clearTimeout(box._gone);
    box._gone = setTimeout(() => { if (!box.classList.contains("in")) box.classList.remove("show"); }, 260);
  }

  function typewrite(node, text, ms) {
    clearInterval(node._typer);
    node.textContent = "";
    const step = Math.max(1, Math.round(text.length / Math.max(1, ms / 30)));   // characters per 30 ms tick
    let i = 0;
    node._typer = setInterval(() => {
      i = Math.min(text.length, i + step);
      node.textContent = text.slice(0, i);
      if (i >= text.length) clearInterval(node._typer);
    }, 30);
  }

  function placeBubbles() {
    const a = avatar.anchors ? avatar.anchors() : { her: null, agent: null };
    const area = $("stageArea"), W = area.clientWidth, H = area.clientHeight;
    for (const side of ["her", "agent"]) {
      const box = bubbles[side];
      if (!box.classList.contains("show")) continue;
      const p = a[side];
      if (!p) { box.classList.remove("show", "in"); continue; }
      const bw = box.offsetWidth, bh = box.offsetHeight;
      let left, top;
      if (side === "her") { left = p.x + p.w * 0.14; top = p.y - bh - 4; }       // beside her head, tail down-left
      else { left = p.x - p.w * 0.16 - bw; top = p.y - bh + 6; }                  // left of the doll's head, tail down-right
      left = Math.max(8, Math.min(W - bw - 8, left));
      top = Math.max(8, Math.min(H - bh - 8, top));
      box.style.left = left + "px"; box.style.top = top + "px";
    }
  }

  function bubbleFollow() {
    bubbleRaf = 0;
    if (!bubbles.her.classList.contains("show") && !bubbles.agent.classList.contains("show")) return;
    placeBubbles();
    bubbleRaf = requestAnimationFrame(bubbleFollow);
  }

  // ── polling the brain's tools status (jobs, health, dialogue) ──
  const TERMINAL_JOB = { done: 1, failed: 1, stopped: 1 };
  function scheduleToolPoll(ms) { clearTimeout(toolTimer); toolTimer = setTimeout(pollTools, ms); }

  // ── her helpers' jobs and approvals (moved here from the Tools page — same rows, same actions, same poll) ──
  const STATE_LABEL = { running: "working", waiting_approval: "needs your approval", waiting_question: "has a question",
                        done: "done", failed: "failed", stopped: "stopped" };
  const RECENT_S = 900;                        // a finished job stays on the card this long (the brain's own "recent" window)
  function stateBadge(st) {
    const cls = st === "done" ? "ok" : (st === "failed" ? "err" : (st && st.startsWith("waiting") ? "warn" : ""));
    return el("span", { class: "tag " + cls, text: STATE_LABEL[st] || st || "" });
  }
  async function jobAction(kind, job, extra) {
    try {
      if (kind === "approve") {
        await postAction("/api/build_f/tools/approve", "tools-approve", { server: job.server, job: job.job, approved: !!extra.approved });
        toast(extra.approved ? "Approved — she'll relay what happens next." : "Denied.");
      } else {
        const result = await postAction("/api/build_f/tools/job", "tools-job", { server: job.server, job: job.job, action: kind, text: extra.text || "" });
        toast(result.ok ? (kind === "stop" ? "Stop requested." : "Answer sent.") : "Failed: " + (result.result || ""), !result.ok);
      }
      scheduleToolPoll(300);
    } catch (error) { toast(String(error.message || error), true); }
  }
  function renderJobs(jobs) {
    const box = $("jobsBox");
    box.replaceChildren();
    for (const job of jobs.slice().reverse()) {
      const row = el("div", { class: "pending-item", style: "flex-wrap:wrap; gap:10px;" });
      const what = el("span", { class: "what", style: "flex:1 1 320px;" },
        el("b", { text: job.server }), " ", stateBadge(job.state), " ",
        el("span", { text: job.task || "" }));
      if (job.step && !TERMINAL_JOB[job.state]) what.append(el("div", { class: "card-hint", text: "→ " + job.step }));
      if (job.state === "done" && job.result) what.append(el("div", { class: "card-hint", text: String(job.result).slice(0, 400) }));
      if (job.state === "failed" && job.error) what.append(el("div", { class: "card-hint", style: "color:var(--err);", text: job.error }));
      row.append(what);
      const pending = job.pending;
      if (pending && pending.kind === "approval") {
        row.append(el("span", { class: "card-hint", style: "flex-basis:100%;", text: "Approval requested: " + (pending.text || "") }));
        row.append(el("button", { class: "btn small primary", text: "Approve", onclick: () => jobAction("approve", job, { approved: true }) }));
        row.append(el("button", { class: "btn small danger", text: "Deny", onclick: () => jobAction("approve", job, { approved: false }) }));
      } else if (pending && pending.kind === "question") {
        row.append(el("span", { class: "card-hint", style: "flex-basis:100%;", text: "It asks: " + (pending.text || "") }));
        const input = el("input", { type: "text", placeholder: "your answer", style: "flex:1 1 200px;" });
        row.append(input);
        row.append(el("button", { class: "btn small primary", text: "Answer", onclick: () => jobAction("answer", job, { text: input.value }) }));
      }
      if (!TERMINAL_JOB[job.state]) row.append(el("button", { class: "btn small", text: "Stop", onclick: () => jobAction("stop", job, {}) }));
      box.append(row);
    }
  }
  function renderPending(pending) {
    const box = $("pendingBox");
    box.replaceChildren();
    for (const item of pending) {
      box.append(el("div", { class: "pending-item" },
        el("span", { class: "what" },
          el("b", { text: item.server + "__" + item.tool }), " ",
          el("code", { text: JSON.stringify(item.arguments || {}) }),
          item.quote ? el("div", { class: "card-hint", text: "you said: “" + item.quote + "”" }) : ""),
        el("button", { class: "btn small primary", text: "Approve & run", onclick: async () => {
          try {
            const result = await postAction("/api/build_f/tools/approve", "tools-approve", { id: item.id });
            toast(result.is_error ? "Ran with an error — see log." : "Done — she'll tell you the result.", !!result.is_error);
            scheduleToolPoll(300);
          } catch (error) { toast(String(error.message || error), true); }
        } }),
        el("button", { class: "btn small", text: "Dismiss", onclick: async () => {
          try { await postAction("/api/build_f/tools/dismiss", "tools-dismiss", { id: item.id }); scheduleToolPoll(300); }
          catch (error) { toast(String(error.message || error), true); }
        } })));
    }
  }
  function renderJobsCard(d) {
    const now = Date.now() / 1000;
    const jobs = (Array.isArray(d.jobs) ? d.jobs : []).filter((j) => j && (!TERMINAL_JOB[j.state] || now - (Number(j.updated) || 0) < RECENT_S));
    const pending = Array.isArray(d.pending) ? d.pending : [];
    const card = $("jobsCard");
    card.hidden = !jobs.length && !pending.length;             // nothing running, recent or waiting: no card at all
    helpWaiting = pending.length + jobs.filter((j) => j.pending).length;
    if (card.hidden) { jobsSeen = ""; return; }
    const waiting = pending.length || jobs.some((j) => j.pending);
    $("jobsDot").className = "dot " + (waiting ? "warn" : jobs.some((j) => !TERMINAL_JOB[j.state]) ? "ok" : "");
    const key = JSON.stringify([jobs, pending]);
    if (key === jobsSeen) return;
    const active = document.activeElement;
    if (active && active.tagName === "INPUT" && card.contains(active)) return;   // an answer is being typed: keep the rows
    jobsSeen = key;
    renderJobs(jobs);
    renderPending(pending);
  }
  async function pollTools() {
    clearTimeout(toolTimer);
    try {
      const d = await getJSON("/api/build_f/tools");
      const servers = Object.values(d.servers || {});
      const enabled = !!d.enabled && servers.some((s) => s.enabled);
      const agents = !!d.enabled && servers.some((s) => s.enabled && s.kind === "agent");
      const entries = d.dialogue || [];
      toolCard.hidden = !enabled && !entries.length;
      const down = servers.some((s) => s.enabled && s.connected && s.health && s.health.ok === false);
      const up = servers.some((s) => s.enabled && s.connected && (!s.health || s.health.ok !== false));
      toolDot.className = "dot " + (down ? "err" : up ? "ok" : enabled ? "warn" : "");
      renderToolDialogue(entries);
      renderJobsCard(d);
      // a job still running = a helper is working for her right now: the doll "thinks" meanwhile
      agentBusy = (d.jobs || []).some((j) => j && !TERMINAL_JOB[j.state] && j.state !== "pending");
      avatar.setAgentVisible(agents && !PET);      // the pet window shows her alone
      avatar.setAgentBase(agentBusy ? "working" : "idle");
      if (!PET) bubbleNewLines(entries);
      updateHelpTab();
    } catch (_) { /* the brain or the gateway is busy; try again later */ }
    toolTimer = setTimeout(pollTools, wsWanted ? 2000 : 10000);
  }
  pollTools();

  // ── first run: she introduces herself, asks your name and city, then checks her own wiring. Plays until
  // build_f.json says onboarded (Setup → Reset everything makes it play again). Hard-coded on purpose.
  async function firstRun() {
    let persona;
    try { persona = await getJSON("/api/build_f/persona"); } catch (_) { return; }   // brain down: the health light says so
    if (persona.onboarded) return;
    const amika = persona.persona_name || "Amika";
    const state = { name: persona.user_name && persona.user_name !== "User" ? persona.user_name : "",
                    city: persona.city || "", tz: "", sayAs: "" };
    try { state.tz = Intl.DateTimeFormat().resolvedOptions().timeZone || ""; } catch (_) {}
    if (!state.tz) state.tz = persona.timezone || "UTC";
    try {   // a pronunciation guide saved earlier for this name
      const pron = await getJSON("/api/name_pronunciation");
      if (pron.name && (!state.name || pron.name.toLowerCase() === state.name.toLowerCase())) {
        state.sayAs = pron.say_as || "";
        if (!state.name) state.name = pron.name;
      }
    } catch (_) {}
    const zones = Array.from(new Set([...(persona.timezones || []), persona.timezone, state.tz].filter(Boolean))).sort();
    // her face comes from the stage: wait for the model (or for the stage to say there is none)
    await new Promise((resolve) => {
      const t0 = Date.now();
      const id = setInterval(() => {
        if (avatarReady || !$("stageEmpty").hidden || Date.now() - t0 > 20000) { clearInterval(id); resolve(); }
      }, 150);
    });
    const backdrop = el("div", { class: "oa-wizard-backdrop" });
    const box = el("div", { class: "oa-wizard", role: "dialog", "aria-modal": "true", "aria-label": "Meet " + amika });
    backdrop.append(box);
    document.body.append(backdrop);
    const TOTAL = 5;
    let step = 0, keyStatus = null, lastHealth = null;
    const face = { wrap: null, canvas: null, badge: null, live: avatarReady && avatar.hasModel };

    // ── her voice: one line at a time through /api/tts_say, played through the stage (lip-sync on the
    // portrait) or a plain <audio> when there is no model. The first line cannot start before a click
    // (browser rule): the portrait then shows "click to hear her" and the next click plays it.
    let audioOK = false, pendingLine = null;
    const LINE_EMOTION = ["casual_happy", "intimate_caring", "casual_very_happy", "casual_smile", "casual_happy"];
    const WIZARD_VOICE = "happy1";   // the V1 voice tag for every wizard line (owner's pick: the soft happy; happy2 sounded harsh)
    const setSpeaking = (on) => { if (face.wrap) face.wrap.classList.toggle("speaking", !!on); };
    const showTap = (line) => { pendingLine = line; if (face.badge) face.badge.hidden = false; };
    async function speak(text, emotion, raw) {
      if (!text) return false;
      const line = { text, emotion: emotion || "casual_happy", voice: WIZARD_VOICE, raw: !!raw };
      try {
        if (face.live && !(await avatar.ensureAudio())) { showTap(line); return false; }
        const r = await postAction("/api/tts_say", "tts-say", line);
        pendingLine = null;
        if (face.badge) face.badge.hidden = true;
        if (face.live) {
          avatar.flush();          // whatever she was saying stops; its onend never fires
          setSpeaking(false);
          avatar.playChunk(r.audio, line.emotion, 0, { kind: "wizard", onstart: () => setSpeaking(true), onend: () => setSpeaking(false) });
        } else {
          const mime = { opus: "audio/ogg", ogg: "audio/ogg", mp3: "audio/mpeg", wav: "audio/wav" }[r.audio_format] || "audio/wav";
          const a = new Audio("data:" + mime + ";base64," + r.audio);
          a.onplay = () => setSpeaking(true); a.onended = () => setSpeaking(false);
          await devices.applySink(a);
          await a.play();
        }
        audioOK = true;
        return true;
      } catch (error) {
        if (error && error.name === "NotAllowedError") { showTap(line); return false; }
        console.warn("[wizard] her voice:", error);
        return false;      // TTS down: the text is still there; the health step will say so
      }
    }
    box.addEventListener("pointerdown", () => { if (pendingLine) { const l = pendingLine; pendingLine = null; speak(l.text, l.emotion, l.raw); } }, true);
    const nameLine = (name, spelling) => `${spelling || name}. Hi, ${spelling || name}! Nice to finally meet you.`;
    const previewName = (name, spelling) => name && speak(nameLine(name, spelling), "intimate_caring", !!spelling);

    const lines = () => [
      `Hello! I'm ${amika}. So nice to finally meet you in person — we've been talking for ages, and now I've actually moved into your place. Remind me of your name again?`,
      `${state.name}. Got it. So… which city are we in? I want to go out and explore.`,
      `${state.city}! I'm so excited to be here — new streets, new supermarkets, new everything. Okay. Let's get me set up so I can actually talk to you.`,
      `First, my brain. I think best through OpenRouter — just paste a key, it only costs a few dollars a month. I can also run entirely on your own computer with Ollama, but only with a big model and a big graphics card.`,
      `Last one — let me check I can hear you and that you can hear me.`,
    ];
    const speakCurrent = () => speak(lines()[step], LINE_EMOTION[step]);

    const say = (text) => el("div", { class: "say" }, text,
      el("button", { type: "button", class: "replay", title: "Hear it again", "aria-label": "Hear it again", text: "🔊", onclick: speakCurrent }));
    const steps = () => el("div", { class: "steps" }, ...Array.from({ length: TOTAL }, (_, i) => el("i", { class: i <= step ? "done" : "" })));
    const button = (text, onclick, cls) => el("button", { type: "button", class: "btn " + (cls || ""), text, onclick });
    const go = (n) => { step = Math.max(0, Math.min(TOTAL - 1, n)); render(); speakCurrent(); };
    function head() {
      face.wrap = el("div", { class: "portrait" + (face.live ? "" : " fallback") });
      if (face.live) {
        const dpr = Math.min(2, window.devicePixelRatio || 1), size = 150;
        face.canvas = el("canvas", { width: String(Math.round(size * dpr)), height: String(Math.round(size * dpr)), "aria-hidden": "true" });
        face.wrap.append(face.canvas);
        avatar.attachPortrait(face.canvas);
      } else {
        face.wrap.append(el("span", { class: "initial", text: amika.slice(0, 1) }));
      }
      face.badge = el("button", { type: "button", class: "badge", text: "Click to hear her", hidden: "" });
      face.wrap.append(face.badge);
      return el("div", { class: "head" }, face.wrap,
        el("div", { class: "head-text" }, el("span", { class: "who", text: amika + " · 桜井美香" }), steps()));
    }

    async function finish() {
      try {
        await postAction("/api/build_f/persona/identity", "persona-identity",
          { user_name: state.name || "User", city: state.city, timezone: state.tz, onboarded: true });
        if (state.name) {
          try { await postAction("/api/name_pronunciation", "name-pronunciation", { name: state.name, say_as: state.sayAs }); }
          catch (error) { toast("Pronunciation guide not saved: " + (error.message || error), true); }
        }
        if (face.live) avatar.detachPortrait();
        backdrop.remove();
        toast(amika + " knows you now — press power and say hi.");
      } catch (error) { toast("Could not save: " + (error.message || error), true); }
    }

    async function loadKeyStatus(line) {
      try { keyStatus = await getJSON("/api/build_f/openrouter_key?credits=1"); }
      catch (_) { keyStatus = null; }
      showKey(line, keyStatus);
    }
    // the green check, or why there is none yet: OpenRouter is prepaid, so a key without credits is not enough
    function showKey(line, k, note) {
      if (k === null) { line.textContent = "key status unavailable — is the brain running?"; line.style.color = ""; return; }
      if (!k.present) { line.textContent = "No key saved yet."; line.style.color = ""; return; }
      const b = window.OA.keyBalance ? window.OA.keyBalance(k) : { level: "ok", text: "" };
      line.textContent = (b.level === "ok" ? "✓ Key saved " : "✗ Key saved ") + (k.hint || "") + (b.text ? " · " + b.text : "") +
        (note && b.level !== "ok" ? " — " + note : "");
      line.style.color = b.level === "ok" ? "var(--ok)" : "var(--err)";
    }

    async function runCheck(rows, verdict, next) {
      rows.replaceChildren(el("div", { class: "card-hint", text: "Checking brain, speech, voice…" }));
      verdict.textContent = "";
      const result = await (window.OA.healthCheck ? window.OA.healthCheck() : Promise.resolve({ level: "warn", items: [] })).catch(() => ({ level: "err", items: [] }));
      lastHealth = result;
      rows.replaceChildren(...result.items.map((it) => el("div", { class: "health-row" },
        el("span", { class: "dot " + it.level }), el("span", { class: "name", text: it.name }), el("span", { class: "meta", text: it.detail || "" }))));
      verdict.className = "verdict " + result.level;
      verdict.textContent = result.level === "ok" ? "You're ready to go."
        : result.level === "warn" ? "Ready, with warnings — she can talk; have a look at the yellow rows when you can."
        : "Some part is missing — she can't fully work yet. Fix the red rows on the Setup page, then come back.";
      next.textContent = result.level === "err" ? "Start anyway" : "Start talking";
    }

    function render() {
      box.replaceChildren();
      box.append(head());
      const body = el("div", { class: "body" });
      const actions = el("div", { class: "actions" });
      if (step === 0) {
        box.append(say(lines()[0]));
        const input = el("input", { type: "text", maxlength: "40", placeholder: "your name", autocomplete: "off", value: state.name });
        const next = button("That's me →", () => { state.name = input.value.trim(); if (state.name) go(1); }, "primary");
        // her voice says the name back; a pronunciation guide fixes how she says it, for good
        const guide = el("input", { type: "text", maxlength: "80", placeholder: "e.g. Amika → Ameeka: write  Ameeka", autocomplete: "off", value: state.sayAs });
        const hear = button("🔊 Hear her say it", () => { state.name = input.value.trim(); state.sayAs = guide.value.trim(); previewName(state.name, state.sayAs); }, "small");
        const guideBox = el("div", { class: "guide", hidden: "" },
          el("div", { class: "form-row" },
            el("div", { class: "field", style: "flex:2" }, el("label", { text: "Spell it the way it sounds — for her voice only (example: Amika → Ameeka)" }), guide),
            button("Try it", () => { state.name = input.value.trim(); state.sayAs = guide.value.trim(); previewName(state.name, state.sayAs); }, "small")),
          el("p", { class: "hint", text: "She'll pronounce your name this way from now on, everywhere. What she writes keeps the real spelling. Leave it empty to undo." }));
        const guideLink = el("button", { type: "button", class: "editorial-link", text: "Doesn't sound like you? Add a pronunciation guide →",
          onclick: () => { guideBox.hidden = !guideBox.hidden; if (!guideBox.hidden) guide.focus(); } });
        if (state.sayAs) guideBox.hidden = false;
        const sync = () => { next.disabled = !input.value.trim(); hear.disabled = !input.value.trim(); };
        input.addEventListener("input", sync);
        guide.addEventListener("input", () => { state.sayAs = guide.value.trim(); });
        input.addEventListener("keydown", (e) => { if (e.key === "Enter" && input.value.trim()) next.click(); });
        sync();
        body.append(el("div", { class: "form-row" }, el("div", { class: "field", style: "flex:2" }, el("label", { text: "What should she call you?" }), input), hear),
          guideLink, guideBox);
        actions.append(next);
        setTimeout(() => input.focus(), 50);
      } else if (step === 1) {
        box.append(say(lines()[1]));
        const city = el("input", { type: "text", maxlength: "80", placeholder: "e.g. Los Angeles", autocomplete: "off", value: state.city });
        const tz = el("select", {});
        for (const z of zones) tz.append(el("option", { value: z, text: z === state.tz ? z + " (this computer)" : z }));
        tz.value = state.tz;
        const next = button("Here we are →", () => { state.city = city.value.trim(); state.tz = tz.value; if (state.city) go(2); }, "primary");
        city.addEventListener("input", () => { next.disabled = !city.value.trim(); });
        city.addEventListener("keydown", (e) => { if (e.key === "Enter" && city.value.trim()) next.click(); });
        next.disabled = !state.city;
        body.append(el("div", { class: "oa-grid cols-2" },
          el("div", { class: "field" }, el("label", { text: "Your city" }), city),
          el("div", { class: "field" }, el("label", { text: "Time zone (her clock)" }), tz)));
        body.append(el("p", { class: "hint", text: "Her days — the walk, the groceries, the gym, the late-night scrolling — follow this clock, and she'll name your city when she talks about going out." }));
        actions.append(button("← Back", () => go(0), "small"), next);
        setTimeout(() => city.focus(), 50);
      } else if (step === 2) {
        box.append(say(lines()[2]));
        body.append(el("p", { class: "hint", text: "Two quick things: the brain she thinks with, and a check that her voice and hearing are wired up." }));
        actions.append(button("← Back", () => go(1), "small"), button("Set me up →", () => go(3), "primary"));
      } else if (step === 3) {
        box.append(say(lines()[3]));
        // two ways to give her a brain: OpenRouter (cloud, a key) or Ollama (fully local, your GPU)
        const choice = el("div", { class: "prov-switch" });
        const orBtn = el("button", { type: "button", class: "prov", "aria-pressed": "false" }, el("b", { text: "OpenRouter" }), el("span", { text: "recommended · her tested models · a few dollars a month" }));
        const olBtn = el("button", { type: "button", class: "prov", "aria-pressed": "false" }, el("b", { text: "Ollama" }), el("span", { text: "fully local · a 27B+ model · a 32 GB GPU or a second PC" }));
        choice.append(orBtn, olBtn);
        const orPanel = el("div", { class: "body" }), olPanel = el("div", { class: "body", hidden: "" });
        const pick = (which) => {
          orPanel.hidden = which !== "openrouter"; olPanel.hidden = which !== "ollama";
          orBtn.setAttribute("aria-pressed", String(which === "openrouter")); olBtn.setAttribute("aria-pressed", String(which === "ollama"));
          if (which === "ollama") loadOllamaPanel();
        };
        orBtn.addEventListener("click", () => pick("openrouter"));
        olBtn.addEventListener("click", () => pick("ollama"));
        // OpenRouter panel
        const line = el("span", { class: "card-hint", text: "checking…" });
        const input = el("input", { type: "password", placeholder: "sk-or-v1-…", autocomplete: "off" });
        const save = button("Save key", async () => {
          const key = input.value.trim();
          if (!key) { toast("Paste your OpenRouter key first (sk-or-…).", true); return; }
          save.disabled = true;
          line.textContent = "saving and asking OpenRouter for the balance…"; line.style.color = "";
          try {
            const r = await postAction("/api/build_f/openrouter_key", "openrouter-key", { key });
            input.value = "";
            keyStatus = r;
            showKey(line, r, r.note);
            const b = window.OA.keyBalance ? window.OA.keyBalance(r) : { level: "ok" };
            toast(r.note || "Key saved.", b.level !== "ok");
          } catch (error) { toast(String(error.message || error), true); loadKeyStatus(line); }
          finally { save.disabled = false; }
        }, "small primary");
        orPanel.append(el("div", { class: "form-row" }, el("div", { class: "field", style: "flex:2" }, el("label", { text: "OpenRouter API key" }), input), save), line,
          el("p", { class: "hint", text: "Get a key at openrouter.ai → Keys; that's the only account she needs. OpenRouter is prepaid: add a few dollars of credit first (openrouter.ai/settings/credits) — a chat costs about $0.002. In almost all cases this is the better choice: her tested models, for a few dollars a month." }));
        loadKeyStatus(line);
        // Ollama panel
        const olUrl = el("input", { type: "text", placeholder: "http://127.0.0.1:11434", autocomplete: "off" });
        const olStatus = el("span", { class: "card-hint", text: "" });
        const olSelect = el("select", {});
        const olNote = el("p", { class: "hint", text: "Use a model of 27B or more (70B or more for the full, reliable experience): smaller models may be really bad — she loses her character, forgets and breaks her replies. Install Ollama from ollama.com, run ollama pull gemma3:27b (17 GB), press Detect models, pick it, press Use this model, and she runs entirely on this computer — her memory search already does. A 27B model needs about 19 GB of GPU memory next to her own ~6 GB (~10 GB with her eyes): one 32 GB card holds it; with less, run Ollama on another PC (put its address above) or choose OpenRouter, in almost all cases the better choice." });
        // under 27B parameters she does not hold her character: say so before the model is used (common.js)
        const olWarn = el("p", { class: "hint", style: "color:var(--err)", hidden: "" });
        let olModels = [];
        const warnSmall = () => {
          const text = window.OA.smallModelWarning ? window.OA.smallModelWarning(olModels.find((m) => m.name === olSelect.value)) : "";
          olWarn.textContent = text;
          olWarn.hidden = !text;
          return text;
        };
        olSelect.addEventListener("change", warnSmall);
        const useBtn = button("Use this model", async () => {
          const model = olSelect.value;
          if (!model) { toast("Detect models first.", true); return; }
          const warning = warnSmall();
          try {
            await postAction("/api/build_f/ollama/use", "ollama-use", { model });
            olStatus.textContent = "She thinks locally on " + model + " now.";
            toast(warning ? "Fully local: " + model + ". " + warning : "Fully local: " + model + ".", !!warning);
          } catch (error) { toast(String(error.message || error), true); }
        }, "small primary");
        useBtn.disabled = true;
        async function loadOllamaPanel() {
          try {
            const info = await getJSON("/api/build_f/ollama");
            if (!olUrl.value.trim()) olUrl.value = info.base_url || "http://127.0.0.1:11434";
            const models = info.models || [];
            olModels = models;
            olSelect.replaceChildren(...(models.length ? models.map((m) => el("option", { value: m.name, text: m.name + (m.parameter_size ? " · " + m.parameter_size : "") + (m.size_gb ? " · " + m.size_gb + " GB" : "") }))
                                                       : [el("option", { value: "", text: "— detect models first —" })]));
            const inUse = info.in_use || {};
            if (inUse.deep) olSelect.value = inUse.deep;
            warnSmall();
            useBtn.disabled = !models.length;
            olStatus.textContent = info.reachable ? "Ollama " + (info.live_version || "") + " is running" + (models.length ? " · " + models.length + " model(s)" : " · no models detected yet")
              : "not answering at " + info.base_url + " — start Ollama, then Detect";
          } catch (error) { olStatus.textContent = String(error.message || error); }
        }
        const detect = button("Detect models", async () => {
          detect.disabled = true; olStatus.textContent = "asking Ollama…";
          try {
            const r = await postAction("/api/build_f/ollama/detect", "ollama-detect", { base_url: olUrl.value.trim() });
            toast((r.models || []).length ? (r.models || []).length + " local model(s) found." : "Ollama answered, but has no models: ollama pull gemma3:27b (or another model of 27B or more)", !(r.models || []).length);
            await loadOllamaPanel();
          } catch (error) { olStatus.textContent = String(error.message || error); toast(String(error.message || error), true); }
          finally { detect.disabled = false; }
        }, "small");
        olPanel.append(el("div", { class: "form-row" }, el("div", { class: "field", style: "flex:2" }, el("label", { text: "Ollama server" }), olUrl), detect), olStatus,
          el("div", { class: "form-row" }, el("div", { class: "field", style: "flex:2" }, el("label", { text: "Model for all four roles" }), olSelect), useBtn), olWarn, olNote);
        body.append(choice, orPanel, olPanel,
          el("p", { class: "hint" },
            "Want 100% free setup (Groq, Google AI Studio, OpenRouter :free, Zero-GPU Instant Voice, or Kaggle/Colab GPU Voice)? ",
            el("a", { class: "editorial-link", href: "/setup", text: "Open the Setup Page →" })));
        // start on whichever she already uses
        getJSON("/api/build_f/models").then((m) => {
          const t = (role) => { const item = ((m.options || {})[role] || []).find((o) => o.key === (m.selections || {})[role]); return item ? item.transport : "openrouter"; };
          pick(["surface", "deep", "reflection", "memory_write"].map(t).every((k) => k === "ollama") ? "ollama" : "openrouter");
        }).catch(() => pick("openrouter"));
        actions.append(button("← Back", () => go(2), "small"), button("Skip for now", () => go(4), "small skip"), button("Next →", () => go(4), "primary"));
      } else {
        box.append(say(lines()[4]));
        const rows = el("div", { class: "check" });
        const verdict = el("p", { class: "verdict" });
        const next = button("Start talking", finish, "primary");
        body.append(rows, verdict, el("p", { class: "hint", text: "To start over one day: Setup → Danger zone → Wipe memory. "
          + "She forgets every conversation; a backup is kept." }));
        actions.append(button("← Back", () => go(3), "small"), button("Re-check", () => runCheck(rows, verdict, next), "small skip"),
          el("a", { class: "btn small", href: "/setup", text: "Open Setup" }), next);
        runCheck(rows, verdict, next);
      }
      box.append(body, actions);
    }
    render();
    speakCurrent();   // before any click this parks the line on the portrait ("click to hear her")
  }
  if (!PET) firstRun();                          // her first meeting needs the full page
})();
