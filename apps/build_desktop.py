"""Build the GUI and optionally its matching local CLI side by side. No network service is started."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

apps = Path(__file__).resolve().parent
parser = argparse.ArgumentParser()
parser.add_argument("--vulkan", action="store_true", help="Enable Vulkan in the CLI companion")
parser.add_argument("--target", help="Rust target triple for both binaries")
parser.add_argument("--with-engine", action="store_true", help="Include the local CLI companion")
parser.add_argument("--debug", action="store_true", help="Build faster, unoptimized development binaries")
args = parser.parse_args()
with_engine = args.with_engine or args.vulkan


def build(root, features, staging):
    command = ["cargo", "build", "--locked", "--bin", "3yiddish",
               "--message-format=json-render-diagnostics"]
    if not args.debug:
        command.append("--release")
    if args.target:
        command.extend(["--target", args.target])
    if features:
        command.extend(["--features", features])
    env = os.environ.copy()
    if root == apps.parent and args.target == "x86_64-pc-windows-gnu":
        env.setdefault("CMAKE_PROJECT_ggml_INCLUDE", str(apps / "mingw-ggml.cmake"))
        # The MinGW import libraries otherwise win over the static archives,
        # leaving the companion dependent on DLLs from the build machine.
        compiler = env.get("CXX_x86_64_pc_windows_gnu", "x86_64-w64-mingw32-g++")
        for archive in ("libstdc++.a", "libwinpthread.a"):
            path = subprocess.check_output(
                [compiler, "-print-file-name=" + archive], text=True
            ).strip()
            if not Path(path).is_absolute() or not Path(path).is_file():
                raise RuntimeError(f"{compiler} could not locate {archive}")
            shutil.copyfile(path, Path(staging) / archive)
        command[1] = "rustc"
        command.extend(["--", "-L", f"native={staging}", "-C", "link-arg=-lwinpthread"])
    result = subprocess.run(command, cwd=root, check=True, stdout=subprocess.PIPE, text=True, env=env)
    for line in result.stdout.splitlines():
        artifact = json.loads(line)
        if artifact.get("executable") and artifact["target"]["name"] == "3yiddish":
            return Path(artifact["executable"])
    raise RuntimeError("Missing 3yiddish binary")


out = apps / "target" / "desktop"
# Never pick up an old companion from a previous full installation.
if not with_engine:
    out /= "hosted"
out /= args.target or "native"
out.mkdir(parents=True, exist_ok=True)
# Both crates emit "3yiddish". With a shared Cargo target directory the
# second build can replace the first executable, so stage it immediately.
with tempfile.TemporaryDirectory(dir=out, prefix=".stage-") as staging:
    binaries = []
    targets = [(apps, "3yiddish", "")]
    if with_engine:
        targets.insert(0, (apps.parent, "3yiddish-cli", "vulkan" if args.vulkan else ""))
    for root, name, features in targets:
        binary = build(root, features, staging)
        staged = Path(staging) / (name + binary.suffix)
        shutil.copy2(binary, staged)
        binaries.append(staged)
    for staged in binaries:
        staged.replace(out / staged.name)
if sys.platform == "darwin" and (not args.target or args.target.endswith("-apple-darwin")):
    from macos.bundle import build as build_bundle
    print(build_bundle(out, with_engine=with_engine))
else:
    print(out)
