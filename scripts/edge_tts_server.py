#!/usr/bin/env python3
"""Fast free Edge-TTS server implementing OpenAmika's :8002 HTTP + Socket.IO contract."""

from __future__ import annotations

import argparse
import asyncio
import io
import json
import logging
import re
import shutil
import subprocess
import time
import wave
from pathlib import Path
from typing import Any

import edge_tts
import socketio
from aiohttp import web

LOG = logging.getLogger("edge-tts-server")

TAG_RE = re.compile(r"【([^】]*)】")
BRACKET_RE = re.compile(r"\[[^\]]*\]")
MULTI_SPACE_RE = re.compile(r"\s+")
KANA_RE = re.compile(r"[\u3040-\u30ff]")
CJK_RE = re.compile(r"[\u4e00-\u9fff]")
DEVANAGARI_RE = re.compile(r"[\u0900-\u097f]")

DEFAULT_CHARACTER = "MekaHime_Amika"

# Female neural voices per language so multi-language turns sound consistent and natural.
VOICE_BY_LANG = {
    "en": ("en-US-JennyNeural", "+6%", "+3Hz"),
    "hi": ("hi-IN-SwaraNeural", "+4%", "+2Hz"),
    "ja": ("ja-JP-NanamiNeural", "+2%", "+0Hz"),
    "zh": ("zh-CN-XiaoyiNeural", "+2%", "+0Hz"),
}


def find_ffmpeg(explicit: str | None) -> str:
    """Locate ffmpeg binary capable of libopus encoding."""
    cands = [explicit] if explicit else []
    cands += [
        str(Path.home() / ".local" / "bin" / "ffmpeg"),
        shutil.which("ffmpeg"),
    ]
    for cand in cands:
        if cand and Path(cand).is_file():
            return cand
    raise RuntimeError("ffmpeg binary not found (needed for Ogg/Opus output)")


def detect_script_lang(text: str, hint: str | None) -> str:
    """Pick language code from spoken text script, falling back to caller hint."""
    if DEVANAGARI_RE.search(text):
        return "hi"
    if KANA_RE.search(text):
        return "ja"
    if CJK_RE.search(text):
        return "zh"
    h = (hint or "").strip().lower()
    if h.startswith("hi"):
        return "hi"
    if h.startswith("ja") or "japanese" in h:
        return "ja"
    if h.startswith("zh") or "chinese" in h:
        return "zh"
    return "en"


def strip_tags(raw: str) -> tuple[str, list[str]]:
    """Remove OpenAmika emotion/SFX bracket tags before speech synthesis."""
    emotions = [m.strip() for m in TAG_RE.findall(raw) if m.strip()]
    cleaned = TAG_RE.sub(" ", raw)
    cleaned = BRACKET_RE.sub(" ", cleaned)
    cleaned = MULTI_SPACE_RE.sub(" ", cleaned).strip()
    return cleaned, emotions


def silence_wav_bytes(duration_s: float = 0.2, sr: int = 48000) -> bytes:
    """Generate short silent mono WAV buffer for empty/punctuation-only lines."""
    n_samples = max(1, int(sr * duration_s))
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(sr)
        w.writeframes(b"\x00\x00" * n_samples)
    return buf.getvalue()


def pcm_to_opus(pcm: bytes, ffmpeg_bin: str, bitrate: str) -> bytes:
    """Encode 48kHz mono s16le PCM to Ogg/Opus."""
    proc = subprocess.run(
        [
            ffmpeg_bin,
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ac",
            "1",
            "-i",
            "pipe:0",
            "-c:a",
            "libopus",
            "-b:a",
            bitrate,
            "-ar",
            "48000",
            "-ac",
            "1",
            "-f",
            "ogg",
            "pipe:1",
        ],
        input=pcm,
        capture_output=True,
        timeout=30,
    )
    if proc.returncode != 0 or not proc.stdout:
        err = proc.stderr.decode("utf-8", "replace").strip()[-300:]
        raise RuntimeError(f"ffmpeg opus encode failed: {err}")
    return proc.stdout


