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
TOOLS = (
    Path(os.getenv("ANDROID_HOME", Path.home() / "Android/Sdk")) / "build-tools/35.0.0"
)


def run(*args):
    return subprocess.check_output(args, text=True)


def check_contents(apk, engine, abis=("arm64-v8a", "x86_64")):
    libraries = ("lib3yiddish_cli.so", "libc++_shared.so") if engine else ("libyiddish.so",)
    expected = {f"lib/{abi}/{lib}" for abi in abis for lib in libraries}
    with ZipFile(apk) as package:
        names = set(package.namelist())
        if len(names) != len(package.namelist()) or package.testzip():
            raise SystemExit("Duplicate or corrupt APK entries")
        if {name for name in names if name.startswith("lib/")} != expected:
            raise SystemExit("Unexpected native payload in " + str(apk))
        if any(name.lower().endswith((".gguf", ".3ylx", ".onnx")) for name in names):
            raise SystemExit("Models must be installed separately")
        if engine and any(name.endswith(".dex") for name in names):
            raise SystemExit("Unexpected application code in the engine APK")
        expected.add("AndroidManifest.xml")
        if not engine:
            expected.add("classes.dex")
        for name in sorted(expected):
            if not package.getinfo(name).file_size:
                raise SystemExit(f"Empty APK entry: {name}")


def inspect(apk, tag, code, engine):
    badging = run(TOOLS / "aapt", "dump", "badging", apk)
    app_id = "org.tripleu.yiddish.engine" if engine else "org.tripleu.yiddish"
    expected = f"package: name='{app_id}' versionCode='{code}' versionName='{tag[5:]}'"
    if not badging.startswith(expected) or "application-debuggable" in badging:
        raise SystemExit("Refusing mismatched or debuggable APK")
    check_contents(apk, engine)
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    parser.add_argument("--engine", action="store_true", help="Sign the optional Local Engine APK")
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
    source = folder / ("engine-unsigned.apk" if args.engine else "unsigned.apk")
    if not source.is_file():
        parser.error("Build the unsigned APK for this tag first")
    if args.rehearse:
        if args.keystore or args.alias or args.certificate_sha256 or args.password_file:
            parser.error("Rehearsal cannot use release credentials")
        dest = folder / ("engine-rehearsal-only.apk" if args.engine else "rehearsal-only.apk")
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
        dest = folder / ("3yiddish-engine-android.apk" if args.engine else ASSET)
        if dest.exists():
            parser.error("A signed artifact already exists for this version")
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        work = Path(tmp)
        candidate = work / "candidate.apk"
        shutil.copyfile(source, candidate)
        inspect(candidate, args.tag, code, args.engine)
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
                if (
                    args.password_file.resolve().is_relative_to(APPS.parent)
                    or not args.password_file.is_file()
                    or args.password_file.stat().st_mode & 0o077
                ):
                    parser.error("Use an owner-only password file outside the checkout")
                signing += ["--ks-pass", f"file:{args.password_file}"]
        signed = work / "signed.apk"
        subprocess.run([*signing, "--out", signed, aligned], check=True)
        inspect(signed, args.tag, code, args.engine)
        actual = signer(signed)
        if not args.rehearse and actual != expected:
            raise SystemExit("Release signer differs from the approved certificate")
        with signed.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if args.rehearse:
            signed.replace(dest)
        else:
            os.link(signed, dest)
        dest.with_suffix(".apk.sha256").write_text(f"{digest}  {dest.name}\n")
        print(f"Verified {dest} ({dest.stat().st_size:,} bytes)")


if __name__ == "__main__":
    main()
