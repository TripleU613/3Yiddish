slint::include_modules!();

/// Matches `src/chat.rs::platform()`: local chat runs desktop-only helper
/// binaries (`llama-server` + `3yiddish-translate`), not on Android, Intel Mac, or Windows ARM64.
pub(crate) const CHAT_AVAILABLE: bool = !cfg!(target_os = "android")
    && !(cfg!(target_os = "macos") && cfg!(target_arch = "x86_64"))
    && !(cfg!(target_os = "windows") && cfg!(target_arch = "aarch64"));

#[cfg(target_os = "android")]
mod android;
mod audio;
mod auto_update;
mod balance;
mod batch;
mod bench;
mod capture;
mod correction;
mod devices;
mod dictation;
mod engine;
mod evaluation;
mod exports;
mod history;
#[allow(dead_code)]
#[path = "../../src/tui/live.rs"]
mod live;
#[cfg(target_os = "macos")]
mod mac_mic;
mod models;
mod notices;
mod opus;
#[cfg(not(target_os = "android"))]
mod pairing;
mod palette;
mod playground;
mod quantize;
mod reader;
#[cfg(not(target_os = "android"))]
mod reload;
mod terminal;
mod tools;
mod updates;
#[cfg(target_os = "windows")]
mod windows_input;
use anyhow::{Context, Result, bail, ensure};
#[cfg(not(target_os = "android"))]
use client::desktop;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc, sync::mpsc, time::Duration};
use three_yiddish_client::{self as client, Hosted};

type File = (String, Vec<u8>);
// Return the submitted text with the result. A failed request must restore
// the exact visible draft, including any IME composition at the time of submit.
enum ContributionDraft {
    Correction(String),
    Note(String),
    Link(String),
    Dispute(String),
}

impl ContributionDraft {
    fn restore(self, u: &AppWindow) {
        match self {
            ContributionDraft::Correction(text) => review_clip(u, &text),
            ContributionDraft::Note(note) => {
                panel(u, "Submit for review", "", "Optional note", &["Choose ZIP"]);
                u.set_answer(note.into());
            }
            ContributionDraft::Link(raw) => link_form(u, &raw),
            ContributionDraft::Dispute(raw) => dispute_form(u, &raw),
        }
    }
}

use client::Operation;

enum Update {
    Consent,
    PlaygroundReady(Option<Box<client::companion::Managed>>),
    Play(Result<client::playground::Reply>),
    #[cfg(target_os = "android")]
    Converted(tempfile::TempDir, String),
    #[cfg(target_os = "android")]
    ConversionSaved,
    Release(client::updates::Check),
    Verified(std::fs::File),
    PackageSaved,
    #[cfg(not(target_os = "android"))]
    InstallerStarted,
    #[cfg(not(target_os = "android"))]
    Phone(client::pairing::Action, serde_json::Value),
    Report(String),
    Convert(Vec<serde_json::Value>),
    TerminalSession(Box<client::session::TerminalFile>),
    Suite(String, Vec<u8>),
    Evaluated(serde_json::Value),
    Benchmark(serde_json::Value),
    Reference(bench::Bench),
    BenchFiles(i32, Vec<(String, std::fs::File)>),
    #[cfg(target_os = "android")]
    ModelSelection(i32, String, String),
    NeedsModel(bench::Bench),
    Started(Box<client::companion::Managed>, bool),
    Stopped,
    Transcript(String, serde_json::Value, Option<Vec<u8>>),
    Diagnostics(serde_json::Value, bool),
    Chat(client::Conversation, serde_json::Value, String, bool),
    Score(f64),
    Knowledge(String),
    Speech(Vec<u8>),
    File(File),
    #[cfg(target_os = "android")]
    BatchFiles(Vec<(String, String)>),
    #[cfg(target_os = "android")]
    ScoreFile(bool, Vec<u8>),
    Saved(&'static str),
    BatchReadFailed(anyhow::Error),
    Archive(client::Archive),
    UploadProgress(client::UploadProgress),
    Engine(String),
    Account(String, i64, Option<client::privacy::Preferences>),
    Privacy(client::privacy::Preferences),
    Devices(Vec<client::devices::Device>),
    DeviceRemoved,
    Renewed,
    Job(serde_json::Value),
    Ledger(client::ledger::History),
    SignedIn(String),
    SignedOut(Result<()>),
    Clip(client::Clip),
    Notifications(client::NotificationInbox),
    NotificationsCleared,
    Submissions(Vec<client::Submission>),
    GatedModel(client::GatedModel),
    ModelActivated(String, String),
    Receipt(Result<String>, ContributionDraft),
    Reply(String, String, bool, Operation),
    Draft(String),
}
#[derive(Default)]
struct Side {
    history_distance: f32,
    draft: SharedString,
    messages: Vec<Message>,
    file: Option<File>,
    own_take: bool,
    private_note: bool,
    private_draft: bool,
    voices: std::collections::BTreeMap<usize, File>,
    cues: std::collections::BTreeMap<usize, Vec<correction::Cue>>,
    corrections: Vec<correction::Change>,
    restored_timings: std::collections::BTreeMap<usize, serde_json::Value>,
    transcripts: std::collections::BTreeMap<usize, serde_json::Value>,
}
#[derive(Default)]
struct Session {
    history_distance: f32,
    other: Side,
    chatting: bool,
    transcription: String,
    local: bool,
    cues: std::collections::BTreeMap<usize, Vec<correction::Cue>>,
    corrections: Vec<correction::Change>,
    restored_timings: std::collections::BTreeMap<usize, serde_json::Value>,
    transcripts: std::collections::BTreeMap<usize, serde_json::Value>,
    chat: client::Conversation,
    model: String,
    last_chat: Option<serde_json::Value>,
    name: String,
    folder: String,
    messages: Vec<Message>,
    draft: SharedString,
    file: Option<File>,
    own_take: bool,
    private_note: bool,
    private_draft: bool,
    voices: std::collections::BTreeMap<usize, File>,
}
#[cfg(not(target_os = "android"))]
struct BrowserLogin {
    task: tokio::task::JoinHandle<()>,
    reply: mpsc::Receiver<Result<desktop::BrowserReturn>>,
}
#[cfg(not(target_os = "android"))]
impl Drop for BrowserLogin {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Session {
    fn stage_audio(&mut self, file: File, recorded: bool) -> Result<()> {
        ensure!(
            self.file.is_none() || (recorded && self.own_take),
            "Finish the current take first"
        );
        self.file = Some(file);
        self.own_take = recorded;
        Ok(())
    }
    fn trim_take(&mut self) -> Result<f64> {
        ensure!(self.own_take, "Only new recordings can be trimmed");
        let (_, data) = self.file.as_mut().context("No recording")?;
        let trimmed = audio::trim_take(data)?;
        let duration = |bytes: &[u8]| -> Result<f64> {
            let wav = hound::WavReader::new(std::io::Cursor::new(bytes))?;
            Ok(f64::from(wav.duration()) / f64::from(wav.spec().sample_rate))
        };
        let removed = duration(data)? - duration(&trimmed)?;
        *data = trimmed;
        Ok(removed)
    }
    fn take_audio(&mut self) -> Option<File> {
        // Sending or removing a locked take must not publish a leftover draft to history.
        self.private_draft |= self.private_note;
        self.private_note = false;
        self.own_take = false;
        self.file.take()
    }
    // Return the visible side first. Never put message text in result labels.
    fn search_sides(&self, label: &str, query: &str) -> [bool; 2] {
        if query.is_empty() {
            return [true, false];
        }
        let matches = |draft: &str, messages: &[Message]| {
            draft.to_lowercase().contains(query)
                || messages
                    .iter()
                    .any(|m| m.body.to_lowercase().contains(query))
        };
        let here = matches(&self.draft, &self.messages);
        let other = matches(&self.other.draft, &self.other.messages);
        [
            here || (!other && label.to_lowercase().contains(query)),
            other,
        ]
    }
    fn last_transcript(&self) -> Option<usize> {
        self.transcripts
            .keys()
            .next_back()
            .max(self.restored_timings.keys().next_back())
            .copied()
    }
    fn timing_source(&self, index: usize) -> Option<&serde_json::Value> {
        self.transcripts
            .get(&index)
            .or_else(|| self.restored_timings.get(&index))
    }
    fn switch(&mut self) {
        use std::mem::swap;
        swap(&mut self.history_distance, &mut self.other.history_distance);
        swap(&mut self.draft, &mut self.other.draft);
        swap(&mut self.messages, &mut self.other.messages);
        swap(&mut self.voices, &mut self.other.voices);
        swap(&mut self.cues, &mut self.other.cues);
        swap(&mut self.corrections, &mut self.other.corrections);
        swap(&mut self.restored_timings, &mut self.other.restored_timings);
        swap(&mut self.transcripts, &mut self.other.transcripts);
        swap(&mut self.private_draft, &mut self.other.private_draft);
        swap(&mut self.private_note, &mut self.other.private_note);
        swap(&mut self.own_take, &mut self.other.own_take);
        swap(&mut self.file, &mut self.other.file);
        self.chatting = !self.chatting;
    }
}
// Only this request owns its receiver. Dropping it also discards a result
// that raced the user's cancellation, even if another send starts immediately.
struct Transcription {
    task: tokio::task::JoinHandle<()>,
    done: mpsc::Receiver<Result<Update>>,
    hosted_id: Option<mpsc::Receiver<String>>,
}

impl Drop for Transcription {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct State {
    transcription: Option<Transcription>,
    preview: terminal::Preview,
    balance: balance::Balance,
    // Only for the current sign-in. Never serialize a lookup or replay a request.
    job_after_login: Option<String>,
    contribution_after_login: Option<ContributionDraft>,
    devices: Vec<client::devices::Device>,
    selected_device: usize,
    book: playground::Book,
    automatic: auto_update::Automatic,
    updater: updates::Updater,
    models: models::Switcher,
    #[cfg(not(target_os = "android"))]
    phone: pairing::Phone,
    managed: Option<Box<client::companion::Managed>>,
    dictation: dictation::Dictation,
    local: client::LocalService,
    batch: batch::Batch,
    bench: bench::Bench,
    install: tools::Install,
    conversion: quantize::Conversion,
    eval: evaluation::Evaluation,
    rt: tokio::runtime::Runtime,
    tx: mpsc::Sender<Result<Update>>,
    mic: Option<audio::Mic>,
    player: Option<audio::Playback>,
    history: Option<history::Store>,
    palette_actions: Vec<String>,
    palette_formats: exports::SessionFormats,
    back_stack: Vec<String>,
    navigating_back: bool,
    session_query: String,
    sessions: Vec<Session>,
    index: usize,
    pending_word: Option<correction::Change>,
    pending_draft: Option<SharedString>,
    edit: usize,
    export_target: exports::Target,
    clip: Option<client::Clip>,
    archive: Option<client::Archive>,
    diagnostics: String,
    speech: Option<Vec<u8>>,
    gold: Option<Vec<u8>>,
    #[cfg(target_os = "android")]
    login: Option<client::Login>,
    #[cfg(target_os = "android")]
    pending_export: String,
    #[cfg(target_os = "android")]
    pending_mic: Option<String>,
    #[cfg(target_os = "android")]
    interrupted: Option<(u32, Vec<i16>)>,
    #[cfg(target_os = "android")]
    paused: bool,
    #[cfg(not(target_os = "android"))]
    browser: Option<BrowserLogin>,
    feed: client::PreviewFeed,
    reader: reader::Reader,
    capture: Option<capture::Capture>,
}
fn panel(u: &AppWindow, title: &str, detail: &str, prompt: &str, actions: &[&str]) {
    u.set_credit_rows(ModelRc::default());
    u.set_device_rows(ModelRc::default());
    u.set_notification_rows(ModelRc::default());
    u.set_model_rows(ModelRc::default());
    if title != "Phone link" {
        u.set_phone_code(slint::Image::default());
        u.set_phone_link("".into());
    }
    u.set_results("".into());
    u.set_panel(title.into());
    u.set_detail(detail.into());
    u.set_prompt(prompt.into());
    u.set_answer("".into());
    u.set_answer_error("".into());
    u.set_actions(ModelRc::new(VecModel::from(
        actions
            .iter()
            .map(|&s| SharedString::from(s))
            .collect::<Vec<_>>(),
    )));
}
// Android IMEs temporarily lift the current word out of TextInput.text.
// Include it in snapshots and explicit actions without mutating the live editor.
fn visible_draft(u: &AppWindow) -> SharedString {
    with_preedit(u.get_draft(), u.get_composing(), u.get_insertion())
}

fn visible_answer(u: &AppWindow) -> SharedString {
    with_preedit(
        u.get_answer(),
        u.get_answer_preedit(),
        u.get_answer_offset(),
    )
}

fn with_preedit(draft: SharedString, composing: SharedString, cursor: i32) -> SharedString {
    if composing.is_empty() {
        return draft;
    }
    let mut text = draft.to_string();
    let index = (cursor as usize).min(text.len());
    text.insert_str(text.floor_char_boundary(index), &composing);
    text.into()
}

#[cfg(not(target_os = "android"))]
const AUDIO_EXTENSIONS: &[&str] = &["wav", "mp3", "ogg", "opus", "m4a", "flac", "webm"];

// Leave ordinary pastes and their undo history to Slint's text editor.
#[cfg(not(target_os = "android"))]
fn pasted_audio() -> Option<std::path::PathBuf> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let path = match clipboard.get().file_list() {
        Ok(files) if !files.is_empty() => {
            if files.len() != 1 {
                return None;
            }
            files.into_iter().next()?
        }
        _ => {
            let text = clipboard.get_text().ok()?;
            let text = text.trim().trim_matches(['\'', '"']);
            if text.contains(['\r', '\n']) {
                return None;
            }
            if text.starts_with("file://") {
                url::Url::parse(text).ok()?.to_file_path().ok()?
            } else {
                text.into()
            }
        }
    };
    let ext = path.extension()?.to_str()?;
    (path.is_absolute()
        && AUDIO_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e))
        && path.is_file())
    .then_some(path)
}

fn use_local_service(u: &AppWindow) {
    u.set_service("Local".into());
    if u.get_mode() == "Speech to English" {
        u.set_mode("Transcribe".into());
        u.info("Switched to Transcribe. Speech to English uses Hosted.".into());
    }
}

fn confirm_speech_service(u: &AppWindow) {
    panel(
        u,
        "Use Hosted?",
        "Speech to English uses credits. Live streams audio while recording. Regular recordings upload when sent.",
        "",
        &["Switch to Hosted", "Keep current mode"],
    );
}

fn review_archive(u: &AppWindow, archive: &client::Archive) {
    panel(
        u,
        "Submit for review",
        &format!(
            "{} · {:.2} MiB\nSend for review. Rewards after review.",
            archive.name(),
            archive.bytes() as f64 / 1048576.
        ),
        "Optional note",
        &["Upload ZIP"],
    );
}
fn review_clip(u: &AppWindow, text: &str) {
    panel(u, "Review clip", "", "Transcript", &["Submit correction"]);
    u.set_answer(text.into());
}
fn link_form(u: &AppWindow, raw: &str) {
    panel(
        u,
        "Submit link",
        "Paste a public https:// media URL on line 1, and an optional note after a space or new line.",
        "https://…",
        &["Send link", "Contribute"],
    );
    u.set_answer(raw.into());
}
fn dispute_form(u: &AppWindow, raw: &str) {
    panel(
        u,
        "Dispute submission",
        "Enter the rejected submission ID followed by a brief reason.",
        "sub_… reason",
        &["Send dispute", "My submissions"],
    );
    u.set_answer(raw.into());
}
fn close(u: &AppWindow) {
    panel(u, "", "", "", &[])
}
fn token() -> Result<Option<String>> {
    #[cfg(not(target_os = "android"))]
    {
        desktop::token("desktop")
    }
    #[cfg(target_os = "android")]
    {
        let v = android::call(10, "")?;
        Ok((!v.is_empty()).then_some(v))
    }
}
fn copy_text(text: &str) -> Result<()> {
    #[cfg(target_os = "android")]
    android::call(6, text)?;
    #[cfg(not(target_os = "android"))]
    {
        use std::sync::Mutex;
        static CLIP: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);
        let mut c = CLIP.lock().unwrap();
        if c.is_none() {
            *c = Some(arboard::Clipboard::new()?)
        }
        c.as_mut().unwrap().set_text(text.to_string())?;
    }
    Ok(())
}

fn unconfirmed_upload(u: &AppWindow, upload: &client::UnconfirmedUpload) {
    panel(
        u,
        "ZIP uploaded",
        "Review is unconfirmed. Save this ID and check with support before uploading again.",
        "",
        &["Copy submission ID"],
    );
    u.set_results(upload.submission_id.as_str().into());
}

fn job_form(u: &AppWindow, id: &str, detail: &str) {
    panel(u, "Hosted job", detail, "Job ID", &["Check status"]);
    u.set_answer(id.into());
}

