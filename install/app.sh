#!/bin/sh
# The site build embeds only approved GitHub asset metadata. Run as your own user.
install_3yiddish_app() (
  set -eu
  fail() { printf '%s\n' "$1" >&2; exit 1; }
  [ -z "${TERMUX_VERSION:-}" ] || fail 'Use the Android APK on this device.'
  case "$(uname -s)" in
    Linux) os=linux; ext=AppImage ;;
    Darwin) os=macos; ext=zip ;;
    *) fail 'This installer supports Linux and macOS.' ;;
  esac
  case "$(uname -m)" in
    x86_64) arch=x86_64 ;;
    arm64|aarch64) arch=aarch64 ;;
    *) fail 'Unsupported CPU.' ;;
  esac
  name="3yiddish-app-$os-$arch.$ext"
  case "$name" in
    # RELEASE_ASSETS
    *) fail "No approved package for $os $arch yet." ;;
  esac
  if [ "$os" = linux ]; then
    dir="$HOME/.local/bin"
    mkdir -p "$dir"
    target="$dir/3yiddish-app"
    [ ! -L "$target" ] && [ ! -d "$target" ] || fail "Refusing to replace $target."
  else
    dir="$HOME/Applications"
    mkdir -p "$dir"
    target="$dir/3Yiddish.app"
    [ ! -L "$target" ] || fail "Refusing to replace symlink $target."
  fi
  work=$(mktemp -d "$dir/.3yiddish.XXXXXXXX")
  trap 'rm -rf "$work"' EXIT
  trap 'exit 1' HUP INT TERM
  file="$work/$name"
  printf 'Downloading %s (%s)\n' "$name" "$tag"
  curl --proto '=https' --proto-redir '=https' -fLsS --retry 2 --max-filesize "$size" \
    "https://github.com/TripleU613/3Yiddish/releases/download/$tag/$name" -o "$file"
  [ "$(wc -c < "$file" | tr -d ' ')" = "$size" ] || fail 'Download size mismatch.'
  if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum < "$file")
  else
    actual=$(shasum -a 256 < "$file")
  fi
  [ "${actual%% *}" = "$hash" ] || fail 'SHA-256 mismatch. Installation cancelled.'
  if [ "$os" = linux ]; then
    chmod 755 "$file"
    mv -f "$file" "$target"
    printf 'Installed. Start with %s\n' "$target"
  else
    extract="$work/extract"
    mkdir -p "$extract"
    ditto -x -k "$file" "$extract"
    [ -d "$extract/3Yiddish.app" ] || fail 'Downloaded archive does not contain 3Yiddish.app.'
    backup="$work/3Yiddish.old.app"
    if [ -e "$target" ]; then
      mv "$target" "$backup"
    fi
    if ! mv "$extract/3Yiddish.app" "$target"; then
      if [ -e "$backup" ] && [ ! -e "$target" ]; then
        mv "$backup" "$target" || true
      fi
      fail "Could not install $target."
    fi
    xattr -dr com.apple.quarantine "$target" 2>/dev/null || true
    printf 'Installed. Open %s\n' "$target"
  fi
)
install_3yiddish_app
