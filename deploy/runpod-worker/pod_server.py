#!/usr/bin/env python3
"""Always-warm authenticated HTTP inference server for a Runpod GPU Pod.

Keeps `/runpod-volume/bin/3yiddish worker-stdio` permanently hot in GPU VRAM so
normal 2-30s recordings and translations complete in ~1-2.5s with zero cold start.

Security & privacy invariants:
- POST /v1/infer requires `Authorization: Bearer <token>` verified via constant-time HMAC.
- Audio bytes are written only to RAM (`/dev/shm`) and unlinked in `finally:`.
- Transcripts, user text, audio bytes, and tokens are never logged.
"""
from __future__ import annotations

from array import array
import heapq
import hmac
import json
import os
import struct
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

from handler import (
    MAX_AUDIO_BYTES,
    MAX_TRANSLATE_CHARS as _HANDLER_MAX_TRANSLATE_CHARS,
    PersistentWorker,
    ValidationError,
    _normalize_words,
    _safe_audio_suffix,
    sanitize_translate_text,
)

MAX_TRANSLATE_CHARS = min(4096, _HANDLER_MAX_TRANSLATE_CHARS)
INFER_TIMEOUT_SEC = float(os.environ.get("INFER_TIMEOUT_SEC", "90"))


class StalePreviewError(Exception):
    """Raised when a lower-priority live preview waited too long in queue."""


class _PriorityGate:
    """Priority mutex: finals/recordings/translations (prio 0) jump ahead of previews (prio 1).

    Previews that wait longer than `stale_preview_s` in queue bail out immediately with
    StalePreviewError (HTTP 409) instead of burning GPU cycles on outdated audio.
    """

    def __init__(self, stale_preview_s: float = 1.2) -> None:
        self._cond = threading.Condition()
        self._busy = False
        self._seq = 0
        self._heap: list[tuple[int, int]] = []
        self.stale_preview_s = stale_preview_s

    def stats(self) -> tuple[bool, int]:
        with self._cond:
            return self._busy, len(self._heap)

    def acquire(self, priority: int) -> None:
        with self._cond:
            if not self._busy and not self._heap:
                self._busy = True
                return
            self._seq += 1
            entry = (priority, self._seq)
            heapq.heappush(self._heap, entry)
            deadline = (time.monotonic() + self.stale_preview_s) if priority > 0 else None
            while True:
                if not self._busy and self._heap and self._heap[0] == entry:
                    heapq.heappop(self._heap)
                    self._busy = True
                    return
                if deadline is not None:
                    rem = deadline - time.monotonic()
                    if rem <= 0:
                        try:
                            self._heap.remove(entry)
                            heapq.heapify(self._heap)
                        except ValueError:
                            pass
                        self._cond.notify_all()
                        raise StalePreviewError("stale_preview")
                    self._cond.wait(timeout=rem)
                else:
                    self._cond.wait()

    def release(self) -> None:
        with self._cond:
            self._busy = False
            self._cond.notify_all()


def _wav_is_silent_live(data: bytes) -> tuple[bool, int]:
    """Return (is_dead_silence, audio_ms) for standard 16-bit mono PCM WAV in <0.5ms."""
    if len(data) < 44 or data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        return False, 0
    pos = 12
    audio_fmt = 0
    channels = 0
    sample_rate = 0
    bits = 0
    pcm_start = -1
    pcm_size = 0
    n = len(data)
    while pos + 8 <= n:
        cid = data[pos : pos + 4]
        csz = int.from_bytes(data[pos + 4 : pos + 8], "little")
        body_start = pos + 8
        if cid == b"fmt " and csz >= 16 and body_start + 16 <= n:
            audio_fmt, channels, sample_rate, _, _, bits = struct.unpack_from("<HHIIHH", data, body_start)
        elif cid == b"data":
            pcm_start = body_start
            pcm_size = min(csz, n - body_start)
            break
        pos = body_start + csz + (csz & 1)
    if audio_fmt <= 0 or channels <= 0 or bits <= 0 or sample_rate <= 0 or pcm_start < 0:
        return False, 0
    if pcm_size == 0 or (audio_fmt == 1 and channels == 1 and bits == 16 and pcm_size < 2):
        return True, 0
    if audio_fmt != 1 or channels != 1 or bits != 16:
        return False, 0
    n_samples = pcm_size // 2
    audio_ms = int((n_samples * 1000) / sample_rate)
    samples = array("h")
    samples.frombytes(data[pcm_start : pcm_start + n_samples * 2])
    if sys.byteorder != "little":
        samples.byteswap()
    peak = max(abs(min(samples)), abs(max(samples)))
    return peak < 130, audio_ms


