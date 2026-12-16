# Client checks

Run `./ci/client` from the checkout on a trusted Linux machine. It runs every
lane and exits unsuccessfully if any lane fails. Run one lane to iterate faster.

| Command | What it verifies |
| --- | --- |
| `./ci/client desktop` | CLI inventory, locked Slint build, app and client tests with optional FFmpeg and Worker integration tests when the local Worker fixture is present |
| `./ci/client android` | Debug APK build and signature verification, ZIP integrity, manifest, dex and native libraries including the bundled CLI for arm64-v8a and x86_64 |
| `./ci/client audit` | RustSec checks for both the CLI and Slint lockfiles. Review warnings separately. |

Use Rust 1.98.0 with rustup. Set `CARGO_BUILD_JOBS` to override the local default
of four. Temporary files use `~/.cache/tmp` locally. Cargo keeps build outputs in
the workspace. The runner executes checkout code with your permissions. Use
GitHub-hosted jobs for untrusted contributions.

- Desktop needs ALSA development headers, CMake, clang, Python 3, Node 22.13+
  and FFmpeg with Opus and AAC encoders.
- Android needs a JDK, zip, SDK platform 35, build-tools 35.0.0 and NDK
  30.0.16248370 in `$ANDROID_HOME` (default `~/Android/Sdk`). Install both Rust
  targets with `rustup target add --toolchain 1.98.0 aarch64-linux-android x86_64-linux-android`
  and install `cargo +1.98.0 install cargo-ndk --version 4.1.2 --locked`.
  The local output is `apps/android/build/3Yiddish-debug.apk`. Never distribute
  this debug-signed build.
- Install `cargo +1.98.0 install cargo-audit --version 0.23.0 --locked`.
  The audit needs network access to refresh the advisory database.

## GitHub Actions

No push, pull request, tag creation or schedule triggers a build. Manually
dispatch on the version-bump commit. A short preflight compares numeric X.Y.Z
versions with the first parent before starting any build machines. An invalid
manual dispatch fails preflight. Local commands remain available on demand.

- **Check** accepts a bump in the CLI, app or translation manifest.
- **Translator** and **Chat smoke** accept a translation or CLI bump.
- **Release** requires a CLI bump. Only manual dispatch on the matching vX.Y.Z
  tag publishes. A branch run only builds and tests.

The **Check** workflow runs these lanes in parallel on GitHub-hosted Linux
runners. It also checks macOS and Windows builds, the CLI, Vulkan and translation.
Use **Actions → Check → Run workflow** once the workflow is on the default branch.
New runs supersede older runs for the same PR or ref. No self-hosted runner,
signing secrets, model weights or deployment permissions are needed for Check.

Before shipping, check the individual jobs, review parity gaps, inspect the
rendered UI and test on devices. Branch protection and release signing are separate
from this workflow. A passing workflow alone cannot certify production security.

## Private Android release rehearsal

This is a manual local process. It does not create a tag, dispatch CI, upload
artifacts or publish a release. Use Python 3.11+, a JDK and the Android tools
above. Keep scratch files on disk with `export TMPDIR="$HOME/.cache/tmp"`.

For a new version, update the CLI, app and client Cargo versions, their lockfiles and
Android manifest together. Use a single numeric `vMAJOR.MINOR.PATCH` tag. Android versionCode is
`major * 1000000 + minor * 1000 + patch + 1` (major below 2100 and each other
component below 1000). Run these from the checkout root, using the version
currently under review.

```bash
tag=v0.9.0
python3 apps/android/version.py "$tag"
bash apps/android/build.sh --release "$tag"
python3 apps/android/sign.py "$tag" --rehearse
```

The build creates `apps/android/build/$tag/unsigned.apk` (universal, ARM64 and x86-64) plus `unsigned-arm64-v8a.apk` and `unsigned-x86_64.apk`, bundling the matching CLI engine without any model weights. Pass a single ABI (`arm64-v8a` or `x86_64`) after `"$tag"` to build only that split.
Rehearsal signs separate `rehearsal-only*.apk` files with one disposable identity
and checks its signature, package ID, version, debug flag, alignment and
archive contents. Install this only in a fresh disposable emulator. Each
rehearsal has a new identity. A production APK cannot update a debug or
rehearsal installation in place. Export needed sessions before changing
signing identities. Removing an app can erase its local data.

## Signing and update distribution

For local signing use the trusted workstation and the approved persistent Android key.
Keep an encrypted backup under owner control. Keep keystores outside the repo.
Use the public SHA-256 certificate fingerprint recorded independently for that
key. The signer prompts for passwords. Do not put passwords into commands,
Git, CI or logs.

```bash
python3 apps/android/sign.py "$tag" --keystore "$KEYSTORE_PATH" \
  --alias "$SIGNING_ALIAS" --certificate-sha256 "$CERTIFICATE_SHA256"
(cd "apps/android/build/$tag" && sha256sum -c 3yiddish-app-android.apk.sha256 3yiddish-app-android-arm64-v8a.apk.sha256 3yiddish-app-android-x86_64.apk.sha256)
```

Before publication, run `python3 apps/check_parity.py --strict`, review the
working tree and verify the exact signed artifact on real hardware, including
an upgrade from the prior same-key release. Resolve all failures and get
Usher's release approval. The native updater prefers `3yiddish-app-android-arm64-v8a.apk` or
`3yiddish-app-android-x86_64.apk` and falls back to `3yiddish-app-android.apk`
on a stable GitHub release tagged with the matching
`vX.Y.Z` version. It checks the uploaded size and SHA-256 from GitHub. Drafts,
prereleases and CLI tags do not enter this channel. Android users save the
verified APK and open it in the system installer. Test that the downloaded
checksum matches the locally signed copy. Never attach the debug, unsigned or
rehearsal APK, or any keystore. The existing CLI release workflow does not
publish this asset.

### Private Android signing in GitHub Actions

The signing workflow requires manual dispatch on a `vX.Y.Z` tag pointing
directly at an app version increase over its first parent. The version job,
strict parity gate and owner review must pass. It never publishes a release.
Review the exact tagged workflow and code before approving the environment.
The app, signing workflow and its dependencies must be present in the target
repository. Never sync a private working tree into a public repository to
enable this workflow.

The `android-release` environment holds `ANDROID_KEYSTORE_B64` and
`ANDROID_KEYSTORE_PASSWORD`. Its public variables are
`ANDROID_SIGNER_SHA256` and `ANDROID_ARTIFACT_RECIPIENT`. The signing step
uses the `3yiddish` alias. Only the encrypted tar archive is uploaded, with
three-day retention. Keep the age identity on the work PC and in the owner's
encrypted backup. Run the following in an empty local directory with the
downloaded archive.

```bash
set -o pipefail
age -d -i "${AGE_IDENTITY:?Set AGE_IDENTITY to your local identity file}" android.tar.age | tar -xf -
sha256sum -c 3yiddish-app-android.apk.sha256 3yiddish-app-android-arm64-v8a.apk.sha256 3yiddish-app-android-x86_64.apk.sha256
for f in 3yiddish-app-android.apk 3yiddish-app-android-arm64-v8a.apk 3yiddish-app-android-x86_64.apk; do
  apksigner verify --print-certs "$f"
done
```

Compare the printed certificate SHA-256 against the independently retained
release fingerprint before transferring or installing the package.
