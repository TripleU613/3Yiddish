//! Interactive account and service controls. Network and keyring work stays off the draw loop.
use super::*;
use std::sync::mpsc as sync;
use three_yiddish_client::{
    self as client, Hosted as Api,
    ledger::{History as Ledger, format_credits},
    privacy::Change,
};
use tokio::sync::oneshot;
mod batch;
mod panel;
mod tools;
use panel::Panel;
pub(super) use tools::translate_local;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Account,
    Service,
    Hosted,
    Local,
    PickModel(usize),
    Speech,
    ConfirmSpeech,
    English,
    Yiddish,
    Private,
    Login,
    Balance,
    History,
    Devices,
    Renew,
    Revoke(usize),
    Logout,
    All,
    Privacy,
    Diagnostics(bool),
    Sharing(bool),
    Delete,
    Job,
    Earn,
    Clip,
    Replay,
    Correct,
    Archive,
    Note,
    #[cfg(not(target_os = "android"))]
    Upload,
    SubmitLink,
    SendLink,
    Submissions,
    Dispute,
    SendDispute,
    Notifications,
    ReadAllNotifications,
    LocalModel,
    LocalChat,
    Dictate,
    LocalEnglish,
    LocalYiddish,
    Doctor,
    Speak,
    Knowledge,
    Score,
    Heard,
    Calculate,
    Files,
    ReviewFiles,
    StartFiles(bool),
    Resend(usize),
    Confirm,
    Close,
}
use Action::*;

#[derive(Default)]
pub(super) struct Hub {
    batch: batch::Batch,
    pub enabled: bool,
    pub hosted: bool,
    pub private: bool,
    locked: bool,
    pub speech: bool,
    pub to_yiddish: bool,
    pub needs_catalog: bool,
    pub service_open: bool,
    pub active_model: Option<(String, String)>,
    picker_versions: Vec<String>,
    reference: Option<PathBuf>,
    pub local_api: Option<client::LocalService>,
    pub local_start: Option<oneshot::Sender<()>>,
    account: Option<(String, Option<i64>)>,
    panel: Option<Panel>,
    work: Option<Work>,
    devices: Vec<client::devices::Device>,
    clip: Option<client::Clip>,
    clip_path: Option<PathBuf>,
    player: Option<crate::audio::Playback>,
    archive: Option<client::Archive>,
    upload_progress: Option<sync::Receiver<client::UploadProgress>>,
    job_id: String,
    submission: Option<Submission>,
}

