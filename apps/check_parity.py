"""Fail on inventory drift or a missing adapter for a shared hosted operation."""
from pathlib import Path
import re
import sys

from macos.bundle import metadata as mac_metadata
from android.version import check as android_version

repo = Path(__file__).resolve().parents[1]


def read(path):
    return (repo / path).read_text(encoding="utf-8")


def body(text, start):
    return text.split(start, 1)[1].split("\n}", 1)[0]


def variants(source):
    return re.findall(r"^[ \t]+([A-Z]\w*)(?=\s|[,(])", source, re.M)


def shared_calls(service):
    # New modules and additional impl blocks must enter the same adapter checks.
    operations = set()
    pattern = rf"^([ \t]*)impl\s+(?:crate::)?{service}\s*\{{(.*?)^\1\}}"
    for path in (repo / "crates/client/src").rglob("*.rs"):
        for _, block in re.findall(pattern, path.read_text(encoding="utf-8"), re.M | re.S):
            operations.update(re.findall(r"^\s*pub\s+async\s+fn\s+(\w+)", block, re.M))
    if not operations:
        sys.exit(f"Cannot find {service} operations in crates/client")
    return operations


command_source = body(read("src/main.rs"), "enum Command {")
commands = set(variants(command_source))
doc = read("docs/client-parity.md")
rows = dict(re.findall(r"^\| (\w+) \| (Wired|Partial|Open) \|", doc, re.M))
errors = []
missing_terminal = []
if ("open_session: Option<PathBuf>" not in command_source
        or "TerminalFile::read(" not in read("src/main.rs")
        or "TerminalFile::parse(" not in read("apps/src/exports.rs")
        or "TerminalFile::read(" not in read("apps/src/exports.rs")
        or ".launch_session(" not in read("apps/src/lib.rs")
        or "history::terminal_copy(" not in read("apps/src/lib.rs")):
    errors.append("Keep --open-session and Slint text-only session exchange wired")
# Compare labels when the terminal uses a separate command palette.
palette_path = repo / "src/tui/palette.rs"
app_palette = read("apps/src/palette.rs")
if '"Correct transcript word"' not in app_palette or "Key.F2" not in read("apps/ui/main.slint"):
    errors.append("Keep word correction accessible by touch and F2")
if not palette_path.is_file():
    missing_terminal.append("command palette (src/tui/palette.rs)")
else:
    commands_menu = palette_path.read_text(encoding="utf-8").partition("pub fn commands(")[2].partition("pub fn search(")[0]
    if not commands_menu:
        errors.append("Review terminal palette inventory after commands() changed")
    for label in re.findall(r'"([A-Z][^"\n]+)"', commands_menu):
        name, _, shortcut = label.partition("   ")
        names = [name.format(ext) for ext in ("TXT", "MD", "SRT", "VTT")] if "{}" in name else [name]
        for title in names:
            # Slint bundles Cousine. Its font picker also accepts the TUI search term.
            if title == "Install font":
                if '("Reading font", "", "Reading font")' not in app_palette or not re.search(r'"Reading font" => "[^"]*\binstall\b', app_palette):
                    errors.append("Keep Install font discoverable in the Slint Reading font picker")
                continue
            if f'"{title}"' not in app_palette or (shortcut and f'"{shortcut}"' not in app_palette):
                errors.append(f"Missing terminal palette command or shortcut in Slint: {title} {shortcut}")

# Compare key handlers as well as labels. A shortcut displayed in Commands
# cannot compensate for dispatching the wrong action in the focused editor.
ui = read("apps/ui/main.slint")
capture_keys = ui.partition("capture-key-pressed(e) => {")[2].partition("\n        VerticalLayout {")[0]
composer_keys = ui.partition("input := TextInput {")[2].partition("key-pressed(e) => {")[2].partition("\n                            }")[0]


def key_routes(source):
    for branch in re.finditer(r'\bif\s+([^{}]+)\{', source):
        depth = 1
        for end in range(branch.end(), len(source)):
            depth += (source[end] == "{") - (source[end] == "}")
            if not depth:
                yield branch.group(1), source[branch.end():end]
                break


