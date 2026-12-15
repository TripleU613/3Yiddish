<div align="center">

<br />

<img src="assets/readme/logo.png" alt="3Yiddish" width="320" />

<h3><strong>Speak Yiddish. Get it in writing — instantly.</strong></h3>

<p>
  Native speech-to-text, live captions, speech-to-English, and bidirectional Yiddish&nbsp;↔&nbsp;English translation<br />
  for <strong>Linux, macOS, Windows, Android, and the terminal</strong> — powered by <strong>Frontier&nbsp;v4</strong>.
</p>

<p>
  <a href="https://3yiddish.tripleu.org">
    <img src="https://img.shields.io/badge/Website-3yiddish.tripleu.org-7aa2f7?style=for-the-badge&labelColor=1a1b26" alt="Website" />
  </a>
  <a href="https://github.com/TripleU613/3Yiddish/releases/latest">
    <img src="https://img.shields.io/github/v/release/TripleU613/3Yiddish?style=for-the-badge&color=f26d7d&labelColor=1a1b26&label=Release" alt="Latest Release" />
  </a>
  <a href="https://jtechforums.org">
    <img src="https://img.shields.io/badge/Sign%20In-JTech%20Forums-9ece6a?style=for-the-badge&labelColor=1a1b26" alt="JTech Forums" />
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-PolyForm%20Noncommercial%201.0-bb9af7?style=for-the-badge&labelColor=1a1b26" alt="License" />
  </a>
</p>

<p>
  <img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20Slint%20%2B%20ggml-1a1b26?style=flat-square&logo=rust&logoColor=f26d7d" alt="Rust + Slint + ggml" />
  <img src="https://img.shields.io/badge/Model-Frontier%20v4%20(Q4__K__M)-1a1b26?style=flat-square&color=1a1b26" alt="Frontier v4" />
  <img src="https://img.shields.io/badge/Platforms-Linux%20·%20macOS%20·%20Windows%20·%20Android%20·%20TUI-1a1b26?style=flat-square" alt="Platforms" />
</p>

<p>
  <a href="#features">Features</a> &nbsp;·&nbsp;
  <a href="#hosted-vs-on-device">Hosted vs. On-Device</a> &nbsp;·&nbsp;
  <a href="#get-started">Get Started</a> &nbsp;·&nbsp;
  <a href="#shortcuts--workflow">Shortcuts</a> &nbsp;·&nbsp;
  <a href="#credits--contributing">Credits</a> &nbsp;·&nbsp;
  <a href="#privacy-by-design">Privacy</a> &nbsp;·&nbsp;
  <a href="#architecture">Architecture</a>
</p>

<br />

<img src="assets/readme/desktop.png" width="880" alt="3Yiddish desktop app showing Yiddish voice notes, interactive waveforms, and RTL transcripts over subtle animated Yiddish letter rain" />
<br />
<sub><em>Native Rust/Slint desktop app — RTL transcripts, clickable waveforms, and per-session drafts (synthetic sample audio).</em></sub>

</div>

<br />

---

## Features

<table>
  <tr>
    <td width="50%" valign="top">
      <h4>🎙️ Transcribe Anything in Yiddish</h4>
      Record a voice note, drop in a shiur (WAV, MP3, FLAC, OGG/Opus, WebM, M4A), or batch-process folders. Built natively for real spoken Heimish Yiddish — not recycled generic speech models.
    </td>
    <td width="50%" valign="top">
      <h4>⚡ Real-Time Live Captions &amp; Live Reader</h4>
      Hit <strong>Live</strong> (or <code>F11</code>) for streaming rolling captions with speculative prefix verification, or hold <strong>Live</strong> for <strong>Live Reader</strong>. Supports live Yiddish STT and live spoken Yiddish&nbsp;→&nbsp;English.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h4>🌐 Speech-to-English &amp; Translation</h4>
      Speak Yiddish and get clean English directly, or type to translate bidirectionally (Yiddish&nbsp;↔&nbsp;English) inside the exact same composer.
    </td>
    <td width="50%" valign="top">
      <h4>🎯 Word-Level Replay, Edit &amp; Export</h4>
      Tap any timed word during playback to seek straight to it. Fix a word inline with <code>F2</code>, trim silence with <code>T</code>, undo with <code>Ctrl+Z</code>, and export to <strong>TXT, Markdown, SRT, WebVTT, or JSON</strong>.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h4>⌨️ Type Yiddish Anywhere</h4>
      Run <code>3yiddish dictate</code>, hold your hotkey (default <code>F9</code>) in any app — email, WhatsApp, Word, or a forum — speak, and release. Your Yiddish lands right at the cursor.
    </td>
    <td width="50%" valign="top">
      <h4>🖥️ One Core, Every Screen</h4>
      Shared Rust core powers the native <strong>Slint</strong> desktop app (Linux, macOS, Windows), <strong>Android</strong> app, full-featured <strong>TUI</strong>, standalone <strong>CLI</strong>, and local OpenAI-compatible HTTP API (<code>127.0.0.1:8793</code>).
    </td>
  </tr>