struct Work {
    task: tokio::task::JoinHandle<()>,
    result: oneshot::Receiver<Result<Reply>>,
    cancel: bool,
}
impl Drop for Work {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Drop for Hub {
    fn drop(&mut self) {
        self.clear_clip();
    }
}
enum Reply {
    Audio(Vec<u8>),
    SignedOut,
    #[cfg(not(target_os = "android"))]
    LocalLogout,
    UnknownBalance,
    Balance(String, i64),
    Page(Panel),
    Devices(Vec<client::devices::Device>),
    #[cfg(not(target_os = "android"))]
    LoginReturn(client::desktop::BrowserReturn),
    #[cfg(not(target_os = "android"))]
    Archive(client::Archive),
    Clip(client::Clip),
    Message(String),
    Job(Value),
}

mod account;
use account::{balance, connected, request};
impl Hub {
    pub fn opened(&self) -> bool {
        self.panel.is_some()
    }
    pub fn submitting(&self) -> bool {
        self.submission.is_some()
    }
    pub fn batching(&self) -> bool {
        self.batch.active() && self.submitting()
    }
    pub fn summary(&self) -> String {
        match &self.account {
            Some((name, Some(n))) => format!("@{} · {} credits", clean(name), format_credits(*n)),
            Some((name, None)) if name.is_empty() => "Balance unavailable · Refresh account".into(),
            Some((name, None)) => format!("@{} · Refresh balance", clean(name)),
            None => "Sign in with JTech Forums".into(),
        }
    }
    fn account_icon(&self) -> (&'static str, &'static [&'static str]) {
        if self.account.is_some() {
            ("profile", &["◎"])
        } else {
            ("sign-in", &["⊕"])
        }
    }
    fn operation(&self, audio: bool, text: &str) -> client::Operation {
        let mode = if self.speech {
            "Speech to English"
        } else if self.to_yiddish {
            "English to Yiddish"
        } else {
            "Transcribe"
        };
        client::Operation::resolve_for(mode, audio, text)
    }
    pub fn route(&self, audio: bool, text: &str) -> &'static str {
        if !self.hosted {
            "Local"
        } else {
            match self.operation(audio, text) {
                client::Operation::SpeechEnglish => "Hosted · Speech to English",
                client::Operation::TextYiddish => "Hosted · English to Yiddish",
                client::Operation::TextEnglish => "Hosted · Yiddish to English",
                _ => "Hosted",
            }
        }
    }
    pub fn init(&mut self, local: Option<oneshot::Sender<()>>, hosted: bool) {
        self.enabled = true;
        self.locked = crate::paths::home().is_ok_and(|p| client::privacy::protected_machine(&p));
        self.local_start = local;
        self.hosted = hosted;
        if hosted {
            self.launch(balance(), true)
        } else {
            self.start_local()
        }
    }
    pub(super) fn start_local(&mut self) {
        if let Some(start) = self.local_start.take() {
            let _ = start.send(());
        }
    }
    fn launch(&mut self, f: impl Future<Output = Result<Reply>> + Send + 'static, cancel: bool) {
        let (tx, result) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = tx.send(f.await);
        });
        self.work = Some(Work {
            task,
            result,
            cancel,
        });
    }
    fn clear_clip(&mut self) {
        self.player = None;
        self.clip = None;
        if let Some(path) = self.clip_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
    pub fn active_model_label(&self) -> Option<&str> {
        self.active_model.as_ref().map(|(_, label)| label.as_str())
    }
    pub fn refresh_active_model(&mut self) {
        let root = crate::paths::models();
        self.active_model = crate::model::current(&root).map(|(ver, ..)| {
            let label = crate::model::current_label(&root).unwrap_or_else(|| ver.clone());
            (ver, label)
        });
    }
    fn close(&mut self) {
        self.panel = None;
        self.service_open = false;
        self.picker_versions.clear();
        self.clear_clip();
        self.archive = None;
        self.batch = Default::default();
        self.devices.clear();
    }
    fn account_page(&self) -> Panel {
        let mut page = Panel::new("Account", "JTech Forums");
        if self.account.is_some() {
            page.body = self.summary();
            page.add("Refresh balance", Balance);
            page.add("Credit history", History);
            page.add("Notifications", Notifications);
            page.add("Earn credits", Earn);
            page.add("Check hosted job", Job);
            page.add("Local model", LocalModel);
            page.add("Devices", Devices);
            page.add("Hosted privacy", Privacy);
            page.add("Sign out", Logout);
        } else {
            page.add("JTech Forums sign-in", Login);
            page.add("Refresh account", Balance);
        }
        page.add("Service and modes", Service);
        page
    }
    fn service_page(&mut self, catalog: &[crate::model::Listing]) -> Panel {
        let body = if self.locked {
            "Private Note required on this device."
        } else {
            ""
        };
        let mut p = Panel::new("Service and modes", body);
        let entries: Vec<client::models::ModelEntry> = if catalog.is_empty() {
            client::models::builtin_catalog()
        } else {
            catalog
                .iter()
                .map(|l| client::models::ModelEntry {
                    version: l.version.clone(),
                    label: l.label.clone(),
                    size: l.size,
                    tag: l.tag.clone().unwrap_or_default(),
                    engine: l.engine.clone(),
                    installed: l.installed,
                    active: false,
                    exclude_platforms: Vec::new(),
                })
                .collect()
        };
        let active_ver = self.active_model.as_ref().map(|(v, _)| v.as_str());
        let platform = client::models::Platform::with_omni(cfg!(feature = "omni"));
        self.picker_versions.clear();
        for row in client::models::build_rows(&entries, self.hosted, active_ver, &platform) {
            if row.hosted {
                p.add_model(row, Hosted);
            } else {
                let idx = self.picker_versions.len();
                self.picker_versions.push(row.version.clone());
                p.add_model(row, PickModel(idx));
            }
        }
        p.add("Speech to English", Speech);
        p.add("Yiddish to English", English);
        p.add("English to Yiddish", Yiddish);
        if !self.locked {
            p.toggle("Private Note", self.private, Private);
        }
        p.add("Local chat", LocalChat);
        if !self.hosted {
            p.add("Local · Yiddish to English", LocalEnglish);
            p.add("Local · English to Yiddish", LocalYiddish);
            p.add("Diagnostics", Doctor);
        }
        p.add("Account", Account);
        self.service_open = true;
        p
    }
}

