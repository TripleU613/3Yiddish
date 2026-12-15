// Exact verbatim mirrors of ../../install/app.{sh,ps1} so the Worker can serve
// verified /install-app.{sh,ps1} dynamically from Admin API `app_releases_json`
// in both Vite/Workerd bundles and direct Node.js ESM tests.
// broker/test.mjs verifies these match ../../install/app.{sh,ps1} byte-for-byte.

export const INSTALL_SH = `#!/bin/sh
# The site build embeds only approved GitHub asset metadata. Run as your own user.
install_3yiddish_app() (
  set -eu
  fail() { printf '%s\\n' "$1" >&2; exit 1; }
  [ -z "\${TERMUX_VERSION:-}" ] || fail 'Use the Android APK on this device.'
  case "$(uname -s)" in
    Linux) os=linux; ext=AppImage ;;
    Darwin) os=macos; ext=pkg ;;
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
    dir=\${TMPDIR:-/tmp}
  fi
  work=$(mktemp -d "$dir/.3yiddish.XXXXXXXX")
  trap 'rm -rf "$work"' EXIT
  trap 'exit 1' HUP INT TERM
  file="$work/$name"
  printf 'Downloading %s (%s)\\n' "$name" "$tag"
  curl --proto '=https' --proto-redir '=https' -fLsS --retry 2 --max-filesize "$size" \\
    "https://github.com/TripleU613/3Yiddish/releases/download/$tag/$name" -o "$file"
  [ "$(wc -c < "$file" | tr -d ' ')" = "$size" ] || fail 'Download size mismatch.'
  if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum < "$file")
  else
    actual=$(shasum -a 256 < "$file")
  fi
  [ "\${actual%% *}" = "$hash" ] || fail 'SHA-256 mismatch. Installation cancelled.'
  if [ "$os" = linux ]; then
    chmod 755 "$file"
    mv -f "$file" "$target"
    printf 'Installed. Start with %s\\n' "$target"
  else
    /usr/sbin/spctl -a -t install "$file"
    /usr/bin/open -W "$file"
  fi
)
install_3yiddish_app
`;

export const INSTALL_PS1 = `# Populated by the site build. Keep caller preferences local to this script block.
& {
  $ErrorActionPreference = 'Stop'
  $cpu = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
  $arch = switch ($cpu) {
    'AMD64' { 'x86_64' }
    'ARM64' { 'aarch64' }
    default { throw "Unsupported Windows CPU: $cpu" }
  }
  $name = "3yiddish-app-windows-$arch.msi"
  $assets = @{
    # RELEASE_ASSETS
  }
  $asset = $assets[$name]
  if (!$asset) { throw "No approved Windows package for $arch yet." }
  $dir = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
  New-Item -ItemType Directory -Path $dir | Out-Null
  try {
    $file = Join-Path $dir $name
    $url = "https://github.com/TripleU613/3Yiddish/releases/download/$($asset.tag)/$name"
    Invoke-WebRequest -Uri $url -OutFile $file -UseBasicParsing
    if ((Get-Item -LiteralPath $file).Length -ne $asset.size -or
        (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $asset.hash) {
      throw 'Package verification failed. Installation cancelled.'
    }
    if ((Get-AuthenticodeSignature -FilePath $file).Status -ne 'Valid') { throw 'Invalid MSI signature.' }
    $exe = Join-Path $env:SystemRoot 'System32\\msiexec.exe'
    $run = Start-Process -FilePath $exe -ArgumentList @('/i', ('"' + $file + '"')) -Wait -PassThru
    if ($run.ExitCode -notin @(0, 3010)) { throw "Installer exited with $($run.ExitCode)." }
    if ($run.ExitCode -eq 3010) { Write-Host 'Restart Windows to complete installation.' }
  } finally {
    Remove-Item -LiteralPath $dir -Recurse -Force
  }
}
`;