</table>

<br />

<div align="center">
  <table>
    <tr>
      <td align="center" width="50%">
        <img src="assets/readme/recording.png" alt="Live recording waveform meter in 3Yiddish" />
        <br /><sub><strong>Record &amp; review</strong> — instant waveform capture, silence trim, and zero-clutter compose.</sub>
      </td>
      <td align="center" width="50%">
        <img src="assets/readme/review.png" alt="Contribution clip review and correction view in 3Yiddish" />
        <br /><sub><strong>Review &amp; earn credits</strong> — verify short community clips and improve Yiddish AI for everyone.</sub>
      </td>
    </tr>
  </table>
</div>

<br />

## Hosted vs. On-Device

Run **instant cloud inference** with zero GPU required, or **100% offline** on your own hardware — switch anytime from the Service menu. Never switches silently behind your back.

| | **Hosted** *(Default)* | **On-Device** *(Local)* |
| --- | --- | --- |
| **Model** | **Frontier v4** (`Q4_K_M`, always-warm GPU) | **Frontier v4** (`8.05 GiB` GGUF, single file) |
| **Requirements** | Any device + **JTech Forums** sign-in | 12 GB+ VRAM GPU (CUDA/Vulkan) or CPU + 16 GB RAM |
| **Live Captions &amp; Live Reader** | Sub-second–1s rolling previews via fast path | Full local live streaming |
| **Speech → English &amp; Translate** | Included (`yi` STT, `yi→en` speech, `yi↔en` text) | Local STT + translate + optional local chat model |
| **Weight Access** | Ready immediately — zero download | In-app JTech-gated download (`Range`-resumable, SHA-256 verified) |
| **Privacy** | Zero audio retention; Private Note skips DB storage | Audio never leaves your machine |

<br />

## Get Started

### 1. Desktop &amp; Android App