impl Hub {
    fn begin(&mut self, action: Action, input: String) {
        let cancel = matches!(
            action,
            Login
                | History
                | Balance
                | Privacy
                | Devices
                | Job
                | Clip
                | Notifications
                | Submissions
                | LocalModel
        );
        let label = match action {
            Login => "Finish signing in with JTech Forums in your browser.",
            Clip => "Loading a review clip…",
            Job => "Checking job status…",
            _ => "Updating account…",
        };
        self.panel = Some(Panel::new(
            "3Yiddish",
            if cancel && action == Login {
                "Finish signing in with JTech Forums in your browser. Esc cancels."
            } else {
                label
            },
        ));
        let devices = self.devices.clone();
        self.launch(request(action, devices, input, self.locked), cancel);
    }
    fn apply(&mut self, reply: Reply, visible: bool) -> Result<()> {
        match reply {
            #[cfg(not(target_os = "android"))]
            Reply::LocalLogout => {
                self.apply(Reply::SignedOut, false)?;
                self.panel = Some(Panel::info(
                    "Signed out locally",
                    "Remote sign-out could not be confirmed. Check Devices on another signed-in device.",
                ));
            }
            Reply::UnknownBalance => {
                self.account = Some((String::new(), None));
                if visible {
                    self.panel = Some(self.account_page());
                }
            }
            Reply::SignedOut => {
                self.account = None;
                self.job_id.clear();
                self.close();
                if visible {
                    self.panel = Some(self.account_page());
                }
            }
            Reply::Balance(user, n) => {
                self.account = Some((user, Some(n)));
                if visible {
                    self.panel = Some(self.account_page())
                }
            }
            Reply::Page(p) => self.panel = Some(p),
            Reply::Devices(list) => {
                let mut p = Panel::new("Devices", "Choose another device to sign it out.");
                for (i, d) in list.iter().enumerate() {
                    p.add(
                        &format!(
                            "{} · {}{}",
                            d.label(),
                            d.last_used(),
                            if d.is_current { " · Here" } else { "" }
                        ),
                        if d.is_current { Renew } else { Revoke(i) },
                    );
                }
                p.add("Renew this session", Renew);
                p.add("Sign out everywhere", All);
                self.devices = list;
                self.panel = Some(p);
            }
            #[cfg(not(target_os = "android"))]
            Reply::LoginReturn(flow) => {
                // Only an accepted browser return can start a keyring write.
                self.panel = Some(Panel::new("JTech Forums", "Saving your session…"));
                self.launch(
                    async move {
                        flow.finish().await?;
                        balance().await
                    },
                    false,
                );
            }
            #[cfg(not(target_os = "android"))]
            Reply::Archive(file) => {
                let detail = format!(
                    "{} · {} bytes\nAdd an optional note for the reviewer.",
                    file.name(),
                    file.bytes()
                );
                self.archive = Some(file);
                self.panel = Some(Panel::form(
                    "Review ZIP",
                    &detail,
                    String::new(),
                    "Send for review",
                    Upload,
                ));
            }
            Reply::Audio(data) => {
                self.stage_audio(&data)?;
                let mut p = Panel::new("Read aloud", "Local speech");
                p.add("Replay", Replay);
                self.panel = Some(p);
                self.perform(Replay, false)?;
            }
            Reply::Clip(clip) => {
                self.stage_audio(&clip.audio)?;
                let mut p = Panel::form(
                    "Correct a clip",
                    "Listen and correct the suggested transcript.",
                    clean(&clip.draft),
                    "Submit correction",
                    Correct,
                );
                p.add("Play clip", Replay);
                self.clip = Some(clip);
                self.panel = Some(p);
            }
            Reply::Message(text) => {
                self.clear_clip();
                self.panel = Some(Panel::info("3Yiddish", &text));
            }
            Reply::Job(v) => {
                let body = v["text"]
                    .as_str()
                    .filter(|x| !x.is_empty())
                    .unwrap_or_else(|| v["status"].as_str().unwrap_or("No transcript returned"));
                let mut p = Panel::info("Hosted job", body);
                p.add("Check again", Job);
                self.panel = Some(p);
            }
        }
        Ok(())
    }

