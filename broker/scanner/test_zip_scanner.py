import io
import math
import struct
import tempfile
import unittest
import wave
import zipfile
from pathlib import Path

from zip_scanner import scan_zip


def make_wav_bytes(seconds: float = 1.0, sr: int = 16000) -> bytes:
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        n = int(seconds * sr)
        samples = [int(8000 * math.sin(2 * math.pi * 440 * i / sr)) for i in range(n)]
        wf.writeframes(struct.pack(f"<{n}h", *samples))
    return buf.getvalue()


class TestZipScanner(unittest.TestCase):
    def test_clean_audio_zip(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "clean.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                zf.writestr("take1.wav", make_wav_bytes(1.5, 16000))
                zf.writestr("notes.txt", "שלום עליכם")
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "clean")
            self.assertEqual(res["summary"]["audio_files_ok"], 1)
            self.assertEqual(res["summary"]["audio_files_broken"], 0)
            self.assertGreaterEqual(res["summary"]["audio_seconds"], 1.4)
            self.assertEqual(res["summary"]["text_files"], 1)

    def test_blocks_path_traversal(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "evil.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                zf.writestr("../../etc/passwd", "root:x:0:0")
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "rejected")
            self.assertEqual(res["summary"]["reason"], "path_traversal")

    def test_blocks_executable(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "exe.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                zf.writestr("payload.sh", "#!/bin/sh\necho hi")
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "rejected")
            self.assertEqual(res["summary"]["reason"], "executable_blocked")

    def test_blocks_zip_bomb_ratio(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "bomb.zip"
            with zipfile.ZipFile(zp, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                zf.writestr("zeros.txt", b"\x00" * (2 * 1024 * 1024))
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "rejected")
            self.assertEqual(res["summary"]["reason"], "zip_bomb_ratio")

    def test_blocks_non_zip_magic(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "fake.zip"
            zp.write_bytes(b"NOT_A_ZIP_ARCHIVE")
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "rejected")
            self.assertEqual(res["summary"]["reason"], "invalid_zip_magic")


if __name__ == "__main__":
    unittest.main()
