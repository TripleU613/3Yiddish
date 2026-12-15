#!/usr/bin/env python3
"""Runpod Serverless queue worker for 3Yiddish Frontier v4 (single GGUF: stt, speech_en, translate).

Matches the frozen broker/worker.mjs dispatch & output contract:
- translate (runsync):
    {"mode": "translate", "direction": "yi-en" | "en-yi", "text": "..."}
    -> {"text": "..."}
- audio (run async):
    {"mode": "stt" | "speech_en", "r2_key": "ephemeral/...", "audio_url": "<opt>", "filename": "...", "audio_bytes_len": 123}
    -> {"text": "...", "audio_ms": 60000, "words": [{"word": "...", "start": 0.0, "end": 0.5, "confidence": 0.99}]}

Zero retention & privacy invariants:
- Ephemeral audio files are isolated per job and immediately unlinked on both success and failure.
- Transcripts, user text, audio bytes, signed URLs, and credentials are never logged.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import tempfile
import threading
from pathlib import Path
from typing import Any, Callable
from urllib.parse import urlparse

MAX_AUDIO_BYTES = 25 * 1024 * 1024
MAX_TRANSLATE_CHARS = 4096
INFER_TIMEOUT_SEC = float(os.environ.get("INFER_TIMEOUT_SEC", "300"))
MAX_R2_KEY_LEN = 512
VALID_EXTS = {".wav", ".flac", ".mp3", ".ogg", ".opus", ".m4a", ".mp4", ".webm", ".aac"}
SAFE_R2_KEY_RE = re.compile(r"^ephemeral/[A-Za-z0-9._/-]{1,500}$")
SPECIAL_TOKEN_RE = re.compile(r"<\|[^|<>]{0,64}\|>")
CONTROL_CHAR_RE = re.compile(r"[\x00-\x08\x0b-\x1f\x7f]")


def sanitize_translate_text(text: str) -> str:
    """Strip Llama-3 special tokens and ASCII control chars (except \\n and \\t)."""
    cleaned = SPECIAL_TOKEN_RE.sub(" ", text)
    cleaned = CONTROL_CHAR_RE.sub("", cleaned)
    return cleaned.strip()


class ValidationError(ValueError):
    """Raised when job input fails contract or safety validation."""


def _cleanup_proc(proc: subprocess.Popen[str] | None) -> None:
    """Terminate and reap a worker subprocess and close its stdio pipes."""
    if proc is None:
        return
    try:
        if proc.poll() is None:
            proc.kill()
    except Exception:  # noqa: BLE001
        pass
    try:
        proc.wait(timeout=3)
    except Exception:  # noqa: BLE001
        pass
    for pipe in (proc.stdin, proc.stdout):
        if pipe is not None:
            try:
                if not pipe.closed:
                    pipe.close()
            except Exception:  # noqa: BLE001
                pass


def _readline_with_timeout(stream: Any, timeout_s: float) -> str:
    """Read one line from stream without blocking longer than timeout_s seconds."""
    if timeout_s <= 0:
        return stream.readline()

    result: list[str] = []
    errors: list[BaseException] = []

    def _read() -> None:
        try:
            result.append(stream.readline())
        except BaseException as exc:  # noqa: BLE001
            errors.append(exc)

    t = threading.Thread(target=_read, daemon=True)
    t.start()
    t.join(timeout=timeout_s)
    if t.is_alive():
        raise TimeoutError("Inference timed out")
    if errors:
        raise errors[0]
    return result[0] if result else ""


class PersistentWorker:
    """Thread-safe persistent subprocess driver for `3yiddish worker-stdio`."""

    def __init__(
        self,
        cmd: list[str] | None = None,
        env: dict[str, str] | None = None,
        startup_timeout_s: float = 120.0,
        infer_timeout_s: float | None = None,
    ) -> None:
        if cmd is None:
            bin_path = os.environ.get("THREE_YIDDISH_BIN", "/usr/local/bin/3yiddish")
            model_path = os.environ.get(
                "MODEL_PATH", "/runpod-volume/models/yiddish-frontier-v4-q4_k_m.gguf"
            )
            compute = os.environ.get("COMPUTE_MODE", "gpu")
            cmd = [bin_path, "worker-stdio", "--model", model_path, "--compute", compute]
        self._cmd = list(cmd)
        self._env = dict(os.environ)
        self._env.setdefault("FRONTIER_BEAM_SIZE", "4")
        if env:
            self._env.update(env)
        self._startup_timeout_s = startup_timeout_s
        self._infer_timeout_s = INFER_TIMEOUT_SEC if infer_timeout_s is None else infer_timeout_s
        self._lock = threading.Lock()
        self._proc: subprocess.Popen[str] | None = None

    def _ensure_started(self) -> subprocess.Popen[str]:
        if self._proc is not None and self._proc.poll() is None:
            return self._proc
        self.close()
        proc = subprocess.Popen(
            self._cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=None,
            text=True,
            encoding="utf-8",
            bufsize=1,
            env=self._env,
        )
        assert proc.stdout is not None
        try:
            raw_line = _readline_with_timeout(proc.stdout, self._startup_timeout_s)
        except TimeoutError as exc:
            _cleanup_proc(proc)
            raise RuntimeError("3yiddish worker-stdio timed out during model load") from exc
        except BaseException as exc:  # noqa: BLE001
            _cleanup_proc(proc)
            raise RuntimeError(f"Failed waiting for worker readiness: {exc}") from exc

        line = raw_line.strip()
        if not line:
            rc = proc.poll()
            _cleanup_proc(proc)
            raise RuntimeError(f"3yiddish worker-stdio exited during startup (rc={rc})")
        try:
            meta = json.loads(line)
        except json.JSONDecodeError as exc:
            _cleanup_proc(proc)
            raise RuntimeError(f"Invalid worker ready payload: {exc}") from exc
        if not isinstance(meta, dict) or not meta.get("ready"):
            _cleanup_proc(proc)
            raise RuntimeError("Worker did not report ready=true")
        self._proc = proc
        return proc

    def request(
        self, payload: dict[str, Any], timeout_s: float | None = None
    ) -> dict[str, Any]:
        line_in = json.dumps(payload, ensure_ascii=False)
        eff_timeout = self._infer_timeout_s if timeout_s is None else timeout_s
        with self._lock:
            proc = self._ensure_started()
            assert proc.stdin is not None and proc.stdout is not None
            try:
                proc.stdin.write(line_in + "\n")
                proc.stdin.flush()
                raw = _readline_with_timeout(proc.stdout, eff_timeout)
            except BrokenPipeError:
                self._proc = None
                _cleanup_proc(proc)
                proc = self._ensure_started()
                assert proc.stdin is not None and proc.stdout is not None
                try:
                    proc.stdin.write(line_in + "\n")
                    proc.stdin.flush()
                    raw = _readline_with_timeout(proc.stdout, eff_timeout)
                except TimeoutError as exc:
                    self._proc = None
                    _cleanup_proc(proc)
                    raise RuntimeError("Inference timed out") from exc
                except Exception:
                    self._proc = None
                    _cleanup_proc(proc)
                    raise
            except TimeoutError as exc:
                self._proc = None
                _cleanup_proc(proc)
                raise RuntimeError("Inference timed out") from exc
            except Exception:
                self._proc = None
                _cleanup_proc(proc)
                raise

            if not raw:
                rc = proc.poll()
                self._proc = None
                _cleanup_proc(proc)
                raise RuntimeError(f"3yiddish worker-stdio died mid-request (rc={rc})")
            try:
                resp = json.loads(raw)
            except json.JSONDecodeError as exc:
                self._proc = None
                _cleanup_proc(proc)
                raise RuntimeError(f"Invalid worker response JSON: {exc}") from exc
            if not resp.get("ok"):
                raise RuntimeError(str(resp.get("error") or "Worker returned failure"))
            return resp

    def close(self) -> None:
        if self._proc is None:
            return
        proc = self._proc
        self._proc = None
        try:
            if proc.stdin and not proc.stdin.closed:
                proc.stdin.close()
            proc.wait(timeout=3)
        except Exception:  # noqa: BLE001
            pass
        _cleanup_proc(proc)


_WORKER_LOCK = threading.Lock()
_WORKER: PersistentWorker | None = None


def get_worker() -> PersistentWorker:
    global _WORKER
    with _WORKER_LOCK:
        if _WORKER is None:
            _WORKER = PersistentWorker()
        return _WORKER


def _validate_r2_key(r2_key: Any) -> str:
    if not isinstance(r2_key, str) or len(r2_key) > MAX_R2_KEY_LEN:
        raise ValidationError("Invalid r2_key")
    if ".." in r2_key or "\\" in r2_key or "\x00" in r2_key or not SAFE_R2_KEY_RE.fullmatch(r2_key):
        raise ValidationError("r2_key must be a safe path under ephemeral/")
    return r2_key


def _safe_audio_suffix(filename: Any, r2_key: str | None = None) -> str:
    cand = filename if isinstance(filename, str) and filename.strip() else (r2_key or "audio.wav")
    ext = Path(Path(cand).name).suffix.lower()
    return ext if ext in VALID_EXTS else ".wav"


def _build_r2_client():
    import boto3
    from botocore.config import Config

    endpoint_url = os.environ.get("R2_ENDPOINT_URL", "").strip()
    if not endpoint_url:
        acct = os.environ.get("R2_ACCOUNT_ID", "").strip()
        if not acct:
            raise RuntimeError("Missing R2_ENDPOINT_URL or R2_ACCOUNT_ID")
        endpoint_url = f"https://{acct}.r2.cloudflarestorage.com"
    access_key = os.environ.get("R2_ACCESS_KEY_ID", "").strip()
    secret_key = os.environ.get("R2_SECRET_ACCESS_KEY", "").strip()
    if not access_key or not secret_key:
        raise RuntimeError("Missing R2_ACCESS_KEY_ID or R2_SECRET_ACCESS_KEY")
    return boto3.client(
        "s3",
        endpoint_url=endpoint_url,
        aws_access_key_id=access_key,
        aws_secret_access_key=secret_key,
        region_name="auto",
        config=Config(signature_version="s3v4", retries={"max_attempts": 2}),
    )


def _download_from_url(url: str, dst_path: Path, max_bytes: int = MAX_AUDIO_BYTES) -> int:
    import urllib.error
    import urllib.request

    parsed = urlparse(url)
    if parsed.scheme not in ("http", "https") or not parsed.netloc:
        raise ValidationError("audio_url must be a valid http(s) URL")

    class _NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, req, fp, code, msg, headers, newurl):  # noqa: D401
            raise ValidationError(f"audio_url redirects are disallowed (HTTP {code})")

    opener = urllib.request.build_opener(_NoRedirect())
    req = urllib.request.Request(
        url,
        method="GET",
        headers={"User-Agent": "3Yiddish-Worker/1.0", "Accept": "*/*"},
    )
    total = 0
    try:
        with opener.open(req, timeout=30.0) as resp:
            status = getattr(resp, "status", 200)
            if status != 200:
                raise RuntimeError(f"audio_url fetch failed with HTTP {status}")
            cl = resp.headers.get("Content-Length")
            if cl and int(cl) > max_bytes:
                raise ValidationError("audio_url exceeds 25 MiB limit")
            with open(dst_path, "wb") as f:
                while True:
                    chunk = resp.read(65_536)
                    if not chunk:
                        break
                    total += len(chunk)
                    if total > max_bytes:
                        raise ValidationError("audio payload exceeds 25 MiB limit")
                    f.write(chunk)
    except urllib.error.HTTPError as exc:
        raise RuntimeError(f"audio_url fetch failed with HTTP {exc.code}") from exc
    if total == 0:
        raise ValidationError("audio payload is empty")
    return total


def _download_from_r2(
    r2_key: str,
    dst_path: Path,
    s3_client: Any | None = None,
    bucket: str | None = None,
    max_bytes: int = MAX_AUDIO_BYTES,
) -> int:
    client = s3_client if s3_client is not None else _build_r2_client()
    bkt = bucket or os.environ.get("R2_EPHEMERAL_BUCKET", "3yiddish-ephemeral")
    obj = client.get_object(Bucket=bkt, Key=r2_key)
    cl = obj.get("ContentLength")
    if cl is not None and int(cl) > max_bytes:
        raise ValidationError("R2 audio object exceeds 25 MiB limit")
    body = obj["Body"]
    total = 0
    try:
        with open(dst_path, "wb") as f:
            while True:
                chunk = body.read(65_536)
                if not chunk:
                    break
                total += len(chunk)
                if total > max_bytes:
                    raise ValidationError("R2 audio object exceeds 25 MiB limit")
                f.write(chunk)
    finally:
        close_fn = getattr(body, "close", None)
        if callable(close_fn):
            close_fn()
    if total == 0:
        raise ValidationError("R2 audio object is empty")
    return total


def _normalize_words(raw_words: Any) -> list[dict[str, Any]]:
    if not isinstance(raw_words, list):
        return []
    out: list[dict[str, Any]] = []
    for item in raw_words:
        if not isinstance(item, dict):
            continue
        word = item.get("word")
        if not isinstance(word, str) or not word:
            continue
        out.append(
            {
                "word": word,
                "start": round(float(item.get("start", 0.0)), 3),
                "end": round(float(item.get("end", 0.0)), 3),
                "confidence": round(max(0.0, min(1.0, float(item.get("confidence", 0.0)))), 3),
            }
        )
    return out


def handle_job(
    job_input: dict[str, Any],
    *,
    worker: Any | None = None,
    r2_client: Any | None = None,
) -> dict[str, Any]:
    if not isinstance(job_input, dict):
        raise ValidationError("Job input must be a JSON object")

    mode = job_input.get("mode")
    if mode not in ("translate", "stt", "speech_en"):
        raise ValidationError("mode must be one of: translate, stt, speech_en")

    eng = worker if worker is not None else get_worker()

    if mode == "translate":
        direction = job_input.get("direction")
        if direction not in ("yi-en", "en-yi"):
            raise ValidationError("direction must be yi-en or en-yi")
        text = job_input.get("text")
        if not isinstance(text, str):
            raise ValidationError("text must be a string")
        trimmed = sanitize_translate_text(text)
        if not trimmed or len(trimmed) > MAX_TRANSLATE_CHARS:
            raise ValidationError(
                f"text length must be between 1 and {MAX_TRANSLATE_CHARS} characters"
            )
        resp = eng.request({"mode": "translate", "direction": direction, "text": trimmed})
        return {"text": str(resp.get("text", ""))}

    # Audio modes: "stt" | "speech_en"
    raw_len = job_input.get("audio_bytes_len")
    if raw_len is not None:
        try:
            n_decl = int(raw_len)
        except (TypeError, ValueError) as exc:
            raise ValidationError("Invalid audio_bytes_len") from exc
        if n_decl <= 0 or n_decl > MAX_AUDIO_BYTES:
            raise ValidationError("audio_bytes_len must be between 1 byte and 25 MiB")

    audio_url = job_input.get("audio_url")
    r2_key_raw = job_input.get("r2_key")
    if not audio_url and not r2_key_raw:
        raise ValidationError("Either audio_url or r2_key is required")

    valid_r2_key = _validate_r2_key(r2_key_raw) if (not audio_url and r2_key_raw) else (
        _validate_r2_key(r2_key_raw) if r2_key_raw is not None else None
    )
    suffix = _safe_audio_suffix(job_input.get("filename"), valid_r2_key)
    tmp_dir = Path(tempfile.mkdtemp(prefix="3y_job_"))
    tmp_audio = tmp_dir / f"input{suffix}"

    try:
        if audio_url:
            if not isinstance(audio_url, str):
                raise ValidationError("audio_url must be a string")
            _download_from_url(audio_url, tmp_audio)
        else:
            assert valid_r2_key is not None
            _download_from_r2(valid_r2_key, tmp_audio, s3_client=r2_client)

        resp = eng.request({"mode": mode, "audio_path": str(tmp_audio)})
        return {
            "text": str(resp.get("text", "")),
            "audio_ms": int(resp.get("audio_ms", 0)),
            "words": _normalize_words(resp.get("words")),
        }
    finally:
        tmp_audio.unlink(missing_ok=True)
        shutil.rmtree(tmp_dir, ignore_errors=True)


def handler(
    job: dict[str, Any],
    *,
    worker: Any | None = None,
    r2_client: Any | None = None,
) -> dict[str, Any]:
    """Runpod queue handler wrapper. Returns {"error": ...} on failure so Runpod marks job FAILED."""
    try:
        job_input = job.get("input") if isinstance(job, dict) else None
        return handle_job(job_input, worker=worker, r2_client=r2_client)
    except ValidationError as exc:
        return {"error": str(exc)}
    except Exception as exc:  # noqa: BLE001
        return {"error": f"Worker inference error: {type(exc).__name__}"}


if __name__ == "__main__":
    import runpod

    runpod.serverless.start({"handler": handler})