    fn perform(&mut self, action: Action, confirmed: bool) -> Result<()> {
        let value = self.panel.as_ref().map(Panel::value).unwrap_or_default();
        if !confirmed
            && matches!(
                action,
                Renew | Logout | All | Revoke(_) | Delete | Diagnostics(true) | Sharing(true)
            )
        {
            let (label, detail) = match action {
                Renew => ("Renew session", "Replace this terminal’s saved login?"),
                Logout => ("Sign out", "Revoke this CLI login?"),
                All => (
                    "Sign out everywhere",
                    "Revoke all sessions, including this device?",
                ),
                Revoke(_) => ("Sign out device", "Revoke this device's session?"),
                Delete => (
                    "Delete telemetry",
                    "Turn off both opt-ins and request deletion?",
                ),
                Diagnostics(_) => (
                    "Allow diagnostics",
                    "Share optional diagnostic data with 3Yiddish?",
                ),
                _ => (
                    "Allow model sharing",
                    "Share eligible hosted submissions to help improve the model? Private Notes stay excluded.",
                ),
            };
            let mut p = Panel::new("Confirm", detail);
            p.add("Cancel", Account);
            p.add(label, Confirm);
            p.confirm = Some(action);
            self.panel = Some(p);
            return Ok(());
        }
        match action {
            Close => self.close(),
            Account => {
                self.close();
                if !self.hosted && self.account.is_none() {
                    self.begin(Balance, String::new());
                } else {
                    self.panel = Some(self.account_page())
                }
            }
            Service => {
                self.needs_catalog = true;
                self.panel = Some(self.service_page(&[]));
            }
            Doctor | Speak | Knowledge | Score | Heard | Calculate => {
                self.tools(action, value, confirmed)?
            }
            LocalEnglish | LocalYiddish => {
                self.to_yiddish = action == LocalYiddish;
                self.close();
            }
            Hosted | English | Speech | Yiddish | Local => {
                if matches!(action, Hosted | Speech | Local) {
                    self.hosted = action != Local;
                }
                self.speech = action == Speech;
                self.to_yiddish = action == Yiddish;
                if !self.hosted {
                    self.start_local()
                } else if self.account.is_none() {
                    self.launch(balance(), true)
                }
                self.close();
            }
            Private => {
                self.private = !self.private;
                self.panel = Some(self.service_page(&[]));
            }
            Earn => {
                let mut p = Panel::new(
                    "Earn credits",
                    "Needed: everyday heimish Yiddish speech with correct transcripts. Rewards after review.",
                );
                p.add("Correct a clip", Clip);
                p.add("Upload a ZIP", Archive);
                p.add("Submit a link", SubmitLink);
                p.add("My submissions", Submissions);
                self.panel = Some(p)
            }
            SubmitLink => {
                self.panel = Some(Panel::form(
                    "Submit a link",
                    "Enter a public https:// media URL (optional note after a space).",
                    String::new(),
                    "Send link",
                    SendLink,
                ));
            }
            SendLink => {
                let trimmed = value.trim();
                let (url, note) = trimmed
                    .split_once(char::is_whitespace)
                    .map(|(u, n)| (u.to_owned(), n.trim().to_owned()))
                    .unwrap_or_else(|| (trimmed.to_owned(), String::new()));
                self.panel = Some(Panel::new("Earn credits", "Submitting link…"));
                self.launch(
                    async move {
                        Ok(Reply::Message(
                            connected().await?.submit_link(&url, &note).await?,
                        ))
                    },
                    false,
                );
            }
            Dispute => {
                self.panel = Some(Panel::form(
                    "Dispute submission",
                    "Enter: <submission_id> <brief reason>",
                    String::new(),
                    "Send dispute",
                    SendDispute,
                ));
            }
            SendDispute => {
                let trimmed = value.trim();
                let (sub_id, note) = trimmed
                    .split_once(char::is_whitespace)
                    .context("Enter <submission_id> followed by your reason")?;
                let sub_id = sub_id.to_owned();
                let note = note.trim().to_owned();
                self.panel = Some(Panel::new("Submissions", "Submitting dispute…"));
                self.launch(
                    async move {
                        let st = connected()
                            .await?
                            .dispute_submission(&sub_id, &note)
                            .await?;
                        Ok(Reply::Message(format!("Dispute recorded ({st}).")))
                    },
                    false,
                );
            }
            Job if !confirmed => {
                self.panel = Some(
                    Panel::form(
                        "Hosted job",
                        "Job ID · Checks without resubmitting",
                        self.job_id.clone(),
                        "Check status",
                        Confirm,
                    )
                    .confirming(Job),
                )
            }
            Job => {
                self.job_id = client::job_id(&value)?.into();
                self.begin(Job, self.job_id.clone());
            }
            Replay => {
                let path = self.clip_path.as_ref().context("Clip unavailable")?;
                self.player = None;
                self.player = Some(crate::audio::Playback::start(path)?);
            }
            Correct => {
                client::check_correction(&value)?;
                let clip = self.clip.as_mut().context("Clip unavailable")?;
                clip.draft = value.clone();
                let id = clip.id.clone();
                self.panel = Some(Panel::new("Earn credits", "Submitting correction…"));
                self.launch(
                    async move {
                        Ok(Reply::Message(
                            connected().await?.correct(&id, &value).await?,
                        ))
                    },
                    false,
                );
            }
            Archive => {
                self.panel = Some(Panel::form(
                    "Upload a ZIP",
                    "Paste the path to a ZIP up to 250 MiB. Each audio file with a matching .txt.",
                    String::new(),
                    "Review archive",
                    Note,
                ))
            }
            #[cfg(not(target_os = "android"))]
            Note => {
                let path = PathBuf::from(value.trim_matches(['\'', '"']));
                self.panel = Some(Panel::new("Upload a ZIP", "Preparing archive for review…"));
                self.launch(
                    async move {
                        let file =
                            tokio::task::spawn_blocking(move || client::Archive::open(&path))
                                .await??;
                        Ok(Reply::Archive(file))
                    },
                    true,
                );
            }
            #[cfg(not(target_os = "android"))]
            Upload => {
                client::check_archive_note(&value)?;
                let file = self.archive.take().context("Select the archive again")?;
                self.panel = Some(Panel::new("Earn credits", "Uploading for review…"));
                let (progress, rx) = sync::channel();
                self.upload_progress = Some(rx);
                self.launch(
                    async move {
                        Ok(Reply::Message(
                            connected()
                                .await?
                                .upload(file, &value, move |stage| {
                                    let _ = progress.send(stage);
                                })
                                .await?,
                        ))
                    },
                    false,
                );
            }
            Confirm => {
                if let Some(a) = self.panel.as_ref().and_then(|p| p.confirm) {
                    self.perform(a, true)?
                }
            }
            _ => self.begin(action, value),
        }
        Ok(())
    }
}
pub(super) fn choose(s: &mut Screen, a: Action) {
    if !s.hub.enabled || s.busy || recording(s) || live_active(s) {
        return;
    }
    if matches!(a, Local | LocalChat | PickModel(_))
        && s.hub.hosted
        && s.hub.is_private()
        && s.attachment.is_some()
    {
        if let Some(p) = &mut s.hub.panel {
            p.body = "Remove the Private Note before switching to Local.".into()
        } else {
            s.notice = "Remove the Private Note before switching to Local.".into()
        }
        return;
    }
    if s.hub.work.is_some() && s.hub.panel.is_none() && a == Account {
        s.hub.panel = Some(Panel::new("Account", "Checking your JTech account…"));
        return;
    }
    if let Some(work) = &s.hub.work {
        if !work.cancel {
            return;
        }
        s.hub.work = None;
    }
    if let Resend(index) = a {
        s.hub.close();
        submit(s, Some(index));
        return;
    }
    if a == Speech && !s.hub.hosted {
        let mut panel = Panel::new(
            "Use Hosted?",
            "Speech to English uses credits. Live streams microphone audio to 3Yiddish.",
        );
        panel.add("Keep current mode", Close);
        panel.add("Switch to Hosted", ConfirmSpeech);
        s.hub.panel = Some(panel);
        return;
    }
    let a = if a == ConfirmSpeech { Speech } else { a };
    if a == LocalChat {
        s.hub.close();
        s.hub.start_local();
        if !s.chat {
            switch_mode(s);
        }
        return;
    }
    if a == Dictate {
        s.hub.close();
        if s.attachment.is_some() {
            s.notice = "Remove the attachment before dictating.".into();
        } else if microphone_ready(s) {
            s.dictating = true;
            s.recording_path = None;
            s.recording = Some(crate::audio::Recorder::start_now());
            s.rec_started = Some(std::time::Instant::now());
            s.notice = "Dictating · F10 to finish · Esc to cancel".into();
        }
        return;
    }
    if matches!(a, Files | ReviewFiles | StartFiles(_)) {
        if let Err(e) = batch::handle(s, a) {
            if let Some(p) = &mut s.hub.panel {
                p.body = e.to_string()
            } else {
                s.notice = e.to_string()
            }
        }
        return;
    }
    if a == Service {
        s.hub.needs_catalog = true;
        if s.hub.active_model.is_none() {
            s.hub.refresh_active_model();
        }
        let page = s.hub.service_page(&s.catalog);
        s.hub.panel = Some(page);
        return;
    }
    if a == Private {
        s.hub.private = !s.hub.private;
        let page = s.hub.service_page(&s.catalog);
        s.hub.panel = Some(page);
        return;
    }
    if let PickModel(idx) = a {
        let Some(version) = s.hub.picker_versions.get(idx).cloned() else {
            return;
        };
        if s.catalog.is_empty() {
            s.catalog = crate::model::catalog_offline(&crate::paths::models());
        }
        let Some(cat_idx) = s.catalog.iter().position(|m| m.version == version) else {
            s.hub.close();
            s.notice = "That model is unavailable on this device.".into();
            return;
        };
        let pick = s.catalog[cat_idx].clone();
        if pick.installed {
            let root = crate::paths::models();
            match crate::model::use_version(&root, &pick.version) {
                Ok(()) => {
                    s.hub.hosted = false;
                    s.hub.speech = false;
                    s.hub.start_local();
                    s.hub.active_model = Some((pick.version.clone(), pick.label.clone()));
                    s.model_switch = Some(pick.label.clone());
                    if s.chat {
                        switch_mode(s);
                    }
                    s.hub.close();
                    s.notice = format!("Now using {}.", pick.label);
                }
                Err(e) => {
                    if let Some(p) = &mut s.hub.panel {
                        p.body = crate::model::plain_error(&e);
                    } else {
                        s.notice = crate::model::plain_error(&e);
                    }
                }
            }
        } else {
            s.hub.close();
            s.model_card = Some(cat_idx);
        }
        return;
    }
    if matches!(
        a,
        Hosted | Speech | English | Yiddish | Local | LocalEnglish | LocalYiddish
    ) && s.chat
    {
        switch_mode(s)
    }
    if let Err(e) = s.hub.perform(a, false) {
        if let Some(p) = &mut s.hub.panel {
            p.body = e.to_string()
        } else {
            s.notice = e.to_string()
        }
    }
}
pub(super) fn input(s: &mut Screen, event: Event) {
    if let Some(action) = s.hub.panel.as_mut().and_then(|p| p.input(event)) {
        choose(s, action);
    }
}
pub(super) fn draw(s: &mut Screen, f: &mut Frame) {
    if let Some(p) = &mut s.hub.panel {
        p.draw(f, s.hub.work.as_ref().is_none_or(|work| work.cancel))
    }
}

