"""Allow manual CI only at a numeric version increase over the first parent."""

import os
import re
import subprocess
import sys
import tomllib

CLI = "Cargo.toml"
APP = "apps/Cargo.toml"
TRANSLATOR = "workers/translation/Cargo.toml"
SCOPES = {
    "android": [APP],
    "check": [CLI, APP, TRANSLATOR],
    "release": [CLI],
    "translator": [TRANSLATOR, CLI],
}


def version(ref, path):
    raw = subprocess.check_output(["git", "show", f"{ref}:{path}"], text=True)
    value = tomllib.loads(raw)["package"]["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", value):
        raise SystemExit(f"Expected X.Y.Z in {path}")
    return tuple(map(int, value.split(".")))


def main(scope):
    for path in SCOPES[scope]:
        current = version("HEAD", path)
        if current <= version("HEAD^1", path):
            continue
        tag = "v" + ".".join(map(str, current))
        if scope == "android":
            if (
                os.getenv("GITHUB_REF_TYPE") != "tag"
                or os.getenv("GITHUB_REF_NAME") != tag
            ):
                raise SystemExit(f"Android signing requires tag {tag}")
        if scope == "release" and os.getenv("GITHUB_REF_TYPE") == "tag":
            if os.environ["GITHUB_REF_NAME"] != tag:
                raise SystemExit(f"Release requires tag {tag}")
        print(f"{path} increased to {tag}")
        return
    raise SystemExit("No version increase on this commit. Skipping builds.")


if __name__ == "__main__":
    main(sys.argv[1])
