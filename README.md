<div align="center">

<img src="assets/readme/logo.png" alt="3Yiddish" width="320" />

<h3>Speak Yiddish. Get it in writing.</h3>

<p>
  Speech-to-text, live captions, speech-to-English, and Yiddish&ndash;English translation<br />
  for Linux, macOS, Windows, Android, and the terminal.
</p>

<p>
  <a href="https://3yiddish.tripleu.org">Website</a> &middot;
  <a href="#get-started">Get started</a> &middot;
  <a href="#shortcuts">Shortcuts</a> &middot;
  <a href="BENCHMARK.md">Benchmarks</a> &middot;
  <a href="LICENSE">License</a>
</p>

<br />

<img src="assets/readme/desktop.png" width="840" alt="3Yiddish desktop app showing Yiddish voice notes, waveforms, and transcripts" />
<br />
<sub>Desktop app &middot; Synthetic sample audio</sub>

</div>

<br />

## Features

| | |
| --- | --- |
| **Transcribe** | Record a voice note or open WAV, MP3, FLAC, OGG/Opus, WebM, or M4A files, including batches. |
| **Live captions &amp; Live Reader** | Follow speech in real time with rolling captions or large, scrollable reader text in Yiddish or English. |
| **Translate** | Turn spoken Yiddish into English, or translate written Yiddish and English in either direction. |
| **Replay, edit &amp; export** | Tap a timed word to jump straight to it, fix words inline, trim silence, and export to TXT, Markdown, SRT, WebVTT, or JSON. |
| **Dictate anywhere** | Hold a hotkey to speak Yiddish directly into any desktop app. |
| **Hosted or on-device** | Run in the cloud with no GPU required, or download a local model inside the app for offline use. You choose the mode; the app never switches on its own. |

<div align="center">
  <br />
  <img src="assets/readme/recording.png" width="680" alt="Recording and waveform review in 3Yiddish" />
  <br />
  <sub>Record, trim silence, and review before sending</sub>
</div>

<br />

## Get started

### Desktop and Android

Download the app from **[3yiddish.tripleu.org](https://3yiddish.tripleu.org)** or **[GitHub Releases](https://github.com/TripleU613/3Yiddish/releases)**.

Android ships as a universal APK plus smaller per-architecture APKs (`arm64-v8a` and `x86_64`). Optional offline models are downloaded inside the app.

To build from source, see [docs/client-ci.md](docs/client-ci.md).

### Terminal (CLI &amp; TUI)

**Linux, macOS, or Termux**

```sh
curl -fsSL https://github.com/TripleU613/3Yiddish/releases/latest/download/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://github.com/TripleU613/3Yiddish/releases/latest/download/install.ps1 | iex
```

<sub><a href="install/install.sh">Inspect install.sh</a> &middot; <a href="install/install.ps1">Inspect install.ps1</a></sub>

```sh
3yiddish                                           # Open the interactive terminal app
3yiddish login                                     # Sign in to your hosted account
3yiddish transcribe --hosted shiur.mp3             # Transcribe a file (omit --hosted for local)
3yiddish transcribe --hosted --speech-en note.wav  # Spoken Yiddish to English
3yiddish translate --hosted yi-en "א גוטן"         # Translate text
3yiddish export transcript.json --format srt -o out.srt
3yiddish dictate                                   # Push-to-talk dictation (default: F9)
3yiddish update                                    # Update the CLI
```

<br />

## Shortcuts

Press `Ctrl+K` or `/` in an empty composer to search any command, mode, or setting.

| Action | Shortcut | Action | Shortcut |
| --- | :---: | --- | :---: |
| Record / stop | `F10` | Command palette | `Ctrl+K` or `/` |
| Live captions | `F11` / `Ctrl+L` | Search sessions | `Ctrl+F` |
| Live Reader | `F9` | Attach audio or JSON | `Ctrl+O` / `Ctrl+V` |
| Play / pause take | `Space` | Edit word inline | `F2` |
| Trim silence | `T` | Export | `Ctrl+E` |
| Send / new line | `Enter` / `Shift+Enter` | Stop / discard | `Esc` |

See [docs/TUI.md](docs/TUI.md) for the full terminal guide and [docs/client-parity.md](docs/client-parity.md) for platform support.

<br />

## Privacy

- Hosted recordings are deleted after processing.
- Enable **Private Note** (or `--private-note`) to avoid saving or sharing a transcript.
- Diagnostics and sharing are separate, off by default, and can be cleared anytime in **Hosted privacy**. On-device mode keeps audio on your machine.

Read the [Privacy Policy](https://3yiddish.tripleu.org/privacy) and [Terms of Use](https://3yiddish.tripleu.org/terms).

<br />

## License

First-party code is licensed under [PolyForm Noncommercial 1.0.0](LICENSE). Contact us before commercial use. Third-party notices and separate model/library terms are listed in [NOTICE](NOTICE).