struct Submission {
    started: std::time::Instant,
    task: tokio::task::JoinHandle<()>,
    reply: oneshot::Receiver<Result<Value>>,
    queued: sync::Receiver<String>,
    source: Source,
    private: bool,
}
impl Drop for Submission {
    fn drop(&mut self) {
        self.task.abort()
    }
}

#[derive(Clone)]
enum Source {
    Audio(PathBuf),
    Text(String),
    Retry(Voice),
}
impl Source {
    async fn submit(self, host: Api, speech: bool, yi: bool, private_note: bool) -> Result<Value> {
        let path = match self {
            Source::Text(input) => {
                return host
                    .translate(if yi { "en-yi" } else { "yi-en" }, &input)
                    .await;
            }
            Source::Audio(path) => path,
            Source::Retry(voice) => voice.path,
        };
        let (name, data) =
            tokio::task::spawn_blocking(move || client::file(&path, false)).await??;
        host.transcribe(&name, data, speech, private_note).await
    }
}

impl Hub {
    pub fn elapsed(&self) -> Option<f32> {
        self.submission
            .as_ref()
            .map(|p| p.started.elapsed().as_secs_f32())
    }
    pub fn status(&self) -> String {
        if self.batch.active() {
            return self.batch.progress();
        }
        if self
            .submission
            .as_ref()
            .is_some_and(|p| matches!(p.source, Source::Text(_)))
        {
            "Translating".into()
        } else {
            "Transcribing".into()
        }
    }
    fn remember_job(&mut self) {
        if let Some(p) = &self.submission
            && let Ok(id) = p.queued.try_recv()
        {
            self.job_id = id;
        }
    }
    fn failure(&mut self, error: &anyhow::Error) -> Panel {
        use client::PaidIssue;
        let issue = error.downcast_ref::<PaidIssue>();
        let expired = error.is::<client::SessionExpired>()
            || matches!(
                issue,
                Some(PaidIssue::SignIn | PaidIssue::Unconfirmed { sign_in: true, .. })
            );
        if let Some(PaidIssue::Unconfirmed { job: Some(id), .. }) = issue {
            self.job_id = id.clone();
        }
        let message = if self.batch.active() {
            format!("Batch stopped · {}\n{error}", self.batch.progress())
        } else {
            error.to_string()
        };
        self.batch = Default::default();
        let mut page = Panel::new("Hosted request", &message);
        if expired {
            self.account = None;
            page.add("Sign in with JTech Forums", Login);
        } else {
            if !self.job_id.is_empty() {
                page.add("Check job status", Job);
            }
            match issue {
                Some(PaidIssue::Credits) => page.add("Earn credits", Earn),
                Some(
                    PaidIssue::Unavailable
                    | PaidIssue::Offline { .. }
                    | PaidIssue::Capacity
                    | PaidIssue::Paused
                    | PaidIssue::AudioLimit(_),
                ) => page.add("Service and modes", Service),
                _ => {}
            }
            if let Some((_, credits)) = &mut self.account {
                *credits = None;
            }
            page.add("Refresh balance", Balance);
        }
        page.add("Account", Account);
        page
    }
    pub(super) fn refresh(&mut self) {
        if let Some((_, credits)) = &mut self.account {
            *credits = None;
        }
        self.launch(balance(), true);
    }
    pub fn is_private(&self) -> bool {
        self.private || self.locked
    }
}