routes = list(key_routes(capture_keys)) + list(key_routes(composer_keys))
for shortcut, action in {
    "Ctrl+K": "Commands", "Ctrl+/": "Commands", "Ctrl+O": "Open audio",
    "Ctrl+F": "Sessions", "Ctrl+R": "Refresh app", "Ctrl+E": "Export",
    "Ctrl+Y": "Copy last transcript", "Ctrl+Z": "Undo correction",
    "Ctrl+L": "Live", "Ctrl+Q": "Quit", "Ctrl+J": "Line break",
    "F2": "Correct transcript word", "F9": "Live Reader", "F10": "Record", "F11": "Live",
}.items():
    ctrl, _, key = shortcut.rpartition("+")
    literal = f'"{key.lower()}"' if ctrl else f"Key.{key}"
    if not any(
        f"e.text == {literal}" in condition
        and (not ctrl or "e.modifiers.control" in condition)
        and f'root.command("{action}")' in handler
        for condition, handler in routes
    ):
        errors.append(f"Missing keyboard route from {shortcut} to {action}")
# The regular take and Live own separate stop keys in the terminal.
for command, mode, key in (
    ("Record", "root.live", "Key.F10"),
    ("Live Reader", "root.recording && !root.live", "Key.F9"),
    ("Live", "root.recording && !root.live", "Key.F11"),
    ("Live", "root.recording && !root.live", 'e.modifiers.control && e.text == "l"'),
):
    guarded = False
    for condition, handler in key_routes(capture_keys):
        if key not in condition:
            continue
        if f'root.command("{command}")' in handler:
            break
        if condition.strip().startswith(mode) and handler.strip() == "return accept;":
            guarded = True
    if not guarded:
        errors.append(f"Keep {key} from stopping the other capture mode")

transport = next((body for condition, body in routes
                  if "Transport.playing && e.modifiers.alt" in condition), "")
for key, action in {
    '"p"': "Pause", '"b"': "Loop", '"s"': "Speed",
    "Key.LeftArrow": "Back", "Key.RightArrow": "Forward",
}.items():
    if not any(f"e.text == {key}" in condition and f'Transport.control("{action}"' in body
               for condition, body in key_routes(transport)):
        errors.append(f"Missing Alt playback shortcut for {action}")
    suffix = {"Key.LeftArrow": "←", "Key.RightArrow": "→"}.get(key, key.strip('"').upper())
    if not re.search(rf'"Alt\+{suffix}",\s*"{action}"', app_palette):
        errors.append(f"Commands must list Alt+{suffix} for {action}")
if not all(part in composer_keys for part in ("Key.Return", "!e.modifiers.shift", "!e.modifiers.alt", 'root.command("Send")')):
    errors.append("Keep Enter to send and Shift/Alt+Enter to insert a line break")

# Only this server protocol is outside the interactive product. Hidden user
# tools such as Score and Eval still require a working client adapter.
backend = commands & {"WorkerStdio"}
if backend:
    if not re.search(r"^    #\[command\(hide = true\)\]\s+WorkerStdio\s*\{", command_source, re.M):
        errors.append("Review WorkerStdio parity before making the server process public")
    if "| WorkerStdio | Backend |" not in doc:
        errors.append("Document the WorkerStdio backend boundary in docs/client-parity.md")
for folder, suffix in (("apps/src", "*.rs"), ("apps/ui", "*.slint")):
    for path in (repo / folder).rglob(suffix):
        if re.search(r"worker[-_]?stdio", path.read_text(encoding="utf-8"), re.I):
            errors.append(f"Keep the server worker out of {path.relative_to(repo)}")
commands -= backend
if commands != rows.keys():
    errors.append(f"Update docs/client-parity.md for {sorted(commands ^ rows.keys())}")
