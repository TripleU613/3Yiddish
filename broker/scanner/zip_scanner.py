#!/usr/bin/env python3
"""Quarantine ZIP scanner for 3Yiddish user-contributed archives (runs on a private scanner host).

Inspects an untrusted ZIP archive (<= 250 MiB) safely before Usher reviews it:
  1. Magic-byte & ZIP central-directory verification.
  2. Zip-bomb guard (max 5,000 entries, max 1.0 GiB uncompressed, max 50x ratio).
  3. Path-traversal, symlink, and executable/script extension blocking.
  4. Optional ClamAV scan (`clamscan --no-summary`) when installed.
  5. Isolated temp extraction + `ffprobe` audio summary (count, total duration,
     sample rates, broken/unreadable audio files) with guaranteed cleanup.
  6. Optional authenticated callback to `POST /api/v1/internal/uploads/{id}/scan`.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
import zlib
from pathlib import Path
from typing import Any

MAX_ZIP_BYTES = 250 * 1024 * 1024
MAX_UNCOMPRESSED_BYTES = 1024 * 1024 * 1024  # 1.0 GiB
MAX_ENTRIES = 5000
MAX_RATIO = 50.0
CHUNK_SIZE = 65536
MAX_FILE_HASHES = 500
SHA256_HEX_RE = re.compile(r"^[0-9a-fA-F]{64}$")


class _ZipRejectedError(Exception):
    def __init__(self, reason: str, detail: dict[str, Any] | None = None) -> None:
        super().__init__(reason)
        self.reason = reason
        self.detail = detail or {}


def _safe_extract(
    zf: zipfile.ZipFile,
    info: zipfile.ZipInfo,
    out_file: Path | None,
    remaining_budget: int,
) -> tuple[int, str]:
    """Stream-extract (or stream-hash when out_file is None) a ZIP member in 64 KiB chunks.

    Enforces uncompressed byte and ratio caps while computing the SHA-256 hex digest in one pass.
    """
    written = 0
    cap = min(MAX_UNCOMPRESSED_BYTES, max(0, remaining_budget))
    comp = max(1, info.compress_size)
    hasher = hashlib.sha256()
    with zf.open(info, "r") as src:
        dst = open(out_file, "wb") if out_file is not None else None
        try:
            while True:
                chunk = src.read(CHUNK_SIZE)
                if not chunk:
                    break
                written += len(chunk)
                if written > cap:
                    raise _ZipRejectedError("zip_bomb_size", {"uncompressed_bytes": written})
                if written > 1024 * 1024 and (written / comp) > MAX_RATIO:
                    raise _ZipRejectedError("zip_bomb_ratio", {"entry": info.filename[:120]})
                hasher.update(chunk)
                if dst is not None:
                    dst.write(chunk)
        finally:
            if dst is not None:
                dst.close()
    return written, hasher.hexdigest()


def load_known_hashes(path: Path) -> set[str]:
    """Load newline-delimited 64-hex SHA-256 digests from disk."""
    hashes: set[str] = set()
    with open(path, "r", encoding="utf-8") as fh:
        for raw in fh:
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            token = line.split()[0]
            if SHA256_HEX_RE.fullmatch(token):
                hashes.add(token.lower())
    return hashes

AUDIO_EXTS = {".wav", ".flac", ".mp3", ".ogg", ".opus", ".m4a", ".aac", ".mp4", ".webm"}
TEXT_EXTS = {".txt", ".json", ".jsonl", ".srt", ".vtt", ".csv", ".tsv", ".md"}
BLOCKED_EXTS = {
    ".exe", ".dll", ".so", ".dylib", ".bat", ".cmd", ".ps1", ".sh", ".bash", ".zsh",
    ".py", ".js", ".mjs", ".cjs", ".jar", ".apk", ".msi", ".com", ".scr", ".vbs",
    ".php", ".rb", ".pl", ".elf", ".bin", ".appimage", ".deb", ".rpm",
}


def _probe_audio(path: Path) -> tuple[bool, float, int | None]:
    ffprobe = shutil.which("ffprobe")
    if not ffprobe:
        return True, 0.0, None
    proc = subprocess.run(
        [
            ffprobe,
            "-v", "error",
            "-show_entries", "format=duration:stream=codec_type,sample_rate",
            "-of", "json",
            str(path),
        ],
        capture_output=True,
        text=True,
        timeout=15,
    )
    if proc.returncode != 0:
        return False, 0.0, None
    try:
        data = json.loads(proc.stdout or "{}")
    except json.JSONDecodeError:
        return False, 0.0, None
    streams = data.get("streams") or []
    audio_streams = [s for s in streams if s.get("codec_type") == "audio"]
    if not audio_streams:
        return False, 0.0, None
    dur = float((data.get("format") or {}).get("duration") or 0.0)
    sr_raw = audio_streams[0].get("sample_rate")
    sr = int(sr_raw) if sr_raw and str(sr_raw).isdigit() else None
    return True, max(0.0, dur), sr


def _run_clamav(target: Path) -> str:
    clamscan = shutil.which("clamscan")
    if not clamscan:
        return "skipped_not_installed"
    proc = subprocess.run(
        [clamscan, "--no-summary", "--infected", "--recursive", str(target)],
        capture_output=True,
        text=True,
        timeout=300,
    )
    if proc.returncode == 0:
        return "clean"
    if proc.returncode == 1:
        return "infected"
    return f"error_rc_{proc.returncode}"


def scan_zip(zip_path: Path, known_hashes: set[str] | Path | None = None) -> dict[str, Any]:
    if not zip_path.is_file():
        return {"scan_status": "error", "summary": {"reason": "file_not_found"}}

    if known_hashes is None:
        known_set: set[str] = set()
    elif isinstance(known_hashes, (Path, str)):
        known_set = load_known_hashes(Path(known_hashes))
    else:
        known_set = {
            h.strip().lower()
            for h in known_hashes
            if isinstance(h, str) and SHA256_HEX_RE.fullmatch(h.strip())
        }

    raw_size = zip_path.stat().st_size
    if raw_size < 4 or raw_size > MAX_ZIP_BYTES:
        return {"scan_status": "rejected", "summary": {"reason": "invalid_size", "bytes": raw_size}}

    with open(zip_path, "rb") as f:
        magic = f.read(4)
    if magic not in (b"PK\x03\x04", b"PK\x05\x06"):
        return {"scan_status": "rejected", "summary": {"reason": "invalid_zip_magic"}}

    try:
        zf = zipfile.ZipFile(zip_path, "r")
    except zipfile.BadZipFile:
        return {"scan_status": "rejected", "summary": {"reason": "corrupt_zip"}}

    with zf:
        infos = zf.infolist()
        if len(infos) > MAX_ENTRIES:
            return {"scan_status": "rejected", "summary": {"reason": "too_many_entries", "entries": len(infos)}}

        total_uncompressed = 0
        file_entries: list[zipfile.ZipInfo] = []
        text_count = 0
        other_count = 0

        for info in infos:
            name = info.filename
            if name.startswith("/") or name.startswith("\\") or ".." in Path(name).parts:
                return {"scan_status": "rejected", "summary": {"reason": "path_traversal", "entry": name[:120]}}
            # Reject Unix symlinks stored inside ZIP
            unix_mode = info.external_attr >> 16
            if stat.S_ISLNK(unix_mode):
                return {"scan_status": "rejected", "summary": {"reason": "symlink_blocked", "entry": name[:120]}}
            if info.is_dir():
                continue
            total_uncompressed += info.file_size
            if total_uncompressed > MAX_UNCOMPRESSED_BYTES:
                return {"scan_status": "rejected", "summary": {"reason": "zip_bomb_size", "uncompressed_bytes": total_uncompressed}}
            comp = max(1, info.compress_size)
            if info.file_size > 1024 * 1024 and (info.file_size / comp) > MAX_RATIO:
                return {"scan_status": "rejected", "summary": {"reason": "zip_bomb_ratio", "entry": name[:120]}}

            ext = Path(name).suffix.lower()
            if ext in BLOCKED_EXTS:
                return {"scan_status": "rejected", "summary": {"reason": "executable_blocked", "ext": ext}}
            file_entries.append(info)
            if ext in AUDIO_EXTS:
                pass
            elif ext in TEXT_EXTS:
                text_count += 1
            else:
                other_count += 1

        if raw_size > 0 and total_uncompressed > 10 * 1024 * 1024 and (total_uncompressed / raw_size) > MAX_RATIO:
            return {"scan_status": "rejected", "summary": {"reason": "zip_bomb_total_ratio"}}

        # Extract safely into isolated temp dir for ClamAV + ffprobe inspection
        with tempfile.TemporaryDirectory(prefix="3y_scan_") as td:
            td_path = Path(td)
            clam_zip = _run_clamav(zip_path)
            if clam_zip == "infected":
                return {"scan_status": "infected", "summary": {"reason": "clamav_infected_archive"}}

            audio_idx = 0
            audio_ok = 0
            audio_broken = 0
            total_duration_s = 0.0
            sample_rates: set[int] = set()
            remaining_budget = MAX_UNCOMPRESSED_BYTES
            file_hashes: list[dict[str, Any]] = []
            internal_duplicates: list[dict[str, str]] = []
            known_duplicates: list[dict[str, str]] = []
            seen_hashes: dict[str, str] = {}

            try:
                for info in file_entries:
                    ext = Path(info.filename).suffix.lower()
                    if ext in AUDIO_EXTS:
                        out_file: Path | None = td_path / f"clip_{audio_idx:05d}{ext}"
                        audio_idx += 1
                    else:
                        out_file = None
                    extracted, digest = _safe_extract(zf, info, out_file, remaining_budget)
                    remaining_budget -= extracted

                    if len(file_hashes) < MAX_FILE_HASHES:
                        file_hashes.append(
                            {"name": info.filename, "sha256": digest, "bytes": extracted}
                        )
                    first_name = seen_hashes.get(digest)
                    if first_name is not None:
                        if len(internal_duplicates) < MAX_FILE_HASHES:
                            internal_duplicates.append(
                                {
                                    "name": info.filename,
                                    "duplicate_of": first_name,
                                    "sha256": digest,
                                }
                            )
                    else:
                        seen_hashes[digest] = info.filename

                    if digest in known_set and len(known_duplicates) < MAX_FILE_HASHES:
                        known_duplicates.append({"name": info.filename, "sha256": digest})

                    if out_file is not None:
                        ok, dur, sr = _probe_audio(out_file)
                        if ok:
                            audio_ok += 1
                            total_duration_s += dur
                            if sr:
                                sample_rates.add(sr)
                        else:
                            audio_broken += 1
            except _ZipRejectedError as exc:
                return {"scan_status": "rejected", "summary": {"reason": exc.reason, **exc.detail}}
            except (zipfile.BadZipFile, EOFError, RuntimeError, zlib.error):
                return {"scan_status": "rejected", "summary": {"reason": "corrupt_zip"}}

            clam_extracted = _run_clamav(td_path) if audio_idx > 0 else clam_zip
            if clam_extracted == "infected":
                return {"scan_status": "infected", "summary": {"reason": "clamav_infected_payload"}}

    return {
        "scan_status": "clean",
        "summary": {
            "zip_bytes": raw_size,
            "uncompressed_bytes": total_uncompressed,
            "entries_total": len(infos),
            "audio_files_ok": audio_ok,
            "audio_files_broken": audio_broken,
            "audio_minutes": round(total_duration_s / 60.0, 2),
            "audio_seconds": round(total_duration_s, 1),
            "sample_rates": sorted(sample_rates),
            "text_files": text_count,
            "other_files": other_count,
            "clamav": clam_extracted,
            "file_hashes": file_hashes,
            "internal_duplicates": internal_duplicates,
            "known_duplicates": known_duplicates,
        },
    }


def post_result(url: str, scanner_secret: str, result: dict[str, Any]) -> int:
    data = json.dumps(result).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=data,
        method="POST",
        headers={
            "Content-Type": "application/json",
            "X-Scanner-Token": scanner_secret,
            "User-Agent": "3y-zip-scanner/1.0",
        },
    )
    with urllib.request.urlopen(req, timeout=15) as resp:
        return resp.status


def main() -> int:
    ap = argparse.ArgumentParser(description="3Yiddish quarantine ZIP scanner")
    ap.add_argument("zip_path", type=Path)
    ap.add_argument("--post-url", default="", help="Optional https://3yiddish.tripleu.org/api/v1/internal/uploads/<id>/scan")
    ap.add_argument("--scanner-secret-env", default="SCANNER_SECRET")
    ap.add_argument(
        "--known-hashes",
        type=Path,
        default=None,
        help="Optional path to a file containing one 64-hex SHA-256 digest per line",
    )
    args = ap.parse_args()

    known: set[str] | None = None
    if args.known_hashes is not None:
        if not args.known_hashes.is_file():
            print(f"Known hashes file not found: {args.known_hashes}", file=sys.stderr)
            return 2
        known = load_known_hashes(args.known_hashes)

    res = scan_zip(args.zip_path, known_hashes=known)
    print(json.dumps(res, indent=2))
    if args.post_url:
        sec = os.environ.get(args.scanner_secret_env, "")
        if not sec:
            print(f"Missing env {args.scanner_secret_env}", file=sys.stderr)
            return 2
        code = post_result(args.post_url, sec, res)
        if code != 200:
            return 1
    return 0 if res["scan_status"] == "clean" else 1


if __name__ == "__main__":
    raise SystemExit(main())
