"""Make a local development bundle. Never use a developer identity or notarize."""
from pathlib import Path
import os
import plistlib
import re
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent


def metadata():
    manifest = (HERE.parent / "Cargo.toml").read_text(encoding="utf8")
    version = re.search(r'^version\s*=\s*"(\d+\.\d+\.\d+)"', manifest, re.M)
    if not version:
        raise ValueError("Expected a numeric Slint app version")
    raw = (HERE / "Info.plist").read_bytes().replace(b"@VERSION@", version[1].encode())
    return plistlib.loads(raw)


def build(out, *, with_engine=True):
    if sys.platform != "darwin":
        raise RuntimeError("The development bundle needs macOS and Xcode command line tools")
    info = metadata()
    app = out / "3Yiddish.app"
    contents = app / "Contents"
    binary = contents / "MacOS"
    resources = contents / "Resources"
    binary.mkdir(parents=True, exist_ok=True)
    resources.mkdir(exist_ok=True)
    gui = binary / info["CFBundleExecutable"]
    helper = binary / "3yiddish-cli"
    for path in ((gui, helper) if with_engine else (gui,)):
        # Replace the inode so rebuilding works while the old GUI is running.
        temporary = path.with_name(f"{path.name}.{os.getpid()}.new")
        shutil.copyfile(out / path.name, temporary)
        temporary.chmod(0o755)
        temporary.replace(path)
    plist = contents / "Info.plist"
    plist.write_bytes(plistlib.dumps(info))
    subprocess.run(["plutil", "-lint", plist], check=True)
    shutil.copyfile(HERE / info["CFBundleIconFile"], resources / info["CFBundleIconFile"])
    for path in ((helper, app) if with_engine else (app,)):
        subprocess.run(["codesign", "--force", "--sign", "-", "--timestamp=none", path], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    return app