client = read("crates/client/src/lib.rs")
operations = shared_calls("Hosted")
for path in ("src/hosted.rs", "src/tui/hub.rs", "apps/src/lib.rs"):
    adapter = read(path)
    if path == "src/tui/hub.rs":
        adapter += read("src/tui/hub/account.rs")
    if path == "apps/src/lib.rs":
        adapter += read("apps/src/devices.rs") + read("apps/src/balance.rs")
    for field in ("entry.date()", "entry.label()", "entry.change()", "entry.balance_label()", "format_credits"):
        if field not in adapter:
            errors.append(f"{path} must use the shared ledger display for {field}")
    for op in operations:
        if op == "credits" and path == "apps/src/lib.rs":
            # Slint only uses credits through the shared ledger fallback.
            ledger = client.partition("pub async fn ledger(")[2].split("\n    }", 1)[0]
            if ".ledger(" not in adapter or "self.credits().await?" not in ledger:
                errors.append("Slint needs ledger access and the shared credit balance fallback")
            continue
        if not re.search(rf"\.\s*{op}\s*\(", adapter):
            errors.append(f"{path} needs Hosted::{op}")
    login = "desktop::tui_login(" if path == "src/tui/hub.rs" else "desktop::login("
    if login not in adapter or "desktop::forget(" not in adapter:
        errors.append(f"{path} must use shared desktop login and logout")
    if "yiddish.tripleu.org/api" in adapter:
        errors.append(f"Move Worker calls out of {path} into crates/client")
# A standalone command or an unused adapter cannot substitute for TUI routing.
for path, hooks in {
    "src/tui.rs": ("LiveHost::selected(", "h.chunk(", "hub.init(", "hub::input(", "hub::submit(", "hub::poll(", "hub::cancel("),
    "src/tui/palette.rs": ("hub::commands(", "hub::choose("),
    "src/tui/voice.rs": ("hub::dictate(",),
    "apps/src/lib.rs": ("client::dictate_audio(", "recording.hosted =", "self.balance.invalidate()"),
    "src/tui/hub.rs": ("client::dictate_audio(", "is_private()", "batch::handle(", "with_job_notice("),
}.items():
    for hook in hooks:
        if hook not in read(path):
            errors.append(f"{path} is missing interactive routing through {hook}")
for path in ("src/hosted.rs", "src/tui/hub.rs", "apps/src/lib.rs", "apps/src/batch.rs"):
    for operation in (["transcribe"] if path == "src/hosted.rs" else ["transcribe", "local_transcript"]):
        if not re.search(rf"\b{operation}\([^;]*?\bprivate_note\s*,?\s*\)", read(path)):
            errors.append(f"{path} must pass the Private Note lock to {operation}")
local = shared_calls("LocalService")
for path in ("src/main.rs", "src/tui.rs", "apps/src/lib.rs"):
    adapter = read(path)
    if path == "src/tui.rs":
        adapter += read("src/tui/hub/tools.rs")
    if "score::transcripts(" not in adapter:
        errors.append(f"{path} needs the shared transcript scorer")
    if path == "apps/src/lib.rs":
        for flow in (path, "apps/src/batch.rs"):
            if "companion::local_transcript(" not in read(flow):
                errors.append(f"{flow} needs the consent-aware local transcription flow")
        adapter += read("crates/client/src/companion.rs").split("pub async fn local_transcript(", 1)[-1]
    for op in local:
        if not re.search(rf"\.\s*{op}\s*\(", adapter):
            errors.append(f"{path} needs LocalService::{op}")
for path, adapter in (("src/tui/voice.rs", "level_peaks"), ("apps/src/audio.rs", "voice_peaks")):
    if f"playback::{adapter}" not in read(path):
        errors.append(f"{path} must use the shared voice waveform calculation")
    if "playback::seek_target(" not in read(path):
        errors.append(f"{path} must use the shared seek calculation")
    # The legacy terminal has no playback shortcuts or review module.
    source = read(path)
    if path == "src/tui/voice.rs" and "fn shortcut(" not in source:
        missing_terminal.append("playback shortcuts (src/tui/voice.rs)")
    else:
        for operation in ("playback::skip(", "playback::next_rate(", ".region.mark(", ".region.restart("):
            if operation not in source:
                errors.append(f"{path} must use shared playback control {operation}")
if "fn shortcut(" in read("src/tui/voice.rs") and "fn set_speed(" not in read("src/audio.rs"):
    errors.append("Terminal playback shortcuts need Playback::set_speed in src/audio.rs")
