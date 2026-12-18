#!/usr/bin/env python3
"""OpenAmika low-latency multilingual ASR server (:8012).

Primary backend: Groq `whisper-large-v3-turbo` when a Groq `OPENAI_COMPAT_API_KEY`
is configured (supports Hindi, Hinglish, English, Japanese, Chinese at ~0.4-0.7s
with ~0 local RAM/CPU overhead).
Fallback backend: local CPU `SenseVoiceSmall` lazy-loaded only when offline,
unconfigured, or if the cloud API fails/rate-limits.
"""

from __future__ import annotations

import argparse
import asyncio
import io
import json
import logging
import os
import re
import time
import wave
from pathlib import Path
from typing import Optional

import aiohttp
import numpy as np
from fastapi import FastAPI, File, Form, HTTPException, UploadFile
from fastapi.responses import JSONResponse
import uvicorn

LOG = logging.getLogger("asr_server")
logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s [%(levelname)s] %(message)s",
)

ROOT_DIR = Path(__file__).resolve().parent.parent
BRAIN_ENV = ROOT_DIR / "brain" / ".env"
OPENAI_COMPAT_CFG = ROOT_DIR / "config" / "openai_compat.json"
DEFAULT_GROQ_URL = "https://api.groq.com/openai/v1"
DEFAULT_WHISPER_MODEL = "whisper-large-v3-turbo"
LOCAL_SENSEVOICE_DIR = os.environ.get("OPENAMIKA_SENSEVOICE_DIR", str(ROOT_DIR / "speech" / "models"))
TAG_RE = re.compile(r"<\|[^|]+\|>")
HALLUCINATION_EXACT = {
    "thank you",
    "thank you.",
    "thanks for watching",
    "thanks for watching.",
    "you",
    "you.",
    "bye",
    "bye.",
    "subtitles by the amara.org community",
}

app = FastAPI(title="OpenAmika ASR Server")
FALLBACK_LOCK = asyncio.Lock()
_HTTP_SESSION: Optional[aiohttp.ClientSession] = None
_LOCAL_MODEL = None
_THREADS = 2
_DEVICE = "cpu"


def _read_groq_config() -> tuple[str, str]:
    api_key = os.environ.get("OPENAI_COMPAT_API_KEY", "").strip().strip("\"'")
    if not api_key and BRAIN_ENV.is_file():
        for line in BRAIN_ENV.read_text(encoding="utf-8", errors="ignore").splitlines():
            s = line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            if k.strip() == "OPENAI_COMPAT_API_KEY":
                api_key = v.strip().strip("\"'")
                break
    base_url = DEFAULT_GROQ_URL
    if OPENAI_COMPAT_CFG.is_file():
        try:
            cfg = json.loads(OPENAI_COMPAT_CFG.read_text(encoding="utf-8"))
            bu = str(cfg.get("base_url") or cfg.get("key_base_url") or "").strip().rstrip("/")
            if bu:
                base_url = bu
        except Exception:
            pass
    if not api_key or ("groq.com" not in base_url.lower() and not api_key.startswith("gsk_")):
        return "", ""
    return api_key, base_url


def _strip_tags(text: str) -> str:
    return TAG_RE.sub("", text or "").strip()


def _analyze_wav(raw_bytes: bytes) -> tuple[float, float, float]:
    """Return (duration_s, rms, peak) normalized to [-1.0, 1.0]."""
    try:
        with wave.open(io.BytesIO(raw_bytes), "rb") as w:
            sr = max(1, w.getframerate())
            ch = max(1, w.getnchannels())
            sw = w.getsampwidth()
            frames = w.readframes(w.getnframes())
        if not frames:
            return (0.0, 0.0, 0.0)
        if sw == 2:
            arr = np.frombuffer(frames, dtype="<i2").astype(np.float32) / 32768.0
        elif sw == 4:
            arr = np.frombuffer(frames, dtype="<i4").astype(np.float32) / 2147483648.0
        else:
            return (len(frames) / float(sr * ch * max(1, sw)), 0.05, 0.2)
        if ch > 1:
            arr = arr.reshape(-1, ch).mean(axis=1)
        dur = len(arr) / float(sr)
        rms = float(np.sqrt(np.mean(arr * arr))) if len(arr) else 0.0
        peak = float(np.max(np.abs(arr))) if len(arr) else 0.0
        return (dur, rms, peak)
    except Exception:
        # Unknown container/header: let upstream try decoding it
        return (1.0, 0.05, 0.2)


async def _get_session() -> aiohttp.ClientSession:
    global _HTTP_SESSION
    if _HTTP_SESSION is None or _HTTP_SESSION.closed:
        connector = aiohttp.TCPConnector(limit=8, ttl_dns_cache=300)
        timeout = aiohttp.ClientTimeout(total=12.0, connect=4.0)
        _HTTP_SESSION = aiohttp.ClientSession(connector=connector, timeout=timeout)
    return _HTTP_SESSION


