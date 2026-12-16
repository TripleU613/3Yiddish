"""Sign a local Android release candidate. Never publishes or contacts a service."""

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from zipfile import ZipFile

from version import APPS, check

BUILD = APPS / "android/build"
ASSET = "3yiddish-app-android.apk"
VARIANTS = {
    "universal": ("unsigned.apk", ASSET, ("arm64-v8a", "x86_64"), "rehearsal-only.apk"),
    "arm64-v8a": (
        "unsigned-arm64-v8a.apk",
        "3yiddish-app-android-arm64-v8a.apk",
        ("arm64-v8a",),
        "rehearsal-only-arm64-v8a.apk",
    ),
    "x86_64": (
        "unsigned-x86_64.apk",
        "3yiddish-app-android-x86_64.apk",
        ("x86_64",),
        "rehearsal-only-x86_64.apk",
    ),
}
TOOLS = (
    Path(os.getenv("ANDROID_HOME", Path.home() / "Android/Sdk")) / "build-tools/35.0.0"
)


def run(*args):
    return subprocess.check_output(args, text=True)


def check_contents(apk, abis=("arm64-v8a", "x86_64")):
    libraries = ("libyiddish.so", "lib3yiddish_cli.so", "libc++_shared.so")
    expected = {f"lib/{abi}/{lib}" for abi in abis for lib in libraries}
    with ZipFile(apk) as package:
        names = set(package.namelist())
        if len(names) != len(package.namelist()) or package.testzip():
            raise SystemExit("Duplicate or corrupt APK entries")
        if {name for name in names if name.startswith("lib/")} != expected:
            raise SystemExit("Unexpected native payload in " + str(apk))
        if any(name.lower().endswith((".gguf", ".3ylx", ".onnx")) for name in names):
            raise SystemExit("Models must be installed separately")
        expected.update(("AndroidManifest.xml", "classes.dex"))
        for name in sorted(expected):
            if not package.getinfo(name).file_size:
                raise SystemExit(f"Empty APK entry: {name}")


def inspect(apk, tag, code, abis=("arm64-v8a", "x86_64")):
    badging = run(TOOLS / "aapt", "dump", "badging", apk)
    expected = f"package: name='org.tripleu.yiddish' versionCode='{code}' versionName='{tag[1:]}'"
    if not badging.startswith(expected) or "application-debuggable" in badging:
        raise SystemExit("Refusing mismatched or debuggable APK")
    check_contents(apk, abis)
    run(TOOLS / "zipalign", "-c", "-P", "16", "4", apk)


def signer(apk):
    report = run(TOOLS / "apksigner", "verify", "--print-certs", apk)
    if "CN=Android Debug" in report or "CN=Debug," in report or "CN=Debug\n" in report:
        raise SystemExit("Debug certificates cannot sign an Android release")
    fingerprints = re.findall(
        r"^Signer #\d+ certificate SHA-256 digest: (\w+)$", report, re.MULTILINE
    )
    if len(fingerprints) != 1:
        raise SystemExit("Expected exactly one APK signer")
    return fingerprints[0].lower()


def sign_variant(source, dest, abis, tag, code, work, signing, expected, rehearse):
    candidate = work / "candidate.apk"
    shutil.copyfile(source, candidate)
    inspect(candidate, tag, code, abis)
    root = APPS.parent
    with ZipFile(candidate, "a") as package:
        for path in [
            root / "LICENSE",
            root / "NOTICE",
            *sorted((root / "licenses").glob("*.txt")),
        ]:
            package.write(path, "assets/legal/" + path.name)
    aligned = work / "aligned.apk"
    run(TOOLS / "zipalign", "-P", "16", "4", candidate, aligned)
    signed = work / "signed.apk"
    subprocess.run([*signing, "--out", signed, aligned], check=True)
    inspect(signed, tag, code, abis)
    actual = signer(signed)
    if not rehearse and actual != expected:
        raise SystemExit("Release signer differs from the approved certificate")
    with signed.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    if rehearse:
        signed.replace(dest)
    else:
        os.link(signed, dest)
    dest.with_suffix(".apk.sha256").write_text(f"{digest}  {dest.name}\n")
    print(f"Verified {dest} ({dest.stat().st_size:,} bytes)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    parser.add_argument(
        "--abi",
        choices=("all", *VARIANTS),
        default="all",
        help="Variant to sign (default: all — universal, arm64-v8a and x86_64)",
    )
    parser.add_argument("--keystore", type=Path)
    parser.add_argument("--alias")
    parser.add_argument(
        "--password-file", type=Path, help="Owner-only file outside the checkout"
    )
    parser.add_argument("--certificate-sha256", help="public certificate fingerprint")
    parser.add_argument(
        "--rehearse", action="store_true", help="Use a disposable test identity"
    )
    args = parser.parse_args()
    code = check(args.tag)
    folder = BUILD / args.tag
    selected = list(VARIANTS) if args.abi == "all" else [args.abi]
    expected = None
    if args.rehearse:
        if args.keystore or args.alias or args.certificate_sha256 or args.password_file:
            parser.error("Rehearsal cannot use release credentials")
    else:
        if not args.keystore or not args.alias or not args.certificate_sha256:
            parser.error("Provide an external keystore, alias and certificate SHA-256")
        if (
            args.keystore.resolve().is_relative_to(APPS.parent)
            or not args.keystore.is_file()
        ):
            parser.error("Keep the release keystore outside the checkout")
        expected = args.certificate_sha256.lower().replace(":", "")
        if not re.fullmatch("[a-f0-9]{64}", expected):
            parser.error("Expected a SHA-256 certificate fingerprint")
        if args.password_file and (
            args.password_file.resolve().is_relative_to(APPS.parent)
            or not args.password_file.is_file()
            or args.password_file.stat().st_mode & 0o077
        ):
            parser.error("Use an owner-only password file outside the checkout")
    plan = []
    for variant in selected:
        src_name, asset_name, abis, rehearsal_name = VARIANTS[variant]
        source = folder / src_name
        if not source.is_file():
            parser.error(f"Build {src_name} for this tag first")
        dest = folder / (rehearsal_name if args.rehearse else asset_name)
        if not args.rehearse and dest.exists():
            parser.error(f"A signed artifact already exists: {dest.name}")
        plan.append((variant, source, dest, abis))
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        work = Path(tmp)
        signing = [TOOLS / "apksigner", "sign"]
        if args.rehearse:
            key = work / "test.p12"
            run(
                "keytool",
                "-genkeypair",
                "-keystore",
                key,
                "-storepass",
                "rehearsal",
                "-alias",
                "test",
                "-keyalg",
                "RSA",
                "-validity",
                "2",
                "-dname",
                "CN=TEST ONLY",
            )
            signing += ["--ks", key, "--ks-pass", "pass:rehearsal"]
        else:
            # apksigner prompts in the terminal. Never pass a release password in argv.
            signing += ["--ks", args.keystore, "--ks-key-alias", args.alias]
            if args.password_file:
                signing += ["--ks-pass", f"file:{args.password_file}"]
        for variant, source, dest, abis in plan:
            sub = work / variant
            sub.mkdir()
            sign_variant(source, dest, abis, args.tag, code, sub, signing, expected, args.rehearse)


if __name__ == "__main__":
    main()