if "playback::speech_range(" not in read("apps/src/audio.rs"):
    errors.append("Slint review must use shared speech trimming")
review = repo / "src/tui/review.rs"
if not review.is_file():
    missing_terminal.append("speech trimming (src/tui/review.rs)")
elif "playback::speech_range_f32(" not in review.read_text(encoding="utf-8"):
    errors.append("Terminal review must use shared speech trimming")
for path in ("src/tui/voice.rs", "src/art.rs"):
    if "playback::bar_peak(" not in read(path):
        errors.append(f"{path} must preserve peaks in narrow waveforms")
for path in ("src/main.rs", "apps/src/exports.rs"):
    adapter = read(path)
    if not all(f"export::{fn}(" in adapter for fn in ("parse", "render")):
        errors.append(f"{path} must use the shared transcript converter")
for path in ("src/main.rs", "apps/src/lib.rs"):
    if "font::cousine(" not in read(path):
        errors.append(f"{path} must use the shared reading font preference")
for path in ("src/update.rs", "apps/src/updates.rs", "apps/src/auto_update.rs"):
    source = read(path)
    if "updates::check()" not in source or ".download(" not in source:
        errors.append(f"{path} must use the shared app release check and download")
versions = [re.search(r'^version = "([^"]+)"', read(path), re.M).group(1)
            for path in ("Cargo.toml", "crates/client/Cargo.toml", "apps/Cargo.toml")]
versions.append(re.search(r'android:versionName="([^"]+)"',
                          read("apps/android/AndroidManifest.xml")).group(1))
mac = mac_metadata()
versions.extend((mac["CFBundleShortVersionString"], mac["CFBundleVersion"]))
if mac["CFBundleExecutable"] != "3yiddish" or not mac.get("NSMicrophoneUsageDescription", "").strip():
    errors.append("Keep the Mac launcher and microphone purpose in the app bundle")
if len(set(versions)) != 1:
    errors.append(f"Keep CLI, app, client, Android and macOS versions together: {versions}")
try:
    android_version("v" + versions[0])
except ValueError as exc:
    errors.append(str(exc))
dictation = read("crates/client/src/dictation.rs")
if not all(needle in dictation for needle in ('"dictate", "--managed"', '"--key"', 'self.child.kill()')):
    errors.append("Keep desktop dictation tied to the app-owned CLI process")
if "Helper::start(" not in read("apps/src/dictation.rs") or "dictate::run_managed(" not in read("src/main.rs"):
    errors.append("Keep dictation wired in the CLI and desktop app")
if "Dictate into draft" not in read("apps/src/lib.rs"):
    errors.append("Keep draft dictation available on Android and desktop")
tools = read("apps/src/tools.rs")
conversion = read("apps/src/quantize.rs")
model_actions = variants(body(read("src/main.rs"), "enum ModelAction {"))
if not model_actions or '"Quantize GGUF"' not in tools:
    errors.append("Check the CLI model action inventory and Slint conversion menu")
for flag in ("--preset", "--imatrix"):
    if f'"{flag}"' not in conversion:
        errors.append(f"Slint model conversion needs {flag}")
for command, actions in {
    "model": " ".join(action.lower() for action in model_actions),
    "share": "status on off now include-app",
    "playground": "status on off",
}.items():
    for action in actions.split():
        if action in ("use", "remove"):
            present = f'"{action}"' in tools
        else:
            adapter = conversion if action == "quantize" else tools
            present = f'["{command}", "{action}"]' in adapter
        if not present:
            errors.append(f"Slint needs the companion action {command} {action}")
for flag in ("--name", "--label", "--vad"):
    if f'"{flag}"' not in tools:
        errors.append(f"Slint model installation needs {flag}")
if "TERMINAL_SHARING" not in tools or "TERMINAL_SHARING as WHAT" not in read("src/share.rs"):
    errors.append("Use the shared terminal consent text in both clients")
if ".with_previews(" not in read("apps/src/lib.rs") or "application/x-ndjson" not in client:
    errors.append("Keep incremental chat and transcription enabled for local Send")