def _get_local_model():
    global _LOCAL_MODEL
    if _LOCAL_MODEL is None:
        os.environ.setdefault("OMP_NUM_THREADS", str(_THREADS))
        os.environ.setdefault("MKL_NUM_THREADS", str(_THREADS))
        from funasr import AutoModel

        model_ref = LOCAL_SENSEVOICE_DIR if os.path.isdir(LOCAL_SENSEVOICE_DIR) else "iic/SenseVoiceSmall"
        LOG.info("Loading fallback SenseVoiceSmall (%s, device=%s)", model_ref, _DEVICE)
        _LOCAL_MODEL = AutoModel(
            model=model_ref,
            device=_DEVICE,
            disable_update=True,
            disable_pbar=True,
            ncpu=_THREADS,
        )
    return _LOCAL_MODEL


def _run_local_sync(raw_bytes: bytes, lang: str) -> str:
    import soundfile as sf

    audio, sr = sf.read(io.BytesIO(raw_bytes), dtype="float32")
    if getattr(audio, "ndim", 1) > 1:
        audio = audio.mean(axis=1)
    if sr != 16000 and len(audio) > 0:
        target_len = max(1, int(round(len(audio) * 16000.0 / sr)))
        xp = np.linspace(0, len(audio) - 1, num=len(audio))
        x_new = np.linspace(0, len(audio) - 1, num=target_len)
        audio = np.interp(x_new, xp, audio).astype(np.float32)
    model = _get_local_model()
    sv_lang = lang if lang in ("auto", "zh", "en", "yue", "ja", "ko") else "auto"
    res = model.generate(input=audio, cache={}, language=sv_lang, use_itn=True)
    if isinstance(res, list) and res:
        return str(res[0].get("text") or "")
    return ""


async def _transcribe_groq(raw_bytes: bytes, filename: str, lang: str, api_key: str, base_url: str, rms: float) -> str:
    session = await _get_session()
    form = aiohttp.FormData()
    form.add_field("file", raw_bytes, filename=filename or "audio.wav", content_type="audio/wav")
    form.add_field("model", DEFAULT_WHISPER_MODEL)
    form.add_field("response_format", "json")
    form.add_field("temperature", "0")
    form.add_field("prompt", "Amika.")
    norm_lang = (lang or "auto").strip().lower()
    if norm_lang not in ("", "auto", "mixed"):
        form.add_field("language", norm_lang)

    url = f"{base_url.rstrip('/')}/audio/transcriptions"
    headers = {"Authorization": f"Bearer {api_key}"}
    async with session.post(url, data=form, headers=headers) as resp:
        body = await resp.text()
        if resp.status != 200:
            raise RuntimeError(f"Groq ASR HTTP {resp.status}: {body[:200]}")
        data = json.loads(body)
        text = str(data.get("text") or "").strip()
        if rms < 0.011 and text.lower() in HALLUCINATION_EXACT:
            return ""
        return text


@app.on_event("shutdown")
async def _shutdown():
    global _HTTP_SESSION
    if _HTTP_SESSION is not None and not _HTTP_SESSION.closed:
        await _HTTP_SESSION.close()


@app.get("/health")
def health():
    api_key, _ = _read_groq_config()
    if api_key:
        return {
            "ok": True,
            "status": "ready",
            "model": DEFAULT_WHISPER_MODEL,
            "fallback": "SenseVoiceSmall",
            "device": "groq+cpu",
        }
    return {"ok": True, "status": "ready", "model": "SenseVoiceSmall", "device": _DEVICE}


@app.post("/api/v1/asr")
async def asr(
    files: list[UploadFile] = File(...),
    lang: str = Form("auto"),
):
    if not files:
        raise HTTPException(status_code=400, detail="No audio file supplied")

    t_start = time.monotonic()
    api_key, base_url = _read_groq_config()
    results = []
    for f in files:
        raw_bytes = await f.read()
        dur, rms, peak = _analyze_wav(raw_bytes)
        if dur < 0.16 or rms < 0.0035 or peak < 0.012:
            results.append({"raw_text": "", "clean_text": "", "text": ""})
            continue

        raw_text = ""
        clean_text = ""
        used_cloud = False
        if api_key:
            try:
                clean_text = await _transcribe_groq(
                    raw_bytes, f.filename or "audio.wav", lang, api_key, base_url, rms
                )
                raw_text = clean_text
                used_cloud = True
            except Exception as exc:
                LOG.warning("Groq Whisper ASR failed (%s); falling back to SenseVoiceSmall", exc)

        if not used_cloud:
            async with FALLBACK_LOCK:
                raw_text = await asyncio.to_thread(_run_local_sync, raw_bytes, lang)
            clean_text = _strip_tags(raw_text)

        results.append({"raw_text": raw_text, "clean_text": clean_text, "text": clean_text})

    return JSONResponse(
        {
            "result": results,
            "meta": {"total_time": round(time.monotonic() - t_start, 3)},
        }
    )


def main():
    global _THREADS, _DEVICE
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=8012)
    ap.add_argument("--threads", type=int, default=2)
    ap.add_argument("--device", default="cpu")
    args = ap.parse_args()
    _THREADS = max(1, args.threads)
    _DEVICE = args.device
    uvicorn.run(app, host=args.host, port=args.port, log_level="warning")


if __name__ == "__main__":
    main()
