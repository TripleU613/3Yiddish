#!/usr/bin/env python3
"""Automated quarantine ZIP scanner worker for 3Yiddish.

Authenticates with a scoped `read,triage` agent token (minted via `3y-admin.py token-create`)
so it never needs the owner root key or a separate SCANNER_SECRET.

Examples:
  # Run one pass (for cron / systemd timer):
  python3 broker/scripts/3y-scanner-daemon.py --once

  # Run continuously every 60s with a known-hashes file:
  python3 broker/scripts/3y-scanner-daemon.py --interval 60 --known-hashes /path/to/hashes.txt
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from typing import Any

DEFAULT_URL = "https://3yiddish.tripleu.org"
KEYRING_SERVICE = "3yiddish-admin"
KEYRING_ACCOUNTS = ("3yiddish.tripleu.org", "yiddish.tripleu.org")
STOP = False


def _handle_stop(_signum: int, _frame: Any) -> None:
    global STOP
    STOP = True


def _load_scanner() -> Any:
    scanner_path = pathlib.Path(__file__).resolve().parent.parent / "scanner" / "zip_scanner.py"
    spec = importlib.util.spec_from_file_location("zip_scanner", scanner_path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Cannot load zip_scanner.py from {scanner_path}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _resolve_key() -> str:
    env_key = (os.environ.get("THREE_YIDDISH_ADMIN_KEY") or "").strip()
    if env_key:
        return env_key
    for account in KEYRING_ACCOUNTS:
        try:
            proc = subprocess.run(
                ["secret-tool", "lookup", "service", KEYRING_SERVICE, "account", account],
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
            if proc.returncode == 0 and proc.stdout.strip():
                return proc.stdout.strip()
        except (FileNotFoundError, subprocess.SubprocessError):
            break
    raise RuntimeError("Missing THREE_YIDDISH_ADMIN_KEY (or secret-tool entry).")


def _api(base_url: str, key: str, actor: str, method: str, path: str, body: Any = None) -> Any:
    url = base_url.rstrip("/") + path
    headers = {
        "X-Admin-Key": key,
        "X-Admin-Actor": actor,
        "Accept": "application/json",
        "User-Agent": "3y-scanner-daemon/1.0",
    }
    data = None
    if body is not None:
        data = json.dumps(body, ensure_ascii=False).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, method=method, headers=headers)
    with urllib.request.urlopen(req, timeout=30) as resp:
        raw = resp.read().decode("utf-8", errors="replace").strip()
        return json.loads(raw) if raw else {"status": resp.status}


def _download(base_url: str, key: str, actor: str, path: str, out: pathlib.Path, max_bytes: int = 260 * 1024 * 1024) -> int:
    url = base_url.rstrip("/") + path
    req = urllib.request.Request(
        url,
        method="GET",
        headers={"X-Admin-Key": key, "X-Admin-Actor": actor, "User-Agent": "3y-scanner-daemon/1.0"},
    )
    total = 0
    with urllib.request.urlopen(req, timeout=180) as resp, open(out, "wb") as fh:
        while True:
            chunk = resp.read(65536)
            if not chunk:
                break
            total += len(chunk)
            if total > max_bytes:
                raise RuntimeError("Downloaded archive exceeds safety limit")
            fh.write(chunk)
    return total


def scan_once(
    *,
    base_url: str,
    key: str,
    actor: str,
    scanner_mod: Any,
    known_hashes: pathlib.Path | None = None,
    run_cleanup: bool = False,
) -> dict[str, Any]:
    listing = _api(base_url, key, actor, "GET", "/api/v1/admin/uploads?status=review&kind=zip&scan_status=pending")
    uploads = listing.get("uploads") or []
    results: list[dict[str, Any]] = []
    for item in uploads:
        if STOP:
            break
        sub_id = str(item.get("submission_id") or "")
        if not sub_id:
            continue
        with tempfile.TemporaryDirectory(prefix="3y_scan_job_") as td:
            zip_path = pathlib.Path(td) / "archive.zip"
            try:
                _download(base_url, key, actor, f"/api/v1/admin/uploads/{sub_id}/download", zip_path)
                scan_res = scanner_mod.scan_zip(zip_path, known_hashes=known_hashes)
                posted = _api(base_url, key, actor, "POST", f"/api/v1/admin/uploads/{sub_id}/scan", body=scan_res)
                results.append(
                    {
                        "submission_id": sub_id,
                        "scan_status": scan_res.get("scan_status"),
                        "auto_rejected": posted.get("auto_rejected", False),
                        "duplicate_count": posted.get("duplicate_count", 0),
                    }
                )
            except Exception as exc:
                results.append({"submission_id": sub_id, "error": str(exc)[:200]})
    out: dict[str, Any] = {"scanned": len(results), "results": results}
    if run_cleanup:
        try:
            out["cleanup"] = _api(base_url, key, actor, "POST", "/api/v1/admin/maintenance/cleanup", body={})
        except urllib.error.HTTPError as exc:
            out["cleanup_error"] = f"HTTP {exc.code}"
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description="3Yiddish automated quarantine ZIP scanner worker")
    ap.add_argument("--url", default=os.environ.get("THREE_YIDDISH_ADMIN_URL") or DEFAULT_URL)
    ap.add_argument("--actor", default=os.environ.get("THREE_YIDDISH_ADMIN_ACTOR") or "agent:scanner")
    ap.add_argument("--known-hashes", type=pathlib.Path, default=None)
    ap.add_argument("--once", action="store_true", help="Run a single scan pass and exit")
    ap.add_argument("--interval", type=int, default=60, help="Poll interval in seconds (default: 60)")
    ap.add_argument("--cleanup", action="store_true", help="Also trigger /admin/maintenance/cleanup (requires maintenance scope)")
    args = ap.parse_args()

    signal.signal(signal.SIGTERM, _handle_stop)
    signal.signal(signal.SIGINT, _handle_stop)

    try:
        key = _resolve_key()
        scanner_mod = _load_scanner()
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    interval = max(10, args.interval)
    while not STOP:
        try:
            summary = scan_once(
                base_url=args.url,
                key=key,
                actor=args.actor,
                scanner_mod=scanner_mod,
                known_hashes=args.known_hashes,
                run_cleanup=args.cleanup,
            )
            print(json.dumps(summary, ensure_ascii=False), flush=True)
        except Exception as exc:
            print(json.dumps({"error": str(exc)[:240]}, ensure_ascii=False), file=sys.stderr, flush=True)
            if args.once:
                return 1
        if args.once:
            break
        deadline = time.monotonic() + interval
        while not STOP and time.monotonic() < deadline:
            time.sleep(0.5)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