fn show_job(u: &AppWindow, result: &serde_json::Value) -> Result<()> {
    let id = client::field(result, "job_id")?;
    let status = client::field(result, "status")?;
    if status != "completed" {
        job_form(u, id, &format!("Job {status}. Check again in a moment."));
    } else {
        let text = client::field(result, "text")?;
        if text.trim().is_empty() {
            panel(
                u,
                "Hosted job",
                "Completed. No text was returned. Private Note results may be unavailable after delivery.",
                "",
                &["Credit history"],
            );
        } else {
            panel(u, "Hosted job", "Completed", "", &["Copy result"]);
            u.set_results(text.into());
        }
    }
    Ok(())
}

fn resume_job_form(u: &AppWindow, pending: &mut Option<String>) -> bool {
    let Some(id) = pending.take() else {
        return false;
    };
    job_form(
        u,
        &id,
        "Signed in. Check the status of this job when you’re ready.",
    );
    true
}

fn paid_issue(u: &AppWindow, issue: &client::PaidIssue, file: Option<String>) -> Option<String> {
    use client::PaidIssue::*;
    let (title, actions): (_, &[&str]) = match issue {
        SignIn | Unconfirmed { sign_in: true, .. } => {
            ("JTech Forums", &["Log in with JTech Forums"])
        }
        AudioLimit(_) => ("Daily audio limit", &["Service", "Credit history"]),
        Unavailable | Paused | Capacity | RateLimited | Offline { .. } => ("Hosted", &["Service"]),
        Credits => ("Credits", &["Contribute", "Refresh balance"]),
        Unconfirmed { .. } => ("Hosted", &["Refresh balance"]),
    };
    let prefix = file
        .map(|name| format!("Batch stopped · {name}\n"))
        .unwrap_or_default();
    if let Unconfirmed {
        job: Some(id),
        sign_in: false,
        reason,
    } = issue
    {
        job_form(
            u,
            id,
            &format!("{prefix}{reason} Check status before sending again."),
        );
    } else {
        panel(u, title, &format!("{prefix}{issue}"), "", actions);
    }
    match issue {
        Unconfirmed {
            job, sign_in: true, ..
        } => job.clone(),
        _ => None,
    }
}

fn waiting_for_login(u: &AppWindow) {
    panel(
        u,
        "JTech Forums",
        "Finish signing in with JTech Forums in your browser.",
        "",
        &["Cancel login"],
    );
}
#[derive(Debug)]
struct LoginRequired;
impl std::fmt::Display for LoginRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sign in to use hosted credits or contribute.")
    }
}
impl std::error::Error for LoginRequired {}

fn hosted() -> Result<Hosted> {
    if let Some(t) = token()? {
        #[cfg(target_os = "android")]
        let home = history::data_dir()?;
        #[cfg(not(target_os = "android"))]
        let home = client::privacy::resolve_home(|| {
            Ok(directories::ProjectDirs::from("", "", "3yiddish")
                .context("No home folder for this user")?
                .data_dir()
                .to_owned())
        })?;
        return Ok(Hosted::new(t)?.with_home(&home));
    }
    bail!(LoginRequired)
}
impl State {
    fn contribution_client(&mut self, u: &AppWindow) -> Result<Option<Hosted>> {
        match hosted() {
            Err(error) if error.is::<LoginRequired>() => {
                let draft = match u.get_panel().as_str() {
                    "Review clip" => ContributionDraft::Correction(visible_answer(u).to_string()),
                    "Submit for review" => ContributionDraft::Note(visible_answer(u).to_string()),
                    "Submit link" => ContributionDraft::Link(visible_answer(u).to_string()),
                    "Dispute submission" => ContributionDraft::Dispute(visible_answer(u).to_string()),
                    _ => return Err(error),
                };
                self.contribution_login(u, draft);
                Ok(None)
            }
            result => result.map(Some),
        }
    }

    fn contribution_login(&mut self, u: &AppWindow, draft: ContributionDraft) {
        self.player = None;
        self.balance.show(u, None);
        self.contribution_after_login = Some(draft);
        panel(
            u,
            "JTech Forums",
            "Sign in again to continue. Your draft stays in this app until you close it.",
            "",
            &["Log in with JTech Forums"],
        );
    }

    fn resume_contribution(&mut self, u: &AppWindow) -> bool {
        let Some(draft) = self.contribution_after_login.take() else {
            return false;
        };
        if let (ContributionDraft::Note(note), Some(archive)) = (&draft, &self.archive) {
            review_archive(u, archive);
            u.set_answer(note.as_str().into());
        } else {
            draft.restore(u);
        }
        true
    }

    fn refresh_balance(&mut self, u: &AppWindow, hosted: Hosted) {
        // Show the Account skeleton without flashing a sign-in button; if the
        // request fails, `apply` restores recovery actions on this panel.
        panel(u, "JTech Forums", "", "", &[]);
        self.read_balance(u, "Refreshing balance", async move {
            let (user, balance, prefs) = hosted.ledger().await?.summary();
            Ok(Update::Account(user, balance, prefs))
        });
    }
    fn sync_back(&self, u: &AppWindow) {
        u.set_back_target(self.back_stack.last().cloned().unwrap_or_default().into());
    }
    fn clear_back(&mut self, u: &AppWindow) {
        self.back_stack.clear();
        u.set_back_target("".into());
    }
    fn show_side(&mut self, u: &AppWindow) {
        self.clear_back(u);
        self.session_list(u);
        // Cancel a pending IME-delayed search jump before swapping message models.
        u.set_match_message(-1);
        u.set_match_prefix("".into());
        self.player = None;
        let s = self.current();
        u.set_mode(
            if s.chatting {
                "Chat"
            } else if s.transcription.is_empty() {
                "Transcribe"
            } else {
                &s.transcription
            }
            .into(),
        );
        if s.local {
            use_local_service(u);
        } else {
            u.set_service("Hosted".into());
        }
        u.set_draft(s.draft.clone());
        u.set_history_distance(s.history_distance);
        self.sync_model_labels(u);
        u.set_jump(!u.get_jump());
        self.refresh(u);
    }
    fn remember_side(&mut self, u: &AppWindow) {
        let s = self.current();
        s.history_distance = u.get_history_distance();
        let draft = visible_draft(u);
        let mut changed = s.draft != draft;
        s.draft = draft;
        if s.draft.is_empty() {
            s.private_draft = false;
        }
        // Local chat never changes the speech service selected for this session.
        let local = u.get_service() == "Local";
        if s.local != local {
            s.local = local;
            changed = true;
        }
        if !s.chatting {
            let mode = u.get_mode();
            if mode.as_str() != s.transcription {
                s.transcription = mode.to_string();
                changed = true;
            }
        }
        if changed {
            self.changed();
        }
    }
    fn current(&mut self) -> &mut Session {
        &mut self.sessions[self.index]
    }
    fn session_list(&self, u: &AppWindow) {
        let names: Vec<SharedString> = self.sessions.iter().enumerate().map(|(i, session)| {
            let name = if session.name.is_empty() {
                format!("Untitled {}", i + 1)
            } else {
                session.name.clone()
            };
            if session.folder.is_empty() {
                name.into()
            } else {
                format!("{} / {name}", session.folder).into()
            }
        }).collect();
        u.set_session_names(ModelRc::new(VecModel::from(names)));
        u.set_session_index(self.index as i32);
    }

    fn refresh(&mut self, u: &AppWindow) {
        self.changed();
        let s = self.current();
        for (&i, (_, data)) in &s.voices {
            if let Some(message) = s.messages.get_mut(i)
                && message.note.duration.is_empty()
                && let Some(note) = audio::note(data)
            {
                message.note = note;
            }
        }
        u.set_take_note(
            s.file
                .as_ref()
                .filter(|_| s.own_take)
                .and_then(|(_, data)| audio::note(data))
                .unwrap_or_default(),
        );
        let mut messages = s.messages.clone();
        for (index, message) in messages.iter_mut().enumerate() {
            message.timed =
                s.cues.contains_key(&index) && index > 0 && s.voices.contains_key(&(index - 1));
            // Keep audio provenance when the recording has expired. Without
            // cached bytes the filename is neither playable nor a text draft.
            message.cached = message.mine && s.voices.contains_key(&index);
        }
        u.set_can_undo_correction(!s.corrections.is_empty());
        u.set_messages(ModelRc::new(VecModel::from(messages)));
        u.set_private_note(s.private_note);
        u.set_own_take(s.own_take);
        u.set_file(
            s.file
                .as_ref()
                .map(|f| f.0.as_str())
                .unwrap_or_default()
                .into(),
        );
    }
    fn job(&self, u: &AppWindow, f: impl Future<Output = Result<Update>> + Send + 'static) {
        self.named_job(u, "Working", f);
    }
    fn start_transcription(
        &mut self,
        u: &AppWindow,
        hosted_id: Option<mpsc::Receiver<String>>,
        request: impl Future<Output = Result<Update>> + Send + 'static,
    ) {
        let (tx, done) = mpsc::channel();
        let task = self.rt.spawn(async move {
            let _ = tx.send(request.await);
        });
        self.transcription = Some(Transcription {
            task,
            done,
            hosted_id,
        });
        u.set_activity("Transcribing".into());
        u.set_busy(true);
        u.set_waiting_for_reply(true);
        u.set_can_cancel_transcription(true);
    }