pub(super) fn microphone_ready(s: &mut Screen) -> bool {
    if s.hub.hosted && s.hub.account.is_none() {
        choose(s, Account);
        if let Some(panel) = &mut s.hub.panel {
            panel.body =
                "Sign in with JTech Forums to use Hosted speech. Live and dictation use credits."
                    .into();
        }
        return false;
    }
    true
}

// This handle belongs to a single microphone session. Resolve the system keyring once,
// off the draw loop, and never fall through to Local after a hosted error.
#[derive(Clone, Default)]
pub(super) struct LiveHost {
    api: std::sync::Arc<tokio::sync::OnceCell<Api>>,
    english: bool,
}
impl LiveHost {
    pub(super) fn selected(s: &Screen) -> Option<Self> {
        s.hub.hosted.then(|| Self {
            english: s.hub.speech,
            ..Self::default()
        })
    }
    pub(super) async fn chunk(&self, wav: Vec<u8>, kind: live::LiveChunkKind) -> Result<Value> {
        let h = self.api.get_or_try_init(connected).await?;
        h.live_chunk(
            "live.wav",
            wav,
            self.english,
            matches!(kind, live::LiveChunkKind::Final { .. }),
            None,
        )
        .await
    }
}

pub(super) async fn dictate(
    hosted: bool,
    local: Option<client::LocalService>,
    wav: Vec<u8>,
) -> Result<String> {
    let host = if hosted {
        Some(connected().await?)
    } else {
        None
    };
    client::dictate_audio(
        host.as_ref(),
        &local.context("Speech service unavailable")?,
        wav,
    )
    .await
}

