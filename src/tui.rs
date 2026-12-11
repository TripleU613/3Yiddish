//! The app's screen: one chat of recordings and their transcripts. The speech model stays
//! behind the local HTTP service.
use anyhow::{Context, Result, bail};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::mpsc;
mod clipboard;
mod draw;
mod graphics;
mod live;
mod pair;
mod playground;
mod score;
#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests;
mod voice;

pub use score::errors;

use crate::font::termux;
use clipboard::{attach_text, clipboard_text, copy_text, paste_clipboard, pick_file};
use draw::draw_plain;
use graphics::{
    Corner, NERD, THEME_ACCENT, THEME_RECORD, art_columns, bar_ends, button_columns, clamp_u8,
    corner, draw_rain, init_graphics, mode_icon, model_icon, nerd_font, noise, outline,
    outline_box, outline_controls, pill_caps, pixel_art, pixel_cell, plate, plate_ends,
    quiet_stderr, round_theme, sat_u16, slim_round, square, started, surface, surface_rgb,
    theme_rgb,
};
#[cfg(test)]
use graphics::{GRAPHICS, Graphics, NERD_FOR_TEST, PHONE_LOOK, names_nerd_font};
#[cfg(unix)]
#[cfg(test)]
use graphics::{parse_theme, read_reply};
use pair::{draw_pair, paired, phone_button};
#[cfg(test)]
use pair::{qr_lines, qr_modules};
use playground::{Page, PlayClick, ShareCard};
use score::{clean, visual};
use voice::{
    PEAKS, VOICE_WIDTH, Voice, VoicePlay, bar, clock, draw_voice, finish_recording, peaks,
    save_take, thinking, voice_seek, voice_spans, voice_toggle,
};
enum Update {
    Status(Value),
    /// A transcript (or, in chat, the reply) from the service, or why there is none.
    Done(Result<Value, String>),
    /// Chat: what the service heard in the recording just sent, shown as the user's words.
    Heard(String),
    /// Newer app release / newer (or first) model found by the background check.
    Available(Option<String>, Option<String>),
    /// Progress or result of an app/model update, shown as the notice line.
    Upgrade(String, bool),
    /// The models that can be picked (published or on disk), found in the background.
    Catalog(Vec<crate::model::Listing>),
    /// A download under way: what it is, bytes done and bytes in all.
    Progress(String, u64, u64),
    /// How much chat takes to download here, found in the background.
    ChatSize(Option<u64>),
    /// Chat finished downloading: the app moves to it.
    ChatReady,
    /// An audio file chosen with the attach button (None: cancelled or no picker).
    Picked(Option<String>),
    /// A finished take: its file, length in seconds and loudness over time (for the voice
    /// note's wave where the microphone gave no live level), or why it failed.
    Recorded(PathBuf, Result<(f32, Vec<f32>), String>),
    /// A download that did not finish: its button comes back, to try again (the model's
    /// label, or None for the font).
    Again(Option<String>),
    /// A one-line alert found out in the background.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    Notice(String),
    /// The service's answer to an engine switch: its new `compute` object.
    Compute(Result<Value, String>),
    /// The phone pairing as the service tells it; `true` when it answers a Pair or Unpair
    /// click (the rest are the regular look every second).
    Pair(Result<Value, String>, bool),
    /// The service answered a playground request.
    Play(playground::Answer),
    /// A live-mode rolling preview or finalized utterance transcript, with timing.
    LiveChunk {
        generation: u64,
        kind: live::LiveChunkKind,
        result: Result<Value, String>,
        audio_ms: u64,
        took_ms: u64,
    },
}
/// Columns the wave takes in a voice note, and how many loudness values are kept for it.
/// Two Spaces closer together than this are a held key repeating, not two taps.
const SPACE_REPEAT_MS: u128 = 150;
/// A held Space counts as released once its repeats have stopped for this long.
const SPACE_RELEASE_MS: u128 = 250;
#[cfg(not(target_os = "android"))]
type Clip = arboard::Clipboard;
#[cfg(target_os = "android")]
type Clip = ();
#[derive(Default)]
struct Screen {
    /// This session's messages, newest last; `true` marks what the user sent (a file name,
    /// a recording), `false` a transcript.
    plain_log: Vec<(bool, String)>,
    /// Sent recordings and files, by their place in `plain_log`: shown as voice notes.
    voices: std::collections::HashMap<usize, Voice>,
    /// Chatting (true) or writing down what is said (false). The messages, voice notes and
    /// draft of the one not showing wait in `other_*`.
    chat: bool,
    other_log: Vec<(bool, String)>,
    other_voices: std::collections::HashMap<usize, Voice>,
    other_input: String,
    /// The voice note being listened to.
    voice_play: Option<VoicePlay>,
    /// Microphone loudness over the current recording, one value per screen refresh.
    levels: Vec<f32>,
    rec_started: Option<std::time::Instant>,
    /// Space to talk: the last Space seen, whether a hold (a run of repeats) is under way, and
    /// a lone Space that is either a tap to stop or the start of that run.
    space_last: Option<std::time::Instant>,
    space_hold: bool,
    space_tap: Option<std::time::Instant>,
    /// Demo mode's pretend recording.
    demo_rec: Option<std::time::Instant>,
    /// The response just copied by a click, for a moment of feedback.
    copied: Option<(usize, std::time::Instant)>,
    /// The notice on screen and when it appeared, so it can clear by itself.
    notice_since: Option<(String, std::time::Instant)>,
    /// Kept alive so copied text stays on the clipboard (Linux drops it with the owner).
    #[cfg_attr(target_os = "android", allow(dead_code))]
    clipboard: Option<Clip>,
    input: String,
    status: Option<Value>,
    /// The engine (true: GPU) a click asked for, shown at once while the service switches.
    compute_switch: Option<bool>,
    /// Demo mode's pretend engine, for a service that does not report one.
    demo_gpu: Option<bool>,
    /// Updates found at startup (app version, model label) and whether one is running.
    app_update: Option<String>,
    model_update: Option<String>,
    /// The active model's name, when there is more than one to pick and a click can switch.
    model_switch: Option<String>,
    /// The models that can be picked: published, or on disk.
    catalog: Vec<crate::model::Listing>,
    /// The question to download the model at this place in `catalog`.
    model_card: Option<usize>,
    /// A download under way: what it is, bytes done and bytes in all.
    progress: Option<(String, u64, u64)>,
    /// How much chat takes to download here (None: not known, or chat does not run here).
    chat_size: Option<u64>,
    /// The question to download chat.
    chat_card: bool,
    /// Termux with the phone's own font: offer the font in which Yiddish letters read well.
    font_offer: bool,
    upgrading: bool,
    /// A new version was just put in place: the refresh button is for starting it.
    restart_due: bool,
    /// The playground is switched on here (`3yiddish playground on`): Pair phone shows.
    playground: bool,
    /// The phone pairing as the service last told it.
    pair: Option<Value>,
    /// The pairing view (QR code, address) is open in place of the chat.
    pair_view: bool,
    /// A Pair or Unpair click is on its way to the service.
    pair_busy: bool,
    /// A key press asked for by a click, handled like the key itself.
    pending_key: Option<KeyCode>,
    busy: bool,
    notice: String,
    playback: Option<crate::audio::Playback>,
    recording: Option<crate::audio::Recorder>,
    recording_path: Option<PathBuf>,
    /// Active continuous Live transcription session, if turned on.
    live: Option<live::LiveSession>,
    /// Monotonically increases each time Live starts or stops so stale replies are dropped.
    live_generation: u64,
    /// The playground's screens (where it is switched on).
    play: playground::Play,
    /// Sharing is on here: the heart in the top bar is full, and Contribute can stop it.
    sharing: bool,
    /// The sharing card is showing: the first-run question, or the chip's card.
    share_card: Option<ShareCard>,
}
/// What Refresh carries over to the new program: the chat and what is being typed. Every
/// field is optional, and unknown ones are ignored, so a file written by an older version
/// (which had more to carry) still opens.
#[derive(Default, Serialize, Deserialize)]
struct Resume {
    #[serde(default)]
    input: String,
    /// The chat: (sent by the user, text) for each message.
    #[serde(default)]
    plain_log: Vec<(bool, String)>,
    /// Its voice notes: (message number, file, seconds, wave).
    #[serde(default)]
    voices: Vec<(usize, PathBuf, f32, Vec<u8>)>,
    /// The pairing view was open.
    #[serde(default)]
    pair_view: bool,
    /// The playground was showing (true) or the chat (false); none from a version without
    /// it, or where the playground is off: the playground then opens first.
    #[serde(default)]
    playground_view: Option<bool>,
    /// Chat was showing, and the messages and draft of the side that was not.
    #[serde(default)]
    chat: bool,
    #[serde(default)]
    other_log: Vec<(bool, String)>,
    #[serde(default)]
    other_input: String,
}
impl Resume {
    fn capture(s: &Screen) -> Self {
        Self {
            pair_view: s.pair_view,
            playground_view: s.playground.then_some(s.play.view),
            input: s.input.clone(),
            plain_log: s.plain_log.clone(),
            chat: s.chat,
            // Without its voice notes: a recording that was sent shows as its text only.
            other_log: s
                .other_log
                .iter()
                .filter(|(_, text)| !text.is_empty())
                .cloned()
                .collect(),
            other_input: s.other_input.clone(),
            // The chat's voice notes only (a playground take is fetched again).
            voices: s
                .voices
                .iter()
                .filter(|(index, _)| **index < s.plain_log.len())
                .map(|(index, v)| (*index, v.path.clone(), v.seconds, v.peaks.clone()))
                .collect(),
        }
    }
    fn apply(self, s: &mut Screen) {
        s.pair_view = self.pair_view;
        s.input = self.input;
        s.plain_log = self.plain_log;
        s.chat = self.chat;
        s.other_log = self.other_log;
        s.other_input = self.other_input;
        s.voices = self
            .voices
            .into_iter()
            .map(|(index, path, seconds, peaks)| {
                (
                    index,
                    Voice {
                        path,
                        seconds,
                        peaks,
                    },
                )
            })
            .collect();
    }
    fn save(&self) -> Result<PathBuf> {
        use std::io::Write;
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > 8 * 1024 * 1024 {
            bail!("Workspace is too large to refresh safely");
        }
        let path =
            std::env::temp_dir().join(format!("3yiddish-refresh-{}.json", uuid::Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        if let Err(error) = file.write_all(&bytes) {
            let _ = std::fs::remove_file(&path);
            return Err(error.into());
        }
        Ok(path)
    }
}
struct Exit {
    refresh: Option<PathBuf>,
}
fn reload(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::{ffi::OsStrExt, process::CommandExt};
        // install replaces the binary inode; Linux marks the running path deleted.
        let current = std::env::current_exe()?;
        let bytes = current.as_os_str().as_bytes();
        let binary = Path::new(std::ffi::OsStr::from_bytes(
            bytes.strip_suffix(b" (deleted)").unwrap_or(bytes),
        ));
        let error = std::process::Command::new(binary)
            .args(std::env::args_os().skip(1))
            .env("THREE_YIDDISH_TUI_RESUME", path)
            .exec();
        Err(error).context("Cannot refresh the TUI executable")
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        bail!("In-place refresh currently requires Unix");
    }
}
struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = crossterm::execute!(
            std::io::stdout(),
            DisableMouseCapture,
            DisableBracketedPaste
        );
        // Closing with a click or a tap: the button's release is still on its way, and
        // would be typed into the shell as stray characters. Take in what arrives shortly.
        let until = std::time::Instant::now() + Duration::from_millis(250);
        while std::time::Instant::now() < until {
            if event::poll(Duration::from_millis(60)).unwrap_or(false) {
                let _ = event::read();
            }
        }
        ratatui::restore();
    }
}
async fn json_response(response: reqwest::Response) -> Result<Value> {
    let code = response.status();
    let value: Value = response.json().await.context("Invalid service response")?;
    if !code.is_success() {
        bail!(
            "HTTP {code}: {}",
            value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("Request failed")
        );
    }
    Ok(value)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Click {
    Key(KeyCode),
    /// Open the pairing view (and pair, when no phone is paired yet).
    Pair,
    /// Leave the pairing view.
    PairBack,
    Unpair,
    Record,
    /// Toggle continuous Live transcription mode.
    Live,
    UpdateApp,
    UpdateModel,
    /// Use the next model (asking to download it first when it is not here).
    SwitchModel,
    /// Download the model at this place in the list, from its question.
    GetModel(usize),
    /// Leave the download question.
    ModelNotNow,
    /// Download chat, from its question.
    GetChat,
    /// Chat, or write down what is said.
    Mode,
    GetFont,
    Compute,
    Attach,
    CopyAt(usize),
    VoiceToggle(usize),
    /// Jump to this many thousandths of the way through.
    VoiceSeek(usize, u16),
    /// Something on the playground's screens.
    Play(PlayClick),
}
/// Which engine runs the speech model, and whether there is a graphics card to switch to:
/// (on the GPU, GPU available). None when the service does not say (an older one).
fn compute(state: &Screen) -> Option<(bool, bool)> {
    let told = state.status.as_ref().and_then(|status| {
        let compute = status.get("compute")?;
        Some((
            compute["mode"].as_str()? == "gpu",
            compute["gpu_available"].as_bool()?,
        ))
    });
    let (gpu, available) = told.or(state.demo_gpu.map(|gpu| (gpu, true)))?;
    Some((state.compute_switch.unwrap_or(gpu), available))
}
/// A click on the engine chip: the other engine shows at once, and is returned for the
/// service to switch to. Nothing happens while a switch is under way or without a GPU. Demo
/// mode's pretend engine just flips.
fn switch_compute(state: &mut Screen) -> Option<bool> {
    let (gpu, available) = compute(state)?;
    if !available || state.compute_switch.is_some() {
        return None;
    }
    let told = state
        .status
        .as_ref()
        .is_some_and(|status| status.get("compute").is_some());
    if !told {
        state.demo_gpu = Some(!gpu);
        return None;
    }
    state.compute_switch = Some(!gpu);
    Some(!gpu)
}
/// The active model's name for the switch chip; None with fewer than two models installed.
/// The name of the model in use, when there is more than one to pick from (on disk or
/// published): then the model button shows it.
fn model_switch_label(catalog: &[crate::model::Listing]) -> Option<String> {
    let root = crate::paths::models();
    let all = crate::model::installed(&root);
    let now = crate::model::current(&root)?.0;
    let choices = catalog.len().max(all.len());
    (choices > 1).then(|| {
        all.into_iter()
            .find(|(v, _)| *v == now)
            .map(|(_, label)| label)
    })?
}
#[derive(Clone, Copy)]
struct Hit {
    area: Rect,
    action: Click,
}
fn hit_at(hits: &[Hit], x: u16, y: u16) -> Option<Click> {
    hits.iter()
        .find(|h| h.area.contains((x, y).into()))
        .map(|h| h.action)
}
type Control<'a> = (&'a str, Click, bool);
/// Work for the service: a recording or file to write down, or a chat turn.
enum Job {
    Transcribe(PathBuf),
    /// A live utterance piece (rolling preview or finalized) to transcribe in memory.
    LiveChunk {
        generation: u64,
        kind: live::LiveChunkKind,
        pcm: Vec<f32>,
    },
    /// The chat so far (sent by the user, text), ending in what the user just typed; or, with
    /// `audio`, in what that recording says once it is written down.
    Chat {
        log: Vec<(bool, String)>,
        audio: Option<PathBuf>,
    },
}
/// One chat turn: the recording (if any) is written down first, then the whole chat goes to
/// the service's chat model. Returns the reply as `{"text": ...}`.
async fn chat(
    client: &reqwest::Client,
    base: &str,
    mut log: Vec<(bool, String)>,
    audio: Option<&Path>,
    heard: &mpsc::UnboundedSender<Update>,
) -> Result<Value> {
    if let Some(path) = audio {
        let said = transcribe(client, base, path).await?["text"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if said.is_empty() {
            bail!("Could not hear anything.");
        }
        let _ = heard.send(Update::Heard(said.clone()));
        log.push((true, said));
    }
    // The last turns only: what a small model can keep in mind.
    let from = log.len().saturating_sub(12);
    let from = (from..log.len()).find(|&i| log[i].0).unwrap_or(from);
    let messages: Vec<Value> = log[from..]
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(user, text)| json!({"role": if *user { "user" } else { "assistant" }, "content": text}))
        .collect();
    let answer = json_response(
        client
            .post(format!("{base}/v1/chat/completions"))
            .json(&json!({"messages": messages}))
            .send()
            .await?,
    )
    .await?;
    let reply = answer
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .context("No reply")?;
    Ok(json!({"text": reply}))
}
/// "Downloading our Whisper-based model ▕██████░░░░░░░░░░▏ 37%".
fn progress_bar(what: &str, done: u64, total: u64) -> String {
    let share = (done as f64 / total.max(1) as f64).clamp(0.0, 1.0);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "share is clamped to 0.0..=1.0 so scaled bar counts fit usize and u32"
    )]
    let (filled, pct) = ((share * 16.0).round() as usize, (share * 100.0) as u32);
    format!(
        "Downloading {what} ▕{}{}▏ {pct}%",
        "█".repeat(filled),
        "░".repeat(16 - filled),
    )
}
/// What there is to get, most needed first, with the words the bar shows for it: the first
/// model (nothing works without it), a new version of the app, a newer model, the font.
/// Nothing while one is on its way, or once a new version waits for Refresh to start it.
fn offer(state: &Screen) -> Option<(Click, &'static str)> {
    if state.upgrading || state.restart_due {
        return None;
    }
    let model = state.model_update.as_deref();
    if model == Some("first") {
        Some((Click::UpdateModel, "Click the arrow to get the model."))
    } else if state.app_update.is_some() {
        Some((Click::UpdateApp, "New version: click the arrow."))
    } else if model.is_some() {
        Some((Click::UpdateModel, "New model: click the arrow."))
    } else if state.font_offer {
        Some((Click::GetFont, "Click the arrow for a better font."))
    } else {
        None
    }
}
/// Chat runs here but is not downloaded yet: the Chat button asks to download it.
fn chat_missing(state: &Screen) -> bool {
    state.status.as_ref().is_some_and(|s| {
        s.pointer("/components/schmooze/status")
            .and_then(Value::as_str)
            == Some("not-installed")
    })
}
/// Does the service have a chat model set up, or one to download? Then there is a Chat
/// button.
fn chat_offered(state: &Screen) -> bool {
    state.status.as_ref().is_some_and(|s| {
        s.pointer("/components/schmooze/status")
            .and_then(Value::as_str)
            .is_some_and(|status| status != "placeholder")
    })
}
/// Switch between writing down and chatting: each keeps its own messages and its own draft.
fn switch_mode(state: &mut Screen) {
    state.chat = !state.chat;
    std::mem::swap(&mut state.plain_log, &mut state.other_log);
    std::mem::swap(&mut state.voices, &mut state.other_voices);
    std::mem::swap(&mut state.input, &mut state.other_input);
    state.voice_play = None;
    state.copied = None;
}

