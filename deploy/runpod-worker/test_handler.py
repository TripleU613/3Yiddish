#!/usr/bin/env python3
"""Zero-cost local unit & smoke tests for deploy/runpod-worker/handler.py."""
from __future__ import annotations

import functools
import glob
import http.server
import io
import os
import shutil
import socketserver
import struct
import sys
import tempfile
import threading
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import handler as worker_mod  # noqa: E402


def make_sine_wav(duration_s: float = 0.5, sample_rate: int = 16_000) -> bytes:
    n_samples = int(duration_s * sample_rate)
    data = b"\x00\x00" * n_samples
    data_len = len(data)
    header = struct.pack(
        "<4sI4s4sIHHIIHH4sI",
        b"RIFF",
        36 + data_len,
        b"WAVE",
        b"fmt ",
        16,
        1,
        1,
        sample_rate,
        sample_rate * 2,
        2,
        16,
        b"data",
        data_len,
    )
    return header + data


class _FakeWorker:
    def __init__(self, fail_audio: bool = False) -> None:
        self.fail_audio = fail_audio
        self.calls: list[dict] = []

    def request(self, payload: dict) -> dict:
        self.calls.append(payload)
        mode = payload.get("mode")
        if mode == "translate":
            if payload["direction"] == "en-yi":
                return {"ok": True, "text": "שלום וועלט", "took_ms": 12}
            return {"ok": True, "text": "Hello world", "took_ms": 14}
        assert Path(payload["audio_path"]).exists(), "temp audio must exist during inference"
        if self.fail_audio:
            raise RuntimeError("CUDA OOM")
        if mode == "speech_en":
            return {
                "ok": True,
                "text": "אידיש\nEnglish:\nYiddish",
                "audio_ms": 500,
                "words": [{"word": "אידיש", "start": 0.0, "end": 0.5, "confidence": 0.99}],
            }
        return {
            "ok": True,
            "text": "אידיש",
            "audio_ms": 500,
            "words": [{"word": "אידיש", "start": 0.0, "end": 0.5, "confidence": 0.99}],
        }


class _FakeR2Body:
    def __init__(self, payload: bytes) -> None:
        self._buf = io.BytesIO(payload)
        self.closed = False

    def read(self, n: int = -1) -> bytes:
        return self._buf.read(n)

    def close(self) -> None:
        self.closed = True


class _FakeR2Client:
    def __init__(self, objects: dict[str, bytes]) -> None:
        self._objects = objects
        self.gets: list[tuple[str, str]] = []

    def get_object(self, Bucket: str, Key: str) -> dict:  # noqa: N803
        self.gets.append((Bucket, Key))
        data = self._objects[Key]
        return {"Body": _FakeR2Body(data), "ContentLength": len(data)}


class _SilentHTTPHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format: str, *args) -> None:  # noqa: A002
        return