def _load_token() -> str:
    env_tok = os.environ.get("POD_API_KEY", "").strip()
    if env_tok:
        return env_tok
    tok_path = Path(os.environ.get("POD_TOKEN_FILE", "/runpod-volume/worker/.pod_token"))
    if tok_path.is_file():
        tok = tok_path.read_text(encoding="utf-8").strip()
        if tok:
            return tok
    raise RuntimeError("Missing POD_API_KEY or /runpod-volume/worker/.pod_token")


def _shm_dir() -> str:
    p = Path("/dev/shm")
    return str(p) if p.is_dir() and os.access(p, os.W_OK) else tempfile.gettempdir()


def _write_ram_scratch(data: bytes, suffix: str) -> Path:
    base = _shm_dir()
    pid = os.getpid()
    tid = threading.get_ident()
    for attempt in range(8):
        candidate = Path(base) / f"3y_{pid}_{tid}_{time.monotonic_ns()}_{attempt}{suffix}"
        try:
            fd = os.open(str(candidate), os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        except FileExistsError:
            continue
        try:
            with os.fdopen(fd, "wb") as fh:
                fh.write(data)
            return candidate
        except Exception:
            candidate.unlink(missing_ok=True)
            raise
    raise RuntimeError("Failed to allocate scratch audio file")


class PodServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(
        self,
        addr: tuple[str, int],
        worker: PersistentWorker,
        token: str,
        stale_preview_s: float = 1.2,
        infer_timeout_s: float | None = None,
    ) -> None:
        super().__init__(addr, InferHandler)
        self.worker = worker
        self.token = token
        self.engine_name = "unknown"
        self.gate = _PriorityGate(stale_preview_s=stale_preview_s)
        self.infer_timeout_s = INFER_TIMEOUT_SEC if infer_timeout_s is None else infer_timeout_s


class InferHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True
    timeout = 30
    server: PodServer  # type: ignore[assignment]

    def log_message(self, fmt: str, *args: Any) -> None:
        # Never log query strings or payloads; emit minimal status lines only.
        return

    def _send_json(self, status: int, payload: dict[str, Any]) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        if status >= 400:
            self.close_connection = True
            self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def _check_auth(self) -> bool:
        try:
            auth = self.headers.get("Authorization", "")
            if not isinstance(auth, str) or not auth.startswith("Bearer "):
                return False
            provided = auth[7:].strip().encode("utf-8")
            expected = self.server.token.encode("utf-8")
            if not expected:
                return False
            return hmac.compare_digest(provided, expected)
        except Exception:  # noqa: BLE001
            return False

    def _worker_request(self, payload: dict[str, Any]) -> dict[str, Any]:
        if isinstance(self.server.worker, PersistentWorker):
            return self.server.worker.request(payload, timeout_s=self.server.infer_timeout_s)
        return self.server.worker.request(payload)

    def do_GET(self) -> None:  # noqa: N802
        path = self.path.split("?", 1)[0]
        if path == "/health":
            busy, queued = self.server.gate.stats()
            self._send_json(
                200,
                {
                    "ok": True,
                    "engine": self.server.engine_name,
                    "beam_size": int(os.environ.get("FRONTIER_BEAM_SIZE", "4") or "4"),
                    "busy": busy,
                    "queued": queued,
                },
            )
            return
        self._send_json(404, {"error": "Not found"})

    def do_POST(self) -> None:  # noqa: N802
        path = self.path.split("?", 1)[0]
        if path != "/v1/infer":
            self._send_json(404, {"error": "Not found"})
            return
        if not self._check_auth():
            self._send_json(403, {"error": "Forbidden"})
            return

        t0 = time.monotonic()
        try:
            cl_raw = self.headers.get("Content-Length", "0")
            try:
                cl = int(cl_raw)
            except ValueError as exc:
                raise ValidationError("Invalid Content-Length") from exc
            if cl <= 0 or cl > MAX_AUDIO_BYTES:
                raise ValidationError("Payload size must be between 1 byte and 25 MiB")

            body = self.rfile.read(cl)
            if len(body) != cl:
                raise ValidationError("Truncated request body")

            ct = (self.headers.get("Content-Type") or "").lower()
            if ct.startswith("application/json"):
                try:
                    req = json.loads(body.decode("utf-8"))
                except Exception as exc:  # noqa: BLE001
                    raise ValidationError("Invalid JSON body") from exc
                if not isinstance(req, dict) or req.get("mode") != "translate":
                    raise ValidationError("JSON requests must specify mode=translate")
                direction = req.get("direction")
                if direction not in ("yi-en", "en-yi"):
                    raise ValidationError("direction must be yi-en or en-yi")
                text = req.get("text")
                if not isinstance(text, str):
                    raise ValidationError("text must be a string")
                trimmed = sanitize_translate_text(text)
                if not trimmed or len(trimmed) > MAX_TRANSLATE_CHARS:
                    raise ValidationError("Invalid text length")
                self.server.gate.acquire(priority=0)
                try:
                    resp = self._worker_request(
                        {"mode": "translate", "direction": direction, "text": trimmed}
                    )
                finally:
                    self.server.gate.release()
                took_ms = int((time.monotonic() - t0) * 1000)
                print(f"[pod] translate {direction} ok took_ms={took_ms}", file=sys.stderr, flush=True)
                self._send_json(200, {"text": str(resp.get("text", ""))})
                return

            mode = (self.headers.get("X-3Y-Mode") or "stt").strip()
            if mode not in ("stt", "speech_en"):
                raise ValidationError("X-3Y-Mode must be stt or speech_en")
            is_live = (self.headers.get("X-3Y-Live") or "").strip() == "1"
            is_final = (self.headers.get("X-3Y-Final") or "1").strip() != "0"
            priority = 1 if (is_live and not is_final) else 0

            if is_live:
                silent, wav_ms = _wav_is_silent_live(body)
                if silent:
                    took_ms = int((time.monotonic() - t0) * 1000)
                    print(
                        f"[pod] {mode} live silent_skip audio_ms={wav_ms} took_ms={took_ms}",
                        file=sys.stderr,
                        flush=True,
                    )
                    self._send_json(200, {"text": "", "audio_ms": wav_ms, "words": []})
                    return

            filename = (self.headers.get("X-3Y-Filename") or "audio.wav").strip()
            suffix = _safe_audio_suffix(filename)

            self.server.gate.acquire(priority=priority)
            tmp_audio: Path | None = None
            try:
                tmp_audio = _write_ram_scratch(body, suffix)
                resp = self._worker_request({"mode": mode, "audio_path": str(tmp_audio)})
                out = {
                    "text": str(resp.get("text", "")),
                    "audio_ms": int(resp.get("audio_ms", 0)),
                    "words": _normalize_words(resp.get("words")),
                }
            finally:
                if tmp_audio is not None:
                    tmp_audio.unlink(missing_ok=True)
                self.server.gate.release()

            took_ms = int((time.monotonic() - t0) * 1000)
            tag = "live_preview" if (is_live and not is_final) else ("live_final" if is_live else "job")
            print(
                f"[pod] {mode} {tag} ok audio_ms={out['audio_ms']} took_ms={took_ms}",
                file=sys.stderr,
                flush=True,
            )
            self._send_json(200, out)
        except StalePreviewError:
            took_ms = int((time.monotonic() - t0) * 1000)
            print(f"[pod] live_preview stale_drop wait_ms={took_ms}", file=sys.stderr, flush=True)
            self._send_json(409, {"error": "stale_preview"})
        except ValidationError as exc:
            self._send_json(400, {"error": str(exc)})
        except Exception as exc:  # noqa: BLE001
            took_ms = int((time.monotonic() - t0) * 1000)
            msg = str(exc)
            lower = msg.lower()
            if any(
                needle in lower
                for needle in (
                    "cannot decode",
                    "invalid audio",
                    "unsupported audio",
                    "empty audio",
                    "prompt exceeds max context length",
                )
            ):
                print(
                    f"[pod] bad_input {type(exc).__name__} took_ms={took_ms}",
                    file=sys.stderr,
                    flush=True,
                )
                self._send_json(400, {"error": msg})
                return
            print(
                f"[pod] error {type(exc).__name__} took_ms={took_ms}",
                file=sys.stderr,
                flush=True,
            )
            self._send_json(500, {"error": f"Worker inference error: {type(exc).__name__}"})


def main() -> None:
    token = _load_token()
    port = int(os.environ.get("PORT", "8000"))
    worker = PersistentWorker(startup_timeout_s=180.0, infer_timeout_s=INFER_TIMEOUT_SEC)
    print("[pod] pre-loading 3yiddish v4 model into GPU VRAM...", file=sys.stderr, flush=True)
    t0 = time.monotonic()
    health = worker.request({"mode": "health"})
    load_s = round(time.monotonic() - t0, 2)
    engine_name = str(health.get("engine", "unknown"))
    print(f"[pod] READY engine={engine_name} load_s={load_s} port={port}", file=sys.stderr, flush=True)
    srv = PodServer(("0.0.0.0", port), worker, token, infer_timeout_s=INFER_TIMEOUT_SEC)
    srv.engine_name = engine_name
    try:
        srv.serve_forever()
    finally:
        worker.close()


if __name__ == "__main__":
    main()
