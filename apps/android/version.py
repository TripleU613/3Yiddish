"""Keep Android upgrades ordered and aligned with the native app updater."""

import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

import tomllib

APPS = Path(__file__).resolve().parents[1]
ANDROID = "{http://schemas.android.com/apk/res/android}"


def version_code(version):
    if not re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", version):
        raise ValueError("Expected a stable MAJOR.MINOR.PATCH version")
    major, minor, patch = map(int, version.split("."))
    if major >= 2100 or minor >= 1000 or patch >= 1000:
        raise ValueError("Android version component out of range")
    return major * 1_000_000 + minor * 1000 + patch + 1


def check(tag):
    version = tomllib.loads((APPS / "Cargo.toml").read_text())["package"]["version"]
    client = tomllib.loads((APPS.parent / "crates/client/Cargo.toml").read_text())
    manifest = ET.parse(APPS / "android/AndroidManifest.xml").getroot()
    if (
        tag != "v" + version
        or client["package"]["version"] != version
        or manifest.get(ANDROID + "versionName") != version
    ):
        raise ValueError("Tag, app, client and Android version must match")
    code = version_code(version)
    if manifest.get(ANDROID + "versionCode") != str(code):
        raise ValueError(f"Set Android versionCode to {code} for {version}")
    if (
        manifest.get("package") != "org.tripleu.yiddish"
        or manifest.find("application").get(ANDROID + "debuggable", "false") != "false"
    ):
        raise ValueError("Unexpected application ID or debuggable release manifest")
    return code


if __name__ == "__main__":
    try:
        print(check(sys.argv[1]))
    except (ValueError, IndexError) as error:
        sys.exit(str(error))
