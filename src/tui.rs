//! The app's screen: one chat of recordings and their transcripts. The speech model stays
//! behind the local HTTP service.
use anyhow::{Context, Result, bail};
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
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
mod actions;
mod events;
mod state;
mod stream;
use actions::click;
use state::{Resume, Screen};
mod clipboard;
mod compact;
mod draw;
mod editor;
mod graphics;
mod history;
mod hub;
mod live;
mod messages;
mod navigation;
mod pair;
mod palette;
mod playground;
mod rain;
mod reader;
mod review;
mod score;
mod sessions;
#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests;
mod thinking;
mod transcript;
mod voice;

pub use score::errors;

use crate::font::termux;
use clipboard::{attach_text, clipboard_text, copy_text, paste_clipboard, pick_file};
use draw::draw_plain;
use graphics::{
    Corner, NERD, THEME_ACCENT, THEME_RECORD, art_columns, bar_ends, button_columns, clamp_u8,
    corner, init_graphics, mode_icon, model_icon, nerd_font, noise, outline, outline_box,
    outline_controls, pill_caps, pixel_art, pixel_cell, plate, plate_ends, quiet_stderr,
    round_theme, sat_u16, slim_round, square, started, surface, surface_rgb, theme_rgb,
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
    save_take, voice_seek, voice_spans, voice_toggle,
};
enum Update {
    Preview(String),
    Status(Value),
    /// A transcript (or, in chat, the reply) from the service, or why there is none.
    Done(Result<Value, String>),
    /// Chat: what the service heard in the recording just sent, shown as the user's words.
    Heard(String, Value),
    /// Newer app release / newer (or first) model found by the background check.
    AppAvailable(Option<String>),
    ModelAvailable(Option<String>),
    /// Progress or result of an app/model update, shown as the notice line.
    Upgrade(String, bool),
    /// The models that can be picked (published or on disk), found in the background.
    Catalog(Vec<crate::model::Listing>),
    /// A requested local model finished downloading, passed SHA-256, and became active.
    ModelReady(String, String),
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
    Dictated(Result<String, String>),
    /// A live-mode rolling preview or finalized utterance transcript, with timing.
    LiveChunk {
        generation: u64,
        kind: live::LiveChunkKind,
        result: Result<Value>,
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
struct Exit {
    used_local: bool,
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
            DisableBracketedPaste,
            DisableFocusChange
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
    Account,
    Service,
    Commands,
    CancelTranscription,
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
    RemoveAttachment,
    CopyAt(usize),
    Message(usize),
    Edit(usize),
    Retry(usize),
    Export(usize),
    Word(usize, usize),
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
fn hosted_shortcut(s: &Screen, button: Click) -> bool {
    s.hub.hosted
        && !s.busy
        && !s.upgrading
        && !recording(s)
        && !live_active(s)
        && (button == Click::Key(KeyCode::Char('r'))
            || (button == Click::UpdateApp && s.app_update.is_some()))
}
/// Show the current model when the user has a choice of models.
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
    Transcribe(PathBuf, mpsc::UnboundedSender<Update>),
    /// A live utterance piece (rolling preview or finalized) to transcribe in memory.
    LiveChunk {
        generation: u64,
        kind: live::LiveChunkKind,
        pcm: Vec<f32>,
        host: Option<hub::LiveHost>,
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
        let response = transcribe(client, base, path, heard).await?;
        let said = response["text"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if said.is_empty() {
            bail!("Could not hear anything.");
        }
        let _ = heard.send(Update::Heard(said.clone(), response));
        log.push((true, said));
    }
    let (_, input) = log.pop().context("Enter a message")?;
    let mut context = three_yiddish_client::Conversation::from_pairs(
        log.windows(2)
            .filter(|pair| pair[0].0 && !pair[1].0)
            .map(|pair| (pair[0].1.as_str(), pair[1].1.as_str())),
    );
    let feed = three_yiddish_client::PreviewFeed::default();
    let service =
        three_yiddish_client::LocalService::new(client.clone(), base).with_previews(feed.clone());
    let answer = stream::relay(service.chat(&mut context, None, &input), feed, heard).await?;
    Ok(json!({"text":three_yiddish_client::answer(&answer)?}))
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
    let model = state.model_update.as_deref().filter(|_| !state.hub.hosted);
    if model == Some("first") {
        Some((Click::UpdateModel, "Speech model needed  ↓"))
    } else if state.app_update.is_some() {
        Some((Click::UpdateApp, "App update available  ↓"))
    } else if model.is_some() {
        Some((Click::UpdateModel, "Model update available  ↓"))
    } else if state.font_offer && !state.hub.hosted {
        Some((Click::GetFont, "Terminal font available  ↓"))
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
    state.hover = None;
    state.chat = !state.chat;
    std::mem::swap(&mut state.private_rows, &mut state.other_private_rows);
    state.correction = None;
    state.edit_mode = false;
    std::mem::swap(&mut state.tracks, &mut state.other_tracks);
    std::mem::swap(&mut state.corrections, &mut state.other_corrections);
    state.focus = None;
    std::mem::swap(&mut state.own_take, &mut state.other_own_take);
    std::mem::swap(&mut state.attachment, &mut state.other_attachment);
    std::mem::swap(&mut state.editor, &mut state.other_editor);
    std::mem::swap(&mut state.history, &mut state.other_history);
    std::mem::swap(&mut state.plain_log, &mut state.other_log);
    std::mem::swap(&mut state.voices, &mut state.other_voices);
    std::mem::swap(&mut state.input, &mut state.other_input);
    state.voice_play = None;
    state.playback = None;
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
    if let Some(reader) = live.reader.as_mut() {
        reader.update(&text, std::time::Instant::now());
    }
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
    if !demo && !hub::microphone_ready(state) {
        return;
    }
    if !demo && !crate::audio::LIVE_CAPTURE {
        state.notice = "Live transcription requires a desktop microphone.".into();
        state.notice_since = None;
        return;
    }
    if state.play.view || state.pair_view || state.busy || recording(state) {
        return;
    }
    // Live always writes into the transcription tab. Keep both drafts intact.
    if state.chat {
        switch_mode(state);
    }
    state.history.offset = 0;
    state.live_generation = state.live_generation.saturating_add(1);
    state.live_host = if demo {
        None
    } else {
        hub::LiveHost::selected(state)
    };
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
    if let Some(live) = &mut state.live
        && let Some(mut recorder) = live.recorder.take()
    {
        match recorder.drain_pcm() {
            Ok(samples) => live.push_pcm(&samples),
            Err(e) => state.notice = e.to_string(),
        }
        // Flush the pause detector, then let the ordinary queue drain all finals.
        live.push_pcm(&[0.; 9600]);
        state.notice = "Finishing captions · Esc to stop waiting".into();
        return;
    }
    archive_live(state);
}
fn archive_live(state: &mut Screen) {
    if state.live_host.take().is_some() {
        state.hub.refresh();
    }
    if state.notice.starts_with("Finishing captions") {
        state.notice.clear();
    }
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
async fn transcribe_wav(
    client: &reqwest::Client,
    base: &str,
    wav: Vec<u8>,
    feed: Option<&mpsc::UnboundedSender<Update>>,
) -> Result<Value> {
    let service = three_yiddish_client::LocalService::new(client.clone(), base);
    let result = if let Some(tx) = feed {
        let previews = three_yiddish_client::PreviewFeed::default();
        let service = service.with_previews(previews.clone());
        stream::relay(
            service.audio("recording.wav", wav, None, false),
            previews,
            tx,
        )
        .await?
    } else {
        service.audio("recording.wav", wav, None, false).await?
    };
    result["text"].as_str().context("No transcript")?;
    Ok(result)
}
/// Send one audio file to the service and return its answer (`text` holds the transcript).
async fn transcribe(
    client: &reqwest::Client,
    base: &str,
    path: &Path,
    feed: &mpsc::UnboundedSender<Update>,
) -> Result<Value> {
    let metadata = tokio::fs::metadata(path)
        .await
        .context("Cannot read recording")?;
    if metadata.len() > 25 * 1024 * 1024 {
        bail!("Recording exceeds 25 MiB");
    }
    let bytes = tokio::fs::read(path).await?;
    transcribe_wav(client, base, bytes, Some(feed)).await
}
pub async fn run(client: reqwest::Client, base: String) -> Result<()> {
    run_with_session(client, base, None).await
}

pub async fn run_with_session(
    client: reqwest::Client,
    base: String,
    imported: Option<three_yiddish_client::session::TerminalFile>,
) -> Result<()> {
    run_interactive(client, base, imported, None, false).await
}
pub async fn run_interactive(
    client: reqwest::Client,
    base: String,
    imported: Option<three_yiddish_client::session::TerminalFile>,
    start: Option<tokio::sync::oneshot::Sender<()>>,
    local: bool,
) -> Result<()> {
    let local_api = three_yiddish_client::LocalService::new(client.clone(), &base);
    let (activate, local_ready) = tokio::sync::oneshot::channel();
    let (signal, trigger) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        if trigger.await.is_ok() {
            if let Some(start) = start {
                let _ = start.send(());
            }
            let _ = activate.send(());
        }
    });
    // Only the portable, text-only fields cross into the native resume schema.
    // A fresh ID prevents autosave from overwriting an existing session.
    let imported = imported
        .map(|mut file| {
            file.session.id = uuid::Uuid::new_v4().to_string();
            serde_json::from_slice::<Resume>(&serde_json::to_vec(&file)?)
        })
        .transpose()
        .context("Cannot restore terminal session")?;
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
        if local_ready.await.is_err() {
            return;
        }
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
            let (path, replies) = match job {
                Job::Transcribe(path, replies) => (path, replies),
                Job::LiveChunk {
                    generation,
                    kind,
                    pcm,
                    host,
                } => {
                    let audio_ms = u64::try_from(pcm.len())
                        .unwrap_or(u64::MAX)
                        .saturating_mul(1000)
                        / 16_000;
                    let started = std::time::Instant::now();
                    let result =
                        match tokio::task::spawn_blocking(move || crate::asr::wav(&pcm)).await {
                            Ok(Ok(wav)) => match host {
                                Some(h) => h.chunk(wav, kind).await,
                                None => transcribe_wav(&client, &base, wav, None).await,
                            },
                            Ok(Err(e)) => Err(e),
                            Err(e) => Err(anyhow::anyhow!("Cannot encode live chunk: {e}")),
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
            let result = tokio::select! {
                biased;
                () = replies.closed() => continue,
                result = transcribe(&client, &base, &path, &replies) => result.map_err(|e| e.to_string()),
            };
            if crate::share::active() {
                let took = started.elapsed();
                // Which engine ran it: the service's own word, read just after.
                let engine = tokio::select! {
                    () = replies.closed() => continue,
                    status = async {
                        let status = json_response(client.get(format!("{base}/v1/status")).send().await?).await?;
                        anyhow::Ok(status["compute"]["mode"].as_str().map(str::to_owned))
                    } => status.ok().flatten(),
                };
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
            let _ = replies.send(Update::Done(result));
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
        terminal(
            rx,
            jobs,
            compute_actions,
            pair_actions,
            play_jobs,
            tx,
            Startup {
                imported,
                signal,
                local,
                local_api,
            },
        )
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
    if exit.used_local && exit.refresh.is_none() && crate::share::active() {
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
struct Startup {
    imported: Option<Resume>,
    signal: tokio::sync::oneshot::Sender<()>,
    local: bool,
    local_api: three_yiddish_client::LocalService,
}
fn terminal(
    mut updates: mpsc::UnboundedReceiver<Update>,
    jobs: mpsc::UnboundedSender<Job>,
    compute_actions: mpsc::UnboundedSender<bool>,
    pair_actions: mpsc::UnboundedSender<bool>,
    play_jobs: mpsc::UnboundedSender<playground::Job>,
    tx: mpsc::UnboundedSender<Update>,
    startup: Startup,
) -> Result<Exit> {
    let Startup {
        imported,
        signal,
        local,
        local_api,
    } = startup;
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
    crossterm::execute!(
        std::io::stdout(),
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange
    )?;
    // Background check for a newer app and model; never blocks the screen, silent offline.
    let check_tx = tx.clone();
    std::thread::spawn(move || {
        let app = crate::update::latest()
            .ok()
            .filter(|v| crate::update::newer(env!("CARGO_PKG_VERSION"), v));
        let _ = check_tx.send(Update::AppAvailable(app));
    });
    // Fetch the model catalog only once, when the user first chooses Local.
    let check_tx = tx.clone();
    let mut local_checks = Some(move || {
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
        let _ = check_tx.send(Update::ModelAvailable(model));
        let _ = check_tx.send(Update::Catalog(crate::model::catalog(
            &crate::paths::models(),
        )));
        if crate::chat::installed().is_none() {
            let _ = check_tx.send(Update::ChatSize(crate::chat::size().ok().flatten()));
        }
    });
    let initial_models = crate::paths::models();
    let initial_catalog = crate::model::catalog_offline(&initial_models);
    let mut state = Screen {
        model_switch: model_switch_label(&initial_catalog),
        catalog: initial_catalog,
        ..Screen::default()
    };
    let demo = std::env::var_os("THREE_YIDDISH_DEMO").is_some();
    let mut store = sessions::Store::new("state/sessions".into(), !demo);
    let mut saved_at = std::time::Instant::now();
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
    if std::env::var_os("THREE_YIDDISH_TUI_RESUME").is_none() {
        match store.list() {
            Ok(list) => {
                if let Some(saved) = list.into_iter().next() {
                    saved.apply(&mut state);
                }
            }
            Err(error) => state.notice = format!("Cannot load sessions: {error}"),
        }
    }
    if let Some(imported) = imported {
        imported.apply(&mut state);
        playground_view = Some(false);
    }
    if !demo && !cfg!(target_os = "android") {
        state.hub.local_api = Some(local_api);
        state.hub.refresh_active_model();
        state.hub.init(Some(signal), !local);
        if state.chat {
            state.hub.start_local();
        }
    } else {
        let _ = signal.send(());
    }
    state.font_offer = crate::font::wanted();
    state.playground = crate::phone::playground();
    // Sharing: asked once (a fresh install, or one from before the question), never on the
    // owner's own computer; what has waited an hour goes now.
    state.sharing = crate::share::on();
    if !state.hub.hosted && crate::share::ask() {
        state.share_card = Some(ShareCard::Ask);
    }

    let mut share_seen = std::time::Instant::now();
    // Takes' temporary files a closed window left behind go first.
    if state.playground {
        playground::sweep(false);
    }
    // With the playground on, the app opens in it (or where Refresh left it).
    state.play.view = !state.hub.hosted
        && state.playground
        && playground_view.unwrap_or_else(crate::phone::owner);
    if !state.playground || state.hub.hosted {
        state.pair_view = false;
    } else if crate::paths::pair_code().exists() {
        // A phone was paired when the app last ran (or before this Refresh): its link works
        // again without a click.
        pair_actions.send(true)?;
        state.pair_busy = true;
    }
    // THREE_YIDDISH_DEMO: canned replies, for trying the screen without a microphone.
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
    let mut live_hold = reader::Hold::default();
    // The microphone was last used then (None: it is closed).
    let mut mic_used: Option<std::time::Instant> = None;
    let mut hits = Vec::new();
    let mut dirty = true;
    loop {
        if (!state.hub.hosted || state.hub.needs_catalog)
            && let Some(checks) = local_checks.take()
        {
            if !state.hub.hosted {
                crate::share::nudge(false);
            }
            std::thread::spawn(checks);
        }
        let frame_start = std::time::Instant::now();
        dirty |= hub::poll(&mut state);
        if state.chat {
            state.hub.start_local();
        }
        if recording(&state) || live_active(&state) {
            mic_used = Some(std::time::Instant::now());
        } else if mic_used.is_some_and(|at| at.elapsed() >= MIC_REST) {
            crate::audio::rest();
            mic_used = None;
        }
        while let Some(update) = state.pending.as_mut().and_then(stream::Pending::next) {
            if matches!(update, Update::Done(_)) {
                state.pending = None;
            }
            events::apply(&mut state, update, &play_jobs);
            dirty = true;
            stirred = std::time::Instant::now();
        }
        while let Ok(update) = updates.try_recv() {
            // The regular status look every second is not news unless something actually changed.
            let changed = match &update {
                Update::Status(v) => state.status.as_ref() != Some(v),
                Update::Pair(Ok(v), false) => state.pair.as_ref() != Some(v),
                _ => true,
            };
            if changed {
                dirty = true;
            }
            if !matches!(update, Update::Status(_) | Update::Pair(_, false)) {
                stirred = std::time::Instant::now();
            }
            events::apply(&mut state, update, &play_jobs);
        }
        // The microphone could not be opened (found out in the background).
        if let Some(error) = state.recording.as_mut().and_then(|r| r.failed()) {
            state.recording = None;
            state.recording_path = None;
            state.dictating = false;
            state.play.recording = false;
            state.notice = error;
            state.notice_since = None;
            dirty = true;
        }
        // The recording hit its time limit by itself.
        if state.recording.as_ref().is_some_and(|r| r.finished()) {
            finish_recording(&mut state, &tx);
            dirty = true;
        }
        if live_hold.ready(std::time::Instant::now()) {
            reader::toggle(&mut state, demo);
            dirty = true;
        }
        // Continuous Live transcription: drain audio, send rolling previews mid-sentence
        // when the worker is idle, and commit final utterances cleanly on pauses.
        if state.live.is_some() {
            let mut live_error = None;
            let mut demo_tick = false;
            let mut next_job = None;
            let mut drained = false;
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
                            Ok(pcm) => live.push_pcm(&pcm),
                            Err(err) => live_error = Some(err.to_string()),
                        }
                    }
                }
                if !live.demo && live_error.is_none() {
                    if let Some((pcm, kind)) = live.take_next_chunk() {
                        next_job = Some(Job::LiveChunk {
                            generation: live.generation,
                            kind,
                            pcm,
                            host: state.live_host.clone(),
                        });
                    } else {
                        drained = live.recorder.is_none() && !live.in_flight;
                    }
                }
            }
            if drained {
                archive_live(&mut state);
            }
            if let Some(err) = live_error {
                archive_live(&mut state);
                state.notice = err;
                state.notice_since = None;
            } else {
                if demo_tick {
                    sync_live_bubble(&mut state);
                } else if let Some(reader) = state.live.as_mut().and_then(|l| l.reader.as_mut()) {
                    reader.advance(std::time::Instant::now());
                }
                if let Some(job) = next_job {
                    jobs.send(job)?;
                }
            }
        }
        if state.voice_play.is_none() && state.playback.as_mut().is_some_and(|p| p.done()) {
            state.playback = None;
            dirty = true;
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
        let had_notice = state.notice_since.is_some();
        let had_copied = state.copied.is_some();
        let had_voice = state.voice_play.is_some();
        voice::tick(&mut state);
        events::expire_notice(&mut state, std::time::Instant::now());
        playground::tick(&mut state, &play_jobs);
        if had_voice
            || (had_notice && state.notice_since.is_none())
            || (had_copied && state.copied.is_none())
        {
            dirty = true;
        }
        // `3yiddish share on|off` in a shell shows here within a second.
        if share_seen.elapsed() >= Duration::from_secs(1) {
            share_seen = std::time::Instant::now();
            let now_sharing = crate::share::on();
            if state.sharing != now_sharing {
                state.sharing = now_sharing;
                dirty = true;
            }
            if state.share_card == Some(ShareCard::Ask) && !crate::share::ask() {
                state.share_card = None;
                dirty = true;
            }
        }
        if saved_at.elapsed() >= Duration::from_secs(1) {
            if let Err(e) = store.save(&state) {
                state.notice = format!("Cannot save session: {e}");
                dirty = true;
            }
            saved_at = std::time::Instant::now();
        }
        if !state.chat
            && (state.hub.hosted
                || (state.hub.enabled && state.hub.is_private())
                || state.retry.is_some_and(|i| state.private_rows.contains(&i)))
            && let Some(index) = state.retry.take()
        {
            hub::retry(&mut state, index);
            dirty = true;
        }
        if let Some(index) = state.retry.take()
            && let Some(job) = messages::retry(&mut state, index)
        {
            state.history.offset = 0;
            state.busy = true;
            jobs.send(job)?;
            dirty = true;
        }
        if let Some(index) = state.history.target.take() {
            let w = terminal.size()?.width;
            let width = usize::from(w.saturating_sub(if w >= 80 { 4 } else { 2 }));
            let wrap = if w < 40 {
                width.saturating_sub(2).max(1)
            } else {
                (width * 3 / 4).clamp(20, 76)
            };
            state.history.offset = (index + 1..state.plain_log.len())
                .map(|i| history::height(&state, i, wrap, round_theme().is_some()))
                .sum();
            dirty = true;
        }
        // Active work (recording, live, busy, playback) keeps full 20 Hz pace.
        // Idle rain pauses after `rain::IDLE` or on `FocusLost`, skipping `terminal.draw`
        // completely so GPU-accelerated terminals (Ghostty/Hyprland) stay at 0% idle load.
        let active = recording(&state)
            || live_active(&state)
            || state.busy
            || state.upgrading
            || state.progress.is_some()
            || state.voice_play.is_some()
            || state.playback.is_some()
            || state.play.thinking
            || state.play.recording;
        let lively = active || (!state.unfocused && stirred.elapsed() < Duration::from_secs(3));
        let rain_animating = rain::animating(&state, stirred.elapsed(), active);
        if rain_animating {
            state.rain_paused_at = None;
        } else if rain::enabled(&state) && state.rain_paused_at.is_none() {
            state.rain_paused_at = Some(started().elapsed().as_secs_f32());
        }
        if dirty || lively || rain_animating {
            hits.clear();
            terminal.draw(|f| {
                hits = draw_plain(f, &state);
                navigation::highlight(f, &state, &hits);
                hub::draw(&mut state, f);
                if let Some(menu) = &mut state.palette {
                    menu.draw(f);
                }
            })?;
            dirty = false;
        }
        if !state.play.view && !state.pair_view {
            state.history.offset = state.history.offset.min(state.history.limit.get());
        }
        // A key asked for by a click (or by Space to talk) is not one the user typed.
        let mut typed = false;
        let key = if let Some(code) = state.pending_key.take() {
            dirty = true;
            KeyEvent::new(code, KeyModifiers::NONE)
        } else {
            let pace = if lively {
                50
            } else if rain_animating {
                125
            } else {
                500
            };
            // Include layout, rasterization and terminal writes in the live frame budget.
            let wait = if state
                .live
                .as_ref()
                .and_then(|l| l.reader.as_ref())
                .is_some_and(reader::Reader::moving)
            {
                Duration::from_micros(8_333).saturating_sub(frame_start.elapsed())
            } else if live_active(&state) {
                Duration::from_micros(16_667).saturating_sub(frame_start.elapsed())
            } else {
                Duration::from_millis(pace)
            };
            if !event::poll(wait)? {
                continue;
            }
            let mut input = event::read()?;
            dirty = true;
            if state.hub.opened()
                && !matches!(input,Event::Key(k) if k.code==KeyCode::Char('q') && k.modifiers.contains(KeyModifiers::CONTROL))
            {
                hub::input(&mut state, input);
                continue;
            }
            if state.hub.submitting() {
                match input {
                    Event::Key(k) if k.kind == KeyEventKind::Press && k.code == KeyCode::Esc => {
                        hub::cancel(&mut state)
                    }
                    Event::Mouse(m)
                        if m.kind == MouseEventKind::Down(MouseButton::Left)
                            && hit_at(&hits, m.column, m.row)
                                == Some(Click::CancelTranscription) =>
                    {
                        hub::cancel(&mut state)
                    }
                    Event::Key(k)
                        if k.code == KeyCode::Char('q')
                            && k.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        break;
                    }
                    _ => {}
                }
                continue;
            }
            if live_hold.handle(&input, &hits, std::time::Instant::now(), &mut state, demo) {
                continue;
            }
            match input {
                Event::FocusLost => {
                    state.unfocused = true;
                    dirty = state.hover.take().is_some();
                    continue;
                }
                Event::FocusGained => {
                    state.unfocused = false;
                    state.rain_paused_at = None;
                    stirred = std::time::Instant::now();
                    continue;
                }
                _ => {
                    state.unfocused = false;
                    stirred = std::time::Instant::now();
                }
            }
            if let Event::Mouse(mouse) = input
                && let Some(menu) = state.palette.as_mut()
            {
                let size = terminal.size()?;
                let Some(code) = menu.mouse(mouse, Rect::new(0, 0, size.width, size.height)) else {
                    continue;
                };
                input = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
            }
            if matches!(
                input,
                Event::Resize(..)
                    | Event::FocusLost
                    | Event::Key(_)
                    | Event::Mouse(event::MouseEvent {
                        kind: MouseEventKind::Down(_),
                        ..
                    })
            ) {
                state.hover = None;
            }
            match input {
                Event::Paste(value) if state.palette.is_some() => {
                    if let Some(menu) = state.palette.as_mut() {
                        menu.paste(&value);
                    }
                    continue;
                }

                Event::Key(key)
                    if key.kind == KeyEventKind::Press
                        && state.palette.is_some()
                        && !(key.code == KeyCode::Char('q')
                            && key.modifiers.contains(KeyModifiers::CONTROL)) =>
                {
                    let menu = state.palette.take().unwrap();
                    match menu.key(key, &mut state, &mut store) {
                        Ok(Some(action))
                            if hits.iter().any(|h| h.action == action)
                                || hosted_shortcut(&state, action)
                                || matches!(
                                    action,
                                    Click::CopyAt(_)
                                        | Click::VoiceToggle(_)
                                        | Click::Key(KeyCode::F(9))
                                ) =>
                        {
                            match click(
                                &mut state,
                                action,
                                &tx,
                                &compute_actions,
                                &pair_actions,
                                &play_jobs,
                            )? {
                                Some(k) => k,
                                None => continue,
                            }
                        }
                        Err(e) => {
                            state.notice = e.to_string();
                            continue;
                        }
                        _ => continue,
                    }
                }
                Event::Paste(value) if state.correction.is_some() => {
                    if let Some(edit) = &mut state.correction {
                        edit.paste(&value);
                    }
                    continue;
                }
                Event::Mouse(mouse) if state.correction.is_some() => {
                    if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
                        continue;
                    }
                    match hit_at(&hits, mouse.column, mouse.row) {
                        Some(Click::Key(code @ (KeyCode::Enter | KeyCode::Esc))) => {
                            KeyEvent::new(code, KeyModifiers::NONE)
                        }
                        _ => continue,
                    }
                }
                Event::Mouse(mouse) if mouse.kind == MouseEventKind::Moved => {
                    state.hover = Some(messages::Hover::at(&hits, mouse.column, mouse.row));
                    continue;
                }
                Event::Key(key) if state.correction.is_some() => key,
                Event::Key(key)
                    if key.kind == KeyEventKind::Press
                        && (!state.play.view
                            || state.play.focus.is_none()
                            || key.code == KeyCode::BackTab)
                        && matches!(key.code, KeyCode::Tab | KeyCode::BackTab) =>
                {
                    navigation::advance(
                        &mut state,
                        &hits,
                        key.code == KeyCode::BackTab || key.modifiers.contains(KeyModifiers::SHIFT),
                    );
                    continue;
                }
                Event::Key(key)
                    if key.kind == KeyEventKind::Press
                        && key.code == KeyCode::Enter
                        && navigation::active(&state, &hits).is_some() =>
                {
                    let action = state.focus.take().unwrap();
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
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Press
                        && state.focus.take().is_some()
                        && key.code == KeyCode::Esc
                    {
                        continue;
                    }
                    state.hover = None;
                    typed = true;
                    key
                }
                Event::Paste(_)
                    if state.share_card.is_some()
                        || state.pair_view
                        || state.chat_card
                        || state.model_card.is_some()
                        || state.play.consent
                        || (!state.play.view
                            && (state.attachment.is_some()
                                || recording(&state)
                                || live_active(&state))) =>
                {
                    continue;
                }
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
                Event::Mouse(mouse)
                    if !state.pair_view
                        && state.share_card.is_none()
                        && matches!(
                            mouse.kind,
                            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                        ) =>
                {
                    state.hover = None;
                    let up = mouse.kind == MouseEventKind::ScrollUp;
                    if let Some(reader) = state.live.as_mut().and_then(|l| l.reader.as_mut()) {
                        reader.scroll(up);
                    } else {
                        state.history.scroll(up, 3);
                    }
                    continue;
                }
                Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                    state.focus = None;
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
        if key.code == KeyCode::Char('q') && key.modifiers.contains(KeyModifiers::CONTROL) {
            break;
        }
        if !state.pair_view
            && !state.play.view
            && state.share_card.is_none()
            && state.correction.is_none()
            && !state.chat_card
            && state.model_card.is_none()
            && !state.play.consent
            && (key.modifiers.contains(KeyModifiers::CONTROL)
                || (key.code == KeyCode::Char('/')
                    && key.modifiers.is_empty()
                    && state.input.is_empty()))
        {
            match key.code {
                KeyCode::Char('y') if state.input.is_empty() && !state.editor.can_redo() => {
                    if let Some((&i, _)) = state.tracks.last_key_value()
                        && let Some((_, text)) = state.plain_log.get(i).cloned()
                    {
                        copy_text(&mut state, &text, &tx);
                    }
                    continue;
                }
                KeyCode::Char('k' | '/') => {
                    state.palette = Some(palette::Palette::commands(&state, &hits));
                    continue;
                }
                KeyCode::Char('f') => {
                    match palette::Palette::search(&state, &mut store) {
                        Ok(menu) => state.palette = Some(menu),
                        Err(e) => state.notice = e.to_string(),
                    }
                    continue;
                }
                KeyCode::Char('e') => {
                    state.notice = match sessions::export(&state, "txt", None) {
                        Ok(path) => format!("Saved {}", path.display()),
                        Err(e) => e.to_string(),
                    };
                    continue;
                }
                _ => {}
            }
        }
        if !state.pair_view
            && !state.play.view
            && state.share_card.is_none()
            && state.correction.is_none()
            && !state.chat_card
            && state.model_card.is_none()
            && !state.play.consent
            && voice::shortcut(&mut state, key)
        {
            continue;
        }
        if !state.pair_view
            && !state.play.view
            && state.share_card.is_none()
            && !recording(&state)
            && !live_active(&state)
            && !state.chat_card
            && state.model_card.is_none()
            && !state.play.consent
            && state.attachment.is_none()
            && transcript::handle(&mut state, key)
        {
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
        if !state.play.view && !state.pair_view && !recording(&state) && !live_active(&state) {
            if key.code == KeyCode::Esc && state.pending.is_some() {
                stream::Pending::cancel(&mut state);
                continue;
            }
            if key.code == KeyCode::Char('o')
                && key.modifiers.contains(KeyModifiers::CONTROL)
                && !state.busy
            {
                pick_file(tx.clone());
                continue;
            }
            if state.attachment.is_some() {
                match key.code {
                    KeyCode::Esc | KeyCode::Delete | KeyCode::Backspace => {
                        review::discard(&mut state);
                        continue;
                    }
                    KeyCode::Char(' ') => {
                        review::listen(&mut state);
                        continue;
                    }
                    KeyCode::Char('t') if state.own_take => {
                        if let Err(e) = review::trim(&mut state) {
                            state.notice = e.to_string();
                        }
                        continue;
                    }
                    KeyCode::F(10) if state.own_take => {
                        review::discard(&mut state);
                        state.pending_key = Some(KeyCode::F(10));
                        continue;
                    }
                    KeyCode::Enter => {}
                    KeyCode::Char('c' | 'r') if key.modifiers.contains(KeyModifiers::CONTROL) => {}
                    _ => continue,
                }
            }
        }
        // Space, with nothing typed: hold to talk, let go to review; a single tap starts and
        // another tap stops. Terminals do not say when a key is released, but a held key
        // repeats, so a run of Spaces is a hold and its end is the release.
        // (On the playground the chat's typing is not on screen, so it does not count.)
        if key.code == KeyCode::Char(' ')
            && key.modifiers.is_empty()
            && !live_active(&state)
            && (state.input.is_empty() || state.play.view)
            && !state.busy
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
        if typed
            && !state.play.view
            && !state.pair_view
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'x'))
        {
            let range = state.editor.selection(&state.input);
            if !range.is_empty() {
                let selected = state.input[range].to_string();
                copy_text(&mut state, &selected, &tx);
                if key.code == KeyCode::Char('x') && state.notice == "Copied." {
                    state.editor.insert(&mut state.input, "");
                }
                continue;
            }
        }
        if key.code == KeyCode::F(9) && state.attachment.is_none() && state.correction.is_none() {
            reader::toggle(&mut state, demo);
            continue;
        }
        if typed
            && let Some(reader) = state.live.as_mut().and_then(|l| l.reader.as_mut())
            && reader.navigate(key.code)
        {
            continue;
        }
        if typed
            && !state.play.view
            && (recording(&state) || live_active(&state))
            && !matches!(key.code, KeyCode::Esc | KeyCode::F(10) | KeyCode::F(11))
            && !key.modifiers.contains(KeyModifiers::CONTROL)
        {
            continue;
        }
        if typed
            && !state.play.view
            && !state.pair_view
            && !(key.code == KeyCode::End
                && (key.modifiers.contains(KeyModifiers::CONTROL) || state.input.is_empty()))
            && state.editor.key(&mut state.input, key)
        {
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
                store.save(&state)?;
                match Resume::capture(&state).save() {
                    Ok(path) => {
                        return Ok(Exit {
                            used_local: local_checks.is_none(),
                            refresh: Some(path),
                        });
                    }
                    Err(error) => state.notice = format!("Cannot refresh: {error}"),
                }
            }
            KeyCode::Char('l')
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && !state.play.view
                    && !state.pair_view =>
            {
                toggle_live(&mut state, demo);
            }
            KeyCode::F(11) => toggle_live(&mut state, demo),
            KeyCode::Esc if live_active(&state) => stop_live(&mut state),
            KeyCode::Esc if (typed || state.dictating) && recording(&state) && !state.play.view => {
                state.demo_rec = None;
                state.recording = None;
                state.recording_path = None;
                state.dictating = false;
                state.notice = "Recording cancelled".into();
            }
            KeyCode::Esc if typed && state.voice_play.is_some() => {
                state.voice_play = None;
                state.playback = None;
            }
            KeyCode::Esc if typed => state.history.offset = 0,
            KeyCode::Esc => break,
            KeyCode::PageUp | KeyCode::PageDown if !state.play.view => {
                state.history.page(key.code == KeyCode::PageUp);
            }
            KeyCode::End
                if key.modifiers.contains(KeyModifiers::CONTROL) || state.input.is_empty() =>
            {
                state.history.offset = 0
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
            KeyCode::Char('v') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                paste_clipboard(&mut state);
            }
            KeyCode::Enter
                if !state.busy
                    && !recording(&state)
                    && !live_active(&state)
                    && (state.attachment.is_some() || !state.input.trim().is_empty()) =>
            {
                state.history.offset = 0;
                if !state.chat
                    && (state.hub.hosted
                        || (state.hub.enabled
                            && state.hub.is_private()
                            && state.attachment.is_some()))
                {
                    hub::submit(&mut state, None);
                    continue;
                }
                let text = state.input.trim().to_owned();
                let owned = state.own_take;
                if let Some(voice) = review::take(&mut state) {
                    let path = voice.path.clone();
                    if !path.is_file() {
                        state.notice = "Attachment is no longer available.".into();
                        continue;
                    }
                    state.voices.insert(state.plain_log.len(), voice);
                    state.plain_log.push((true, String::new()));
                    jobs.send(if state.chat {
                        Job::Chat {
                            log: state.plain_log.clone(),
                            audio: Some(path),
                        }
                    } else {
                        stream::Pending::start(&mut state, path, owned)
                    })?;
                    state.busy = true;
                } else if Path::new(&text).is_file() {
                    state.attachment = Some(text.into());
                    state.input.clear();
                    state.editor = Default::default();
                } else if state.chat && !demo {
                    state.plain_log.push((true, text));
                    state.input.clear();
                    state.editor = Default::default();
                    jobs.send(Job::Chat {
                        log: state.plain_log.clone(),
                        audio: None,
                    })?;
                    state.busy = true;
                } else if demo {
                    state.plain_log.push((true, text));
                    state.input.clear();
                    state.editor = Default::default();
                    demo_reply(&mut state, tx.clone());
                } else {
                    if state.hub.enabled {
                        hub::translate_local(&mut state)
                    } else {
                        state.notice = "That is not an audio file.".into();
                    }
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
            _ => {}
        }
    }
    store.save(&state)?;
    Ok(Exit {
        used_local: local_checks.is_none(),
        refresh: None,
    })
}
/// Shorten service errors for narrow terminals.
fn plain_alert(error: &str) -> String {
    let said = match error.strip_prefix("HTTP ") {
        Some(rest) => rest.split_once(": ").map_or(rest, |(_, said)| said),
        None => error,
    };
    if said.starts_with("No Transcribe model yet") {
        "Open Commands and choose Download model.".into()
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