Visit **[3yiddish.tripleu.org](https://3yiddish.tripleu.org)** for signed packages (`AppImage`, `MSI`, `PKG`, and `APK`) as soon as a release is published, or build directly from source:

```sh
python3 apps/build_desktop.py               # Hosted-first desktop package (lightweight)
python3 apps/build_desktop.py --with-engine # Bundle the offline local CLI engine
```

> **Android:** Install the main **3Yiddish** APK for Hosted mode. Optional offline inference uses the companion **3Yiddish Local Engine** APK of the matching version. See [docs/client-parity.md](docs/client-parity.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

### 2. Terminal CLI &amp; TUI

Install the standalone CLI + interactive terminal UI:

**Linux, macOS, or Termux**
```sh
curl -fsSL https://github.com/TripleU613/3Yiddish/releases/latest/download/install.sh | sh
```

**Windows (PowerShell)**
```powershell
irm https://github.com/TripleU613/3Yiddish/releases/latest/download/install.ps1 | iex
```

<sub><a href="install/install.sh">Inspect install.sh</a> · <a href="install/install.ps1">Inspect install.ps1</a></sub>

### 3. Quick CLI Commands

```sh
# Launch the interactive full-screen TUI (starts in Hosted mode)
3yiddish
3yiddish tui --local                       # Start on your local engine instead

# Sign in with JTech Forums & check balance
3yiddish login
3yiddish credits --history

# Transcribe, translate, or export
3yiddish transcribe --hosted shiur.mp3     # Hosted Frontier v4 STT
3yiddish transcribe --hosted --speech-en note.wav
3yiddish transcribe --hosted --private-note memo.wav
3yiddish translate --hosted yi-en "א גוטן, וואס מאכט איר?"
3yiddish export transcript.json --format srt -o transcript.srt

# Push-to-talk dictation into any desktop app
3yiddish dictate --key F9                  # Or --key CapsLock

# Manage local models & run a local OpenAI-compatible API
3yiddish model list
3yiddish model use <version>
3yiddish serve                             # http://127.0.0.1:8793/v1/audio/transcriptions

# Keep up to date
3yiddish update                            # Update CLI
3yiddish update --app                      # Update verified native desktop app
```

<br />

## Shortcuts &amp; Workflow

Press **`Ctrl+K`** or **`/`** in an empty composer to search every command, mode, or setting.

| Action | Shortcut | Action | Shortcut |
| --- | :---: | --- | :---: |
| Record / stop take | `F10` | Open command palette | `Ctrl+K` or `/` |
| Toggle Live Captions | `F11` / `Ctrl+L` | Search saved sessions | `Ctrl+F` |
| Toggle Live Reader | `F9` | Attach audio / JSON | `Ctrl+O` or `Ctrl+V` |
| Play / pause review take | `Space` | Edit a word inline | `F2` |
| Trim leading/trailing silence | `T` | Export transcript / subtitles | `Ctrl+E` |
| Send / insert newline | `Enter` / `Shift+Enter` | Reload app (keeps state) | `Ctrl+R` |
| Stop request / discard | `Esc` | Quit when idle | `Ctrl+Q` |

See [docs/TUI.md](docs/TUI.md) for the full terminal guide and [docs/client-parity.md](docs/client-parity.md) for the complete command matrix across CLI, TUI, Desktop, and Android.

<br />

## Credits &amp; Contributing

Hosted credits are **free community allowances** tied to your numeric JTech Forums ID — no credit card required.

| | Amount | Notes |
| --- | :---: | --- |
| **Starter Grant — TL0** | `30 cr` | `15 min/day` audio cap (auto-upgrades to `60 min/day` after 3 accepted corrections) |
| **Starter Grant — TL1** | `150 cr` | `60 min/day` audio cap |
| **Starter Grant — TL2+** | `300 cr` | `60 min/day` audio cap |
| **Hosted STT** | `10 cr / min` | Min `5 cr` per file; live finals bill proportionally (`1 cr` min), first 3 previews free |
| **Speech → English** | `15 cr / min` | Min `8 cr` per file; live finals bill proportionally (`1 cr` min) |
| **Text Translation** | `1 cr / 500 chars` | Up to `4,096` chars per request |
| **Opt-In Sharing Cashback** | `+2 cr / min` | Strictly opt-in (off by default, disabled on Private Note) |
| **Clip Correction** | `+15 cr` | Awarded on 2-of-3 consensus (protected by hidden quality canaries) |
| **ZIP Audio Contribution** | `100 – 10,000 cr` | Upload up to `250 MiB` via **Contribute → Choose ZIP**; quarantined, scanned &amp; reviewed |

<br />

## Privacy by Design

3Yiddish is built so your voice notes stay yours:

- **Zero audio retention on Hosted:** Uploaded recordings live in ephemeral storage strictly for inference and are **deleted immediately** on completion, failure, or cancellation (with a 24-hour automatic bucket TTL backstop).
- **RAM-only Live Mode:** Streaming chunks go straight from the edge worker to `/dev/shm` on the GPU worker and are unlinked in `finally:` — never written to R2 or D1.
- **Private Note lock:** Toggle the lock on any recording (or pass `--private-note`) to skip model sharing, skip cashback, and store **no transcript text** in the database (`result_json = NULL`).
- **Separate, default-OFF consents:** Diagnostics and Model Improvement Sharing are completely separate opt-in toggles, both **OFF by default**, and withdrawable anytime (`3yiddish privacy --delete-telemetry` or **Account → Hosted privacy → Clear hosted data**), which purges diagnostics and open shared clips immediately.
- **Minimal identity:** Sign-in uses [JTech Forums](https://jtechforums.org) DiscourseConnect via numeric forum ID. Sessions are stored in your OS keyring, rotate with a 60-second overlap, and can be revoked per-device or everywhere at once.

Read the full [Privacy Policy](https://3yiddish.tripleu.org/privacy) and [Terms of Use](https://3yiddish.tripleu.org/terms).

<br />

## Architecture

```mermaid
flowchart LR
  C["Desktop · Android · TUI · CLI<br/>(Rust + Slint)"] -->|HTTPS / Bearer| W["Cloudflare Worker<br/>3yiddish.tripleu.org"]
  C -.->|On-device| L["Local ggml Engine<br/>CUDA · Vulkan · CPU"]
  W <-->|DiscourseConnect| J["JTech Forums"]
  W <--> D["D1 SQLite<br/>Sessions · Ledger · Jobs"]
  W <--> R["R2 Storage<br/>Ephemeral · Models · Contribute · Quarantine"]
  W -->|"/api/v1/live/chunk & fast STT"| P["Always-Warm GPU Pod<br/>pod_server.py + 3yiddish CUDA"]
  W -->|"Batch / overflow fallback"| S["Runpod Serverless<br/>Scale-to-zero AMPERE_16"]
  W -.->|"HMAC-SHA256 webhooks"| H["Ops Agents / Discord / Slack"]
```

- **Broker &amp; Admin API:** [`broker/README.md`](broker/README.md) — Cloudflare Worker, D1 migrations, double-entry ledger, HMAC-signed R2 model &amp; ZIP routes, agent-ready `/api/v1/admin/*`, and quarantine ZIP scanner (`26` broker tests + `8` scanner tests).
- **GPU Workers:** [`deploy/runpod-worker/README.md`](deploy/runpod-worker/README.md) — `pod_server.py` (priority GPU gate, stale-preview drop, dead-silence short-circuit, timeout/reap hardening) and `handler.py` serverless queue adapter (`9` worker tests).
- **Inference Engine:** `cpp/frontier_ggml.{cpp,h}` — custom `ggml` Frontier v4 runtime with FlashAttention (`ggml_flash_attn_ext`), fused RoPE+SET_ROWS &amp; SwiGLU, GPU-side argmax, persistent bucketed decode graphs, startup graph memory pre-reserve, and bit-exact speculative live prefix verification.
- **Website:** [`web/README.md`](web/README.md) — Vue 3 + Vite static assets served directly from the Worker (`/`, `/rankings`, `/benchmark`, `/privacy`, `/terms`).

### Running Checks Locally

```sh
cd broker && npm test                                                    # Broker Worker (26 suites)
python3 -m unittest discover -s broker/scanner -p 'test_*.py'            # ZIP quarantine scanner
python3 -m unittest discover -s deploy/runpod-worker -p 'test_*.py'      # Runpod GPU worker
python3 apps/check_parity.py                                             # CLI / TUI / Slint parity
cargo test --locked --manifest-path apps/Cargo.toml -p three-yiddish-client --lib
```

<br />

## License

First-party code is licensed under **[PolyForm Noncommercial 1.0.0](LICENSE)** — reach out before commercial use. Models, datasets, and third-party libraries (including Slint and `ggml`) carry their own licenses; see [NOTICE](NOTICE).

<div align="center">
  <br />
  <a href="https://3yiddish.tripleu.org">Website</a> &nbsp;·&nbsp;
  <a href="https://3yiddish.tripleu.org/rankings">Contributors</a> &nbsp;·&nbsp;
  <a href="https://3yiddish.tripleu.org/benchmark">Benchmark</a> &nbsp;·&nbsp;
  <a href="BENCHMARK.md">Benchmark Notes</a> &nbsp;·&nbsp;
  <a href="CONTRIBUTING.md">Contributing</a> &nbsp;·&nbsp;
  <a href="LICENSE">License</a> &nbsp;·&nbsp;
  <a href="NOTICE">Notices</a>
  <br />
</div>