class RunpodWorkerTests(unittest.TestCase):
    def setUp(self) -> None:
        self._before_tmp = set(glob.glob(str(Path(tempfile.gettempdir()) / "3y_job_*")))

    def tearDown(self) -> None:
        after_tmp = set(glob.glob(str(Path(tempfile.gettempdir()) / "3y_job_*")))
        leaked = after_tmp - self._before_tmp
        self.assertEqual(leaked, set(), f"Leaked temp job dirs: {leaked}")

    def test_translate_contract_and_validation(self) -> None:
        fw = _FakeWorker()
        res_en_yi = worker_mod.handler(
            {"input": {"mode": "translate", "direction": "en-yi", "text": "Hello world"}},
            worker=fw,
        )
        self.assertEqual(res_en_yi, {"text": "שלום וועלט"})

        res_yi_en = worker_mod.handler(
            {"input": {"mode": "translate", "direction": "yi-en", "text": "שלום וועלט"}},
            worker=fw,
        )
        self.assertEqual(res_yi_en, {"text": "Hello world"})

        bad_dir = worker_mod.handler(
            {"input": {"mode": "translate", "direction": "yi-fr", "text": "שלום"}},
            worker=fw,
        )
        self.assertIn("error", bad_dir)

        empty_txt = worker_mod.handler(
            {"input": {"mode": "translate", "direction": "yi-en", "text": "   "}},
            worker=fw,
        )
        self.assertIn("error", empty_txt)

        too_long = worker_mod.handler(
            {"input": {"mode": "translate", "direction": "yi-en", "text": "x" * 20001}},
            worker=fw,
        )
        self.assertIn("error", too_long)

    def test_audio_url_stt_and_cleanup(self) -> None:
        wav_bytes = make_sine_wav(0.5)
        srv_dir = Path(tempfile.mkdtemp(prefix="3y_test_srv_"))
        try:
            (srv_dir / "sample.wav").write_bytes(wav_bytes)
            handler_cls = functools.partial(_SilentHTTPHandler, directory=str(srv_dir))
            with socketserver.TCPServer(("127.0.0.1", 0), handler_cls) as httpd:
                port = httpd.server_address[1]
                t = threading.Thread(target=httpd.serve_forever, daemon=True)
                t.start()
                try:
                    fw = _FakeWorker()
                    res = worker_mod.handler(
                        {
                            "input": {
                                "mode": "stt",
                                "audio_url": f"http://127.0.0.1:{port}/sample.wav",
                                "filename": "sample.wav",
                                "audio_bytes_len": len(wav_bytes),
                            }
                        },
                        worker=fw,
                    )
                    self.assertEqual(
                        res,
                        {
                            "text": "אידיש",
                            "audio_ms": 500,
                            "words": [{"word": "אידיש", "start": 0.0, "end": 0.5, "confidence": 0.99}],
                        },
                    )
                finally:
                    httpd.shutdown()
        finally:
            shutil.rmtree(srv_dir, ignore_errors=True)

    def test_r2_key_speech_en_and_failure_cleanup(self) -> None:
        wav_bytes = make_sine_wav(0.5)
        r2_key = "ephemeral/job_123/voice.wav"
        fake_r2 = _FakeR2Client({r2_key: wav_bytes})

        fw_ok = _FakeWorker(fail_audio=False)
        res = worker_mod.handler(
            {
                "input": {
                    "mode": "speech_en",
                    "r2_key": r2_key,
                    "filename": "voice.wav",
                    "audio_bytes_len": len(wav_bytes),
                }
            },
            worker=fw_ok,
            r2_client=fake_r2,
        )
        self.assertEqual(fake_r2.gets, [("3yiddish-ephemeral", r2_key)])
        self.assertEqual(res["audio_ms"], 500)
        self.assertIn("English:", res["text"])
        self.assertEqual(len(res["words"]), 1)

        # Verify temp audio file & dir are unlinked even when worker raises!
        fw_fail = _FakeWorker(fail_audio=True)
        res_fail = worker_mod.handler(
            {"input": {"mode": "stt", "r2_key": r2_key, "filename": "voice.wav"}},
            worker=fw_fail,
            r2_client=fake_r2,
        )
        self.assertEqual(res_fail, {"error": "Worker inference error: RuntimeError"})

    def test_r2_safety_and_size_caps(self) -> None:
        fw = _FakeWorker()
        for bad_key in ("../etc/passwd", "contribute/a.wav", "ephemeral/../../secret", "ephemeral/bad\x00key"):
            res = worker_mod.handler(
                {"input": {"mode": "stt", "r2_key": bad_key}},
                worker=fw,
            )
            self.assertIn("error", res, f"Expected error for {bad_key!r}")

        oversize = worker_mod.handler(
            {"input": {"mode": "stt", "r2_key": "ephemeral/job_x/big.wav", "audio_bytes_len": 25 * 1024 * 1024 + 1}},
            worker=fw,
        )
        self.assertIn("error", oversize)

        tmp_dir = Path(tempfile.mkdtemp(prefix="3y_job_"))
        try:
            fake_r2 = _FakeR2Client({"ephemeral/job_x/too_big.wav": b"A" * 2048})
            with self.assertRaises(worker_mod.ValidationError):
                worker_mod._download_from_r2(  # noqa: SLF001
                    "ephemeral/job_x/too_big.wav",
                    tmp_dir / "x.wav",
                    s3_client=fake_r2,
                    max_bytes=1024,
                )
        finally:
            shutil.rmtree(tmp_dir, ignore_errors=True)

    def test_persistent_worker_stdio_framing_and_restart(self) -> None:
        mock_child = (
            "import json, sys\n"
            "print(json.dumps({'ready': True, 'engine': 'cpu', 'load_ms': 1}), flush=True)\n"
            "for line in sys.stdin:\n"
            "    req = json.loads(line)\n"
            "    m = req.get('mode')\n"
            "    if m == 'crash_now':\n"
            "        sys.exit(2)\n"
            "    elif m == 'translate':\n"
            "        print(json.dumps({'ok': True, 'text': 'טעסט'}), flush=True)\n"
            "    else:\n"
            "        print(json.dumps({'ok': False, 'error': 'bad mode'}), flush=True)\n"
        )
        pw = worker_mod.PersistentWorker(cmd=[sys.executable, "-c", mock_child], startup_timeout_s=10.0)
        try:
            r1 = pw.request({"mode": "translate", "direction": "en-yi", "text": "test"})
            self.assertEqual(r1["text"], "טעסט")

            with self.assertRaises(RuntimeError):
                pw.request({"mode": "unknown"})

            # Child dies mid-request; PersistentWorker cleans up and restarts cleanly on next call!
            with self.assertRaises(RuntimeError):
                pw.request({"mode": "crash_now"})

            r2 = pw.request({"mode": "translate", "direction": "en-yi", "text": "test"})
            self.assertEqual(r2["text"], "טעסט")
        finally:
            pw.close()