    fn poll_transcription(&mut self, u: &AppWindow) -> Result<()> {
        let Some(active) = &self.transcription else {
            return Ok(());
        };
        let result = match active.done.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(_) => Err(anyhow::anyhow!("Transcription interrupted. Recording kept.")),
            Ok(value) => value,
        };
        self.transcription = None;
        u.set_can_cancel_transcription(false);
        self.apply(u, result)
    }

    fn begin_outgoing(&mut self, u: &AppWindow, message: Message, draft: Option<SharedString>) {
        self.pending_draft = draft;
        if self.pending_draft.is_some() {
            u.set_draft("".into());
        }
        u.set_outgoing(message);
        u.set_has_outgoing(true);
        u.set_history_distance(0.0);
        u.set_jump(!u.get_jump());
    }

    fn clear_pending(&mut self, u: &AppWindow) {
        self.pending_draft = None;
        u.set_has_outgoing(false);
        u.set_outgoing(Message::default());
    }

    fn restore_pending(&mut self, u: &AppWindow) {
        u.set_has_outgoing(false);
        u.set_outgoing(Message::default());
        if let Some(draft) = self.pending_draft.take() {
            u.set_draft(draft);
        }
    }

    fn cancel_transcription(&mut self, u: &AppWindow) {
        let Some(mut active) = self.transcription.take() else {
            return;
        };
        let hosted_id = active.hosted_id.take();
        drop(active);
        self.restore_pending(u);
        self.feed = Default::default();
        self.preview.clear();
        u.set_preview("".into());
        u.set_can_cancel_transcription(false);
        u.set_busy(false);
        u.set_waiting_for_reply(false);
        u.set_activity("".into());
        if let Some(receiver) = hosted_id {
            let detail = "Stopped waiting. Your audio is still attached. The hosted job may still finish and use credits.";
            if let Ok(id) = receiver.try_recv() {
                job_form(u, &id, detail);
            } else {
                panel(
                    u,
                    "Hosted",
                    &format!("{detail} Check credit history before sending again."),
                    "",
                    &["Credit history", "Close"],
                );
            }
        } else {
            u.info("Cancelled · Audio kept".into());
        }
    }

    fn response_job(
        &self,
        u: &AppWindow,
        label: &str,
        f: impl Future<Output = Result<Update>> + Send + 'static,
    ) {
        self.named_job(u, label, f);
        u.set_waiting_for_reply(true);
    }
    #[cfg(not(target_os = "android"))]
    fn save_export(&self, u: &AppWindow, path: std::path::PathBuf, data: String, session: bool) {
        self.named_job(u, "Saving file", async move {
            tokio::task::spawn_blocking(move || {
                if session {
                    history::write_terminal_copy(&path, &data)?;
                } else {
                    std::fs::write(path, data)?;
                }
                Ok(Update::Saved("Export saved"))
            })
            .await?
        });
    }

    fn save_document(
        &self,
        u: &AppWindow,
        message: &'static str,
        bytes: Vec<u8>,
        open: impl FnOnce() -> Result<std::fs::File> + Send + 'static,
    ) {
        self.named_job(u, "Saving file", async move {
            tokio::task::spawn_blocking(move || {
                use std::io::Write;
                let mut file = open()?;
                file.write_all(&bytes)
                    .context("Could not finish saving the file")?;
                file.flush()?;
                Ok(Update::Saved(message))
            })
            .await?
        });
    }
    fn named_job(
        &self,
        u: &AppWindow,
        label: &str,
        f: impl Future<Output = Result<Update>> + Send + 'static,
    ) {
        u.set_activity(label.into());
        u.set_waiting_for_reply(false);
        u.set_busy(true);
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let _ = tx.send(f.await);
        });
    }
    fn apply(&mut self, u: &AppWindow, event: Result<Update>) -> Result<()> {
        if !matches!(event, Ok(Update::UploadProgress(_))) {
            u.set_busy(false);
            u.set_activity("".into());
            u.set_waiting_for_reply(false);
            u.set_upload_percent(-1);
            u.set_upload_status("".into());
        }
        if let Err(error) = &event {
            self.restore_pending(u);
            if error.is::<client::SessionExpired>() && self.balance.expired(u) {
                return Ok(());
            }
            if let Some(issue) = error.downcast_ref::<client::PaidIssue>() {
                if matches!(
                    issue,
                    client::PaidIssue::SignIn
                        | client::PaidIssue::Unconfirmed { sign_in: true, .. }
                ) {
                    self.balance.show(u, None);
                }
                self.job_after_login = paid_issue(u, issue, self.failed_file());
                return Ok(());
            }
            self.batch_failed(u);
            if slint::Model::row_count(&u.get_actions()) == 0
                && u.get_results().is_empty()
                && u.get_prompt().is_empty()
                && slint::Model::row_count(&u.get_device_rows()) == 0
                && slint::Model::row_count(&u.get_credit_rows()) == 0
                && slint::Model::row_count(&u.get_notification_rows()) == 0
            {
                let current_panel = u.get_panel().to_string();
                let fallback: Option<&[&str]> = match current_panel.as_str() {
                    "JTech Forums" => {
                        Some(&["Refresh balance", "Log in with JTech Forums", "Log out"])
                    }
                    "Credits" | "Credit history" => Some(&["Credit history"]),
                    "Devices" => Some(&["Devices"]),
                    "Notifications" => Some(&["Notifications"]),
                    "My submissions" => Some(&["My submissions", "Contribute"]),
                    "Local model" => Some(&["Local model"]),
                    "Hosted privacy" => Some(&["Hosted privacy"]),
                    "Diagnostics" => Some(&["Diagnostics"]),
                    "Review clip" => Some(&["Correct a clip", "Contribute"]),
                    _ => None,
                };
                if let Some(actions) = fallback {
                    panel(u, &current_panel, "Could not load. Try again.", "", actions);
                }
            }
        }
        match event? {
            Update::Consent => playground::consent(u),
            Update::PlaygroundReady(child) => {
                if let Some(child) = child {
                    self.local = child.service.clone();
                    self.managed = Some(child);
                }
                close(u);
                self.take_request(u, client::playground::Request::State);
            }
            Update::Play(r) => self.take_reply(u, r)?,
            #[cfg(target_os = "android")]
            Update::Converted(dir, report) => self.converted(u, dir, report),
            #[cfg(target_os = "android")]
            Update::ConversionSaved => {
                self.conversion = Default::default();
                close(u);
                u.info("GGUF copy saved".into());
            }
            Update::Release(check) => self.release(u, check),
            Update::Verified(file) => self.verified(u, file),
            #[cfg(not(target_os = "android"))]
            Update::InstallerStarted => {
                self.automatic.installed();
                self.updater = Default::default();
                let detail = if cfg!(target_os = "linux") {
                    "The new version is installed. Quit and reopen 3Yiddish when you’re ready."
                } else {
                    "Follow the system installer to finish updating 3Yiddish."
                };
                panel(u, "App updates", detail, "", &["Close"]);
            }
            Update::PackageSaved => {
                self.updater = Default::default();
                let detail = if cfg!(target_os = "linux") {
                    "Allow the saved AppImage to run in file properties, then open it. Your current app is still running."
                } else {
                    "Open the saved package to finish installation. Your current app is still running."
                };
                panel(u, "Package saved", detail, "", &["Close"]);
            }
            #[cfg(not(target_os = "android"))]
            Update::Phone(action, value) => self.show_phone(u, action, &value)?,

            e @ (Update::Suite(..) | Update::Evaluated(_)) => self.show_evaluation(u, e)?,
            Update::TerminalSession(file) => self.formats(u, exports::Target::Terminal(file)),
            Update::Convert(rows) => self.formats(u, exports::Target::Saved(rows)),
            Update::NeedsModel(b) => {
                self.bench = b;
                panel(
                    u,
                    "Choose a local model",
                    "No model is installed. Choose a trusted GGUF file for this run. Your selected recordings are ready.",
                    "",
                    &["Choose benchmark model", "Offline benchmark", "Close"],
                );
            }
            Update::BenchFiles(op, files) => self.bench_files(u, op, files)?,
            #[cfg(target_os = "android")]
            Update::ModelSelection(29, name, uri) => {
                self.install.vad = Some((name, uri));
                self.install.show(u);
            }
            #[cfg(target_os = "android")]
            Update::ModelSelection(op, name, uri) => self.conversion.picked(u, op, name, uri)?,
            Update::Reference(b) => {
                self.bench = b;
                self.review_bench(u);
            }
            Update::Benchmark(result) => {
                let summary = format!(
                    "{}% · {} · {}\n{}s of audio in {}s",
                    result["score"],
                    bench::readings(
                        result["readings"]
                            .as_u64()
                            .context("Missing reading count")? as usize
                    ),
                    result["engine"].as_str().unwrap_or("local"),
                    result["audio_s"],
                    result["took_s"]
                );
                panel(
                    u,
                    "Benchmark results",
                    &summary,
                    "",
                    &["Export benchmark", "Offline benchmark", "Close"],
                );
                u.set_results(serde_json::to_string_pretty(&result)?.into());
            }
            Update::Report(result) => {
                panel(u, "Local tools", "", "", &["Local tools"]);
                u.set_results(
                    result
                        .replace(
                            "No Transcribe model installed. Run: 3yiddish model pull",
                            "No transcription model installed.\nChoose Models → Download model.",
                        )
                        .into(),
                );
            }

            Update::Started(child, restoring) => {
                self.local = child.service.clone();
                self.managed = Some(child);
                if !restoring {
                    use_local_service(u);
                    self.engine_panel(u);
                }
            }
            Update::Stopped => {
                close(u);
                u.info("On-device AI stopped".into());
            }

            Update::Transcript(name, value, data) => {
                let text = match client::field(&value, "text") {
                    Ok(text) => text.to_owned(),
                    Err(e) => {
                        self.restore_pending(u);
                        self.batch_failed(u);
                        return Err(e);
                    }
                };
                let batch = data.is_some();
                if let Some(bytes) = data {
                    self.current().stage_audio((name.clone(), bytes), false)?;
                    self.current().private_note = self.batch.private_note;
                }
                let session = self.current();
                session
                    .transcripts
                    .insert(session.messages.len() + 1, value);
                let operation = Operation::resolve(u.get_mode().as_str(), true);
                self.apply(u, Ok(Update::Reply(name, text, true, operation)))?;
                if batch && let Err(err) = self.next_file(u) {
                    self.batch_failed(u);
                    return Err(err);
                }
            }
            Update::Diagnostics(value, select_local) => {
                if select_local {
                    use_local_service(u);
                }
                let names = value["reasoners"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(serde_json::Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                let version = value["version"].as_str().unwrap_or("unknown");
                let compute = value["compute"]["mode"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_uppercase();
                let status =
                    |component: &str| match value["components"][component]["status"].as_str() {
                        Some("local") => "Installed",
                        Some("configured-not-probed" | "configured") => "Configured",
                        Some("not-installed") => "Not installed",
                        Some("not-configured" | "placeholder") => "Setup needed",
                        Some(other) => other,
                        None => "Unknown",
                    };
                self.diagnostics = serde_json::to_string_pretty(&value)?;
                let summary = format!(
                    "3Yiddish {version}  ·  {compute}\n\nTranscription · {}\nTranslation · {}\nSpeech · {}\n\nChat models · {}",
                    status("transcribe"),
                    status("schmooze"),
                    status("speak"),
                    if names.is_empty() { "None" } else { &names }
                );
                panel(
                    u,
                    "Diagnostics",
                    &summary,
                    "",
                    &[
                        #[cfg(not(target_os = "android"))]
                        "Chat settings",
                        "Full report",
                    ],
                );
            }
            Update::Chat(chat, value, input, spoken) => {
                let out = match client::answer(&value) {
                    Ok(out) => out.to_owned(),
                    Err(e) => {
                        self.restore_pending(u);
                        return Err(e);
                    }
                };
                let session = self.current();
                session.chat = chat;
                session.last_chat = Some(value);
                self.apply(u, Ok(Update::Reply(input, out, spoken, Operation::Chat)))?;
            }
            Update::Score(percent) => {
                self.gold = None;
                panel(
                    u,
                    "Character accuracy",
                    &format!("{percent:.1}% · Mean accuracy across reference clips"),
                    "",
                    &["Score transcripts"],
                );
            }
            Update::Knowledge(results) => {
                panel(u, "Knowledge", "", "", &["Search again"]);
                u.set_results(results.into());
            }
            Update::Speech(wav) => {
                self.speech = Some(wav);
                panel(
                    u,
                    "Speech",
                    "Your WAV is ready.",
                    "",
                    &["Play speech", "Save WAV", "Close"],
                );
            }
            Update::Saved(message) => u.info(message.into()),
            #[cfg(target_os = "android")]
            Update::ScoreFile(reference, bytes) => self.score_file(u, reference, bytes)?,
            Update::File(file) => self.picked(u, file, false)?,
            #[cfg(target_os = "android")]
            Update::BatchFiles(files) => self.review_batch(u, files)?,
            Update::BatchReadFailed(error) => {
                if let Some(detail) = self.failed_file() {
                    panel(u, "Batch stopped", &format!("{detail}\nThis file wasn’t sent. {error}"), "", &["Close"]);
                }
            }
            Update::UploadProgress(progress) => {
                use client::UploadProgress::*;
                u.set_upload_status(progress.to_string().into());
                u.set_upload_percent(match progress {
                    Preparing => -1,
                    Uploading(n) => n.into(),
                    Confirming | Submitting => 100,
                });
            }
            Update::Archive(archive) => {
                let note = (u.get_prompt() == "Optional note").then(|| visible_answer(u));
                review_archive(u, &archive);
                if let Some(note) = note {
                    u.set_answer(note);
                }
                self.archive = Some(archive);
            }
            Update::Engine(info) => panel(
                u,
                "Compute settings",
                &info,
                "",
                &["Diagnostics", "Use GPU", "Use CPU", "Refresh"],
            ),
            Update::SignedIn(t) => {
                self.balance.invalidate();
                u.set_model_sharing(false);
                u.set_balance("".into());
                u.set_credit_status("Account".into());
                if self.resume_contribution(u) {
                    u.info("Signed in. Review your draft before submitting.".into());
                } else if !resume_job_form(u, &mut self.job_after_login) {
                    self.refresh_balance(u, Hosted::new(t)?);
                }
            }
            Update::Privacy(p) => {
                u.set_model_sharing(p.consent_model_sharing);
                panel(
                    u,
                    "Hosted privacy",
                    "",
                    "",
                    &[
                        if p.consent_diagnostics {
                            "Diagnostics · On"
                        } else {
                            "Diagnostics · Off"
                        },
                        if p.consent_model_sharing {
                            "Model sharing · On"
                        } else {
                            "Model sharing · Off"
                        },
                        "Clear hosted data",
                    ],
                );
            }
            Update::Account(user, n, prefs) => {
                u.set_username(user.as_str().into());
                if let Some(p) = prefs {
                    u.set_model_sharing(p.consent_model_sharing);
                }
                self.balance.show(u, Some(n));
                self.clear_back(u);
                close(u);
                u.set_flyout("Account".into());
            }
            Update::Notifications(inbox) => {
                let title = if inbox.unread_count > 0 {
                    format!("Notifications · {} unread", inbox.unread_count)
                } else {
                    "Notifications".into()
                };
                let rows: Vec<NotificationRow> = inbox
                    .notifications
                    .iter()
                    .map(|n| NotificationRow {
                        title: n.title.trim().into(),
                        body: n.body.trim().into(),
                        date: n.date_label().into(),
                        unread: n.read_at.is_none(),
                    })
                    .collect();
                let actions: &[&str] = if inbox.unread_count > 0 {
                    &["Mark all read"]
                } else {
                    &[]
                };
                panel(u, &title, "", "", actions);
                u.set_notification_rows(ModelRc::new(VecModel::from(rows)));
            }
            Update::NotificationsCleared => {
                u.info("All notifications marked read".into());
                panel(u, "Notifications", "All caught up.", "", &[]);
            }
            Update::Submissions(items) => {
                let can_dispute = items
                    .iter()
                    .any(|s| s.status == "rejected" && s.dispute_note.is_none());
                let body = client::format_submissions(&items);
                let actions: &[&str] = if can_dispute {
                    &["Dispute submission", "Contribute"]
                } else {
                    &["Contribute"]
                };
                panel(u, "My submissions", "", "", actions);
                u.set_results(body.into());
            }
            Update::GatedModel(m) => {
                let gib = m.bytes as f64 / 1_073_741_824.0;
                let detail = format!("{} · {:.2} GiB", m.version, gib);
                panel(
                    u,
                    "Local model",
                    &detail,
                    "",
                    if engine::companion().is_ok() {
                        &["Download and activate"]
                    } else {
                        &[]
                    },
                );
            }
            Update::ModelActivated(version, label) => {
                self.apply_model_activated(u, version, label);
            }
            Update::Devices(sessions) => self.show_devices(u, sessions),
            Update::Renewed => {
                self.devices.clear();
                u.info("Session renewed".into());
                self.manage_device(u, "Devices")?;
            }
            Update::DeviceRemoved => {
                self.devices.remove(self.selected_device);
                let rows = std::mem::take(&mut self.devices);
                self.show_devices(u, rows);
                u.info("Device signed out".into());
            }
            Update::Job(value) => {
                self.balance.invalidate();
                show_job(u, &value)?;
            }
            Update::Ledger(client::ledger::History::BalanceOnly(user, amount)) => {
                self.balance.show(u, Some(amount));
                panel(
                    u,
                    "Credits",
                    &format!("@{user}\nCredit history is unavailable right now."),
                    "",
                    &["Refresh balance"],
                );
            }
            Update::Ledger(client::ledger::History::Available(ledger)) => {
                if let Some(p) = ledger.preferences {
                    u.set_model_sharing(p.consent_model_sharing);
                }
                u.set_username(ledger.jtech_username.as_str().into());
                self.balance.show(u, Some(ledger.balance_credits));
                panel(
                    u,
                    "Credit history",
                    &format!(
                        "@{} · {} min/day",
                        ledger.jtech_username, ledger.daily_audio_limit_min
                    ),
                    "",
                    &[],
                );
                let rows = ledger
                    .entries
                    .iter()
                    .map(|entry| CreditRow {
                        label: entry.label().into(),
                        date: entry.date().into(),
                        change: entry.change().into(),
                        balance: entry.balance_label().into(),
                    })
                    .collect::<Vec<_>>();
                u.set_credit_rows(ModelRc::new(VecModel::from(rows)));
            }
            Update::SignedOut(result) => {
                self.devices.clear();
                self.balance.show(u, None);
                #[cfg(target_os = "android")]
                android::call(12, "")?;
                #[cfg(not(target_os = "android"))]
                desktop::forget("desktop")?;
                close(u);
                result.context("Local session removed. Worker revocation unconfirmed.")?;
            }
            Update::Clip(c) => {
                self.player = None;
                u.set_playing_message(-1);
                u.set_clip_note(audio::note(&c.audio).unwrap_or_default());
                review_clip(u, &c.draft);
                self.clip = Some(c);
            }
            Update::Receipt(Err(error), draft) => {
                // A 401 during finalization may follow a successful transfer.
                // Preserve the submission ID rather than offering a repeat upload.
                if let Some(upload) = error.downcast_ref::<client::UnconfirmedUpload>() {
                    if error.is::<client::SessionExpired>() {
                        self.balance.show(u, None);
                    }
                    unconfirmed_upload(u, upload);
                    return Ok(());
                }
                if error.is::<client::SessionExpired>() {
                    self.contribution_login(u, draft);
                    return Ok(());
                }
                if let Some(reason) = error.downcast_ref::<client::ReviewClosed>()
                    && let ContributionDraft::Correction(text) = &draft
                {
                    self.clip = None;
                    self.balance.invalidate();
                    panel(
                        u,
                        "Review closed",
                        &reason.to_string(),
                        "",
                        &["Copy correction", "Correct a clip"],
                    );
                    u.set_results(text.as_str().into());
                } else {
                    draft.restore(u);
                    return Err(error);
                }
            }
            Update::Receipt(Ok(s), _) => {
                self.balance.invalidate();
                self.archive = None;
                self.speech = None;
                self.clip = None;
                self.player = None;
                let detail = match s.as_str() {
                    "pending" | "pending_review" | "review" => {
                        "Submitted for review. Check your balance after approval.".to_owned()
                    }
                    _ => format!("Submission status · {s}"),
                };
                panel(u, "Contribution", &detail, "", &["My submissions"]);
            }
            Update::Reply(input, out, audio, operation) => {
                self.clear_pending(u);
                let s = self.current();
                s.messages.push(Message {
                    private_note: audio && s.private_note,
                    marks: Default::default(),
                    timed: false,
                    cached: false,
                    note: Default::default(),
                    mine: true,
                    body: input.into(),
                    audio,
                    operation: operation.label().into(),
                });
                s.messages.push(Message {
                    private_note: audio && s.private_note,
                    marks: Default::default(),
                    timed: false,
                    cached: false,
                    note: Default::default(),
                    mine: false,
                    body: out.into(),
                    operation: operation.label().into(),
                    audio: false,
                });
                if audio {
                    if let Some(file) = s.take_audio() {
                        s.voices.insert(s.messages.len() - 2, file);
                        while s.voices.values().map(|f| f.1.len()).sum::<usize>()
                            > client::LIMIT as usize * 2
                        {
                            if let Some((removed, _)) = s.voices.pop_first() {
                                s.cues.remove(&(removed + 1));
                            }
                        }
                    }
                    s.update_cues(s.messages.len() - 1);
                } else {
                    u.set_draft("".into())
                }
                u.set_reply_pulse(u.get_reply_pulse().wrapping_add(1));
                self.refresh(u);
            }
            Update::Draft(text) => {
                let mut draft = visible_draft(u).to_string();
                if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
                    draft.push(' ');
                }
                draft.push_str(text.trim());
                u.set_draft(draft.into());
                u.info("Dictation added to draft".into());
            }
        }
        Ok(())
    }
    fn poll_live(&mut self, u: &AppWindow) {
        let Some(capture) = &mut self.capture else {
            return;
        };
        let Some(result) = capture.poll() else { return };
        match result {
            Ok(response) => {
                if response["skipped"].as_bool().unwrap_or(false) {
                    capture.request = None;
                    capture.live.in_flight = false;
                } else {
                    let full = capture.complete(response["text"].as_str().unwrap_or_default());
                    if u.get_reader() {
                        self.reader.revise(full, &response);
                    } else {
                        u.set_caption(full.into());
                    }
                }
                self.pump_live(u);
            }
            Err(error) => {
                self.mic = None;
                u.set_live(false);
                u.set_recording(false);
                self.archive_live(u);
                if error.is::<client::SessionExpired>() {
                    if !self.balance.expired(u) {
                        u.warn(error.to_string().into());
                    }
                } else if let Some(issue) = error.downcast_ref::<client::PaidIssue>() {
                    if matches!(
                        issue,
                        client::PaidIssue::SignIn
                            | client::PaidIssue::Unconfirmed { sign_in: true, .. }
                    ) {
                        self.balance.show(u, None);
                    }
                    self.job_after_login = paid_issue(u, issue, None);
                } else {
                    u.warn(error.to_string().into());
                }
            }
        }
    }

    fn live_view(&mut self, u: &AppWindow, reader: bool) {
        let full = self
            .capture
            .as_ref()
            .map(|c| c.live.display_text())
            .unwrap_or_default();
        u.set_reader(reader);
        u.set_previous_caption(full.as_str().into());
        u.set_caption(full.as_str().into());
        u.set_word("".into());
        u.set_departing("".into());
        u.set_jump(!u.get_jump());
        self.reader = reader::Reader::settled(full);
    }

    fn archive_live(&mut self, u: &AppWindow) {
        let Some(mut capture) = self.capture.take() else {
            return;
        };
        if capture.hosted.is_some() {
            self.balance.invalidate();
        }
        u.set_finishing_live(false);
        capture.live.finalize_on_stop();
        let full = capture.live.display_text();
        self.reader = Default::default();
        u.set_busy(false);
        if capture.live.stop_notice().is_some() {
            u.warn("Some audio was skipped. Use Record for a complete take.".into());
        }
        if !full.is_empty() {
            self.current().messages.push(Message {
                marks: Default::default(),
                timed: false,
                cached: false,
                note: Default::default(),
                private_note: false,
                body: full.into(),
                operation: "Live Captions".into(),
                mine: false,
                audio: true,
            });
            self.refresh(u);
        }
    }
    fn pump_live(&mut self, u: &AppWindow) {
        let Some(capture) = &mut self.capture else {
            return;
        };
        u.set_live_label(capture.live.status_label().into());
        if !u.get_live() {
            u.set_finishing_live(true);
            u.set_busy(true);
        }
        if capture.request.is_some() {
            return;
        }
        let Some(pcm) = capture.next() else {
            if !u.get_live() {
                self.archive_live(u);
            }
            return;
        };
        let local = self.local.clone();
        let route = capture.hosted.clone();
        let is_final = matches!(
            capture.request,
            Some((live::LiveChunkKind::Final { .. }, _, _))
        );
        let (tx, reply) = tokio::sync::oneshot::channel();
        let task = self.rt.spawn(async move {
            let result = async {
                let samples = pcm
                    .into_iter()
                    .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
                    .collect();
                let bytes = audio::wav(16000, samples)?;
                let response = if let Some((h, english)) = route {
                    h.live_chunk("live.wav", bytes, english, is_final, None)
                        .await?
                } else {
                    local.audio("live.wav", bytes, None, false).await?
                };
                ensure!(response["text"].is_string(), "Missing live transcript");
                Ok(response)
            }
            .await;
            let _ = tx.send(result);
        });
        capture.pending = Some(capture::Pending { task, reply });
    }
    fn picked(&mut self, u: &AppWindow, file: File, recorded: bool) -> Result<()> {
        ensure!(
            !file.1.is_empty() && file.1.len() as u64 <= client::LIMIT,
            "Choose audio up to 25 MiB"
        );
        self.current().stage_audio(file, recorded)?;
        self.refresh(u);
        close(u);
        Ok(())
    }
    fn score_file(&mut self, u: &AppWindow, reference: bool, bytes: Vec<u8>) -> Result<()> {
        ensure!(
            bytes.len() as u64 <= client::LIMIT,
            "Choose a JSON file up to 25 MiB"
        );
        if reference {
            self.gold = Some(bytes);
            panel(
                u,
                "Score transcripts",
                "Choose a JSON object mapping audio file names to transcripts.",
                "",
                &["Choose transcripts", "Choose reference"],
            );
        } else {
            let gold = self.gold.clone().context("Choose a reference first")?;
            self.named_job(u, "Scoring transcripts", async move {
                let percent =
                    tokio::task::spawn_blocking(move || client::score::transcripts(&gold, &bytes))
                        .await??;
                Ok(Update::Score(percent))
            });
        }
        Ok(())
    }
    #[cfg(not(target_os = "android"))]
    fn import_file(&self, u: &AppWindow, path: std::path::PathBuf, zip: bool) {
        self.named_job(u, "Opening file", async move {
            tokio::task::spawn_blocking(move || {
                if zip {
                    Ok(Update::Archive(client::Archive::open(&path)?))
                } else {
                    Ok(Update::File(client::file(&path, false)?))
                }
            })
            .await?
        });
    }
    fn select(&mut self, u: &AppWindow, zip: bool) -> Result<()> {
        #[cfg(target_os = "android")]
        {
            let _ = u;
            android::call(if zip { 2 } else { 1 }, "")?;
        }
        #[cfg(not(target_os = "android"))]
        {
            let d = rfd::FileDialog::new();
            let d = if zip {
                d.add_filter("ZIP", &["zip"])
            } else {
                d.add_filter("Audio", AUDIO_EXTENSIONS)
            };
            if let Some(path) = d.pick_file() {
                self.import_file(u, path, zip);
            }
        }
        Ok(())
    }
    fn seek_voice(&mut self, u: &AppWindow, index: i32, fraction: f32) -> Result<()> {
        if u.get_busy() || self.mic.is_some() {
            return Ok(());
        }
        if u.get_panel() == "Review clip" {
            if self.player.is_none() {
                self.command(u, "Play clip")?;
            }
        } else if index < 0 {
            if !self.player.as_ref().is_some_and(|p| p.preview) {
                self.command(u, "Play")?;
            }
        } else if self.player.is_none() || u.get_playing_message() != index {
            self.action(u, index as usize, "Replay")?;
        }
        if let Some(player) = &self.player {
            player.command("Seek", fraction);
        }
        Ok(())
    }
    fn action(&mut self, u: &AppWindow, i: usize, a: &str) -> Result<()> {
        if u.get_busy() || self.mic.is_some() {
            return Ok(());
        }
        let s = self.current();
        let text = s.messages[i].body.clone();
        match a {
            "Copy" => {
                copy_text(&text)?;
                u.set_copied(i as i32);
            }
            "Export" => self.formats(u, exports::Target::Reply(i)),
            "Correct" => {
                self.edit = i;
                panel(
                    u,
                    "Edit response",
                    "This changes only this session.",
                    "Transcript",
                    &["Save changes"],
                );
                u.set_answer(text);
            }
            "Replay" => {
                if u.get_playing_message() == i as i32
                    && let Some(player) = &self.player
                {
                    player.command("Pause", 0.);
                    return Ok(());
                }
                let s = self.current();
                self.player = Some(audio::play(
                    s.voices
                        .get(&i)
                        .context("Recording no longer cached")?
                        .1
                        .clone(),
                )?);
                u.set_playing_message(i as i32);
            }
            "Retry" => {
                let prev = i
                    .checked_sub(1)
                    .and_then(|k| s.messages.get(k))
                    .filter(|m| m.mine)
                    .context("Reattach the recording to send it again")?;
                ensure!(
                    visible_draft(u).is_empty() && s.file.is_none(),
                    "Finish the current draft first"
                );
                if prev.audio {
                    let private_note = prev.private_note;
                    s.stage_audio(
                        s.voices
                            .get(&(i - 1))
                            .context("Reattach the recording to send it again")?
                            .clone(),
                        false,
                    )?;
                    s.private_note = private_note;
                    self.refresh(u);
                } else {
                    u.set_draft(prev.body.clone());
                    u.invoke_review_draft(prev.body.len() as i32);
                }
                u.info("Review before sending again".into());
            }
            _ => {}
        }
        Ok(())
    }
    fn export_json(&mut self, u: &AppWindow, json: String) -> Result<()> {
        self.save_json(u, None, json)
    }
    fn save_json(&mut self, u: &AppWindow, session_name: Option<&str>, json: String) -> Result<()> {
        let name = session_name.unwrap_or("3Yiddish.json");
        #[cfg(target_os = "android")]
        {
            self.pending_export = json;
            android::call(17, name)?;
        }
        #[cfg(not(target_os = "android"))]
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(name)
            .save_file()
        {
            self.save_export(u, path, json, session_name.is_some());
        }
        close(u);
        Ok(())
    }
    fn finish_recording(&mut self, u: &AppWindow, (rate, samples): (u32, Vec<i16>)) -> Result<()> {
        u.set_recording(false);
        u.set_level(0.);
        if u.global::<Takes>().get_active() {
            self.recorded(u, audio::wav(rate, samples)?);
        } else if std::mem::take(&mut self.dictation.draft) {
            u.set_dictating(false);
            let local = self.local.clone();
            let host = self.dictation.hosted.take();
            let data = audio::wav(rate, samples)?;
            if host.is_some() {
                self.balance.invalidate();
            }
            self.response_job(u, "Transcribing", async move {
                Ok(Update::Draft(
                    client::dictate_audio(host.as_ref(), &local, data).await?,
                ))
            });
        } else if u.get_live() {
            u.set_live(false);
            if let Some(capture) = &mut self.capture {
                capture.push(&samples);
                capture.finish();
            }
            self.pump_live(u);
        } else {
            self.picked(
                u,
                ("Recording.wav".into(), audio::wav(rate, samples)?),
                true,
            )?
        }
        Ok(())
    }
    fn command(&mut self, u: &AppWindow, c: &str) -> Result<()> {
        if self.back_stack.is_empty() && u.get_back_target() == "Account" {
            self.back_stack.push("Account".into());
        }
        let prev = u.get_panel().to_string();
        let result = self.dispatch_command(u, c);
        if result.is_ok() {
            let next = u.get_panel().to_string();
            if next.is_empty() {
                self.back_stack.clear();
            } else if !self.navigating_back
                && !prev.is_empty()
                && next != prev
                && !matches!(
                    c,
                    "Close"
                        | "Cancel login"
                        | "Menu back"
                        | "Account"
                        | "Refresh balance"
                        | "Commands"
                        | "Sessions"
                        | "Settings"
                        | "System font"
                        | "Cousine"
                        | "Keep off"
                        | "Keep settings"
                        | "Keep current mode"
                        | "Cancel"
                        | "Back to devices"
                        | "Back to import"
                        | "Never mind"
                        | "I accept"
                        | "Send"
                        | "Mark all read"
                        | "Save on this device"
                        | "Delete saved history"
                        | "Switch to Hosted"
                        | "Apply model"
                        | "Clear chat context"
                        | "Use CPU"
                        | "Use GPU"
                        | "Refresh"
                        | "Start engine"
                        | "Stop engine"
                        | "Log out"
                        | "Confirm logout"
                )
                && self.back_stack.last().map(String::as_str) != Some(prev.as_str())
            {
                self.back_stack.push(prev);
            }
            if !next.is_empty() {
                self.sync_back(u);
            }
        }
        result
    }
    fn dispatch_command(&mut self, u: &AppWindow, c: &str) -> Result<()> {
        let picking = u.get_correcting();
        if picking {
            u.set_correcting(false);
            if matches!(c, "Close" | "Correct transcript word") {
                return Ok(());
            }
        }
        if matches!(c, "Close" | "Cancel login" | "Log out") {
            self.job_after_login = None;
        }
        if c != "Save correction" {
            self.pending_word = None;
        }
        if c == "Jump to latest" {
            u.set_history_distance(0.);
            u.set_jump(!u.get_jump());
            return Ok(());
        }
        if c == "Cancel transcription" || (c == "Close" && self.transcription.is_some()) {
            self.cancel_transcription(u);
            return Ok(());
        }
        if c == "Close"
            && (self.balance.cancel_read(u)
                || self.cancel_update(u)
                || self.cancel_model_download(u))
        {
            return Ok(());
        }
        #[cfg(not(target_os = "android"))]
        if c == "Stop dictation" {
            return self.dictate(u, c);
        }
        #[cfg(not(target_os = "android"))]
        if matches!(c, "Close" | "Cancel login") && self.browser.take().is_some() {
            u.set_busy(false);
            if !self.resume_contribution(u) {
                close(u);
            }
            return Ok(());
        }
        if u.get_finishing_live() && matches!(c, "Close" | "Stop waiting") {
            let has_text = self
                .capture
                .as_ref()
                .is_some_and(|c| !c.live.display_text().trim().is_empty());
            self.archive_live(u);
            u.info(
                if has_text {
                    "Kept the latest captions. The ending may be incomplete."
                } else {
                    "Stopped before any captions arrived."
                }
                .into(),
            );
            return Ok(());
        }
        if u.get_busy() {
            if matches!(c, "Close" | "Stop after this file") {
                self.stop_batch(u);
            }
            return Ok(());
        }
        if u.get_live() {
            if c == "Live Reader" {
                self.live_view(u, !u.get_reader());
                return Ok(());
            }
            if self
                .capture
                .as_ref()
                .is_some_and(|capture| capture.live.demo)
            {
                if matches!(c, "Live" | "Record" | "Close") {
                    u.set_live(false);
                    u.set_recording(false);
                    self.archive_live(u);
                }
                return Ok(());
            }
        }
        if self.mic.is_some() {
            if !matches!(c, "Live" | "Live Reader" | "Record" | "Close") {
                return Ok(());
            }
            let mic = self.mic.take().unwrap();
            return self.finish_recording(u, mic.finish());
        }
        // This permission dialog can also appear over the recording playground.
        #[cfg(any(target_os = "android", target_os = "macos", target_os = "windows"))]
        if u.get_panel() == "Microphone access" {
            #[cfg(target_os = "windows")]
            windows_input::open_mic_settings(c)?;
            #[cfg(target_os = "android")]
            if c == "Open app settings" {
                android::call(41, "")?;
            }
            close(u);
            return Ok(());
        }
        let takes = u.global::<Takes>();
        if takes.get_active() {
            match c {
                "Record" if takes.get_page() == "Record" && !takes.get_retry() => {}
                "Open Playground" | "Close" => return self.play_action(u, "Back", 0),
                _ => return Ok(()),
            }
        }
        if c == "Open Playground" || c == "I accept" && u.get_panel() == playground::CONSENT_TITLE {
            self.player = None;
            return self.enter_playground(u, c == "I accept");
        }
        if c == "Never mind" && u.get_panel() == playground::CONSENT_TITLE {
            close(u);
            return Ok(());
        }
        match c {
            "Close" | "Cancel login" => {
                self.devices.clear();
                #[cfg(target_os = "android")]
                if self.login.is_some() {
                    self.clear_login()?;
                }
                if self.resume_contribution(u) {
                    return Ok(());
                }
                close(u);
                self.updater = Default::default();
                self.conversion = Default::default();
                self.gold = None;
                self.batch = Default::default();
                self.bench = Default::default();
                self.eval = Default::default();
                self.export_target = Default::default();
                self.player = None;
                self.archive = None;
                self.speech = None;
                self.clip = None;
            }
            "Menu back" if u.get_can_return() => {
                let target = self
                    .back_stack
                    .pop()
                    .unwrap_or_else(|| u.get_back_target().to_string());
                self.sync_back(u);
                close(u);
                match target.as_str() {
                    "" => {}
                    "Account" => u.set_flyout("Account".into()),
                    "Settings" | "Commands" | "Sessions" => self.open_palette(u, &target),
                    "Devices" if !self.devices.is_empty() => {
                        self.navigating_back = true;
                        let res = self.dispatch_command(u, "Back to devices");
                        self.navigating_back = false;
                        res?;
                    }
                    other => {
                        let cmd = match other {
                            "On-device AI" => "Local engine",
                            "JTech Forums" => "Account",
                            n if n.starts_with("Notifications") => "Notifications",
                            _ => other,
                        };
                        self.navigating_back = true;
                        let res = self.dispatch_command(u, cmd);
                        self.navigating_back = false;
                        res?;
                    }
                }
            }
            "Commands" | "Sessions" | "Settings" => self.open_palette(u, c),
            "Line break" => {
                // Replacing the bound string clears the entire undo stack. Use
                // the same edit as the backend's IME commit, without touching
                // the clipboard or synthesizing a second Return shortcut.
                use i_slint_core::input::{InternalKeyEvent, KeyEventType};
                let mut edit = InternalKeyEvent {
                    event_type: KeyEventType::CommitComposition,
                    ..Default::default()
                };
                edit.key_event.text = "\n".into();
                u.window().dispatch_event(slint::platform::WindowEvent::internal(edit));
            }
            "Quit" => {
                self.flush(u, true)?;
                slint::quit_event_loop()?;
            }
            "Refresh app" => {
                self.remember_side(u);
                self.flush(u, true)?;
                #[cfg(not(target_os = "android"))]
                self.reload(u)?;
                #[cfg(target_os = "android")]
                {
                    self.show_side(u);
                    u.window().request_redraw();
                }
            }
            "Switch chat / transcription" => {
                if !CHAT_AVAILABLE && !self.current().chatting {
                    u.info("Local chat is only available on desktop.".into());
                    close(u);
                    return Ok(());
                }
                self.remember_side(u);
                self.current().switch();
                self.show_side(u);
                close(u);
            }
            "Copy last transcript" => {
                if let Some(i) = self.current().last_transcript() {
                    self.action(u, i, "Copy")?;
                }
            }
            "Copy last message" => {
                if let Some(i) = self
                    .current()
                    .messages
                    .iter()
                    .rposition(|m| !m.body.is_empty())
                {
                    self.action(u, i, "Copy")?;
                }
            }
            "Score transcripts" => {
                self.gold = None;
                panel(
                    u,
                    c,
                    "Choose a reference JSON list with audio and gold fields. Files stay on this device.",
                    "",
                    &["Choose reference"],
                );
            }
            "Choose reference" | "Choose transcripts" => {
                let reference = c == "Choose reference";
                #[cfg(target_os = "android")]
                android::call(if reference { 14 } else { 15 }, "")?;
                #[cfg(not(target_os = "android"))]
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("JSON", &["json"])
                    .pick_file()
                {
                    self.score_file(u, reference, client::file(&path, false)?.1)?;
                }
            }
            "Knowledge" | "Search again" | "Speak" => {
                let speak = c == "Speak";
                panel(
                    u,
                    if speak { "Speak" } else { "Knowledge" },
                    "Uses the local 3Yiddish service.",
                    if speak {
                        "Transcript"
                    } else {
                        "Search words and names"
                    },
                    &[if speak { "Create WAV" } else { "Search" }],
                );
                u.set_answer(visible_draft(u));
            }
            "Search" | "Create WAV" => {
                let input = visible_answer(u).to_string();
                let speak = c == "Create WAV";
                ensure!(
                    !input.trim().is_empty(),
                    if speak {
                        "Enter text to speak."
                    } else {
                        "Enter a word or name to search."
                    }
                );
                u.set_answer_error("".into());
                let service = self.local.clone();
                self.job(u, async move {
                    if speak {
                        return Ok(Update::Speech(service.speak(&input).await?));
                    }
                    let matches = service.knowledge(&input).await?;
                    let items = matches.as_array().context("Invalid knowledge response")?;
                    let mut entries = Vec::new();
                    for entry in items {
                        let aliases = entry["aliases"]
                            .as_array()
                            .context("Missing aliases")?
                            .iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        entries.push(format!(
                            "{} · {}\n{}\n{}\n{} · {}",
                            client::field(entry, "id")?,
                            aliases,
                            client::field(entry, "context")?,
                            client::field(entry, "source")?,
                            client::field(entry, "scope")?,
                            client::field(entry, "review_status")?
                        ));
                    }
                    Ok(Update::Knowledge(if entries.is_empty() {
                        "No matches found.".into()
                    } else {
                        entries.join("\n\n")
                    }))
                });
            }
            "Play speech" => {
                self.player = Some(audio::play(
                    self.speech.clone().context("Create a WAV first")?,
                )?);
                u.set_playing_message(-1);
            }
            "Save WAV" => {
                #[cfg(target_os = "android")]
                android::call(13, "")?;
                #[cfg(not(target_os = "android"))]
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name("3Yiddish.wav")
                    .save_file()
                {
                    let wav = self.speech.clone().context("Create a WAV first")?;
                    self.save_document(u, "WAV saved", wav, move || {
                        Ok(std::fs::OpenOptions::new()
                            .create_new(true)
                            .write(true)
                            .open(path)?)
                    });
                }
            }
            "About 3Yiddish" => panel(
                u,
                c,
                concat!("Version ", env!("CARGO_PKG_VERSION")),
                "",
                &[],
            ),
            "Reading font" => panel(
                u,
                c,
                "Messages, drafts and live captions",
                "",
                &["System font", "Cousine", "Font license"],
            ),
            "System font" | "Cousine" => {
                let enabled = client::font::cousine(&history::data_dir()?, Some(c == "Cousine"))?;
                u.set_cousine(enabled);
                self.command(u, "Reading font")?;
            }
            "Font license" => {
                panel(u, "Cousine", "", "", &["Reading font"]);
                u.set_results(include_str!("../ui/fonts/OFL.txt").into());
            }
            "Toggle wallpaper" => {
                u.set_rain(!u.get_rain());
                self.changed();
                close(u)
            }
            "Mode" => {
                let modes: &[&str] = if cfg!(target_os = "android") {
                    &["Transcribe", "Speech to English"]
                } else {
                    palette::MODES
                };
                panel(u, c, "", "", modes);
                self.populate_model_rows(u);
                self.refresh_model_catalog(!self.models.loaded);
            }
            "Model" => {
                self.dispatch_command(u, "Service")?;
            }
            "Download model now" => {
                self.start_model_download(u)?;
            }
            "Full report" => {
                panel(u, "Full report", "", "", &["Diagnostics"]);
                u.set_results(self.diagnostics.as_str().into());
            }
            "Diagnostics" | "Use running service" => {
                let select_local = c == "Use running service";
                let local = self.local.clone();
                panel(u, "Diagnostics", "", "", &[]);
                self.named_job(u, "Running diagnostics", async move {
                    Ok(Update::Diagnostics(local.status().await?, select_local))
                });
            }
            "Local engine" => self.engine_panel(u),
            "Start engine" => self.start(u, false)?,
            "Stop engine" => self.stop(u)?,
            "Chat settings" => {
                if !CHAT_AVAILABLE {
                    u.info("Local chat is only available on desktop.".into());
                    close(u);
                    return Ok(());
                }
                let mut actions = vec!["Apply model", "Diagnostics", "Clear chat context"];
                if self.current().last_chat.is_some() {
                    actions.push("Last reply JSON");
                }
                panel(
                    u,
                    "Chat settings",
                    "Optional local model name.",
                    "Model name",
                    &actions,
                );
                u.set_answer(self.current().model.as_str().into());
            }
            "Apply model" => {
                self.changed();
                self.current().model = visible_answer(u).trim().to_owned();
                self.command(u, "Local chat")?;
            }
            "Clear chat context" => {
                let session = self.current();
                session.chat = Default::default();
                session.last_chat = None;
                close(u);
                u.info("Chat context cleared. Messages remain in this session.".into());
            }
            "Last reply JSON" => {
                let value = self.current().last_chat.as_ref().context("No chat reply")?;
                panel(u, "Last reply JSON", "", "", &[]);
                u.set_results(serde_json::to_string_pretty(value)?.into());
            }
            "Local chat" => {
                if !CHAT_AVAILABLE {
                    u.info("Local chat is only available on desktop.".into());
                    close(u);
                    return Ok(());
                }
                if !self.current().chatting {
                    self.command(u, "Switch chat / transcription")?;
                }
                close(u)
            }
            "Compute settings" | "Refresh" | "Use GPU" | "Use CPU" => {
                let local = self.local.clone();
                let mode = match c {
                    "Use CPU" => Some("cpu"),
                    "Use GPU" => Some("gpu"),
                    _ => None,
                };
                self.job(u, async move {
                    Ok(Update::Engine(client::local_engine(&local, mode).await?))
                });
            }
            "Speech to English" if u.get_service() != "Hosted" => confirm_speech_service(u),
            "Switch to Hosted" if u.get_panel() == "Use Hosted?" => {
                self.command(u, "Hosted")?;
                self.command(u, "Speech to English")?;
            }
            "Keep current mode" => close(u),
            "Transcribe" | "Speech to English" | "Yiddish to English" | "English to Yiddish" => {
                if self.current().chatting {
                    self.command(u, "Switch chat / transcription")?;
                }
                u.set_mode(c.into());
                self.sync_model_labels(u);
                close(u)
            }
            "Service" => {
                panel(
                    u,
                    c,
                    "",
                    "",
                    &[
                        "Local engine",
                        #[cfg(not(target_os = "android"))]
                        "Local tools",
                        #[cfg(target_os = "android")]
                        "Models",
                    ],
                );
                self.populate_model_rows(u);
                self.refresh_model_catalog(!self.models.loaded);
            }
            "Local" => {
                use_local_service(u);
                self.sync_model_labels(u);
                close(u)
            }
            "Hosted" => {
                if u.get_mode() == "Chat" {
                    self.command(u, "Switch chat / transcription")?
                }
                u.set_service(c.into());
                self.sync_model_labels(u);
                close(u)
            }
            "Cancel"
                if self.cancel_model_download(u)
                    || u.get_panel().starts_with("Download ")
                    || u.get_panel().starts_with("Downloading ") =>
            {
                close(u);
            }
            "Devices" | "Log out device" | "Log out everywhere" | "Confirm logout" | "Cancel"
            | "Renew session" | "Back to devices" => self.manage_device(u, c)?,
            _ if c.starts_with("Device ") => self.manage_device(u, c)?,
            "Clear hosted data" if u.get_panel() == "Hosted privacy" => {
                panel(
                    u,
                    "Clear data?",
                    "Turn off diagnostics and model sharing on all devices. Delete hosted diagnostics and shared clips still awaiting review. Local history and ZIP submissions stay unchanged.",
                    "",
                    &["Keep settings", "Turn off and delete"],
                );
            }
            "Turn off and delete" if u.get_panel() == "Clear data?" => {
                let h = hosted()?;
                self.balance.invalidate();
                self.named_job(u, "Clearing hosted data", async move {
                    Ok(Update::Privacy(h.delete_telemetry().await?))
                });
            }
            "Diagnostics · Off" | "Model sharing · Off" => {
                ensure!(
                    u.get_panel() == "Hosted privacy",
                    "Open Hosted privacy first"
                );
                if c.starts_with("Diagnostics") {
                    panel(
                        u,
                        "Hosted diagnostics",
                        "Allow technical details such as app version, speed and error codes. Excludes audio, transcripts and file paths.",
                        "",
                        &["Keep off", "Allow diagnostics"],
                    );
                } else {
                    panel(
                        u,
                        "Model sharing",
                        "Allow hosted recordings and draft transcripts to be kept for training and review. Private Notes are excluded. Turning this off affects future recordings.",
                        "",
                        &["Keep off", "Allow model sharing"],
                    );
                }
            }
            "Hosted privacy"
            | "Keep settings"
            | "Keep off"
            | "Diagnostics · On"
            | "Model sharing · On"
            | "Allow diagnostics"
            | "Allow model sharing" => {
                use client::privacy::Change;
                let change = match c {
                    "Allow diagnostics" if u.get_panel() == "Hosted diagnostics" => {
                        Some(Change::Diagnostics(true))
                    }
                    "Allow model sharing" if u.get_panel() == "Model sharing" => {
                        Some(Change::ModelSharing(true))
                    }
                    "Diagnostics · On" if u.get_panel() == "Hosted privacy" => {
                        Some(Change::Diagnostics(false))
                    }
                    "Model sharing · On" if u.get_panel() == "Hosted privacy" => {
                        Some(Change::ModelSharing(false))
                    }
                    "Hosted privacy" | "Keep off" | "Keep settings" => None,
                    _ => bail!("Open Hosted privacy first"),
                };
                let h = hosted()?;
                self.balance.invalidate();
                if change.is_none() {
                    panel(u, "Hosted privacy", "", "", &[]);
                }
                self.named_job(u, "Loading privacy settings", async move {
                    let saved = h.privacy(change).await?;
                    if saved.consent_diagnostics && matches!(change, Some(Change::Diagnostics(true)))
                    {
                        let platform = if cfg!(target_os = "android") {
                            "android"
                        } else {
                            "desktop"
                        };
                        let ev = client::DiagnosticEvent::new(
                            platform,
                            "diagnostics_enabled",
                            None,
                            None,
                            Some(200),
                        );
                        let _ = h.send_diagnostic(&ev).await;
                    }
                    Ok(Update::Privacy(saved))
                });
            }
            "Hosted job" => job_form(
                u,
                "",
                "Check a job without sending the recording or text again.",
            ),
            "Check status" if u.get_panel() == "Hosted job" => {
                let id = client::job_id(&visible_answer(u))?.to_owned();
                let h = hosted().inspect_err(|error| {
                    if error.is::<LoginRequired>() {
                        self.job_after_login = Some(id.clone());
                    }
                })?;
                u.set_answer_error("".into());
                self.named_job(u, "Checking job", async move {
                    Ok(Update::Job(h.job(&id).await?))
                });
            }
            "Copy submission ID" if u.get_panel() == "ZIP uploaded" => {
                copy_text(&u.get_results())?;
                u.info("Submission ID copied".into());
            }
            "Copy correction" if u.get_panel() == "Review closed" => {
                copy_text(&u.get_results())?;
                u.info("Copied".into());
            }
            "Copy result" if u.get_panel() == "Hosted job" => {
                copy_text(&u.get_results())?;
                u.info("Copied".into());
            }
            "Credit history" => {
                let h = hosted()?;
                panel(u, "Credit history", "", "", &[]);
                self.read_balance(u, "Loading credit history", async move {
                    Ok(Update::Ledger(h.ledger().await?))
                });
            }
            "Account" | "Refresh balance" => {
                self.devices.clear();
                if let Some(t) = token()? {
                    self.refresh_balance(u, Hosted::new(t)?);
                } else {
                    panel(
                        u,
                        "JTech Forums",
                        "Use your JTech account to transcribe audio and earn credits.",
                        "",
                        &["Log in with JTech Forums"],
                    );
                }
            }
            "Log in with JTech Forums" => {
                #[cfg(target_os = "android")]
                {
                    let flow = client::Login::new("android")?;
                    android::call(35, &flow.android_checkpoint()?)?;
                    if let Err(error) = android::call(3, &flow.url(client::ANDROID_CALLBACK)) {
                        self.clear_login()?;
                        return Err(error.context("Could not open the browser. Try again."));
                    }
                    self.login = Some(flow);
                }
                waiting_for_login(u);
                #[cfg(not(target_os = "android"))]
                {
                    let (tx, reply) = mpsc::channel();
                    u.set_busy(true);
                    let task = self.rt.spawn(async move {
                        let _ = tx.send(desktop::login("desktop").await);
                    });
                    self.browser = Some(BrowserLogin { task, reply });
                }
            }
            "Log out" => {
                let h = hosted()?;
                self.named_job(u, "Signing out", async move {
                    Ok(Update::SignedOut(h.revoke().await))
                })
            }
            "Notifications" => {
                let h = hosted()?;
                panel(u, "Notifications", "", "", &[]);
                self.named_job(u, "Loading notifications", async move {
                    Ok(Update::Notifications(h.notifications().await?))
                });
            }
            "Mark all read" => {
                let h = hosted()?;
                self.named_job(u, "Updating notifications", async move {
                    h.mark_notifications_read(None).await?;
                    Ok(Update::NotificationsCleared)
                });
            }
            "Local model" => {
                let h = hosted()?;
                panel(u, "Local model", "", "", &[]);
                self.named_job(u, "Checking local model", async move {
                    Ok(Update::GatedModel(h.latest_model().await?))
                });
            }
            "Contribute" => panel(
                u,
                c,
                "Needed: everyday heimish Yiddish speech with correct transcripts. Rewards after review.",
                "",
                &[
                    "Correct a clip",
                    "Choose ZIP",
                    "Submit link",
                    "My submissions",
                    "Sharing",
                ],
            ),
            "Submit link" => {
                let Some(_) = self.contribution_client(u)? else {
                    return Ok(());
                };
                link_form(u, "");
            }
            "Send link" => {
                let Some(h) = self.contribution_client(u)? else {
                    return Ok(());
                };
                let raw = visible_answer(u).to_string();
                let trimmed = raw.trim();
                let (url, note) = trimmed
                    .split_once(char::is_whitespace)
                    .map(|(u, n)| (u.to_owned(), n.trim().to_owned()))
                    .unwrap_or_else(|| (trimmed.to_owned(), String::new()));
                ensure!(
                    url.starts_with("https://"),
                    "Enter a public https:// link."
                );
                client::check_archive_note(&note)?;
                u.set_answer_error("".into());
                self.named_job(u, "Submitting link", async move {
                    Ok(Update::Receipt(
                        h.submit_link(&url, &note).await,
                        ContributionDraft::Link(raw),
                    ))
                });
            }
            "My submissions" => {
                let h = hosted()?;
                panel(u, "My submissions", "", "", &[]);
                self.named_job(u, "Loading submissions", async move {
                    Ok(Update::Submissions(h.submissions().await?))
                });
            }
            "Dispute submission" => {
                let _ = hosted()?;
                dispute_form(u, "");
            }
            "Send dispute" => {
                let Some(h) = self.contribution_client(u)? else {
                    return Ok(());
                };
                let raw = visible_answer(u).to_string();
                let (sub_id, note) = raw
                    .trim()
                    .split_once(char::is_whitespace)
                    .context("Enter a submission ID followed by your reason.")?;
                let sub_id = sub_id.to_owned();
                let note = note.trim().to_owned();
                ensure!(
                    !note.is_empty(),
                    "Enter a brief reason after the submission ID."
                );
                u.set_answer_error("".into());
                self.named_job(u, "Submitting dispute", async move {
                    Ok(Update::Receipt(
                        h.dispute_submission(&sub_id, &note)
                            .await
                            .map(|st| format!("disputed ({st})")),
                        ContributionDraft::Dispute(raw),
                    ))
                });
            }
            "Correct a clip" => {
                let h = hosted()?;
                panel(u, "Review clip", "", "", &[]);
                self.named_job(u, "Loading clip", async move {
                    Ok(Update::Clip(h.clip().await?))
                });
            }
            "Play clip" => {
                if let Some(player) = &self.player {
                    player.command("Pause", 0.);
                } else {
                    self.player = Some(audio::play(
                        self.clip.as_ref().context("No clip")?.audio.clone(),
                    )?);
                }
            }
            "Submit correction" => {
                let Some(h) = self.contribution_client(u)? else {
                    return Ok(());
                };
                let key = self.clip.as_ref().context("No clip")?.id.clone();
                let text = visible_answer(u).to_string();
                client::check_correction(&text)?;
                self.player = None;
                panel(u, "Review clip", "", "", &[]);
                u.set_results(text.as_str().into());
                self.job(u, async move {
                    Ok(Update::Receipt(
                        h.correct(&key, &text).await,
                        ContributionDraft::Correction(text),
                    ))
                })
            }
            "Choose ZIP" => {
                let Some(_) = self.contribution_client(u)? else {
                    return Ok(());
                };
                self.select(u, true)?
            }
            "Upload ZIP" => {
                let Some(h) = self.contribution_client(u)? else {
                    return Ok(());
                };
                let note = visible_answer(u).to_string();
                client::check_archive_note(&note)?;
                let archive = self.archive.take().context("Choose ZIP")?;
                panel(u, "Submit for review", archive.name(), "", &[]);
                let tx = self.tx.clone();
                self.job(u, async move {
                    Ok(Update::Receipt(
                        h.upload(archive, &note, move |stage| {
                            let _ = tx.send(Ok(Update::UploadProgress(stage)));
                        })
                        .await,
                        ContributionDraft::Note(note),
                    ))
                })
            }
            "Local history" => {
                if self.history.is_some() {
                    panel(
                        u,
                        c,
                        "Delete saved text from this device?",
                        "",
                        &["Delete saved history"],
                    );
                } else {
                    panel(
                        u,
                        c,
                        "Save text locally (no audio).",
                        "",
                        &["Save on this device"],
                    );
                }
            }
            "Save on this device" => {
                self.enable_history(u)?;
                self.command(u, "Sessions")?;
            }
            "Delete saved history" => {
                self.disable_history()?;
                self.command(u, "Sessions")?;
            }
            "Rename session" | "Set folder" => {
                let folder = c == "Set folder";
                panel(
                    u,
                    c,
                    "",
                    "Name",
                    &[if folder { "Save folder" } else { "Save name" }],
                );
                u.set_answer(
                    if folder {
                        self.current().folder.as_str()
                    } else {
                        self.current().name.as_str()
                    }
                    .into(),
                );
            }
            "Save folder" | "Save name" => {
                let label = visible_answer(u).trim().to_string();
                ensure!(
                    label.chars().count() <= 18 && !label.contains(['\n', '\r']),
                    "Use a short name up to 18 characters"
                );
                self.changed();
                if c == "Save folder" {
                    self.current().folder = label
                } else {
                    self.current().name = label
                }
                self.session_list(u);
                self.command(u, "Sessions")?;
            }
            "New session" | "New chat" => {
                if c == "New chat" && !CHAT_AVAILABLE {
                    u.info("Local chat is only available on desktop.".into());
                    close(u);
                    return Ok(());
                }
                self.sessions.push(Session {
                    local: u.get_service() == "Local",
                    ..Default::default()
                });
                let side = if c == "New chat" {
                    "chat"
                } else {
                    "transcribe"
                };
                self.command(u, &format!("Session {} {side}", self.sessions.len()))?;
            }
            _ if c.starts_with("Session ") => {
                let mut parts = c[8..].split_whitespace();
                let k = parts
                    .next()
                    .context("Select session")?
                    .parse::<usize>()?
                    .checked_sub(1)
                    .filter(|&i| i < self.sessions.len())
                    .context("Unknown session")?;
                let chat = match parts.next() {
                    Some("chat") => true,
                    Some("transcribe") => false,
                    None => self.sessions[k].chatting,
                    _ => bail!("Unknown session mode"),
                };
                self.remember_side(u);
                self.index = k;
                if self.sessions[k].chatting != chat {
                    self.sessions[k].switch();
                }
                self.show_side(u);
                close(u)
            }
            "Correct transcript word" => {
                ensure!(
                    self.current()
                        .messages
                        .iter()
                        .any(|m| !m.mine && !m.body.trim().is_empty()),
                    "No transcript to correct"
                );
                u.set_correcting(true);
                u.info("Tap a word to correct".into());
            }
            "Save correction" | "Undo correction" => self.correct(u, c == "Undo correction")?,
            "Save changes" => {
                let i = self.edit;
                self.current()
                    .corrections
                    .retain(|change| change.index != i);
                self.current().messages[i].body = visible_answer(u);
                self.current().update_cues(i);
                self.refresh(u);
                close(u)
            }
            "Batch transcription" => self.select_batch(u)?,
            "Start batch" | "Start private batch" => {
                self.batch.private_note = c == "Start private batch";
                self.next_file(u)?;
            }
            "Export" => self.formats(u, exports::Target::Session),
            "Terminal session" => {
                self.remember_side(u);
                panel(
                    u,
                    "Save a copy",
                    "Save both conversations and drafts as plain text. Private notes and audio stay out of the file.",
                    "",
                    &["Save session"],
                );
            }
            "Save session" if u.get_panel() == "Save a copy" => {
                let (name, json) = history::terminal_copy(self.current())?;
                self.save_json(u, Some(&name), json)?;
            }
            "Open a copy" | "Open in new session" => self.open_saved_transcript(u)?,
            "Convert saved JSON" => self.pick_transcript(u)?,
            "Plain text" | "Markdown" | "SubRip subtitles" | "WebVTT subtitles"
            | "Current JSON" | "Original JSON" => self.save_transcript(u, c)?,
            "Open audio" => {
                ensure!(
                    self.current().file.is_none(),
                    "Finish the current take first"
                );
                self.select(u, false)?
            }
            "Trim" => {
                let removed = self.current().trim_take()?;
                self.refresh(u);
                self.player = None;
                u.info(format!("Removed {:.0} ms of silence", removed * 1000.0).into());
            }
            "Private Note" => {
                let s = self.current();
                ensure!(s.file.is_some() && !s.chatting, "Attach audio first");
                s.private_note = !s.private_note;
                let private = s.private_note;
                u.set_private_note(private);
                self.changed();
                if private {
                    // Replace any previously saved draft immediately, even without typing.
                    self.flush(u, true)?;
                }
                u.info(
                    if private {
                        "Private · No sharing or history"
                    } else {
                        "Private Note off"
                    }
                    .into(),
                );
            }
            "Remove" => {
                self.player = None;
                self.current().take_audio();
                self.refresh(u)
            }
            "Play" => {
                if let Some(player) = self.player.as_ref().filter(|p| p.preview) {
                    player.command("Pause", 0.);
                } else {
                    let file = self.current().file.as_ref().context("No recording")?;
                    let mut player = audio::play(file.1.clone())?;
                    player.preview = true;
                    self.player = Some(player);
                    u.set_playing_message(-1);
                }
            }
            "Record" | "Live" | "Live Reader" | "Dictate into draft" => {
                let live = matches!(c, "Live" | "Live Reader");
                if live && self.current().chatting {
                    ensure!(
                        self.current().other.file.is_none(),
                        "Finish the transcription attachment first"
                    );
                    self.command(u, "Switch chat / transcription")?;
                }
                close(u);
                ensure!(
                    takes.get_active()
                        || self.current().file.is_none()
                        || (c == "Record" && self.current().own_take),
                    "Remove the attachment first"
                );
                if live && std::env::var_os("THREE_YIDDISH_DEMO").is_some() {
                    self.player = None;
                    self.capture = Some(capture::Capture::demo());
                    u.set_live_label("Demo".into());
                    u.set_recording(true);
                    u.set_levels(ModelRc::default());
                    u.set_clock("".into());
                    u.set_live(true);
                    self.live_view(u, c == "Live Reader");
                    return Ok(());
                }
                let mut host = if (live || c == "Dictate into draft") && u.get_service() == "Hosted"
                {
                    Some(hosted()?)
                } else {
                    None
                };
                #[cfg(target_os = "android")]
                ensure!(!self.paused, "Return to the app to record");
                #[cfg(target_os = "android")]
                if android::call(4, "")? != "granted" {
                    self.pending_mic = Some(c.into());
                    return Ok(());
                }
                #[cfg(target_os = "macos")]
                {
                    use mac_mic::Access;
                    let window = u.as_weak();
                    let access = mac_mic::check(move |granted| {
                        let _ = window.upgrade_in_event_loop(move |ui| {
                            if granted {
                                ui.info("Microphone ready. Start again.".into());
                            } else {
                                ui.warn("Microphone access denied.".into());
                            }
                        });
                    })?;
                    match access {
                        Access::Granted => {}
                        Access::Pending => return Ok(()),
                        Access::Denied | Access::Restricted => {
                            let detail = if matches!(access, Access::Restricted) {
                                "Microphone access is restricted on this Mac."
                            } else {
                                "In System Settings, open Privacy & Security → Microphone. Allow access, then return and try again."
                            };
                            panel(u, "Microphone access", detail, "", &["Close"]);
                            return Ok(());
                        }
                    }
                }
                self.player = None;
                let mic = match audio::Mic::start() {
                    Ok(mic) => mic,
                    #[cfg(target_os = "windows")]
                    Err(error) => {
                        windows_input::mic_failure(u, &error);
                        return Ok(());
                    }
                    #[cfg(not(target_os = "windows"))]
                    Err(error) => return Err(error),
                };
                if live {
                    let mut recording = capture::Capture::new(mic.rate);
                    recording.hosted = host
                        .take()
                        .map(|h| (std::sync::Arc::new(h), u.get_mode() == "Speech to English"));
                    self.capture = Some(recording);
                    u.set_live_label("● Live".into());
                }
                self.mic = Some(mic);
                u.set_recording(true);

                self.dictation.hosted = host;
                self.dictation.draft = c == "Dictate into draft";
                u.set_dictating(self.dictation.draft);
                u.set_live(live);
                if live {
                    self.live_view(u, c == "Live Reader");
                }
            }
            "Send" => {
                self.feed = Default::default();
                let local = self.local.clone().with_previews(self.feed.clone());
                let raw_draft = visible_draft(u);
                let text = raw_draft.trim().to_string();
                let private_note = self.current().private_note;
                let audio = self.current().file.clone();
                if audio.is_none() && text.is_empty() {
                    return Ok(());
                }
                if u.get_mode() == "Chat" {
                    if !CHAT_AVAILABLE {
                        anyhow::bail!(
                            "Local chat is only available on desktop. Switch to Transcribe or Translate."
                        );
                    }
                    if audio.is_none() && text == "/clear" {
                        u.set_draft("".into());
                        return self.command(u, "Clear chat context");
                    }
                    let session = self.current();
                    let mut chat = session.chat.clone();
                    let model = session.model.clone();
                    self.player = None;
                    close(u);
                    let outgoing = if let Some((name, data)) = &audio {
                        let note = audio::note(data).unwrap_or_default();
                        Message {
                            private_note,
                            cached: !note.duration.is_empty(),
                            note,
                            mine: true,
                            body: name.as_str().into(),
                            audio: true,
                            operation: Operation::Chat.label().into(),
                            ..Default::default()
                        }
                    } else {
                        Message {
                            mine: true,
                            body: text.as_str().into(),
                            operation: Operation::Chat.label().into(),
                            ..Default::default()
                        }
                    };
                    self.begin_outgoing(u, outgoing, audio.is_none().then_some(raw_draft));
                    self.response_job(u, "Thinking", async move {
                        let spoken = audio.is_some();
                        let input = if spoken {
                            client::local(&local, audio, "", "yi-en").await?
                        } else {
                            text
                        };
                        let response = local
                            .chat(
                                &mut chat,
                                (!model.is_empty()).then_some(model.as_str()),
                                &input,
                            )
                            .await?;
                        Ok(Update::Chat(chat, response, input, spoken))
                    });
                    return Ok(());
                }
                let operation =
                    Operation::resolve_for(u.get_mode().as_str(), audio.is_some(), &text);
                let dir = if operation == Operation::TextYiddish {
                    "en-yi"
                } else {
                    "yi-en"
                };
                let english = operation == Operation::SpeechEnglish;
                let service = if u.get_service() == "Hosted" {
                    self.balance.invalidate();
                    Some(hosted()?)
                } else {
                    ensure!(!english, "Speech to English requires Hosted");
                    None
                };
                self.player = None;
                close(u);
                if let Some((name, data)) = audio {
                    let helper = engine::companion().ok();
                    let (tx, rx) = mpsc::channel();
                    let hosted_id = service.is_some().then_some(rx);
                    let note = audio::note(&data).unwrap_or_default();
                    let outgoing = Message {
                        private_note,
                        cached: !note.duration.is_empty(),
                        note,
                        mine: true,
                        body: name.as_str().into(),
                        audio: true,
                        operation: operation.label().into(),
                        ..Default::default()
                    };
                    self.begin_outgoing(u, outgoing, None);
                    self.start_transcription(u, hosted_id, async move {
                        let v = if let Some(h) = service {
                            h.with_job_notice(tx)
                                .transcribe(&name, data, english, private_note)
                                .await?
                        } else {
                            client::companion::local_transcript(
                                helper, &local, &name, data, private_note,
                            )
                            .await?
                        };
                        Ok(Update::Transcript(name, v, None))
                    });
                    return Ok(());
                }
                let outgoing = Message {
                    mine: true,
                    body: text.as_str().into(),
                    operation: operation.label().into(),
                    ..Default::default()
                };
                self.begin_outgoing(u, outgoing, Some(raw_draft));
                self.response_job(u, "Translating", async move {
                    let out = if let Some(h) = service {
                        client::field(&h.translate(dir, &text).await?, "text")?.to_owned()
                    } else {
                        client::local(&local, None, &text, dir).await?
                    };
                    Ok(Update::Reply(text, out, false, operation))
                });
            }
            _ => self.updates(u, c)?,
        }
        Ok(())
    }
}
#[cfg(target_os = "android")]
impl State {
    fn clear_login(&mut self) -> Result<()> {
        android::call(36, "")?;
        self.login = None;
        Ok(())
    }
    fn resume_login(&mut self, u: &AppWindow) -> Result<()> {
        let saved = android::call(34, "")?;
        if saved.is_empty() {
            return Ok(());
        }
        match client::Login::resume_android(&saved) {
            Ok(flow) => {
                self.login = Some(flow);
                waiting_for_login(u);
            }
            Err(_) => {
                self.clear_login()?;
                panel(u, "JTech Forums", "", "", &["Log in with JTech Forums"]);
                bail!("Login expired. Start again.");
            }
        }
        Ok(())
    }
    fn event(&mut self, u: &AppWindow, op: i32, value: String) -> Result<()> {
        use std::io::Read;
        if value.is_empty() {
            if op == 4 {
                self.pending_mic = None;
            }
            return Ok(());
        }
        match op {
            1 | 2 => {
                let document = android::DocumentProvider::new()?;
                let directory = (op == 2).then(history::data_dir).transpose()?;
                let activity = if op == 2 { "Checking ZIP" } else { "Opening audio" };
                self.named_job(u, activity, async move {
                    tokio::task::spawn_blocking(move || {
                        let (name, file) = document.open(&value)?;
                        if let Some(dir) = directory {
                            Ok(Update::Archive(client::Archive::stage(name, file, &dir)?))
                        } else {
                            let mut data = Vec::new();
                            file.take(client::LIMIT + 1)
                                .read_to_end(&mut data)
                                .context("Could not finish reading the audio file")?;
                            Ok(Update::File((name, data)))
                        }
                    })
                    .await?
                });
            }
            3 => {
                // A late or repeated browser return must not reopen a dismissed
                // login or interrupt the draft, including after a cold start.
                let Some(flow) = &self.login else {
                    return Ok(());
                };
                let code = flow.callback(&value, client::ANDROID_CALLBACK)?;
                // Consume the checkpoint before exchange. No repeated callback
                // can trigger another request, including after process death.
                android::call(36, "")?;
                let flow = self.login.take().unwrap();
                panel(u, "JTech Forums", "", "", &["Log in with JTech Forums"]);
                self.job(u, async move {
                    Ok(Update::SignedIn(
                        flow.finish(&code, devices::save_login).await?,
                    ))
                });
            }
            4 => {
                let Some(action) = self.pending_mic.take() else {
                    return Ok(());
                };
                match value.as_str() {
                    "granted" => self.command(u, &action)?,
                    "settings" => panel(
                        u,
                        "Microphone access",
                        "In app settings, choose Permissions → Microphone. Return here and try again when you’re ready.",
                        "",
                        &["Open app settings", "Close"],
                    ),
                    _ => u.info("Microphone access denied.".into()),
                }
            }
            14 | 15 => {
                let provider = android::DocumentProvider::new()?;
                self.named_job(u, "Reading JSON", async move {
                    tokio::task::spawn_blocking(move || {
                        let mut bytes = Vec::new();
                        provider
                            .document(&value, false)?
                            .take(client::LIMIT + 1)
                            .read_to_end(&mut bytes)?;
                        Ok(Update::ScoreFile(op == 14, bytes))
                    })
                    .await?
                });
            }
            5 | 13 | 17 => {
                let provider = android::DocumentProvider::new()?;
                let (message, bytes) = if op == 13 {
                    (
                        "WAV saved",
                        self.speech.clone().context("Create a WAV first")?,
                    )
                } else {
                    (
                        "Export saved",
                        std::mem::take(&mut self.pending_export).into_bytes(),
                    )
                };
                self.save_document(u, message, bytes, move || provider.document(&value, true));
            }
            29 | 31 | 32 => {
                let provider = android::DocumentProvider::new()?;
                self.named_job(u, "Reading filename", async move {
                    tokio::task::spawn_blocking(move || {
                        let (name, uri) = provider.names(vec![value])?.pop().context("Choose a file")?;
                        Ok(Update::ModelSelection(op, name, uri))
                    })
                    .await?
                });
            }
            33 => self.save_conversion(u, &value)?,
            30 => {
                let provider = android::DocumentProvider::new()?;
                self.save_package(u, move || provider.document(&value, true))?;
            }
            28 => {
                let provider = android::DocumentProvider::new()?;
                self.read_transcript(u, move || provider.document(&value, false));
            }
            27 => {
                let provider = android::DocumentProvider::new()?;
                self.eval_suite(u, move || provider.open(&value));
            }
            23..=26 => {
                let provider = android::DocumentProvider::new()?;
                self.open_bench(u, op, move || {
                    let uris: Vec<String> = if op == 24 {
                        serde_json::from_str(&value)?
                    } else {
                        vec![value]
                    };
                    uris.iter().map(|uri| provider.open(uri)).collect()
                });
            }
            22 => u.set_keyboard_bottom(value.parse()?),
            40 if !u.get_flyout().is_empty() => u.set_flyout("".into()),
            40 if u.get_can_return() && !u.get_busy() => self.command(u, "Menu back")?,
            40 if !u.get_panel().is_empty() => self.command(u, "Close")?,
            40 => (),
            20 => self.install_android(u, &value)?,
            16 => {
                let provider = android::DocumentProvider::new()?;
                let uris = serde_json::from_str(&value)?;
                self.named_job(u, "Reading filenames", async move {
                    let files = tokio::task::spawn_blocking(move || provider.names(uris)).await??;
                    Ok(Update::BatchFiles(files))
                });
            }
            _ => {}
        }
        Ok(())
    }
}
fn report(u: &AppWindow, r: Result<()>) {
    if let Err(e) = r {
        if e.is::<LoginRequired>() {
            panel(
                u,
                "JTech Forums",
                &e.to_string(),
                "",
                &["Log in with JTech Forums"],
            );
            return;
        }
        if !u.get_prompt().is_empty() {
            u.set_answer_error(e.to_string().into());
            return;
        }
        u.warn(e.to_string().into());
    }
}
fn initial_state(tx: mpsc::Sender<Result<Update>>) -> Result<State> {
    Ok(State {
        transcription: None,
        preview: Default::default(),
        balance: Default::default(),
        job_after_login: None,
        contribution_after_login: None,
        devices: vec![],
        selected_device: 0,
        #[cfg(not(target_os = "android"))]
        phone: Default::default(),
        automatic: auto_update::Automatic::load(),
        updater: Default::default(),
        models: Default::default(),
        managed: None,
        dictation: Default::default(),
        local: client::LocalService::loopback()?,
        rt: tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?,
        tx,
        mic: None,
        player: None,
        history: None,
        palette_actions: Vec::new(),
        palette_formats: Default::default(),
        back_stack: Vec::new(),
        navigating_back: false,
        session_query: String::new(),
        sessions: vec![Session::default()],
        index: 0,
        pending_word: None,
        pending_draft: None,
        edit: 0,
        export_target: Default::default(),
        clip: None,
        archive: None,
        diagnostics: String::new(),
        speech: None,
        gold: None,
        batch: Default::default(),
        bench: Default::default(),
        install: Default::default(),
        conversion: Default::default(),
        eval: Default::default(),
        #[cfg(not(target_os = "android"))]
        browser: None,
        book: Default::default(),
        feed: Default::default(),
        reader: Default::default(),
        capture: None,
        #[cfg(target_os = "android")]
        login: None,
        #[cfg(target_os = "android")]
        pending_export: String::new(),
        #[cfg(target_os = "android")]
        pending_mic: None,
        #[cfg(target_os = "android")]
        interrupted: None,
        #[cfg(target_os = "android")]
        paused: true,
    })
}

pub fn run() -> Result<()> {
    let ui = AppWindow::new()?;
    ui.on_operation(|mode, audio, text| {
        Operation::resolve_for(mode.as_str(), audio, text.as_str())
            .label()
            .into()
    });
    ui.on_initials(|username| {
        let mut letters = username.chars().filter(|c| c.is_alphanumeric());
        let first = letters.next().unwrap_or('?');
        let second = letters.find(|c| c.is_uppercase());
        std::iter::once(first)
            .chain(second)
            .flat_map(char::to_uppercase)
            .take(2)
            .collect::<String>()
            .into()
    });
    notices::bind(&ui);
    let mut rain = terminal::bind(&ui);
    let (tx, rx) = mpsc::channel();
    let state = Rc::new(RefCell::new(initial_state(tx)?));
    match history::data_dir().and_then(|dir| client::font::cousine(&dir, None)) {
        Ok(enabled) => ui.set_cousine(enabled),
        Err(_) => ui.warn("Could not read the font preference".into()),
    }
    #[cfg(not(target_os = "android"))]
    let resumed = state.borrow_mut().resume_refresh(&ui)?;
    #[cfg(target_os = "android")]
    let resumed = false;
    #[cfg(target_os = "windows")]
    windows_input::bind(&ui, state.borrow_mut().current().history_distance);
    if !resumed {
        report(&ui, state.borrow_mut().restore(&ui));
        #[cfg(not(target_os = "android"))]
        report(&ui, state.borrow().launch_session(&ui));
    }
    #[cfg(target_os = "android")]
    report(&ui, state.borrow_mut().resume_login(&ui));
    state.borrow().session_list(&ui);
    let s = state.clone();
    let w = ui.as_weak();
    ui.global::<Transport>()
        .on_control(move |action, fraction| {
            let mut state = s.borrow_mut();
            if action == "Stop" {
                state.player = None;
            } else if let Some(player) = &state.player {
                player.command(&action, fraction);
            }
        });
    let s = state.clone();
    let filter = state.clone();
    let window = ui.as_weak();
    ui.on_rtl(|body| correction::rtl(&body));
    ui.on_composed_text(with_preedit);
    ui.on_filter(move |q| {
        if let Some(u) = window.upgrade() {
            filter.borrow_mut().palette(&u, &u.get_panel(), &q)
        }
    });
    let select = state.clone();
    let window = ui.as_weak();
    ui.on_select(move |i| {
        if let Some(u) = window.upgrade() {
            report(&u, select.borrow_mut().choose_entry(&u, i))
        }
    });
    #[cfg(not(target_os = "android"))]
    {
        let state = state.clone();
        let window = ui.as_weak();
        ui.on_paste_audio(move || {
            let Some(u) = window.upgrade() else {
                return false;
            };
            let Some(path) = pasted_audio() else {
                return false;
            };
            state.borrow().import_file(&u, path, false);
            true
        });
    }
    #[cfg(target_os = "android")]
    ui.on_modal_changed(|open| {
        if let Err(err) = android::call(40, if open { "open" } else { "closed" }) {
            eprintln!("Android Back handler unavailable: {err}");
        }
    });
    ui.on_command(move |c| {
        if let Some(u) = w.upgrade() {
            report(&u, s.borrow_mut().command(&u, &c))
        }
    });
    let s = state.clone();
    let w = ui.as_weak();
    ui.on_pick_model(move |version| {
        if let Some(u) = w.upgrade() {
            report(&u, s.borrow_mut().pick_model(&u, &version))
        }
    });
    {
        let mut s = state.borrow_mut();
        s.sync_model_labels(&ui);
        s.refresh_model_catalog(false);
    }
    let s = state.clone();
    let w = ui.as_weak();
    ui.on_account_opened(move || {
        if let Some(u) = w.upgrade()
            && u.get_service() == "Hosted"
        {
            s.borrow_mut().balance.invalidate();
        }
    });
    let s = state.clone();
    let w = ui.as_weak();
    ui.on_seek_voice(move |i, fraction| {
        if let Some(u) = w.upgrade() {
            report(&u, s.borrow_mut().seek_voice(&u, i, fraction))
        }
    });
    let s = state.clone();
    let w = ui.as_weak();
    ui.on_pick_word(move |i, offset| {
        if let Some(u) = w.upgrade() {
            let mut state = s.borrow_mut();
            if u.get_correcting() {
                state.pick_word(&u, i as usize, offset as usize);
            } else {
                report(&u, state.seek_word(&u, i as usize, offset as usize));
            }
        }
    });
    let s = state.clone();
    let w = ui.as_weak();
    ui.on_message_action(move |i, c| {
        if let Some(u) = w.upgrade() {
            report(&u, s.borrow_mut().action(&u, i as usize, &c))
        }
    });
    let s = state.clone();
    let w = ui.as_weak();
    ui.global::<Takes>().on_action(move |c, i| {
        if let Some(u) = w.upgrade() {
            report(&u, s.borrow_mut().play_action(&u, &c, i as usize))
        }
    });
    let mut meter = terminal::Meter::default();
    let shutdown = state.clone();
    let timer = slint::Timer::default();
    let w = ui.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(50),
        move || {
            let Some(u) = w.upgrade() else { return };
            let mut s = state.borrow_mut();
            #[cfg(target_os = "android")]
            if s.paused {
                return;
            }
            s.poll_balance(&u);
            rain(&u);
            s.book.reflow(&u);
            s.poll_book(&u);
            #[cfg(target_os = "android")]
            if s.login.as_ref().is_some_and(client::Login::expired) {
                s.login = None;
                panel(&u, "JTech Forums", "", "", &["Log in with JTech Forums"]);
                u.warn("Login expired. Start again.".into());
                report(&u, s.clear_login());
            }
            #[cfg(target_os = "android")]
            for (op, value) in std::mem::take(&mut *android::EVENTS.lock().unwrap()) {
                report(&u, s.event(&u, op, value));
            }
            #[cfg(not(target_os = "android"))]
            {
                s.dictation.poll(&u);
                s.poll_phone(&u);
            }
            #[cfg(not(target_os = "android"))]
            if let Some(login) = &s.browser {
                let result = match login.reply.try_recv() {
                    Ok(event) => Some(event),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some(Err(anyhow::anyhow!("Browser login interrupted")))
                    }
                    Err(mpsc::TryRecvError::Empty) => None,
                };
                if let Some(event) = result {
                    s.browser = None;
                    panel(&u, "JTech Forums", "", "", &["Log in with JTech Forums"]);
                    match event {
                        Ok(pending) => {
                            s.job(
                                &u,
                                async move { Ok(Update::SignedIn(pending.finish().await?)) },
                            )
                        }
                        Err(error) => report(&u, s.apply(&u, Err(error))),
                    }
                }
            }
            s.poll_auto_update(&u);
            report(&u, s.progress(&u));
            report(&u, s.poll_models(&u));
            report(&u, s.poll_transcription(&u));
            s.poll_live(&u);
            while let Ok(result) = rx.try_recv() {
                report(&u, s.apply(&u, result));
            }
            if u.get_busy() {
                if let Some(text) = s.feed.take() {
                    s.preview.push(text);
                }
                if u.get_preview().as_str() != s.preview.visible() {
                    u.set_preview(s.preview.visible().into());
                }
            } else {
                s.feed.take();
                s.preview.clear();
                if !u.get_preview().is_empty() {
                    u.set_preview("".into());
                }
            }
            report(&u, s.flush(&u, false));
            let playing = s.player.as_ref().is_some_and(|p| p.update(&u));
            let range = s
                .player
                .as_ref()
                .and_then(|p| {
                    let i = usize::try_from(u.get_playing_message()).ok()? + 1;
                    correction::active(s.sessions[s.index].cues.get(&i)?, p.position_ms())
                })
                .unwrap_or_default();
            u.set_cue_start(range.start as i32);
            u.set_cue_end(range.end as i32);
            if !playing {
                u.set_playing_message(-1);
                s.player = None;
            }
            u.global::<Transport>()
                .set_preview(s.player.as_ref().is_some_and(|p| p.preview));
            u.global::<Transport>().set_playing(playing);
            if let Some(text) = s
                .capture
                .as_mut()
                .and_then(|c| c.demo_tick(std::time::Instant::now()))
            {
                if u.get_reader() {
                    s.reader.revise(text, &serde_json::Value::Null);
                } else {
                    u.set_caption(text.into());
                }
            }
            if u.get_live()
                && u.get_reader()
                && !u.get_reader_flying()
                && let Some((history, word)) = s.reader.advance(std::time::Instant::now())
            {
                u.set_departing(u.get_word());
                u.set_previous_caption(u.get_caption());
                u.set_caption(history.into());
                u.set_word(word.into());
                u.set_travel_ms(s.reader.travel_ms);
                u.set_beat(!u.get_beat());
            }
            if let Some(mic) = s.mic.as_ref() {
                let (level, stop) = mic.meter();
                meter.update(&u, mic.started, level);
                u.set_level(level);
                if let Some(reason) = stop {
                    match s.command(&u, "Record") {
                        Err(error) => report(&u, Err(error)),
                        Ok(()) => match reason {
                            audio::CaptureStop::InputLost => {
                                u.warn("Recording stopped. Check your microphone.".into())
                            }
                            audio::CaptureStop::SizeLimit => {
                                u.info("Recording reached the 25 MiB limit.".into())
                            }
                        },
                    }
                } else if u.get_live() {
                    let samples = mic.drain();
                    if let Some(capture) = &mut s.capture {
                        capture.push(&samples);
                    }
                    s.pump_live(&u);
                }
            }
        },
    );
    #[cfg(target_os = "android")]
    {
        let weak = ui.as_weak();
        let state = Rc::downgrade(&shutdown);
        android::ON_LIFECYCLE.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move |event| {
                let (Some(u), Some(state)) = (weak.upgrade(), state.upgrade()) else {
                    return;
                };
                let mut s = state.borrow_mut();
                s.paused = event != android::Lifecycle::Resume;
                match event {
                    android::Lifecycle::Pause => {
                        if let Some(mic) = s.mic.take() {
                            s.interrupted = Some(mic.finish());
                        }
                        if let Some(player) = &s.player {
                            player.pause();
                        }
                        report(&u, s.flush(&u, true));
                    }
                    android::Lifecycle::Stop => s.pending_mic = None,
                    android::Lifecycle::Resume => {
                        // Do not start transcription or send a Playground take in the background.
                        if let Some(samples) = s.interrupted.take() {
                            report(&u, s.finish_recording(&u, samples));
                        }
                    }
                }
            }));
        });
    }
    let run = ui.run();
    #[cfg(target_os = "android")]
    android::ON_LIFECYCLE.with_borrow_mut(|hook| *hook = None);
    #[cfg(not(target_os = "android"))]
    shutdown.borrow().pause_phone();
    run?;
    shutdown.borrow_mut().flush(&ui, true)
}
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    android::APP.with_borrow_mut(|a| *a = Some(app.clone()));
    use slint::android::android_activity::{MainEvent, PollEvent};
    slint::android::init_with_event_listener(app, |event| {
        let lifecycle = match event {
            PollEvent::Main(MainEvent::Pause) => android::Lifecycle::Pause,
            PollEvent::Main(MainEvent::Stop) => android::Lifecycle::Stop,
            PollEvent::Main(MainEvent::Resume { .. }) => android::Lifecycle::Resume,
            _ => return,
        };
        android::ON_LIFECYCLE.with_borrow(|hook| {
            if let Some(handle) = hook {
                handle(lifecycle);
            }
        });
    })
    .unwrap();
    run().unwrap();
    android::APP.with_borrow_mut(|a| *a = None);
}