/// Is this playground button on the screen just drawn?
fn offered(hits: &[Hit], action: PlayClick) -> bool {
    hits.iter().any(|h| h.action == Click::Play(action))
}
/// How long the microphone stays open after a take, so the next one starts at once.
const MIC_REST: Duration = Duration::from_secs(120);
fn recording(state: &Screen) -> bool {
    state.recording.is_some() || state.demo_rec.is_some()
}
fn live_active(state: &Screen) -> bool {
    state.live.is_some()
}
/// Sync the live transcript bubble (`committed + draft`) cleanly into `state.plain_log`.
fn sync_live_bubble(state: &mut Screen) {
    let Some(live) = &mut state.live else {
        return;
    };
    let text = live.display_text();
    if text.is_empty() {
        return;
    }
    if let Some(idx) = live.log_index
        && let Some((false, existing)) = state.plain_log.get_mut(idx)
    {
        *existing = text;
        return;
    }
    let idx = state.plain_log.len();
    state.plain_log.push((false, text));
    live.log_index = Some(idx);
}
fn start_live(state: &mut Screen, demo: bool) {
    if !demo && !crate::audio::LIVE_CAPTURE {
        state.notice = "Live transcription requires a desktop microphone.".into();
        state.notice_since = None;
        return;
    }
    if state.chat || state.play.view || state.pair_view || state.busy || recording(state) {
        return;
    }
    state.live_generation = state.live_generation.saturating_add(1);
    let recorder = (!demo).then(crate::audio::Recorder::start_now);
    state.levels.clear();
    state.rec_started = Some(std::time::Instant::now());
    state.live = Some(live::LiveSession::new(
        state.live_generation,
        demo,
        recorder,
    ));
    state.notice.clear();
}
fn stop_live(state: &mut Screen) {
    if let Some(session) = &mut state.live {
        session.finalize_on_stop();
    }
    sync_live_bubble(state);
    let Some(session) = state.live.take() else {
        return;
    };
    state.live_generation = state.live_generation.saturating_add(1);
    state.rec_started = None;
    state.levels.clear();
    if let Some(msg) = session.stop_notice() {
        state.notice = msg.into();
        state.notice_since = None;
    }
}
fn toggle_live(state: &mut Screen, demo: bool) {
    if live_active(state) {
        stop_live(state);
    } else {
        start_live(state, demo);
    }
}
/// Send one audio payload (`wav` bytes) to `/v1/audio/transcriptions`.
async fn transcribe_wav(client: &reqwest::Client, base: &str, wav: Vec<u8>) -> Result<Value> {
    if wav.len() > 25 * 1024 * 1024 {
        bail!("Recording exceeds 25 MiB");
    }
    let form = reqwest::multipart::Form::new().part(
        "file",
        reqwest::multipart::Part::bytes(wav).file_name("recording.wav"),
    );
    let result = json_response(
        client
            .post(format!("{base}/v1/audio/transcriptions"))
            .multipart(form)
            .send()
            .await?,
    )
    .await?;
    result["text"].as_str().context("No transcript")?;
    Ok(result)
}
/// Send one audio file to the service and return its answer (`text` holds the transcript).
async fn transcribe(client: &reqwest::Client, base: &str, path: &Path) -> Result<Value> {
    let metadata = tokio::fs::metadata(path)
        .await
        .context("Cannot read recording")?;
    if metadata.len() > 25 * 1024 * 1024 {
        bail!("Recording exceeds 25 MiB");
    }
    let bytes = tokio::fs::read(path).await?;
    transcribe_wav(client, base, bytes).await
}
pub async fn run(client: reqwest::Client, base: String) -> Result<()> {
    let (tx, rx) = mpsc::unbounded_channel::<Update>();
    let (jobs, mut pending) = mpsc::unbounded_channel::<Job>();
    let (compute_actions, mut compute_pending) = mpsc::unbounded_channel::<bool>();
    // Pair (true) and Unpair (false) clicks, for where the playground is switched on.
    let (pair_actions, mut pair_pending) = mpsc::unbounded_channel::<bool>();
    // The playground's own requests. Someone may accept Contribute while the app runs, so
    // nothing here depends on whether it was open at the start.
    let (play_jobs, play_pending) = mpsc::unbounded_channel::<playground::Job>();
    let play_worker = Some(tokio::spawn(playground::worker(
        client.clone(),
        base.clone(),
        play_pending,
        tx.clone(),
    )));
    let pair_client = client.clone();
    let pair_base = base.clone();
    let pair_tx = tx.clone();
    let pair_worker = tokio::spawn(async move {
        while let Some(open) = pair_pending.recv().await {
            let request = if open {
                pair_client.post(format!("{pair_base}/v1/pair"))
            } else {
                pair_client.delete(format!("{pair_base}/v1/pair"))
            };
            let result = async { json_response(request.send().await?).await }
                .await
                .map_err(|e: anyhow::Error| e.to_string());
            if pair_tx.send(Update::Pair(result, true)).is_err() {
                break;
            }
        }
    });
    let compute_client = client.clone();
    let compute_base = base.clone();
    let compute_tx = tx.clone();
    let compute_worker = tokio::spawn(async move {
        while let Some(gpu) = compute_pending.recv().await {
            let mode = if gpu { "gpu" } else { "cpu" };
            let result = async {
                json_response(
                    compute_client
                        .post(format!("{compute_base}/v1/compute"))
                        .json(&json!({ "mode": mode }))
                        .send()
                        .await?,
                )
                .await
            }
            .await
            .map_err(|e: anyhow::Error| e.to_string());
            if compute_tx.send(Update::Compute(result)).is_err() {
                break;
            }
        }
    });
    let status_tx = tx.clone();
    let status_client = client.clone();
    let status_base = base.clone();
    let refresh = tokio::spawn(async move {
        // The service's status every two seconds; the phone pairing every second, where
        // there is a playground.
        for tick in 0u64.. {
            if tick % 2 == 0
                && let Ok(r) = status_client
                    .get(format!("{status_base}/v1/status"))
                    .send()
                    .await
                && let Ok(v) = json_response(r).await
                && status_tx.send(Update::Status(v)).is_err()
            {
                break;
            }
            if crate::phone::playground()
                && let Ok(r) = status_client
                    .get(format!("{status_base}/v1/pair"))
                    .send()
                    .await
                && let Ok(v) = json_response(r).await
            {
                let _ = status_tx.send(Update::Pair(Ok(v), false));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let done_tx = tx.clone();
    let (close_client, close_base) = (client.clone(), base.clone());
    let worker = tokio::spawn(async move {
        while let Some(job) = pending.recv().await {
            let path = match job {
                Job::Transcribe(path) => path,
                Job::LiveChunk {
                    generation,
                    kind,
                    pcm,
                } => {
                    let audio_ms = u64::try_from(pcm.len())
                        .unwrap_or(u64::MAX)
                        .saturating_mul(1000)
                        / 16_000;
                    let started = std::time::Instant::now();
                    let result =
                        match tokio::task::spawn_blocking(move || crate::asr::wav(&pcm)).await {
                            Ok(Ok(wav)) => transcribe_wav(&client, &base, wav)
                                .await
                                .map_err(|e| e.to_string()),
                            Ok(Err(e)) => Err(e.to_string()),
                            Err(e) => Err(format!("Cannot encode live chunk: {e}")),
                        };
                    let took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    if done_tx
                        .send(Update::LiveChunk {
                            generation,
                            kind,
                            result,
                            audio_ms,
                            took_ms,
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                Job::Chat { log, audio } => {
                    let result = chat(&client, &base, log, audio.as_deref(), &done_tx)
                        .await
                        .map_err(|e| e.to_string());
                    if done_tx.send(Update::Done(result)).is_err() {
                        break;
                    }
                    continue;
                }
            };
            let started = std::time::Instant::now();
            let result = transcribe(&client, &base, &path)
                .await
                .map_err(|e| e.to_string());
            if crate::share::active() {
                let took = started.elapsed();
                // Which engine ran it: the service's own word, read just after.
                let engine = async {
                    let status =
                        json_response(client.get(format!("{base}/v1/status")).send().await?)
                            .await?;
                    anyhow::Ok(status["compute"]["mode"].as_str().map(str::to_owned))
                }
                .await
                .ok()
                .flatten();
                let (path, result) = (path.clone(), result.clone());
                tokio::task::spawn_blocking(move || {
                    // Made in the app (state/recordings), or a file someone attached.
                    let kind = if path
                        .parent()
                        .is_some_and(|p| p.ends_with("state/recordings"))
                    {
                        "recording"
                    } else {
                        "file"
                    };
                    let seconds = crate::share::wav_seconds(&path);
                    let facts =
                        crate::share::facts(kind, seconds, took, engine.as_deref(), &result);
                    crate::share::record(&path, facts);
                });
            }
            if done_tx.send(Update::Done(result)).is_err() {
                break;
            }
        }
    });
    // The window was closed, or the program was told to stop: the phone's page still comes
    // off Tailscale before the program goes.
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (client, base) = (close_client.clone(), close_base.clone());
        if let (Ok(mut hangup), Ok(mut terminate)) = (
            signal(SignalKind::hangup()),
            signal(SignalKind::terminate()),
        ) {
            tokio::spawn(async move {
                tokio::select! {
                    _ = hangup.recv() => {}
                    _ = terminate.recv() => {}
                }
                let _ = client
                    .delete(format!("{base}/v1/pair?keep=true"))
                    .send()
                    .await;
                // Ending without the screen's own tidying: its copies of takes go here.
                playground::sweep(true);
                drop(Restore);
                std::process::exit(0);
            });
        }
    }
    let result = tokio::task::spawn_blocking(move || {
        terminal(rx, jobs, compute_actions, pair_actions, play_jobs, tx)
    })
    .await?;
    if let Some(worker) = play_worker {
        worker.abort();
    }
    refresh.abort();
    worker.abort();
    compute_worker.abort();
    pair_worker.abort();
    let exit = result?;
    if exit.refresh.is_none() && crate::share::active() {
        // Quitting sends what sharing has waiting, for a few seconds at most; the rest goes
        // next time.
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            crate::share::send(
                &crate::share::Queue::here(),
                &crate::share::relay(),
                true,
                crate::share::active,
            ),
        )
        .await;
    }
    if crate::phone::playground() && exit.refresh.is_none() {
        // Quitting closes the phone's page and takes its address off Tailscale. The link
        // itself is kept: the next start pairs again with the same one. (Refresh leaves
        // everything as it is: the new program carries on.)
        let _ = close_client
            .delete(format!("{close_base}/v1/pair?keep=true"))
            .send()
            .await;
    }
    // Chat's helpers end with the app (the refreshed app starts them again when needed).
    crate::chat::stop();
    if let Some(path) = exit.refresh {
        let error = reload(&path);
        let _ = std::fs::remove_file(path);
        return error;
    }
    Ok(())
}
fn terminal(
    mut updates: mpsc::UnboundedReceiver<Update>,
    jobs: mpsc::UnboundedSender<Job>,
    compute_actions: mpsc::UnboundedSender<bool>,
    pair_actions: mpsc::UnboundedSender<bool>,
    play_jobs: mpsc::UnboundedSender<playground::Job>,
    tx: mpsc::UnboundedSender<Update>,
) -> Result<Exit> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("The app needs an interactive terminal; use CLI commands in scripts");
    }
    quiet_stderr();
    let mut terminal = ratatui::init();
    let _restore = Restore;
    // Whatever was on the screen before (a terminal left in a half state) goes.
    terminal.clear()?;
    // Before mouse reporting starts, so nothing else arrives in the terminal's answers.
    init_graphics();
    // The microphone opens with the first take and closes again after a quiet while
    // (MIC_REST), so an idle app holds nothing open.
    crossterm::execute!(std::io::stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    // Background check for a newer app and model; never blocks the screen, silent offline.
    let check_tx = tx.clone();
    std::thread::spawn(move || {
        let app = crate::update::latest()
            .ok()
            .filter(|v| crate::update::newer(env!("CARGO_PKG_VERSION"), v));
        let have = crate::model::current(&crate::paths::models()).map(|(v, ..)| v);
        // Without a model the button to get one shows even offline (it then says so).
        let model = if have.is_none() {
            Some("first".to_owned())
        } else if crate::model::current_is_local(&crate::paths::models()) {
            // A model put here by hand is not replaced by the published one.
            None
        } else {
            // Any published model that is not on disk yet, whichever one is in use.
            crate::model::wanted(&crate::paths::models())
                .ok()
                .filter(|wanted| *wanted)
                .map(|_| "new".to_owned())
        };
        let _ = check_tx.send(Update::Available(app, model));
        let _ = check_tx.send(Update::Catalog(crate::model::catalog(
            &crate::paths::models(),
        )));
        if crate::chat::installed().is_none() {
            let _ = check_tx.send(Update::ChatSize(crate::chat::size().ok().flatten()));
        }
    });
    let mut state = Screen {
        model_switch: model_switch_label(&[]),
        ..Screen::default()
    };
    let mut playground_view = None;
    if let Some(path) = std::env::var_os("THREE_YIDDISH_TUI_RESUME") {
        let path = PathBuf::from(path);
        if let Ok(meta) = std::fs::symlink_metadata(&path)
            && meta.is_file()
            && meta.len() <= 8 * 1024 * 1024
        {
            let bytes = std::fs::read(&path)?;
            std::fs::remove_file(&path)?;
            let resume: Resume =
                serde_json::from_slice(&bytes).context("Invalid refresh workspace")?;
            playground_view = resume.playground_view;
            resume.apply(&mut state);
        }
    }
    state.font_offer = crate::font::wanted();
    state.playground = crate::phone::playground();
    // Sharing: asked once (a fresh install, or one from before the question), never on the
    // owner's own computer; what has waited an hour goes now.
    state.sharing = crate::share::on();
    if crate::share::ask() {
        state.share_card = Some(ShareCard::Ask);
    }
    crate::share::nudge(false);
    let mut share_seen = std::time::Instant::now();
    // Takes' temporary files a closed window left behind go first.
    if state.playground {
        playground::sweep(false);
    }
    // With the playground on, the app opens in it (or where Refresh left it).
    state.play.view = state.playground && playground_view.unwrap_or_else(crate::phone::owner);
    if !state.playground {
        state.pair_view = false;
    } else if crate::paths::pair_code().exists() {
        // A phone was paired when the app last ran (or before this Refresh): its link works
        // again without a click.
        pair_actions.send(true)?;
        state.pair_busy = true;
    }
    // THREE_YIDDISH_DEMO: canned replies, for trying the screen without a microphone.
    let demo = std::env::var_os("THREE_YIDDISH_DEMO").is_some();
    state.demo_gpu = demo.then_some(true);
    // Demo mode starts with a couple of messages so the screen can be judged at a glance.
    if demo && state.plain_log.is_empty() {
        state.plain_log = vec![
            (true, String::new()),
            (false, "א גוטן טאג, וואס מאכט איר?".into()),
            (true, String::new()),
            (
                false,
                "ווען מען רעדט אריין אין מיקראפאן, שרייבט עס זיך אויס דא, שורה נאך שורה, און מען קען קליקן אויף דעם ענטפער כדי עס צו קאפירן.".into(),
            ),
        ];
        let wave: Vec<f32> = (0..96)
            .map(|i| (noise(i, 9) % 100) as f32 / 400.0 * ((i as f32 / 9.0).sin().abs() + 0.2))
            .collect();
        state.voices.insert(
            0,
            Voice {
                path: PathBuf::new(),
                seconds: 7.0,
                peaks: peaks(&wave),
            },
        );
        state.voices.insert(
            2,
            Voice {
                path: PathBuf::new(),
                seconds: 42.0,
                peaks: Vec::new(),
            },
        );
    }
    // When something last happened: for a short while after, the screen keeps its full pace.
    let mut stirred = std::time::Instant::now();
    // The microphone was last used then (None: it is closed).
    let mut mic_used: Option<std::time::Instant> = None;
    loop {
        if recording(&state) || live_active(&state) {
            mic_used = Some(std::time::Instant::now());
        } else if mic_used.is_some_and(|at| at.elapsed() >= MIC_REST) {
            crate::audio::rest();
            mic_used = None;
        }
        while let Ok(update) = updates.try_recv() {
            // The regular status look every second is not news.
            if !matches!(update, Update::Status(_) | Update::Pair(_, false)) {
                stirred = std::time::Instant::now();
            }
            match update {
                Update::Status(v) => state.status = Some(v),
                Update::Pair(result, answer) => {
                    if answer {
                        state.pair_busy = false;
                    }
                    match result {
                        Ok(v) => state.pair = Some(v),
                        Err(e) => state.notice = plain_alert(&e),
                    }
                }
                Update::Compute(result) => {
                    state.compute_switch = None;
                    match result {
                        // Kept until the next status refresh brings the same news.
                        Ok(v) => {
                            if v.get("mode").is_some()
                                && let Some(status) =
                                    state.status.as_mut().and_then(Value::as_object_mut)
                            {
                                status.insert("compute".into(), v);
                            }
                        }
                        Err(e) => state.notice = format!("Engine: {e}"),
                    }
                }
                Update::Available(app, model) => {
                    state.app_update = app;
                    state.model_update = model;
                }
                Update::Catalog(list) => {
                    // Nothing to transcribe with yet: the first thing asked is whether to
                    // download the model (after the sharing question, if that is up).
                    let none = crate::model::current(&crate::paths::models()).is_none();
                    if none && list.first().is_some_and(|m| !m.installed) {
                        state.model_card = Some(0);
                    }
                    state.catalog = list;
                    state.model_switch = model_switch_label(&state.catalog);
                }
                Update::Progress(label, done, total) => {
                    state.progress = Some((label, done, total));
                }
                Update::ChatSize(size) => state.chat_size = size,
                Update::ChatReady => {
                    if !state.chat {
                        switch_mode(&mut state);
                    }
                }
                Update::Upgrade(text, finished) => {
                    state.notice = text;
                    // The same words again (a second try) stay up for their full time.
                    state.notice_since = None;
                    if finished {
                        state.upgrading = false;
                        state.restart_due |= state.notice.starts_with("Updated to");
                        state.progress = None;
                        // A second model may have arrived: its switch button shows at once.
                        state.model_switch = model_switch_label(&state.catalog);
                    }
                }
                Update::Play(answer) => playground::answer(&mut state, answer, &play_jobs),
                Update::Recorded(path, result) if state.play.pending.as_ref() == Some(&path) => {
                    playground::recorded(&mut state, path, result, &play_jobs);
                }
                Update::Recorded(path, result) => {
                    state.busy = false;
                    match result {
                        Ok((seconds, levels)) => {
                            if let Some(voice) = state.voices.values_mut().find(|v| v.path == path)
                            {
                                voice.seconds = seconds;
                                // No live level came from the microphone (a phone): the
                                // wave is drawn from the finished take.
                                if voice.peaks.iter().all(|p| *p == 0) {
                                    voice.peaks = peaks(&levels);
                                }
                            }
                            jobs.send(if state.chat {
                                Job::Chat {
                                    log: state.plain_log.clone(),
                                    audio: Some(path),
                                }
                            } else {
                                Job::Transcribe(path)
                            })?;
                            state.busy = true;
                        }
                        Err(error) => {
                            // The take never became a voice note: take its empty bubble away.
                            if let Some(index) = state
                                .voices
                                .iter()
                                .find(|(_, v)| v.path == path)
                                .map(|(index, _)| *index)
                                && index + 1 == state.plain_log.len()
                            {
                                state.voices.remove(&index);
                                state.plain_log.pop();
                            }
                            state.notice = if termux() {
                                error
                            } else {
                                format!("Microphone recording failed: {error}")
                            };
                        }
                    }
                }
                Update::Notice(text) => {
                    state.notice = text;
                    state.notice_since = None;
                }
                Update::Again(Some(label)) => state.model_update = Some(label),
                Update::Again(None) => state.font_offer = crate::font::wanted(),
                Update::Picked(path) => {
                    if let Some(path) = path {
                        state.input = path;
                        state.pending_key = Some(KeyCode::Enter);
                    }
                }
                Update::Heard(said) => state.plain_log.push((true, said)),
                Update::Done(result) => {
                    state.busy = false;
                    match result {
                        Ok(value) => {
                            state.notice.clear();
                            let answer = value["text"].as_str().unwrap_or_default().trim();
                            if answer.is_empty() {
                                state.notice = "Could not hear anything.".into();
                            } else {
                                state.plain_log.push((false, answer.to_owned()));
                            }
                        }
                        Err(error) => state.notice = plain_alert(&error),
                    }
                }
                Update::LiveChunk {
                    generation,
                    kind,
                    result,
                    audio_ms,
                    took_ms,
                } => {
                    if state
                        .live
                        .as_ref()
                        .is_some_and(|live| live.generation == generation)
                    {
                        match result {
                            Ok(value) => {
                                let gpu_fallback = value["gpu_fallback"].as_bool().unwrap_or(false);
                                let srv_took = value["took_ms"].as_u64().unwrap_or(took_ms);
                                let srv_audio = value["audio_ms"].as_u64().unwrap_or(audio_ms);
                                let text =
                                    value["text"].as_str().unwrap_or_default().trim().to_owned();
                                if let Some(live) = &mut state.live {
                                    live.record_result(
                                        kind,
                                        &text,
                                        srv_audio,
                                        srv_took,
                                        gpu_fallback,
                                    );
                                }
                                if gpu_fallback && state.notice.is_empty() {
                                    state.notice = "GPU unavailable — switched to CPU.".into();
                                }
                                sync_live_bubble(&mut state);
                            }
                            Err(error) => {
                                if let Some(live) = &mut state.live {
                                    live.in_flight = false;
                                }
                                state.notice = plain_alert(&error);
                            }
                        }
                    }
                }
            }
        }
        // The microphone could not be opened (found out in the background).
        if let Some(error) = state.recording.as_mut().and_then(|r| r.failed()) {
            state.recording = None;
            state.recording_path = None;
            state.play.recording = false;
            state.notice = error;
            state.notice_since = None;
        }
        // The recording hit its time limit by itself.
        if state.recording.as_ref().is_some_and(|r| r.finished()) {
            finish_recording(&mut state, &tx);
        }
        // Continuous Live transcription: drain audio, send rolling previews mid-sentence
        // when the worker is idle, and commit final utterances cleanly on pauses.
        if state.live.is_some() {
            let mut live_error = None;
            let mut demo_tick = false;
            let mut next_job = None;
            if let Some(live) = &mut state.live {
                if live.demo {
                    const DEMO_WORDS: [&str; 12] = [
                        "שלום",
                        "עליכם,",
                        "יעצט",
                        "רעדן",
                        "מיר",
                        "לעבעדיג",
                        "אריין",
                        "אין",
                        "מיקראפאן,",
                        "ווארט",
                        "ביי",
                        "ווארט.",
                    ];
                    let now = std::time::Instant::now();
                    if now >= live.demo_next {
                        live.push_demo_text(DEMO_WORDS[live.demo_step % DEMO_WORDS.len()]);
                        live.demo_step = live.demo_step.saturating_add(1);
                        live.demo_next = now + Duration::from_millis(550);
                        demo_tick = true;
                    }
                } else if let Some(recorder) = &mut live.recorder {
                    if let Some(err) = recorder.failed() {
                        live_error = Some(err);
                    } else {
                        match recorder.drain_pcm() {
                            Ok(pcm) => {
                                live.push_pcm(&pcm);
                                if let Some((chunk, kind)) = live.take_next_chunk() {
                                    next_job = Some(Job::LiveChunk {
                                        generation: live.generation,
                                        kind,
                                        pcm: chunk,
                                    });
                                }
                            }
                            Err(err) => live_error = Some(err.to_string()),
                        }
                    }
                }
            }
            if let Some(err) = live_error {
                stop_live(&mut state);
                state.notice = err;
                state.notice_since = None;
            } else {
                if demo_tick
                    || state
                        .live
                        .as_ref()
                        .is_some_and(|l| !l.display_text().is_empty())
                {
                    sync_live_bubble(&mut state);
                }
                if let Some(job) = next_job {
                    jobs.send(job)?;
                }
            }
        }
        if state.playback.as_mut().is_some_and(|p| p.done()) {
            state.playback = None;
        }
        // Space to talk: the hold ended (its repeats stopped), or a lone tap asked to stop.
        // Only with no key waiting to be read: after a slow moment (a big redraw, a busy
        // computer) the repeats are still in the queue, and the hold has not ended.
        let waiting = event::poll(Duration::ZERO).unwrap_or(false);
        if recording(&state) && state.pending_key.is_none() && !waiting {
            let since = |at: Option<std::time::Instant>| at.map(|t| t.elapsed().as_millis());
            let released =
                state.space_hold && since(state.space_last).is_some_and(|ms| ms > SPACE_RELEASE_MS);
            let tapped =
                !state.space_hold && since(state.space_tap).is_some_and(|ms| ms >= SPACE_REPEAT_MS);
            if released || tapped {
                state.space_hold = false;
                state.space_tap = None;
                state.pending_key = Some(KeyCode::F(10));
            }
        } else if !recording(&state) {
            state.space_hold = false;
            state.space_tap = None;
        }
        // Follow the microphone while recording or Live mode (demo mode makes up a voice).
        let live_lvl = state
            .recording
            .as_ref()
            .map(|r| r.level())
            .or_else(|| {
                state
                    .live
                    .as_ref()
                    .and_then(|l| l.recorder.as_ref().map(|r| r.level()))
            })
            .or_else(|| {
                state
                    .demo_rec
                    .or_else(|| state.live.as_ref().filter(|l| l.demo).map(|l| l.started))
                    .map(|at| {
                        let t = at.elapsed().as_secs_f32();
                        #[expect(
                            clippy::cast_possible_truncation,
                            clippy::cast_sign_loss,
                            reason = "elapsed recording time is non-negative"
                        )]
                        let seed = noise((t * 20.0) as u64, 3);
                        ((t * 7.0).sin() * (t * 2.3).sin()).abs() * 0.22
                            + (seed % 100) as f32 / 1500.0
                    })
            });
        match live_lvl {
            Some(level) => {
                if state.rec_started.is_none() {
                    state.rec_started = Some(std::time::Instant::now());
                    state.levels.clear();
                }
                state.levels.push(level);
            }
            None => state.rec_started = None,
        }
        // A voice note stops at its end.
        if let Some(play) = &state.voice_play {
            let seconds = state.voices.get(&play.index).map_or(0.0, |v| v.seconds);
            let finished = state.playback.as_mut().is_some_and(|p| p.done());
            if finished || (seconds > 0.0 && play.position() >= seconds) {
                state.voice_play = None;
                state.playback = None;
            }
        }
        // Alerts go away by themselves after a few seconds.
        if state.notice.is_empty() {
            state.notice_since = None;
        } else if state
            .notice_since
            .as_ref()
            .is_none_or(|(text, _)| *text != state.notice)
        {
            state.notice_since = Some((state.notice.clone(), std::time::Instant::now()));
        } else if state
            .notice_since
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed().as_secs() >= 4)
        {
            state.notice.clear();
        }
        playground::tick(&mut state, &play_jobs);
        // `3yiddish share on|off` in a shell shows here within a second.
        if share_seen.elapsed() >= Duration::from_secs(1) {
            share_seen = std::time::Instant::now();
            state.sharing = crate::share::on();
            if state.share_card == Some(ShareCard::Ask) && !crate::share::ask() {
                state.share_card = None;
            }
        }
        let mut hits = Vec::new();
        terminal.draw(|f| {
            hits = draw_plain(f, &state);
        })?;
        // A key asked for by a click (or by Space to talk) is not one the user typed.
        let mut typed = false;
        let key = if let Some(code) = state.pending_key.take() {
            KeyEvent::new(code, KeyModifiers::NONE)
        } else {
            // While something moves (a take, a transcription, playback, a download, the
            // moments after a click) the screen redraws twenty times a second; at rest, once
            // a second, so an idle app costs next to nothing.
            let lively = recording(&state)
                || live_active(&state)
                || state.busy
                || state.upgrading
                || state.progress.is_some()
                || state.voice_play.is_some()
                || state.playback.is_some()
                || state.play.thinking
                || state.play.recording
                || stirred.elapsed() < Duration::from_secs(3);
            let pace = if lively { 50 } else { 1000 };
            if !event::poll(Duration::from_millis(pace))? {
                continue;
            }
            stirred = std::time::Instant::now();
            match event::read()? {
                Event::Key(key) => {
                    typed = true;
                    key
                }
                Event::Paste(_) if state.share_card.is_some() => continue,
                Event::Paste(text) if state.play.view && !state.pair_view => {
                    playground::paste(&mut state, &text);
                    continue;
                }
                Event::Paste(text) => {
                    attach_text(&mut state, &text);
                    continue;
                }
                Event::Mouse(mouse)
                    if state.play.view
                        && matches!(
                            mouse.kind,
                            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                        ) =>
                {
                    playground::scroll(&mut state, mouse.kind == MouseEventKind::ScrollUp);
                    continue;
                }
                Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                    let Some(action) = hit_at(&hits, mouse.column, mouse.row) else {
                        continue;
                    };
                    match click(
                        &mut state,
                        action,
                        &tx,
                        &compute_actions,
                        &pair_actions,
                        &play_jobs,
                    )? {
                        Some(key) => key,
                        None => continue,
                    }
                }
                _ => continue,
            }
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        // The sharing card: Esc and Enter are No thanks (the question) or Keep sharing and
        // Stop sharing (the chip's card); nothing is typed.
        if let Some(card) = state.share_card
            && !recording(&state)
        {
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            let answer = match (key.code, card) {
                (KeyCode::Esc, ShareCard::On) => Some(PlayClick::ShareClose),
                (KeyCode::Esc | KeyCode::Enter, _) => Some(PlayClick::Share(false)),
                (KeyCode::Char('r' | 'c'), _) if control => None,
                _ => continue,
            };
            if let Some(answer) = answer {
                playground::click(&mut state, answer, &play_jobs)?;
                continue;
            }
        }
        // The download question: Enter downloads, Esc is Not now; nothing is typed.
        let asking = if state.chat_card {
            Some(Click::GetChat)
        } else {
            state.model_card.map(Click::GetModel)
        };
        if let Some(get) = asking
            && state.share_card.is_none()
            && !recording(&state)
        {
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            let answer = match key.code {
                KeyCode::Enter => get,
                KeyCode::Esc => Click::ModelNotNow,
                KeyCode::Char('r' | 'c') if control => Click::Key(KeyCode::Null),
                _ => continue,
            };
            if answer != Click::Key(KeyCode::Null) {
                click(
                    &mut state,
                    answer,
                    &tx,
                    &compute_actions,
                    &pair_actions,
                    &play_jobs,
                )?;
                continue;
            }
        }
        // The playground: its fields and screens have the keys first (Esc steps back there,
        // and Space types a space in a field); recording, refresh and quit go on below.
        if typed
            && state.play.view
            && !state.pair_view
            && !recording(&state)
            && playground::key(&mut state, key, &play_jobs)
        {
            continue;
        }
        // The Contribute explanation: Esc is Never mind, Enter accepts; nothing is typed.
        if state.play.consent && !state.pair_view && !recording(&state) {
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Esc => {
                    state.play.consent = false;
                    continue;
                }
                // Only where I accept is offered: a window too small for all of the terms
                // has no way to agree.
                KeyCode::Enter => {
                    if offered(&hits, PlayClick::Accept) {
                        playground::click(&mut state, PlayClick::Accept, &play_jobs)?;
                    }
                    continue;
                }
                KeyCode::Char('r' | 'c') if control => {}
                _ => continue,
            }
        }
        // The pairing view: Esc goes back to the chat; nothing is typed or recorded there.
        if state.pair_view && !recording(&state) {
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Esc => {
                    state.pair_view = false;
                    continue;
                }
                KeyCode::Char('r' | 'c') if control => {}
                _ => continue,
            }
        }
        // Space, with nothing typed: hold to talk, let go to send; a single tap starts and
        // another tap stops. Terminals do not say when a key is released, but a held key
        // repeats, so a run of Spaces is a hold and its end is the release.
        // (On the playground the chat's typing is not on screen, so it does not count.)
        if key.code == KeyCode::Char(' ')
            && key.modifiers.is_empty()
            && !live_active(&state)
            && (state.input.is_empty() || state.play.view)
        {
            let now = std::time::Instant::now();
            let busy = if state.play.view {
                state.play.thinking
            } else {
                state.busy
            };
            if !recording(&state) {
                if !busy {
                    state.space_last = Some(now);
                    state.space_hold = false;
                    state.space_tap = None;
                    state.pending_key = Some(KeyCode::F(10));
                }
            } else if state.space_hold {
                state.space_last = Some(now);
            } else if state
                .space_tap
                .is_some_and(|at| now.duration_since(at).as_millis() < SPACE_REPEAT_MS)
            {
                // A second Space right behind the first: the key is being held.
                state.space_hold = true;
                state.space_tap = None;
                state.space_last = Some(now);
            } else {
                state.space_tap = Some(now);
                state.space_last = Some(now);
            }
            continue;
        }
        match key.code {
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if state.busy
                    || recording(&state)
                    || live_active(&state)
                    || state.play.thinking
                    || state.play.saving
                {
                    state.notice = "Finish the recording first, then refresh.".into();
                    continue;
                }
                match Resume::capture(&state).save() {
                    Ok(path) => {
                        return Ok(Exit {
                            refresh: Some(path),
                        });
                    }
                    Err(error) => state.notice = format!("Cannot refresh: {error}"),
                }
            }
            KeyCode::Char('l')
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && !state.chat
                    && !state.play.view
                    && !state.pair_view =>
            {
                toggle_live(&mut state, demo);
            }
            KeyCode::F(11) => toggle_live(&mut state, demo),
            KeyCode::Esc if live_active(&state) => stop_live(&mut state),
            KeyCode::Esc => break,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
            KeyCode::Char('v') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                paste_clipboard(&mut state);
            }
            KeyCode::Enter if !state.busy && !state.input.trim().is_empty() => {
                let text = state.input.trim().to_owned();
                if Path::new(&text).is_file() {
                    // An audio file: shown as a voice note, and sent.
                    state.voices.insert(
                        state.plain_log.len(),
                        Voice {
                            path: PathBuf::from(&text),
                            seconds: 0.0,
                            peaks: Vec::new(),
                        },
                    );
                    state.plain_log.push((true, String::new()));
                    state.input.clear();
                    jobs.send(if state.chat {
                        Job::Chat {
                            log: state.plain_log.clone(),
                            audio: Some(PathBuf::from(text)),
                        }
                    } else {
                        Job::Transcribe(PathBuf::from(text))
                    })?;
                    state.busy = true;
                } else if state.chat && !demo {
                    state.plain_log.push((true, text));
                    state.input.clear();
                    jobs.send(Job::Chat {
                        log: state.plain_log.clone(),
                        audio: None,
                    })?;
                    state.busy = true;
                } else if demo {
                    state.plain_log.push((true, text));
                    state.input.clear();
                    demo_reply(&mut state, tx.clone());
                } else {
                    state.notice = "That is not an audio file.".into();
                }
            }
            KeyCode::F(10) if live_active(&state) => {}
            KeyCode::F(10) if state.play.view && !state.pair_view => {
                playground::record_key(&mut state, demo, &tx)?;
            }
            KeyCode::F(10) if demo && !state.busy && state.recording.is_none() => {
                // First click starts a pretend recording, the second sends it.
                match state.demo_rec.take() {
                    None => state.demo_rec = Some(std::time::Instant::now()),
                    Some(at) => {
                        let seconds = at.elapsed().as_secs_f32();
                        state.voices.insert(
                            state.plain_log.len(),
                            Voice {
                                path: PathBuf::new(),
                                seconds,
                                peaks: peaks(&state.levels),
                            },
                        );
                        state.plain_log.push((true, String::new()));
                        demo_reply(&mut state, tx.clone());
                    }
                }
            }
            KeyCode::F(10) if state.recording.is_some() => finish_recording(&mut state, &tx),
            KeyCode::F(10) if !state.busy => {
                let folder = Path::new("state/recordings");
                std::fs::create_dir_all(folder)?;
                let path = folder
                    .canonicalize()?
                    .join(format!("{}.wav", uuid::Uuid::new_v4()));
                // Never waits for the device: the screen flips to recording at once.
                state.recording = Some(crate::audio::Recorder::start_now());
                state.recording_path = Some(path);
            }
            KeyCode::Backspace => {
                state.input.pop();
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && state.input.chars().count() < 16000 =>
            {
                state.input.push(c);
            }
            _ => {}
        }
    }
    Ok(Exit { refresh: None })
}
/// What a click does. Most act at once; the rest come back as the key that does the same.
fn click(
    state: &mut Screen,
    action: Click,
    tx: &mpsc::UnboundedSender<Update>,
    compute_actions: &mpsc::UnboundedSender<bool>,
    pair_actions: &mpsc::UnboundedSender<bool>,
    play_jobs: &mpsc::UnboundedSender<playground::Job>,
) -> Result<Option<KeyEvent>> {
    let code = match action {
        Click::Key(code) => code,
        Click::Play(action) => {
            let was = state.play.view;
            let done = playground::click(state, action, play_jobs);
            // The Contribute button says where it took you.
            if action == PlayClick::Toggle && state.play.view != was && state.notice.is_empty() {
                state.notice = if state.play.view {
                    "Contribute: say a few things and fix the words."
                } else if state.chat {
                    "Back to the chat."
                } else {
                    "Back to transcribing."
                }
                .into();
            }
            return done;
        }
        Click::Pair => {
            // The chip opens the view, and closes it again.
            state.pair_view = !state.pair_view;
            if state.pair_view && !paired(state) && !state.pair_busy {
                pair_actions.send(true)?;
                state.pair_busy = true;
            }
            return Ok(None);
        }
        Click::PairBack => {
            state.pair_view = false;
            return Ok(None);
        }
        Click::Unpair => {
            if !state.pair_busy {
                pair_actions.send(false)?;
                state.pair_busy = true;
            }
            state.pair_view = false;
            return Ok(None);
        }
        Click::Record => KeyCode::F(10),
        Click::Live => KeyCode::F(11),
        Click::Compute => {
            if let Some(gpu) = switch_compute(state) {
                compute_actions.send(gpu)?;
                state.notice = if gpu {
                    "Now running on the graphics card."
                } else {
                    "Now running on the processor."
                }
                .into();
            }
            return Ok(None);
        }
        Click::Attach => {
            pick_file(tx.clone());
            return Ok(None);
        }
        Click::VoiceToggle(index) => {
            voice_toggle(state, index);
            return Ok(None);
        }
        Click::VoiceSeek(index, permille) => {
            voice_seek(state, index, permille);
            return Ok(None);
        }
        Click::CopyAt(index) => {
            if let Some((_, text)) = state.plain_log.get(index).cloned() {
                copy_text(state, &text, tx);
                state.copied = Some((index, std::time::Instant::now()));
            }
            return Ok(None);
        }
        Click::UpdateApp => {
            state.upgrading = true;
            state.notice = "Downloading the new version…".into();
            let tx = tx.clone();
            std::thread::spawn(move || {
                let text = match crate::update::update() {
                    Ok(Some(v)) => format!("Updated to {v}. Click Refresh to start it."),
                    Ok(None) => "Already up to date.".into(),
                    Err(e) => crate::model::plain_error(&e),
                };
                let _ = tx.send(Update::Upgrade(text, true));
            });
            state.app_update = None;
            return Ok(None);
        }
        Click::UpdateModel
            if state.model_update.as_deref() == Some("first")
                && state.catalog.first().is_some_and(|m| !m.installed) =>
        {
            state.model_card = Some(0);
            return Ok(None);
        }
        Click::UpdateModel => {
            state.upgrading = true;
            let tx = tx.clone();
            let label = state.model_update.take();
            std::thread::spawn(move || {
                let mut last = 101;
                let result = crate::model::pull_updates(
                    &crate::paths::models(),
                    &mut |name, done, total| {
                        let pct = done * 100 / total.max(1);
                        if pct != last {
                            last = pct;
                            let _ = tx.send(Update::Upgrade(
                                format!("Downloading {name}: {pct}%"),
                                false,
                            ));
                        }
                    },
                );
                let text = match result {
                    Ok(v) => format!("Model {v} is installed and active."),
                    Err(e) => {
                        let _ = tx.send(Update::Again(label));
                        crate::model::plain_error(&e)
                    }
                };
                let _ = tx.send(Update::Upgrade(text, true));
            });
            return Ok(None);
        }
        Click::Mode if !state.chat && chat_missing(state) => {
            // Chat is not here yet: ask before downloading it.
            match state.chat_size {
                Some(_) => state.chat_card = true,
                None => {
                    state.notice =
                        "Chat cannot be downloaded right now; check the connection.".into()
                }
            }
            return Ok(None);
        }
        Click::GetChat => {
            state.chat_card = false;
            state.upgrading = true;
            state.progress = Some(("chat".into(), 0, state.chat_size.unwrap_or(0)));
            let tx = tx.clone();
            std::thread::spawn(move || {
                let result = crate::chat::pull(&mut |done, total| {
                    let _ = tx.send(Update::Progress("chat".into(), done, total));
                });
                let text = match result {
                    Ok(()) => {
                        let _ = tx.send(Update::ChatReady);
                        "Chat is ready: talk or type, and it answers in Yiddish.".to_owned()
                    }
                    Err(e) => crate::model::plain_error(&e),
                };
                let _ = tx.send(Update::Upgrade(text, true));
            });
            return Ok(None);
        }
        Click::Mode => {
            switch_mode(state);
            state.notice = if state.chat {
                "Chat: talk or type, and it answers."
            } else {
                "Transcribe: it writes down what you say."
            }
            .into();
            return Ok(None);
        }
        Click::SwitchModel if !state.catalog.is_empty() => {
            let root = crate::paths::models();
            let now = crate::model::current(&root).map(|(v, ..)| v);
            let at = state
                .catalog
                .iter()
                .position(|m| Some(&m.version) == now.as_ref());
            let next = at.map_or(0, |i| (i + 1) % state.catalog.len());
            let pick = state.catalog[next].clone();
            if pick.installed {
                match crate::model::use_version(&root, &pick.version) {
                    Ok(()) => {
                        state.notice = format!("Now using our {}-based model.", pick.label);
                        state.model_switch = model_switch_label(&state.catalog);
                    }
                    Err(e) => state.notice = crate::model::plain_error(&e),
                }
            } else {
                state.model_card = Some(next);
            }
            return Ok(None);
        }
        Click::ModelNotNow => {
            state.model_card = None;
            state.chat_card = false;
            return Ok(None);
        }
        Click::GetModel(index) => {
            state.model_card = None;
            let Some(pick) = state.catalog.get(index).cloned() else {
                return Ok(None);
            };
            state.upgrading = true;
            let what = format!("our {}-based model", pick.label);
            state.progress = Some((what.clone(), 0, pick.size));
            let tx = tx.clone();
            std::thread::spawn(move || {
                let root = crate::paths::models();
                // The download goes file by file; the bar shows the whole model.
                let (mut base, mut file, mut last) = (0u64, String::new(), (0u64, 0u64));
                let result =
                    crate::model::pull_one(&root, &pick.version, &mut |name, done, total| {
                        if name != file {
                            base += last.1;
                            file = name.to_owned();
                        }
                        last = (done, total);
                        let _ = tx.send(Update::Progress(what.clone(), base + done, pick.size));
                    });
                let text = match result {
                    Ok(_) => format!("Now using our {}-based model.", pick.label),
                    Err(e) => crate::model::plain_error(&e),
                };
                let _ = tx.send(Update::Catalog(crate::model::catalog(&root)));
                let _ = tx.send(Update::Upgrade(text, true));
            });
            return Ok(None);
        }
        Click::SwitchModel => {
            match crate::model::switch_next(&crate::paths::models()) {
                Ok((_, label)) => {
                    state.notice = format!("Now using our {label}-based model.");
                    state.model_switch = model_switch_label(&state.catalog);
                }
                Err(e) => state.notice = crate::model::plain_error(&e),
            }
            return Ok(None);
        }
        Click::GetFont => {
            state.upgrading = true;
            state.font_offer = false;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut last = 101;
                let result = crate::font::install(&mut |done, total| {
                    let pct = done * 100 / total.max(1);
                    if pct != last {
                        last = pct;
                        let _ =
                            tx.send(Update::Upgrade(format!("Getting the font: {pct}%"), false));
                    }
                });
                // The buttons follow the new font from the next frame.
                NERD.store(0, std::sync::atomic::Ordering::Relaxed);
                let text = match result {
                    Ok(()) => "The font is in place.".to_owned(),
                    Err(e) => {
                        let _ = tx.send(Update::Again(None));
                        crate::model::plain_error(&e)
                    }
                };
                let _ = tx.send(Update::Upgrade(text, true));
            });
            return Ok(None);
        }
    };
    Ok(Some(KeyEvent::new(
        code,
        if matches!(code, KeyCode::Char('r')) {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        },
    )))
}
/// While the screen is ours, anything a library prints to stderr would be drawn over it.
/// A failed request as the regular app says it: what went wrong in a few words, without
/// the status code in front, and short enough for a phone's width.
fn plain_alert(error: &str) -> String {
    let said = match error.strip_prefix("HTTP ") {
        Some(rest) => rest.split_once(": ").map_or(rest, |(_, said)| said),
        None => error,
    };
    if said.starts_with("No Transcribe model yet") {
        "No model yet: click the arrow at the top first.".into()
    } else if said.starts_with("Model endpoint could not be reached")
        || said.starts_with("Translation worker is unreachable")
    {
        "The chat model is not running.".into()
    } else {
        said.to_owned()
    }
}
/// Demo mode: answer with a canned line after a short think.
fn demo_reply(state: &mut Screen, tx: mpsc::UnboundedSender<Update>) {
    const LINES: [&str; 4] = [
        "א גוטן טאג, וואס מאכט איר?",
        "דאס איז א פרובע פון דעם עקראן, נישט קיין אמת'ע איבערשרייבונג.",
        "מען קען קליקן אויף דעם ענטפער כדי עס צו קאפירן.",
        "ווען מען רעדט אריין אין מיקראפאן, שרייבט עס זיך אויס דא אויף דער רעכטער זייט, שורה נאך שורה.",
    ];
    state.busy = true;
    state.notice.clear();
    let line = LINES[state.plain_log.len() / 2 % LINES.len()];
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(2200));
        let _ = tx.send(Update::Done(Ok(json!({ "text": line }))));
    });
}
