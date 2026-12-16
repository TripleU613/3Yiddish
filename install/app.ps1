# Populated by the site build. Keep caller preferences local to this script block.
& {
  $ErrorActionPreference = 'Stop'
  $ProgressPreference = 'SilentlyContinue'
  $cpu = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
  $arch = switch ($cpu) {
    'AMD64' { 'x86_64' }
    'ARM64' { 'aarch64' }
    default { throw "Unsupported Windows CPU: $cpu" }
  }
  $name = "3yiddish-app-windows-$arch.zip"
  $assets = @{
    # RELEASE_ASSETS
  }
  $asset = $assets[$name]
  if (!$asset) { throw "No approved Windows package for $arch yet." }
  function Move-WithRetry($src, $dst, $label) {
    $moved = $false
    $moveErr = ''
    for ($i = 1; $i -le 10; $i++) {
      try {
        Move-Item -Force -ErrorAction Stop -LiteralPath $src -Destination $dst
        $moved = $true
        break
      } catch {
        $moveErr = $_.Exception.Message
        if ($i -lt 10) { Start-Sleep -Milliseconds 500 }
      }
    }
    if (-not $moved) {
      throw "Could not $label after 10 attempts (file may be in use by 3Yiddish or antivirus): $moveErr"
    }
  }
  $programs = Join-Path $env:LOCALAPPDATA 'Programs'
  New-Item -ItemType Directory -Force -Path $programs | Out-Null
  $dest = Join-Path $programs '3Yiddish'
  $stage = Join-Path $programs ('.3yiddish-stage-' + [guid]::NewGuid().ToString('N'))
  $backup = Join-Path $programs ('.3yiddish-old-' + [guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Force -Path $stage | Out-Null
  try {
    $file = Join-Path $stage $name
    $extract = Join-Path $stage 'extract'
    $url = "https://github.com/TripleU613/3Yiddish/releases/download/$($asset.tag)/$name"
    Write-Host "Downloading $name ($($asset.tag))..."
    Invoke-WebRequest -Uri $url -OutFile $file -UseBasicParsing
    if ((Get-Item -LiteralPath $file).Length -ne $asset.size -or
        (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant() -ne $asset.hash) {
      throw 'Package verification failed. Installation cancelled.'
    }
    Expand-Archive -LiteralPath $file -DestinationPath $extract -Force
    $nested = Join-Path $extract '3Yiddish'
    if (Test-Path -LiteralPath (Join-Path $nested '3yiddish.exe')) {
      $payload = $nested
    } elseif (Test-Path -LiteralPath (Join-Path $extract '3yiddish.exe')) {
      $payload = $extract
    } else {
      throw 'Downloaded archive does not contain 3yiddish.exe.'
    }
    $hadOld = Test-Path -LiteralPath $dest
    if ($hadOld) {
      Move-WithRetry $dest $backup "replace $dest"
    }
    try {
      Move-WithRetry $payload $dest "install into $dest"
    } catch {
      if ($hadOld -and (Test-Path -LiteralPath $backup) -and -not (Test-Path -LiteralPath $dest)) {
        try { Move-WithRetry $backup $dest "restore $dest" } catch { }
      }
      throw
    }
    if ($hadOld -and (Test-Path -LiteralPath $backup)) {
      Remove-Item -LiteralPath $backup -Recurse -Force -ErrorAction SilentlyContinue
    }
    $exe = Join-Path $dest '3yiddish.exe'
    $startMenuDir = [Environment]::GetFolderPath('Programs')
    New-Item -ItemType Directory -Force -Path $startMenuDir | Out-Null
    $lnk = Join-Path $startMenuDir '3Yiddish.lnk'
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($lnk)
    $shortcut.TargetPath = $exe
    $shortcut.WorkingDirectory = $dest
    $shortcut.IconLocation = "$exe,0"
    $shortcut.Description = '3Yiddish'
    $shortcut.Save()
    Write-Host "Installed: $exe"
    Write-Host "Start Menu shortcut: $lnk"
  } finally {
    if (Test-Path -LiteralPath $stage) {
      Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    }
  }
}