#[test]
fn review_permissions_follow_the_take_not_the_filename() -> Result<()> {
    let mut s = Session::default();
    let file = ("Recording.wav".into(), audio::wav(16000, vec![0; 16000])?);
    s.stage_audio(file.clone(), true)?;
    s.private_note = true;
    s.switch();
    assert!(!s.private_note);
    s.stage_audio(file.clone(), false)?;
    assert!(s.trim_take().unwrap_err().to_string().contains("Only new"));
    assert!(s.stage_audio(file.clone(), true).is_err());
    s.switch();
    assert!(s.own_take && s.private_note);
    assert!(s.trim_take().is_err()); // silence leaves the original intact
    assert_eq!(s.take_audio(), Some(file));
    assert!(!s.own_take && !s.private_note);
    Ok(())
}

#[cfg(test)]
fn check_job_recovery(u: &AppWindow) -> Result<()> {
    use slint::Model;
    let issue = client::PaidIssue::Unconfirmed {
        job: Some("job_1".into()),
        reason: "Timed out.".into(),
        sign_in: false,
    };
    u.set_draft("keep this draft".into());
    assert!(paid_issue(u, &issue, Some("sample.wav".into())).is_none());
    let expired = client::PaidIssue::Unconfirmed {
        job: Some("job_1".into()),
        reason: "Session expired.".into(),
        sign_in: true,
    };
    let mut pending = paid_issue(u, &expired, Some("sample.wav".into()));
    assert_eq!(u.get_panel(), "JTech Forums");
    assert!(u.get_detail().contains("sample.wav"));
    waiting_for_login(u);
    assert!(resume_job_form(u, &mut pending));
    assert!(!resume_job_form(u, &mut pending));
    assert_eq!(u.get_panel(), "Hosted job");
    assert_eq!(u.get_answer(), "job_1");
    assert_eq!(u.get_actions().row_data(0).unwrap(), "Check status");
    show_job(u, &serde_json::json!({"job_id":"job_1","status":"running"}))?;
    assert_eq!(u.get_answer(), "job_1");
    show_job(
        u,
        &serde_json::json!({"job_id":"job_1","status":"completed","text":"שלום"}),
    )?;
    assert_eq!(u.get_results(), "שלום");
    show_job(
        u,
        &serde_json::json!({"job_id":"job_2","status":"completed","text":""}),
    )?;
    assert!(u.get_results().is_empty());
    assert_eq!(u.get_actions().row_data(0).unwrap(), "Credit history");
    assert_eq!(u.get_draft(), "keep this draft");
    close(u);
    Ok(())
}