def transcode_audio(mp3_bytes: bytes, ffmpeg_bin: str, audio_format: str, bitrate: str) -> tuple[bytes, float, int]:
    """Decode MP3 -> exact PCM duration and encode Ogg/Opus (or WAV)."""
    pcm_proc = subprocess.run(
        [
            ffmpeg_bin,
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            "pipe:0",
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ac",
            "1",
            "pipe:1",
        ],
        input=mp3_bytes,
        capture_output=True,
        timeout=30,
    )
    if pcm_proc.returncode != 0 or not pcm_proc.stdout:
        err = pcm_proc.stderr.decode("utf-8", "replace").strip()[-300:]
        raise RuntimeError(f"ffmpeg decode failed: {err}")

    pcm = pcm_proc.stdout
    duration_s = round(len(pcm) / (48000 * 2), 3)

    if audio_format == "wav":
        buf = io.BytesIO()
        with wave.open(buf, "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(48000)
            w.writeframes(pcm)
        return buf.getvalue(), duration_s, 48000

    return pcm_to_opus(pcm, ffmpeg_bin, bitrate), duration_s, 48000


def is_local_host(host_header: str | None) -> bool:
    if not host_header:
        return False
    host = host_header.split(":", 1)[0].strip().lower()
    return host in ("localhost", "127.0.0.1", "[::1]", "::1")


class EdgeTtsServer:
    def __init__(self, args: argparse.Namespace, ffmpeg_bin: str) -> None:
        self.args = args
        self.ffmpeg_bin = ffmpeg_bin
        self.sio = socketio.AsyncServer(
            async_mode="aiohttp",
            cors_allowed_origins=None,
            max_http_buffer_size=16 * 1024 * 1024,
            logger=False,
            engineio_logger=False,
            transports=["websocket"],
        )
        self.clients: set[str] = set()
        self.pending = 0
        self.job_lock = asyncio.Lock()
        self._tasks: set[asyncio.Task[Any]] = set()
        self._register_handlers()

    def _register_handlers(self) -> None:
        @self.sio.on("connect")
        async def _on_connect(sid: str, _environ: Any, _auth: Any = None) -> None:
            self.clients.add(sid)

        @self.sio.on("disconnect")
        async def _on_disconnect(sid: str, *_reason: Any) -> None:
            self.clients.discard(sid)

        @self.sio.on("tts_request_gateway")
        async def _on_request(sid: str, data: Any) -> None:
            task = asyncio.create_task(self.handle(sid, data))
            self._tasks.add(task)
            task.add_done_callback(self._tasks.discard)

    async def _synthesize(self, text: str, lang_hint: str | None, audio_format: str) -> tuple[bytes, float, int, str, str]:
        lang = detect_script_lang(text, lang_hint)
        voice, rate, pitch = VOICE_BY_LANG.get(lang, VOICE_BY_LANG["en"])
        has_alnum = any(ch.isalnum() for ch in text)
        if not text or not has_alnum:
            wav = silence_wav_bytes(0.2)
            if audio_format == "wav":
                return wav, 0.2, 48000, lang, voice
            return pcm_to_opus(wav[44:], self.ffmpeg_bin, self.args.opus_bitrate), 0.2, 48000, lang, voice

        comm = edge_tts.Communicate(text, voice, rate=rate, pitch=pitch)
        mp3 = bytearray()
        async for chunk in comm.stream():
            if chunk.get("type") == "audio":
                mp3.extend(chunk["data"])
        if not mp3:
            raise RuntimeError(f"edge-tts returned empty audio for voice {voice}")

        audio_bytes, dur_s, sr = await asyncio.to_thread(
            transcode_audio, bytes(mp3), self.ffmpeg_bin, audio_format, self.args.opus_bitrate
        )
        return audio_bytes, dur_s, sr, lang, voice

    async def handle(self, sid: str, data: Any) -> None:
        if not isinstance(data, dict):
            await self.sio.emit("error", {"task_id": "", "error": "bad request: expected object"}, to=sid)
            return
        task_id = str(data.get("task_id") or "")
        turn_id = str(data.get("turn_id") or "")
        raw_text = str(data.get("text") or "")
        char_id = str(data.get("character_id") or DEFAULT_CHARACTER)
        lang_hint = data.get("language")
        audio_format = str(data.get("audio_format") or "opus").lower()
        if audio_format not in ("opus", "wav"):
            audio_format = "opus"

        self.pending += 1
        await self.sio.emit(
            "task_queued",
            {
                "task_id": task_id,
                "turn_id": turn_id,
                "sentence_count": 1,
                "queue_position": self.pending - 1,
            },
            to=sid,
        )
        t0 = time.monotonic()
        try:
            clean_text, emotions = strip_tags(raw_text)
            async with self.job_lock:
                if sid not in self.clients:
                    return
                audio_bytes, dur_s, sr, lang, voice = await self._synthesize(
                    clean_text, str(lang_hint) if lang_hint else None, audio_format
                )
            elapsed_ms = int((time.monotonic() - t0) * 1000)
            await self.sio.emit(
                "audio_ready",
                {
                    "task_id": task_id,
                    "turn_id": turn_id,
                    "audio": audio_bytes,
                    "audio_format": audio_format,
                    "audio_duration": dur_s,
                    "sample_rate": sr,
                    "is_final": True,
                    "chunk_index": 0,
                    "chunk_count": 1,
                    "text": clean_text,
                    "character_id": char_id,
                    "language": lang,
                    "emotions": emotions,
                    "elapsed_ms": elapsed_ms,
                },
                to=sid,
            )
            LOG.info(
                "task %s %s (%s) chars=%d -> %.2fs audio in %dms (%s %dB)",
                task_id[:8],
                lang,
                voice,
                len(clean_text),
                dur_s,
                elapsed_ms,
                audio_format,
                len(audio_bytes),
            )
        except Exception as exc:  # noqa: BLE001
            LOG.warning("task %s failed: %s: %s", task_id[:8], type(exc).__name__, exc)
            await self.sio.emit(
                "error",
                {"task_id": task_id, "turn_id": turn_id, "error": f"{type(exc).__name__}: {exc}"},
                to=sid,
            )
        finally:
            self.pending = max(0, self.pending - 1)

    async def run(self) -> int:
        @web.middleware
        async def local_guard(request: web.Request, handler: Any) -> web.StreamResponse:
            if not is_local_host(request.headers.get("Host")):
                return web.Response(status=400, text="Loopback Host header required.\n")
            if "Origin" in request.headers:
                return web.Response(status=403, text="Browser Origin rejected.\n")
            return await handler(request)

        async def ping(_req: web.Request) -> web.Response:
            return web.Response(text="ok")

        async def characters(_req: web.Request) -> web.Response:
            doc = {
                "characters": {
                    DEFAULT_CHARACTER: {
                        "id": DEFAULT_CHARACTER,
                        "name": "Amika (Fast Edge-TTS)",
                        "emotions": ["neutral1", "happy1", "happy2"],
                    }
                },
                "current": DEFAULT_CHARACTER,
            }
            return web.json_response(doc, dumps=lambda o: json.dumps(o, ensure_ascii=False))

        async def health(_req: web.Request) -> web.Response:
            return web.json_response(
                {
                    "status": "ready",
                    "device": "cloud",
                    "model_version": "edge-tts",
                    "character": DEFAULT_CHARACTER,
                    "opus": True,
                    "queue": self.pending,
                }
            )

        app = web.Application(middlewares=[local_guard])
        self.sio.attach(app)
        app.router.add_get("/ping", ping)
        app.router.add_get("/api/characters", characters)
        app.router.add_get("/api/health", health)
        runner = web.AppRunner(app, access_log=None, shutdown_timeout=0.5)
        await runner.setup()
        await web.TCPSite(runner, self.args.host, self.args.port).start()
        LOG.info("OpenAmika Edge-TTS listening on http://%s:%d", self.args.host, self.args.port)
        try:
            while True:
                await asyncio.sleep(3600)
        finally:
            try:
                if self.sio.eio.sockets:
                    await asyncio.wait_for(self.sio.eio.disconnect(), 1.5)
                await asyncio.wait_for(self.sio.shutdown(), 1.0)
            except Exception:  # noqa: BLE001
                pass
            await runner.cleanup()


def main() -> int:
    ap = argparse.ArgumentParser(description="Fast Edge-TTS voice server for OpenAmika")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=8002)
    ap.add_argument("--ffmpeg", default=None)
    ap.add_argument("--opus-bitrate", default="64k")
    args = ap.parse_args()

    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s edge-tts: %(message)s")
    ffmpeg_bin = find_ffmpeg(args.ffmpeg)
    srv = EdgeTtsServer(args, ffmpeg_bin)
    try:
        return asyncio.run(srv.run())
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