# A consumer can pass its preview tests against a synthetic server while
# the bundled companion still returns only final JSON. Check both ends.
for path, markers in {
    "crates/client/src/lib.rs": ('"application/x-ndjson"', 'frame["preview"]'),
    "src/tui/stream.rs": ("feed.take()", "Update::Preview("),
    "src/tui.rs": (".with_previews(", "stream::relay("),
    "src/service.rs": ("mod progress;", "app.chat_progress(", "app.transcribe_progress("),
    "src/service/progress.rs": ('"application/x-ndjson"', '"preview"'),
    "src/service/chat.rs": ("progress::partial(",),
    "src/service/speech.rs": ("engine.transcribe_progress(", "progress::partial("),
}.items():
    source = read(path) if (repo / path).is_file() else ""
    if not all(marker in source for marker in markers):
        missing_terminal.append(f"incremental responses ({path})")
capture = "".join(read("apps/src/capture.rs").split())
if "src/tui/live.rs" not in read("apps/src/lib.rs") or not all(
    call in capture for call in ("live.push_pcm(", "live.take_next_chunk(", "live.record_result(")
):
    errors.append("Use the terminal live segmenter for rolling captions and reader previews")
book = read("apps/src/playground.rs") + read("apps/src/lib.rs")
controller = read("crates/client/src/playground.rs")
consent = re.search(r'pub const CONSENT: &str = "(\d+)";', read("src/phone.rs"))
if not consent:
    errors.append("Check the current Playground consent version")
else:
    version = consent.group(1)
    for action in ("enrollment", f"accept-v{version}"):
        if f'["playground", "{action}"]' not in book or f'"{action}"' not in read("src/main.rs"):
            errors.append(f"Review Playground terms and update both clients for {action}")
    if f'"required-{version}"' not in book:
        errors.append("Update the Slint consent prompt when the terminal terms change")
for action in ("State", "Idea", "Record", "Review", "Remove", "Audio", "Send"):
    if any(f"Request::{action}" not in source for source in (book, controller)):
        errors.append(f"Missing local Playground action {action}")
if "freebench/review.rs" not in book or "review::check(" not in book or "review::apply(" not in book:
    errors.append("Keep Playground review validation and corrections shared with the CLI")
phone = read("apps/src/pairing.rs")
for action in ("Status", "Open", "Unpair", "Pause"):
    if f"Action::{action}" not in phone + tools:
        errors.append(f"Missing local phone pairing operation {action}")
for path in ("apps/src/pairing.rs", "src/tui/pair.rs"):
    if not all(f"pairing::{fn}(" in read(path) for fn in ("count", "transport")):
        errors.append(f"{path} needs shared phone status labels")
evaluation = read("apps/src/evaluation.rs")
for arg in ('"eval"', '"--suite"', '"--scales=', '"--output"', '"--config"'):
    if arg not in evaluation:
        errors.append(f"Slint chat evaluation needs {arg}")
if '"Chat evaluation"' not in tools or "schmooze-suite.toml" not in evaluation:
    errors.append("Keep the CLI chat suite accessible in Local tools")
bench = read("apps/src/bench.rs")
for flag in ("--model", "--vad", "--compute", "--summary"):
    if f'"{flag}"' not in bench:
        errors.append(f"Slint benchmark needs {flag}")
if 'cmd.arg("bench")' not in bench or '"Offline benchmark"' not in tools:
    errors.append("Wire the offline benchmark to the packaged CLI")
if missing_terminal:
    print("Missing terminal adapters:", ", ".join(missing_terminal), file=sys.stderr)
    if rows.get("Tui") == "Wired":
        errors.append("Tui cannot be Wired while terminal adapters are missing")
if errors:
    sys.exit("\n".join(errors))
gaps = [cmd for cmd, status in rows.items() if status != "Wired"]
print(f"Client commands: {len(rows)}, backend processes: {len(backend)}, {len(operations)} hosted calls in CLI, TUI and Slint, {len(local)} local calls in all three.")
print("Incomplete parity:", ", ".join(gaps) or "none recorded")
if "--strict" in sys.argv and gaps:
    sys.exit("Resolve parity gaps before release.")