#[cfg(test)]
fn check_terminal_import(
    state: &mut State,
    u: &AppWindow,
    rx: &mpsc::Receiver<Result<Update>>,
) -> Result<()> {
    use slint::Model;
    use std::io::Seek;
    let ui_thread = std::thread::current().id();
    let output = tempfile::NamedTempFile::new()?;
    let dest = output.reopen()?;
    state.save_document(u, "Export saved", "שלום".as_bytes().to_vec(), move || {
        assert_ne!(std::thread::current().id(), ui_thread);
        Ok(dest)
    });
    assert!(u.get_busy());
    state.apply(u, rx.recv_timeout(std::time::Duration::from_secs(5))?)?;
    assert!(!u.get_busy());
    assert_eq!(std::fs::read_to_string(output.path())?, "שלום");
    let mut file = tempfile::tempfile()?;
    serde_json::to_writer(&file, &serde_json::json!({
        "session": {"title": "Lesson", "folder": "School", "id": "ignore"},
        "input": "draft", "other_input": "question", "chat": false,
        "plain_log": [[true, ""], [false, "א גוטן"]],
        "other_log": [[true, "hi"], [false, "שלום"]],
        "tracks": {"1": [{"timing":[0, 0.25]}, {"timing":[0.25, 1]}]},
        "other_tracks": {"1": [{"timing":[3, 1]}]},
        "voices": [[0, "/never/open.wav", 1, []]], "attachment": "/never/open.wav"
    }))?;
    let count = state.sessions.len();
    for accept in [false, true] {
        file.rewind()?;
        let input = file.try_clone()?;
        state.read_transcript(u, move || {
            assert_ne!(std::thread::current().id(), ui_thread);
            Ok(input)
        });
        state.apply(u, rx.recv_timeout(std::time::Duration::from_secs(5))?)?;
        assert_eq!(u.get_panel(), "Import");
        assert_eq!(u.get_actions().row_data(0).unwrap(), "Open a copy");
        assert!(u.get_actions().iter().any(|s| s == "SubRip subtitles"));
        assert_eq!(state.sessions.len(), count);
        state.command(u, if accept { "Open a copy" } else { "Close" })?;
    }
    assert_eq!(state.sessions.len(), count + 1);
    assert_eq!(u.get_service(), "Local");
    assert_eq!(visible_draft(u), "draft");
    let session = state.current();
    assert_eq!(session.name, "Lesson");
    assert_eq!(session.folder, "School");
    assert!(session.file.is_none() && session.voices.is_empty());
    assert_eq!(session.messages.len(), 1);
    assert_eq!(session.restored_timings[&0]["words"][1]["start"], 0.25);
    state.command(u, "Local chat")?;
    assert_eq!(visible_draft(u), "question");
    assert_eq!(state.current().messages[1].body, "שלום");
    assert!(state.current().restored_timings.is_empty());
    Ok(())
}