pub(super) fn retry(s: &mut Screen, index: usize) {
    if !s.hub.hosted || s.hub.account.is_none() {
        return submit(s, Some(index));
    }
    let mut p = Panel::new(
        "Retry on Hosted?",
        "This uploads the original audio again and may use credits. For a pending job, check its status first.",
    );
    p.add("Cancel", Close);
    p.add("Check job status", Job);
    p.add("Send to Hosted", Resend(index));
    s.hub.panel = Some(p);
}
pub(super) fn submit(s: &mut Screen, retry: Option<usize>) {
    if s.busy || s.chat {
        return;
    }
    if s.hub.hosted && s.hub.account.is_none() {
        choose(s, Account);
        if let Some(p) = &mut s.hub.panel {
            p.body = "Sign in to use Hosted. Your draft stays here.".into();
        }
        return;
    }
    let source = if let Some(index) = retry {
        if let Some(voice) = messages::source(s, index)
            .and_then(|i| s.voices.get(&i))
            .cloned()
        {
            Source::Retry(voice)
        } else {
            s.notice = "Select the original audio to retry.".into();
            return;
        }
    } else if let Some(path) = s.attachment.clone() {
        Source::Audio(path)
    } else {
        let text = s.input.trim();
        if text.is_empty() {
            return;
        }
        if Path::new(text).is_file() {
            s.attachment = Some(text.into());
            s.input.clear();
            s.editor = Default::default();
            return;
        }
        Source::Text(text.into())
    };
    let private = !matches!(source, Source::Text(_))
        && (s.hub.is_private() || retry.is_some_and(|i| s.private_rows.contains(&i)));
    launch_submission(s, source, private);
}
fn launch_submission(s: &mut Screen, source: Source, private_note: bool) {
    let (audio, text) = match &source {
        Source::Text(text) => (false, text.as_str()),
        Source::Audio(_) | Source::Retry(_) => (true, ""),
    };
    let op = s.hub.operation(audio, text);
    let (speech, yi) = (
        op == client::Operation::SpeechEnglish,
        op == client::Operation::TextYiddish,
    );
    let (tx, reply) = oneshot::channel();
    let (notify, queued) = sync::channel();
    let input = source.clone();
    let hosted = s.hub.hosted;
    let local = s.hub.local_api.clone();
    let task = tokio::spawn(async move {
        let result = async {
            if !hosted {
                let local = local.context("Local service unavailable")?;
                let path = match input {
                    Source::Audio(path) => path,
                    Source::Retry(v) => v.path,
                    Source::Text(_) => bail!("Choose audio"),
                };
                let (name, data) =
                    tokio::task::spawn_blocking(move || client::file(&path, false)).await??;
                return client::companion::local_transcript(
                    None,
                    &local,
                    &name,
                    data,
                    private_note,
                )
                .await;
            }
            let h = connected().await?.with_job_notice(notify);
            input.submit(h, speech, yi, private_note).await
        }
        .await;
        let _ = tx.send(result);
    });
    s.hub.work = None;
    if hosted {
        s.hub.job_id.clear();
    }
    s.hub.submission = Some(Submission {
        started: std::time::Instant::now(),
        task,
        reply,
        queued,
        source,
        private: private_note,
    });
    s.busy = true;
    s.history.offset = 0;
    s.notice.clear();
}
pub(super) fn cancel(s: &mut Screen) {
    if s.hub.batch.active() {
        s.hub.batch.stop();
        return;
    }
    s.hub.remember_job();
    if s.hub.submission.take().is_none() {
        return;
    }
    s.busy = false;
    if !s.hub.hosted {
        s.notice = "Cancelled · Draft kept".into();
        return;
    }
    let mut page = Panel::new(
        "Stopped waiting",
        "Hosted may still finish and charge credits. Check before sending again.",
    );
    if !s.hub.job_id.is_empty() {
        page.add("Check job status", Job);
    }
    page.add("Credit history", History);
    s.hub.panel = Some(page);
    if let Some((_, credits)) = &mut s.hub.account {
        *credits = None;
    }
}

fn finish(s: &mut Screen, p: &Submission, v: Value) -> Result<()> {
    let answer = clean(client::field(&v, "text")?);
    let index = s.plain_log.len();
    match &p.source {
        Source::Text(text) => {
            s.plain_log.push((true, text.clone()));
            if s.input.trim() == text {
                s.input.clear();
                s.editor = Default::default();
            }
        }
        audio => {
            let voice = match audio {
                Source::Retry(v) => v.clone(),
                Source::Audio(_) => review::take(s).context("Original audio unavailable")?,
                _ => unreachable!(),
            };
            s.voices.insert(index, voice);
            s.plain_log.push((true, String::new()));
            s.tracks.insert(index + 1, transcript::parse(&answer, &v));
        }
    }
    if p.private {
        s.private_rows.extend([index, index + 1]);
    }
    s.plain_log.push((false, answer));
    Ok(())
}
pub(super) fn poll(s: &mut Screen) -> bool {
    use oneshot::error::TryRecvError;
    let hub = &mut s.hub;
    hub.remember_job();
    if let Some(p) = &mut hub.submission {
        let result = match p.reply.try_recv() {
            Ok(v) => v,
            Err(TryRecvError::Empty) => return false,
            Err(_) => Err(anyhow::anyhow!("Hosted request interrupted")),
        };
        hub.remember_job();
        let p = hub.submission.take().unwrap();
        s.busy = false;
        match result.and_then(|v| finish(s, &p, v)) {
            Ok(()) if s.hub.batch.active() => batch::next(s),
            Ok(()) if s.hub.hosted => s.hub.refresh(),
            Ok(()) => {}
            Err(e) if !s.hub.hosted => {
                s.hub.batch = Default::default();
                s.notice = e.to_string()
            }
            Err(e) => {
                let page = s.hub.failure(&e);
                s.hub.panel = Some(page);
            }
        }
        return true;
    }
    let mut changed = false;
    if let (Some(progress), Some(panel)) = (&hub.upload_progress, &mut hub.panel)
        && let Some(stage) = progress.try_iter().last()
    {
        panel.body = stage.to_string();
        changed = true;
    }
    let Some(work) = &mut hub.work else {
        return false;
    };
    let result = match work.result.try_recv() {
        Ok(r) => r,
        Err(TryRecvError::Empty) => return changed,
        Err(_) => Err(anyhow::anyhow!("Account request interrupted")),
    };
    hub.work = None;
    hub.upload_progress = None;
    let visible = hub.opened();
    if let Err(e) = result.and_then(|reply| hub.apply(reply, visible)) {
        if e.is::<client::SessionExpired>() {
            hub.account = None;
        }
        if visible
            && !e.is::<client::SessionExpired>()
            && !e.is::<client::ReviewClosed>()
            && let Some(clip) = &hub.clip
        {
            let mut panel = Panel::form(
                "Correct a clip",
                &e.to_string(),
                clip.draft.clone(),
                "Submit correction",
                Correct,
            );
            panel.add("Play clip", Replay);
            hub.panel = Some(panel);
        } else if visible {
            hub.clear_clip();
            let mut p = if e.is::<client::PaidIssue>() {
                hub.failure(&e)
            } else {
                hub.account_page()
            };
            p.body = e.to_string();
            hub.panel = Some(p);
        } else {
            s.notice = e.to_string();
        }
    }
    true
}

