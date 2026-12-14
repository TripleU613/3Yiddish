#!/usr/bin/env bash
# NativeActivity packaging. No Gradle or Kotlin.
set -euo pipefail
cd "$(dirname "$0")/.."
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/30.0.16248370}"
export ANDROID_JAR="$ANDROID_HOME/platforms/android-35/android.jar"
export PATH="$ANDROID_HOME/build-tools/35.0.0:$HOME/.cargo/bin:$PATH"
profile=debug
cargo_profile=debug
engine=false
name=3Yiddish
unsigned=unsigned.apk
if [[ ${1:-} == --engine ]]; then
    engine=true
    name=3Yiddish-Engine
    unsigned=engine-unsigned.apk
    shift
fi
cargo_args=()
link_args=(--debug-mode)
if [[ ${1:-} == --compact ]]; then
    # Optimized native code with the development identity for device testing.
    cargo_profile=release
    cargo_args=(--release)
    profile=compact
    shift
elif [[ ${1:-} == --release ]]; then
    tag=${2:?Pass an app-vMAJOR.MINOR.PATCH tag}
    python3 android/version.py "$tag" >/dev/null
    shift 2
    if (( $# )); then echo "Release APKs require both architectures" >&2; exit 2; fi
    profile=release
    cargo_profile=release
    cargo_args=(--release)
    link_args=()
    export CARGO_PROFILE_RELEASE_STRIP=symbols
fi
out="$PWD/android/build"
mkdir -p "$out"
# The debug keystore, native toolchains and published APK are shared by builds.
# Keep the lock on the shell's open file description until cleanup completes.
exec 9>"$out/build.lock"
python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)'
work=$(mktemp -d "$out/work.XXXXXXXX")
trap 'python3 -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$work"' EXIT
mkdir -p "$work/classes"
if [ "$#" = 0 ]; then set -- arm64-v8a x86_64; fi
strip=$(find "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" -name llvm-strip -print -quit)
for abi do
    case "$abi" in
        arm64-v8a) triple=aarch64-linux-android ;;
        x86_64) triple=x86_64-linux-android ;;
        *) echo "Unsupported ABI $abi" >&2; exit 1 ;;
    esac
    if [[ $engine == false ]]; then
        cargo ndk --platform 28 -t "$abi" -o "$work/lib" build --locked "${cargo_args[@]}" --lib
        # Strip only staged copies. Cargo keeps developer symbols for debugging.
        "$strip" --strip-unneeded "$work/lib/$abi/libyiddish.so"
        continue
    fi
    mkdir -p "$work/lib/$abi"
    # Build the same CLI as a separate process so its model work cannot block Slint.
    (
        export CARGO_TARGET_DIR="$PWD/target/companion"
        export CMAKE_TOOLCHAIN_FILE="$out/toolchain-$abi.cmake"
        printf 'set(ANDROID_ABI %s)\nset(ANDROID_PLATFORM android-28)\ninclude("%s/build/cmake/android.toolchain.cmake")\n' "$abi" "$ANDROID_NDK_HOME" >"$CMAKE_TOOLCHAIN_FILE"
        export WHISPER_DONT_GENERATE_BINDINGS=1 GGML_OPENMP=OFF GGML_NATIVE=OFF
        cd ..
        cargo ndk --platform 28 -t "$abi" build --locked "${cargo_args[@]}" --bin 3yiddish
        cp "$CARGO_TARGET_DIR/$triple/$cargo_profile/3yiddish" "$work/lib/$abi/lib3yiddish_cli.so"
        runtime=$(find "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" -path "*/sysroot/usr/lib/$triple/libc++_shared.so" -print -quit)
        cp "$runtime" "$work/lib/$abi/libc++_shared.so"
        "$strip" --strip-unneeded "$work/lib/$abi/"*.so
    )
done
if [[ $engine == true ]]; then
    # Data-only package: Android extracts the native companion, no Activity or permissions.
    python3 - "$work/AndroidManifest.xml" <<'PYXML'
import sys
from xml.etree import ElementTree as ET
ns = "http://schemas.android.com/apk/res/android"
ET.register_namespace("android", ns)
a = "{" + ns + "}"
base = ET.parse("android/AndroidManifest.xml").getroot()
manifest = ET.Element("manifest", dict(base.attrib))
manifest.set("package", base.get("package") + ".engine")
manifest.append(base.find("uses-sdk"))
ET.SubElement(manifest, "application", {
    a+"label": "3Yiddish Local Engine", a+"hasCode": "false",
    a+"allowBackup": "false", a+"extractNativeLibs": "true"
})
ET.ElementTree(manifest).write(sys.argv[1], encoding="utf-8")
PYXML
    aapt2 link "${link_args[@]}" -I "$ANDROID_JAR" --manifest "$work/AndroidManifest.xml" -o "$work/app.apk"
else
    python3 android/slint_ime.py "$triple" "$work/SlintAndroidJavaHelper.java"
    javac --release 11 -classpath "$ANDROID_JAR" -d "$work/classes" android/MainActivity.java "$work/SlintAndroidJavaHelper.java"
    d8 --min-api 28 --lib "$ANDROID_JAR" --output "$work" "$work/classes/org/tripleu/yiddish/MainActivity.class" "$work/classes/dev/slint/android/"*.class
    aapt2 compile --dir android/res -o "$work/res.zip"
    aapt2 link "${link_args[@]}" -I "$ANDROID_JAR" --manifest android/AndroidManifest.xml -o "$work/app.apk" "$work/res.zip"
fi
cd "$work"
if [[ $engine == false ]]; then zip -q app.apk classes.dex; fi
zip -9q app.apk lib/*/*.so
zipalign -P 16 4 app.apk aligned.apk
if [[ $profile == release ]]; then
    zipalign -c -P 16 4 aligned.apk
    mkdir -p "$out/$tag"
    mv aligned.apk "$out/$tag/$unsigned"
    echo "$out/$tag/$unsigned"
    exit 0
fi
if [[ $profile == compact ]]; then name+=-Compact; fi
# Public debug key password, generated only for this ignored build directory.
if [ ! -f "$out/debug.jks" ]; then
    keytool -genkeypair -keystore "$out/debug.jks" -alias debug -keyalg RSA -validity 3650 -dname CN=Debug -storepass android -keypass android
fi
apksigner sign --ks "$out/debug.jks" --ks-pass pass:android --out "${name}-debug.apk" aligned.apk
apksigner verify "${name}-debug.apk"
mv -f "${name}-debug.apk.idsig" "$out/"
mv -f "${name}-debug.apk" "$out/"
echo "$out/${name}-debug.apk"
