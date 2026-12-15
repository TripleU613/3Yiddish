import hashlib
import io
import json
import math
import stat
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import wave
import zipfile
from pathlib import Path

import zip_scanner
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

    def test_blocks_corrupt_truncated_zip(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "trunc.zip"
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                zf.writestr("take1.wav", make_wav_bytes(0.5, 16000))
            raw = buf.getvalue()
            # Keep PK\x03\x04 magic but truncate central directory
            zp.write_bytes(raw[: len(raw) // 2])
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "rejected")
            self.assertEqual(res["summary"]["reason"], "corrupt_zip")

    def test_blocks_symlink(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "sym.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                zi = zipfile.ZipInfo("link.wav")
                zi.create_system = 3  # Unix
                zi.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(zi, "/etc/passwd")
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "rejected")
            self.assertEqual(res["summary"]["reason"], "symlink_blocked")

    def test_enforces_streaming_uncompressed_limit_on_spoofed_header(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "big.zip"
            with zipfile.ZipFile(zp, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                zf.writestr("a.wav", b"\x00" * 150_000)

            # 1. Direct _safe_extract test against real ZipFile with remaining_budget=100_000
            out_file = Path(td) / "out.wav"
            with zipfile.ZipFile(zp, "r") as zf:
                info = zf.infolist()[0]
                with self.assertRaises(zip_scanner._ZipRejectedError) as ctx:
                    zip_scanner._safe_extract(zf, info, out_file, remaining_budget=100_000)
                self.assertEqual(ctx.exception.reason, "zip_bomb_size")
                self.assertLessEqual(out_file.stat().st_size, 100_000)

            # 2. End-to-end scan_zip test where header file_size is spoofed to 10 bytes while stream yields 150_000 bytes
            spoof_info = zipfile.ZipInfo("a.wav")
            spoof_info.file_size = 10
            spoof_info.compress_size = 10_000

            class SpoofedZip:
                def __enter__(self):
                    return self

                def __exit__(self, *args):
                    return False

                def infolist(self):
                    return [spoof_info]

                def open(self, info, mode="r"):
                    return io.BytesIO(b"\x00" * 150_000)

            with mock.patch.object(zip_scanner, "MAX_UNCOMPRESSED_BYTES", 100_000), \
                 mock.patch.object(zipfile, "ZipFile", return_value=SpoofedZip()):
                res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "rejected")
            self.assertEqual(res["summary"]["reason"], "zip_bomb_size")

    def test_file_hashes_and_internal_duplicates(self):
        wav = make_wav_bytes(0.25, 16000)
        note = "שלום עליכם".encode("utf-8")
        wav_sha = hashlib.sha256(wav).hexdigest()
        note_sha = hashlib.sha256(note).hexdigest()
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "dups.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                zf.writestr("a/take1.wav", wav)
                zf.writestr("b/take1_copy.wav", wav)
                zf.writestr("notes.txt", note)
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "clean")
            summary = res["summary"]
            self.assertEqual(
                summary["file_hashes"],
                [
                    {"name": "a/take1.wav", "sha256": wav_sha, "bytes": len(wav)},
                    {"name": "b/take1_copy.wav", "sha256": wav_sha, "bytes": len(wav)},
                    {"name": "notes.txt", "sha256": note_sha, "bytes": len(note)},
                ],
            )
            self.assertEqual(
                summary["internal_duplicates"],
                [
                    {
                        "name": "b/take1_copy.wav",
                        "duplicate_of": "a/take1.wav",
                        "sha256": wav_sha,
                    }
                ],
            )
            self.assertEqual(summary["known_duplicates"], [])

    def test_file_hashes_capped_at_500(self):
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "many.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                for i in range(505):
                    zf.writestr(f"f_{i:04d}.txt", f"item-{i}".encode("utf-8"))
            res = scan_zip(zp)
            self.assertEqual(res["scan_status"], "clean")
            self.assertEqual(res["summary"]["entries_total"], 505)
            self.assertEqual(len(res["summary"]["file_hashes"]), 500)

    def test_known_hashes_cli_matching(self):
        wav = make_wav_bytes(0.25, 16000)
        note = b"unique transcript"
        wav_sha = hashlib.sha256(wav).hexdigest()
        with tempfile.TemporaryDirectory() as td:
            zp = Path(td) / "known.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                zf.writestr("clip.wav", wav)
                zf.writestr("notes.txt", note)
            hashes_file = Path(td) / "known_hashes.txt"
            hashes_file.write_text(
                f"# known archive hashes\n{wav_sha.upper()}\n{'0' * 64}\n",
                encoding="utf-8",
            )
            scanner_script = Path(zip_scanner.__file__).resolve()
            proc = subprocess.run(
                [sys.executable, str(scanner_script), str(zp), "--known-hashes", str(hashes_file)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            res = json.loads(proc.stdout)
            self.assertEqual(res["scan_status"], "clean")
            self.assertEqual(
                res["summary"]["known_duplicates"],
                [{"name": "clip.wav", "sha256": wav_sha}],
            )


if __name__ == "__main__":
    unittest.main()