#[test]
fn draft_operation_matches_the_payload() {
    use Operation::*;
    assert_eq!(Operation::resolve("Transcribe", false), TextEnglish);
    assert_eq!(Operation::resolve("Transcribe", true), Transcribe);
    assert_eq!(Operation::resolve("English to Yiddish", false), TextYiddish);
    assert_eq!(Operation::resolve("English to Yiddish", true), Transcribe);
    assert_eq!(Operation::resolve("Speech to English", true), SpeechEnglish);
    assert_eq!(Operation::resolve("Chat", true), Chat);
    assert_eq!(Operation::resolve_for("Transcribe", false, "hello"), TextYiddish);
    assert_eq!(Operation::resolve_for("Transcribe", false, "שלום"), TextEnglish);
    assert_eq!(Operation::resolve_for("Transcribe", false, ""), TextEnglish);
    assert_eq!(Operation::resolve_for("Transcribe", true, "hello"), Transcribe);
}

#[test]
fn hosted_dialogs_preserve_unsent_input() -> Result<()> {
    use slint::{
        Model,
        platform::{self, software_renderer::MinimalSoftwareWindow},
    };
    struct Headless;
    impl platform::Platform for Headless {
        fn create_window_adapter(
            &self,
        ) -> Result<Rc<dyn platform::WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(Default::default()))
        }
    }
    platform::set_platform(Box::new(Headless)).unwrap();
    let u = AppWindow::new()?;
    let (tx, rx) = mpsc::channel();
    let mut state = initial_state(tx)?;
    state.sync_model_labels(&u);
    // Fresh start defaults to Hosted with no hard-coded served model name.
    assert_eq!(u.get_service(), "Hosted");
    assert_eq!(u.get_active_model_label(), "Hosted");
    state.open_palette(&u, "Commands");
    state.palette(&u, "Commands", "Model");
    assert_eq!(u.get_actions().row_data(0).unwrap(), "Model · Hosted");
    state.choose_entry(&u, 0)?;
    assert_eq!(u.get_panel(), "Service");
    assert!(u.get_model_rows().row_count() >= 4);
    let first_row = u.get_model_rows().row_data(0).unwrap();
    assert!(first_row.hosted && first_row.active && first_row.label == "Hosted");
    // Picking an uninstalled local model asks first and stays on Hosted.
    let uninstalled = u.get_model_rows().row_data(1).unwrap();
    assert!(!uninstalled.installed);
    state.pick_model(&u, &uninstalled.version)?;
    assert!(u.get_panel().starts_with("Download "));
    assert_eq!(u.get_service(), "Hosted");
    state.command(&u, "Cancel")?;
    assert_eq!(u.get_panel(), "");
    assert_eq!(u.get_service(), "Hosted");
    // Mode sheet also embeds the unified model rows above the modes.
    state.command(&u, "Mode")?;
    assert_eq!(u.get_panel(), "Mode");
    assert_eq!(u.get_model_rows().row_data(0).unwrap().label, "Hosted");
    state.command(&u, "Close")?;
    state.command(&u, "Local")?;
    u.set_draft("audio draft".into());
    state.command(&u, "New session")?;
    assert_eq!(u.get_service(), "Local");
    assert_eq!(u.get_session_names().row_count(), 2);
    assert_eq!(u.get_session_index(), 1);
    state.command(&u, "Session 1")?;
    assert_eq!(u.get_session_index(), 0);
    assert_eq!(visible_draft(&u), "audio draft");
    state.command(&u, "Settings")?;
    state.choose_entry(&u, 0)?;
    assert_eq!(u.get_panel(), "Mode");
    state.command(&u, "Menu back")?;
    assert_eq!(u.get_panel(), "Settings");
    state.command(&u, "Close")?;
    state.command(&u, "Settings")?;
    state.choose_entry(&u, 1)?;
    assert_eq!(u.get_panel(), "Service");
    state.command(&u, "Local engine")?;
    assert_eq!(u.get_panel(), "On-device AI");
    assert_eq!(u.get_back_target(), "Service");
    state.command(&u, "Menu back")?;
    assert_eq!(u.get_panel(), "Service");
    assert_eq!(u.get_back_target(), "Settings");
    state.command(&u, "Menu back")?;
    assert_eq!(u.get_panel(), "Settings");
    assert_eq!(u.get_back_target(), "");
    state.command(&u, "Close")?;
    state.command(&u, "Local chat")?;
    u.set_draft("chat draft".into());
    for page in ["Commands", "Settings"] {
        state.open_palette(&u, page);
        state.palette(&u, page, "speech to english");
        assert_eq!(u.get_actions().row_data(0).unwrap(), "Speech to English");
        state.choose_entry(&u, 0)?;
        assert_eq!(u.get_panel(), "Use Hosted?");
        assert_eq!(u.get_service(), "Local");
        assert_eq!(visible_draft(&u), "chat draft");
        if page == "Commands" {
            state.command(&u, "Keep current mode")?;
            assert_eq!(u.get_mode(), "Chat");
        }
    }
    state.command(&u, "Switch to Hosted")?;
    assert_eq!(u.get_mode(), "Speech to English");
    assert_eq!(u.get_service(), "Hosted");
    assert_eq!(visible_draft(&u), "audio draft");
    state.command(&u, "Local chat")?;
    assert_eq!(u.get_service(), "Hosted");
    state.command(&u, "Speech to English")?;
    assert_eq!(u.get_service(), "Hosted");
    assert_eq!(visible_draft(&u), "audio draft");
    state.palette(&u, "Commands", "private note");
    assert_eq!(u.get_actions().row_count(), 0);
    state
        .current()
        .stage_audio(("clip.wav".into(), vec![]), false)?;
    state.refresh(&u);
    for (page, query, expected) in [("Commands", "lock", true), ("Settings", "unlock", false)] {
        state.open_palette(&u, page);
        state.palette(&u, page, query);
        assert_eq!(u.get_actions().row_count(), 1);
        state.choose_entry(&u, 0)?;
        assert_eq!(u.get_private_note(), expected);
        assert_eq!(state.current().private_note, expected);
        assert_eq!(visible_draft(&u), "audio draft");
    }
    // Cancelling must preserve the attached audio and isolate a late result.
    let (notice, id) = mpsc::channel();
    notice.send("job_7".into())?;
    state.start_transcription(&u, Some(id), std::future::pending());
    u.set_preview("partial".into());
    state.command(&u, "Cancel transcription")?;
    assert!(!u.get_busy() && !u.get_can_cancel_transcription());
    assert!(u.get_preview().is_empty());
    assert_eq!(u.get_panel(), "Hosted job");
    assert_eq!(u.get_answer(), "job_7");
    assert_eq!(state.current().file.as_ref().unwrap().0, "clip.wav");
    assert_eq!(visible_draft(&u), "audio draft");
    state.command(&u, "Close")?;
    state.start_transcription(&u, None, async { Ok(Update::Draft("late".into())) });
    state.command(&u, "Close")?;
    state.poll_transcription(&u)?;
    assert!(!u.get_busy());
    assert_eq!(visible_draft(&u), "audio draft");
    state.command(&u, "Remove")?;
    assert!(rx.try_recv().is_err());
    state.command(&u, "Local")?;
    assert_eq!(u.get_mode(), "Transcribe");
    state.command(&u, "Local chat")?;
    assert_eq!(visible_draft(&u), "chat draft");
    state.command(&u, "English to Yiddish")?;
    state.command(&u, "Local")?;
    assert_eq!(u.get_mode(), "English to Yiddish");
    // Outgoing bubble shows immediately on send, restores draft on failure, and clears on reply.
    let before_count = u.get_messages().row_count();
    let before_pulse = u.get_reply_pulse();
    u.set_draft("שלום".into());
    state.begin_outgoing(
        &u,
        Message {
            mine: true,
            body: "שלום".into(),
            ..Default::default()
        },
        Some("שלום".into()),
    );
    assert!(u.get_has_outgoing() && u.get_outgoing().mine && u.get_outgoing().body == "שלום");
    assert_eq!(u.get_draft(), "");
    assert!(state.apply(&u, Err(anyhow::anyhow!("offline"))).is_err());
    assert!(!u.get_has_outgoing());
    assert_eq!(u.get_draft(), "שלום");
    state.begin_outgoing(
        &u,
        Message {
            mine: true,
            body: "שלום".into(),
            ..Default::default()
        },
        Some("שלום".into()),
    );
    state.apply(
        &u,
        Ok(Update::Reply(
            "שלום".into(),
            "Hello".into(),
            false,
            Operation::TextEnglish,
        )),
    )?;
    assert!(!u.get_has_outgoing());
    assert_eq!(u.get_draft(), "");
    assert_eq!(u.get_reply_pulse(), before_pulse.wrapping_add(1));
    assert_eq!(u.get_messages().row_count(), before_count + 2);
    state.current().messages.truncate(before_count);
    state.refresh(&u);
    state.current().stage_audio(("clip.wav".into(), vec![]), true)?;
    state.refresh(&u);
    u.set_draft("keep note".into());
    state.begin_outgoing(
        &u,
        Message {
            mine: true,
            body: "clip.wav".into(),
            audio: true,
            ..Default::default()
        },
        None,
    );
    state.start_transcription(&u, None, std::future::pending());
    state.command(&u, "Cancel transcription")?;
    assert!(!u.get_has_outgoing());
    assert_eq!(state.current().file.as_ref().unwrap().0, "clip.wav");
    assert_eq!(visible_draft(&u), "keep note");
    state.command(&u, "Remove")?;
    u.set_draft("".into());
    check_terminal_import(&mut state, &u, &rx)?;
    check_job_recovery(&u)?;
    panel(&u, "Credits", "", "", &["Credit history", "Account"]);
    u.set_draft("unsent".into());
    state.balance.show(&u, Some(100));
    state.read_balance(&u, "Loading credit history", std::future::pending());
    assert!(u.get_busy());
    state.command(&u, "Close")?;
    state.poll_balance(&u);
    assert!(!u.get_busy() && u.get_activity().is_empty() && u.get_panel().is_empty());
    assert_eq!(u.get_draft(), "unsent");
    assert_eq!(u.get_balance(), "100");
    balance::check_dialog_reads(&mut state, &u)?;
    state.apply(&u, Ok(Update::Receipt(
        Err(anyhow::Error::new(client::SessionExpired).context(client::UnconfirmedUpload {
            submission_id: "sub_example".into(),
        })),
        ContributionDraft::Note("Already uploaded".into()),
    )))?;
    assert!(state.contribution_after_login.is_none());
    assert_eq!(u.get_results(), "sub_example");
    assert_eq!(u.get_actions().row_data(0).unwrap(), "Copy submission ID");
    assert_eq!(u.get_actions().row_count(), 1);
    // Inline validation stays on open prompt dialogs instead of firing a toast.
    job_form(&u, "", "Check a job");
    let notices_before = u.get_notices().row_count();
    report(&u, Err(anyhow::anyhow!("Enter a job ID")));
    assert_eq!(u.get_answer_error(), "Enter a job ID");
    assert_eq!(u.get_notices().row_count(), notices_before);
    // Link and dispute drafts restore their own dialogs instead of the ZIP form.
    ContributionDraft::Link("https://example.org/a.mp3 note".into()).restore(&u);
    assert_eq!(u.get_panel(), "Submit link");
    assert_eq!(u.get_answer(), "https://example.org/a.mp3 note");
    assert_eq!(u.get_answer_error(), "");
    ContributionDraft::Dispute("sub_1 wrong label".into()).restore(&u);
    assert_eq!(u.get_panel(), "Dispute submission");
    assert_eq!(u.get_answer(), "sub_1 wrong label");
    close(&u);
    let text = with_preedit(
        "גוטן !\nצווייטע שורה".into(),
        "טאָג".into(),
        "גוטן ".len() as i32,
    );
    ContributionDraft::Correction(text.to_string()).restore(&u);
    assert_eq!(visible_answer(&u), "גוטן טאָג!\nצווייטע שורה");
    let mut balance = balance::Balance::default();
    balance.show(&u, Some(10000));
    u.set_model_sharing(true);
    assert!(!balance.expired(&u));
    assert_eq!(u.get_credit_status(), "Sign in");
    assert!(u.get_balance().is_empty() && !u.get_model_sharing());
    assert_eq!(visible_answer(&u), "גוטן טאָג!\nצווייטע שורה");
    assert_eq!(u.get_prompt(), "Transcript");
    assert_eq!(u.get_panel(), "Review clip");
    assert_eq!(u.get_actions().row_count(), 1);
    assert_eq!(u.get_actions().row_data(0).unwrap(), "Submit correction");
    assert!(!u.get_busy());
    state.clip = Some(client::Clip {
        id: "clip1".into(),
        draft: "original".into(),
        audio: vec![1, 2, 3],
    });
    for cancel in [true, false] {
        state.apply(&u, Ok(Update::Receipt(
            Err(client::SessionExpired.into()),
            ContributionDraft::Correction(text.to_string()),
        )))?;
        assert_eq!(u.get_panel(), "JTech Forums");
        if cancel {
            state.command(&u, "Close")?;
        } else {
            state.apply(&u, Ok(Update::SignedIn("synthetic".into())))?;
        }
        assert_eq!(u.get_panel(), "Review clip");
        assert_eq!(visible_answer(&u), text);
        assert!(state.contribution_after_login.is_none() && !u.get_busy());
        assert_eq!(state.clip.as_ref().unwrap().id, "clip1");
    }
    let failed = state.apply(&u, Ok(Update::Receipt(
        Err(anyhow::anyhow!("Correction not confirmed")),
        ContributionDraft::Correction(text.to_string()),
    )));
    assert!(failed.is_err());
    assert_eq!(u.get_panel(), "Review clip");
    assert_eq!(visible_answer(&u), text);
    assert_eq!(state.clip.as_ref().unwrap().audio, [1, 2, 3]);
    assert_eq!(u.get_actions().row_data(0).unwrap(), "Submit correction");
    state.apply(&u, Ok(Update::Receipt(
        Err(client::ReviewClosed::AlreadySubmitted.into()),
        ContributionDraft::Correction("שלום עליכם".into()),
    )))?;
    assert!(state.clip.is_none());
    assert_eq!(u.get_panel(), "Review closed");
    assert_eq!(u.get_results(), "שלום עליכם");
    assert_eq!(u.get_actions().row_data(0).unwrap(), "Copy correction");
    assert_eq!(u.get_actions().row_data(1).unwrap(), "Correct a clip");
    assert_eq!(u.get_actions().row_count(), 2);
    state.apply(&u, Ok(Update::Receipt(
        Err(client::SessionExpired.into()),
        ContributionDraft::Note("Recorded in 1995".into()),
    )))?;
    state.command(&u, "Cancel login")?;
    assert_eq!(visible_answer(&u), "Recorded in 1995");
    assert_eq!(u.get_actions().row_count(), 1);
    assert_eq!(u.get_actions().row_data(0).unwrap(), "Choose ZIP");
    close(&u);
    assert!(visible_answer(&u).is_empty());
    for open_panel in ["", "Devices", "Hosted privacy", "Credits"] {
        panel(&u, open_panel, "", "", &[]);
        assert!(balance.expired(&u));
        assert_eq!(u.get_panel(), "JTech Forums");
        assert_eq!(
            u.get_actions().row_data(0).unwrap(),
            "Log in with JTech Forums"
        );
        close(&u);
    }
    Ok(())
}
