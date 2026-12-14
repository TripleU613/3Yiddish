<p align="center"><img src="assets/readme/logo.png" alt="3Yiddish" width="344"></p>

<h3 align="center">Speak Yiddish. Get it in writing.</h3>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="#use-it">Shortcuts</a> ·
  <a href="BENCHMARK.md">Benchmarks</a> ·
  <a href="docs/client-parity.md">Client support</a>
</p>

Record a conversation, transcribe a shiur, or follow along with live captions.
Tap a word to replay it when timing is available. Correct the text and export
a transcript or subtitles.

<p align="center">
  <img src="assets/readme/desktop.png" width="840" alt="3Yiddish desktop with two voice notes and their Yiddish transcripts"><br>
  <sub>Desktop app · Sample conversation with synthetic audio</sub>
</p>

## Get started

| Choose | What you need |
| --- | --- |
| **Hosted** | Sign in with JTech Forums and use credits. Live Captions, Live Reader and draft dictation use this service when selected. |
| **On-device** | A configured local engine and compatible model. Live Captions and Live Reader run locally. |

### Desktop and Android

The native app is in private testing. For a desktop development build, follow
[the source setup](docs/client-ci.md), then build the Hosted app.

```sh
python3 apps/build_desktop.py
```

The script prints the output location. Add `--with-engine` for offline processing or `--debug` for faster development builds. The default desktop package skips the local CLI and model weights.

On Android, install the main APK for Hosted. On-device inference and local CLI tools require the separate 3Yiddish Local Engine APK for the same version. Download models only when you need them.

For Android development, see the [APK build and device checks](docs/client-parity.md#build-locally).
Public AppImage, MSI, PKG and APK links appear on the site only for approved packages.
Frontier v3 — MameLoshn weights are private.

### Terminal

These commands install the **standalone CLI** from the latest accessible CLI release.
If the repository or assets are private, use the source build above.

**Linux, macOS or Termux**

```sh
curl -fsSL https://github.com/TripleU613/3Yiddish/releases/latest/download/install.sh | sh
```

**Windows PowerShell**

```powershell
irm https://github.com/TripleU613/3Yiddish/releases/latest/download/install.ps1 | iex
```

[Inspect the shell installer](install/install.sh) · [Inspect the PowerShell installer](install/install.ps1)

## Use it

```sh
3yiddish
```

Click the mic, say something, then click stop. You can also hold **Space** and release it to review the take. Press **Space** to listen, **T** to trim silence at the edges, **F10** to record again, **Esc** to discard, or **Enter** to send. **F11** toggles continuous live transcription.

![Recording: the bar is your voice](assets/readme/recording.png)

To transcribe an existing recording, click **+**, press **Ctrl+O**, drop the file in, or paste its path. Check the filename and press **Enter** to send. Removing an attachment leaves the original file alone.

Press **Ctrl+K** or **/** in an empty composer for commands or **Ctrl+F** to search saved sessions. [See the keyboard, correction, playback and export guide](docs/TUI.md).

### From a shell

```sh
3yiddish login
3yiddish credits
3yiddish transcribe --hosted shiur.mp3
```

The last command sends audio for paid processing. With a local model configured,
use `3yiddish transcribe shiur.mp3` instead.

Need to inspect, swap, or quantize local models? Use `3yiddish model list`, `3yiddish model use`,
`3yiddish model install`, and `3yiddish model quantize`.

**Type Yiddish anywhere (push-to-talk).** Run `3yiddish dictate`, then hold **F9** in any app
(email, WhatsApp, Word, a forum), speak, and let go: the Yiddish is typed right where your cursor
is. Pick another key with `3yiddish dictate --key CapsLock`. On Linux, add a keyboard shortcut in
your desktop settings; `3yiddish dictate` prints the exact line to paste.

**Local chat** uses a configured chat model. Choose Local chat in the mode menu.
For a local transcription API, run `3yiddish serve` and use
`http://127.0.0.1:8793/v1/audio/transcriptions`.

## Updates

- **App** — Open **Settings → App updates**. Check manually or enable background
  downloads. Review the verified package before installing.
- **Terminal** — Run `3yiddish update` for the CLI or `3yiddish update --app`
  to check the full app package. [See the update flow](docs/client-parity.md#native-app-updates).
- **Local models** — Use `3yiddish model rollback` to restore a previous model.

## Contribute

Choose **Contribute** to correct a short benchmark clip or submit a ZIP for
review. A submission is pending until reviewed. Check credit history for rewards.

## Privacy

Hosted transcription sends your input to the hosted service. Use on-device processing
to keep inference local. Review diagnostics and model sharing separately in Hosted privacy.
Private Note controls retention and sharing. It does not turn a hosted request into local inference.

- Sessions, drafts and audio references are saved locally in `state/sessions/`. Live recording files and exports are separate. [See local storage details](docs/TUI.md#local-storage).

## License and development

First-party code uses [PolyForm Noncommercial 1.0.0](LICENSE). Contact Usher before commercial use. Models, datasets and separately licensed components have their own terms. See [NOTICE](NOTICE).

[License](LICENSE) · [Third-party notices](NOTICE) · [Contributing](CONTRIBUTING.md) · [Website](web/README.md)