class PodServerTests(unittest.TestCase):
    def _make_voiced_wav(self, duration_s: float = 0.25, sample_rate: int = 16_000, amp: int = 4000) -> bytes:
        n_samples = int(duration_s * sample_rate)
        data = struct.pack("<h", amp) * n_samples
        header = struct.pack(
            "<4sI4s4sIHHIIHH4sI",
            b"RIFF",
            36 + len(data),
            b"WAVE",
            b"fmt ",
            16,
            1,
            1,
            sample_rate,
            sample_rate * 2,
            2,
            16,
            b"data",
            len(data),
        )
        return header + data

    def test_live_silence_short_circuit_and_priority_stale_drop(self) -> None:
        import json
        import time
        import urllib.error
        import urllib.request

        import pod_server  # noqa: PLC0415

        order: list[str] = []
        started_first = threading.Event()
        release_first = threading.Event()

        class _SlowWorker:
            def __init__(self) -> None:
                self.n = 0

            def request(self, payload: dict) -> dict:
                self.n += 1
                idx = self.n
                if idx == 1:
                    order.append("first")
                    started_first.set()
                    release_first.wait(timeout=2.0)
                    return {"ok": True, "text": "ערשטע", "audio_ms": 250, "words": []}
                order.append(payload.get("mode", "audio"))
                return {"ok": True, "text": "שלום", "audio_ms": 250, "words": []}

        srv = pod_server.PodServer(("127.0.0.1", 0), _SlowWorker(), "tok-secret", stale_preview_s=0.12)
        srv.engine_name = "gpu"
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            # 1. Pure silence live chunk skips GPU in <5ms
            silent_wav = make_sine_wav(0.5)
            req_s = urllib.request.Request(
                f"http://127.0.0.1:{port}/v1/infer",
                data=silent_wav,
                headers={
                    "Authorization": "Bearer tok-secret",
                    "Content-Type": "application/octet-stream",
                    "X-3Y-Mode": "stt",
                    "X-3Y-Live": "1",
                    "X-3Y-Final": "0",
                },
                method="POST",
            )
            with urllib.request.urlopen(req_s, timeout=5) as r:
                body = json.loads(r.read().decode())
                self.assertEqual(body, {"text": "", "audio_ms": 500, "words": []})
            self.assertEqual(order, [])

            # 2. Occupy GPU, queue a live preview (stale after 0.12s) + a translate (prio 0)
            voiced_wav = self._make_voiced_wav(0.25)
            results: dict[str, int] = {}

            def post_audio(key: str, live: str, final: str) -> None:
                req = urllib.request.Request(
                    f"http://127.0.0.1:{port}/v1/infer",
                    data=voiced_wav,
                    headers={
                        "Authorization": "Bearer tok-secret",
                        "Content-Type": "application/octet-stream",
                        "X-3Y-Mode": "stt",
                        "X-3Y-Live": live,
                        "X-3Y-Final": final,
                    },
                    method="POST",
                )
                try:
                    with urllib.request.urlopen(req, timeout=5) as r:
                        results[key] = r.status
                except urllib.error.HTTPError as e:
                    results[key] = e.code
                    e.close()

            def post_translate(key: str) -> None:
                req = urllib.request.Request(
                    f"http://127.0.0.1:{port}/v1/infer",
                    data=json.dumps({"mode": "translate", "direction": "en-yi", "text": "hi"}).encode(),
                    headers={
                        "Authorization": "Bearer tok-secret",
                        "Content-Type": "application/json",
                    },
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=5) as r:
                    results[key] = r.status

            t1 = threading.Thread(target=post_audio, args=("first", "1", "1"))
            t1.start()
            self.assertTrue(started_first.wait(timeout=2.0))

            # Queue stale preview while first holds GPU (> 0.12s)
            t_stale = threading.Thread(target=post_audio, args=("stale", "1", "0"))
            t_stale.start()
            t_stale.join(timeout=2.0)
            self.assertEqual(results.get("stale"), 409)

            # Now queue a fresh preview + higher-priority translate while first still holds GPU
            srv.gate.stale_preview_s = 2.0
            t_prev = threading.Thread(target=post_audio, args=("preview", "1", "0"))
            t_prev.start()
            time.sleep(0.03)
            t_tr = threading.Thread(target=post_translate, args=("translate",))
            t_tr.start()
            time.sleep(0.03)

            release_first.set()
            for th in (t1, t_prev, t_tr):
                th.join(timeout=3.0)

            self.assertEqual(results["first"], 200)
            self.assertEqual(results["translate"], 200)
            self.assertEqual(results["preview"], 200)
            # Translate (prio 0) jumped ahead of waiting live preview (prio 1)!
            self.assertEqual(order, ["first", "translate", "stt"])

            with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=5) as hr:
                h = json.loads(hr.read().decode())
                self.assertEqual(h["ok"], True)
                self.assertEqual(h["busy"], False)
                self.assertEqual(h["queued"], 0)
        finally:
            srv.shutdown()
            srv.server_close()


if __name__ == "__main__":
    unittest.main()