pub(super) fn refresh_service_page(s: &mut Screen) {
    if s.hub.service_open {
        let page = s.hub.service_page(&s.catalog);
        s.hub.panel = Some(page);
    }
}

pub(super) fn commands(s: &Screen) -> Vec<(&'static str, Action)> {
    let mut commands = vec![
        ("Model", Service),
        ("Account · JTech Forums", Account),
        ("Service and modes", Service),
    ];
    if s.hub.account.is_some() {
        commands.extend([
            ("Refresh balance", Balance),
            ("Credit history", History),
            ("Notifications", Notifications),
            ("Earn credits", Earn),
            ("Correct a clip", Clip),
            ("Upload a ZIP", Archive),
            ("Submit a link", SubmitLink),
            ("My submissions", Submissions),
            ("Local model", LocalModel),
            ("Hosted job", Job),
            ("Devices", Devices),
            ("Hosted privacy", Privacy),
            ("Log out", Logout),
        ]);
    } else {
        commands.push(("Sign in with JTech Forums", Login));
    }
    commands.extend([
        ("Hosted transcription", Hosted),
        ("Speech to English", Speech),
        ("Yiddish to English", English),
        ("English to Yiddish", Yiddish),
        ("Use local service", Local),
    ]);
    if !s.hub.hosted {
        commands.extend([
            ("Local · Yiddish to English", LocalEnglish),
            ("Local · English to Yiddish", LocalYiddish),
            ("Diagnostics", Doctor),
            ("Knowledge", Knowledge),
            ("Read aloud", Speak),
        ]);
    }
    commands.extend([("Local chat", LocalChat), ("Score transcripts", Score)]);
    if s.attachment.is_none() {
        commands.push(("Dictate into draft", Dictate));
    }
    if !s.chat && s.attachment.is_none() {
        commands.push(("Batch transcription", Files));
    }
    if !s.hub.locked {
        commands.push(("Private Note", Private));
    }
    commands
}

pub(super) fn header(f: &mut Frame, s: &Screen, hits: &mut Vec<Hit>, area: Rect, left: u16) -> u16 {
    let mut right = area.right();
    let audio = s.attachment.is_some() || s.input.trim().is_empty();
    let private = s.hub.is_private() && audio;
    let enabled = !s.busy && !recording(s) && !live_active(s) && s.correction.is_none();
    let width = if area.height >= 3 {
        button_columns()
    } else {
        3
    };
    let service: (&str, &[&str]) = if private && right.saturating_sub(left) < width * 3 + 2 {
        ("private", &["▣"])
    } else {
        ("hosted", &["☁"])
    };
    for (icon, action) in [
        (s.hub.account_icon(), Click::Account),
        (service, Click::Service),
    ] {
        if right.saturating_sub(left) < width {
            break;
        }
        right -= width;
        square(
            f,
            s,
            hits,
            Rect::new(right, area.y, width, area.height),
            icon,
            THEME_ACCENT,
            (action, enabled),
        );
        right = right.saturating_sub(1);
    }
    if private && right.saturating_sub(left) >= width {
        right -= width;
        square(
            f,
            s,
            hits,
            Rect::new(right, area.y, width, area.height),
            ("private", &["▣"]),
            THEME_ACCENT,
            (Click::Service, enabled),
        );
        right = right.saturating_sub(1);
    }
    // Keep the translation destination visible without spelling out the mode.
    if (!audio || s.hub.speech) && right.saturating_sub(left) >= 4 {
        right -= 3;
        let badge = Rect::new(right, area.y + area.height / 2, 3, 1);
        let target =
            if !audio && s.hub.operation(false, s.input.trim()) == client::Operation::TextYiddish {
                "→YI"
            } else {
                "→EN"
            };
        f.render_widget(
            Paragraph::new(target).style(Style::default().fg(THEME_ACCENT)),
            badge,
        );
        if enabled {
            hits.push(Hit {
                area: badge,
                action: Click::Service,
            });
        }
        right -= 1;
    }
    right
}

#[cfg(test)]
mod tests;
