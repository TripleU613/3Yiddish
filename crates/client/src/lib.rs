//! Product protocol shared by the terminal and Slint clients. No model dependencies.
mod archive;
mod wav;
pub use archive::{Archive, UploadProgress};
pub mod companion;
pub mod devices;
pub mod dictation;
pub mod export;
pub mod font;
pub mod ledger;
pub mod models;
pub mod pairing;
pub mod playback;
pub mod playground;
pub mod privacy;
pub mod score;
pub mod session;
pub mod updates;
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url, multipart};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, time::Duration};
// A draft's payload determines the actual operation. Never label a text
// translation as a transcription just because that was the last audio mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Chat,
    Transcribe,
    SpeechEnglish,
    TextEnglish,
    TextYiddish,
}

impl Operation {
    pub fn resolve(mode: &str, audio: bool) -> Self {
        Self::resolve_for(mode, audio, "")
    }

    /// Auto-detect Yiddish vs English text direction in the default mode by
    /// majority of Hebrew-script vs Latin letters (ignoring digits, punctuation,
    /// and combining marks); empty text or a tie defaults to `TextEnglish`.
    pub fn resolve_for(mode: &str, audio: bool, text: &str) -> Self {
        match (mode, audio) {
            ("Chat", _) => Self::Chat,
            ("Speech to English", true) => Self::SpeechEnglish,
            (_, true) => Self::Transcribe,
            ("English to Yiddish", false) => Self::TextYiddish,
            ("Yiddish to English", false) => Self::TextEnglish,
            (_, false) => {
                let (hebrew, latin) = text.chars().fold((0usize, 0usize), |(h, l), c| {
                    if !c.is_alphabetic() {
                        (h, l)
                    } else if matches!(c, '\u{0590}'..='\u{05ff}' | '\u{fb1d}'..='\u{fb4f}') {
                        (h + 1, l)
                    } else if matches!(c, '\u{0041}'..='\u{024f}' | '\u{1e00}'..='\u{1eff}') {
                        (h, l + 1)
                    } else {
                        (h, l)
                    }
                });
                if latin > hebrew {
                    Self::TextYiddish
                } else {
                    Self::TextEnglish
                }
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Chat => "Local chat",
            Self::Transcribe => "Transcribe",
            Self::SpeechEnglish => "Speech to English",
            Self::TextEnglish => "Yiddish to English",
            Self::TextYiddish => "English to Yiddish",
        }
    }
}

pub fn has_hebrew(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{0590}'..='\u{05ff}' | '\u{fb1d}'..='\u{fb4f}'))
}

pub const TERMINAL_SHARING: &str = "What you transcribe here, your recordings and files with the text the \
    app wrote, is sent to 3Yiddish with technical facts: app and model version, operating \
    system, GPU or CPU, how long it took, and errors. No name or computer id goes with it. It \
    is kept privately and used to test, and maybe later to improve, Yiddish speech to text.";
pub const MODEL: &str = "3Yiddish Frontier v4 — MameLoshn";
const API: &str = "https://3yiddish.tripleu.org/api";
pub const ZIP_LIMIT: u64 = 250 * 1024 * 1024;
pub const LIVE_LIMIT: usize = 2 * 1024 * 1024;
pub const LIMIT: u64 = 25 * 1024 * 1024;

pub fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().context("Incomplete hosted response")
}
fn id(value: &str) -> Result<&str> {
    ensure!(
        (1..=128).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "Invalid hosted identifier"
    );
    Ok(value)
}
/// Accept exactly one broker job identifier, including when entered before login.
pub fn job_id(input: &str) -> Result<&str> {
    id(input.trim()).context("Enter a job ID using letters, digits, underscores or hyphens")
}

#[cfg(test)]
mod hosted_contract;

async fn execute(req: RequestBuilder) -> Result<Response> {
    #[cfg(test)]
    let req = hosted_contract::loopback(req)?;
    Ok(req.send().await.map_err(|e| e.without_url())?)
}
async fn send(req: RequestBuilder) -> Result<Response> {
    checked(execute(req).await?)
}
/// A rejected session is distinct from connectivity failures and missing routes.
#[derive(Debug)]
pub struct SessionExpired;
impl std::fmt::Display for SessionExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Session expired. Log in again with JTech Forums.")
    }
}
impl std::error::Error for SessionExpired {}

/// A second submission of this correction cannot succeed.
#[derive(Debug, PartialEq)]
pub enum ReviewClosed {
    AlreadySubmitted,
    Unavailable,
}

impl std::fmt::Display for ReviewClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AlreadySubmitted => "You already submitted a correction for this clip.",
            Self::Unavailable => "This clip is no longer available for review.",
        })
    }
}
impl std::error::Error for ReviewClosed {}

/// Storage accepted the bytes but the Worker has not confirmed review.
#[derive(Debug)]
pub struct UnconfirmedUpload {
    pub submission_id: String,
}

impl std::fmt::Display for UnconfirmedUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ZIP uploaded. Review is unconfirmed for {}. Keep this ID and check with support before uploading again.",
            self.submission_id
        )
    }
}

fn checked(r: Response) -> Result<Response> {
    match r.status() {
        StatusCode::UNAUTHORIZED => bail!(SessionExpired),
        StatusCode::PAYMENT_REQUIRED => bail!("Insufficient credits. Contribute to earn more"),
        code if code.is_success() => Ok(r),
        code => bail!("Hosted service returned {code}"),
    }
}
async fn request(req: RequestBuilder) -> Result<Value> {
    Ok(send(req).await?.json().await?)
}
pub fn file(path: &Path, zip: bool) -> Result<(String, Vec<u8>)> {
    use std::io::Read;
    let max = if zip { ZIP_LIMIT } else { LIMIT };
    ensure!(
        path.is_file() && path.metadata()?.len() <= max,
        "Choose a file up to {} MiB",
        max >> 20
    );
    let name = path
        .file_name()
        .context("Missing filename")?
        .to_string_lossy()
        .into_owned();
    let mut bytes = Vec::with_capacity(path.metadata()?.len().min(max) as usize);
    fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "File too large");
    Ok((name, bytes))
}
/// A paid POST must never be repeated automatically. The adapters can offer
/// account recovery without guessing the outcome from an error string.
#[derive(Debug)]
pub enum PaidIssue {
    SignIn,
    Unavailable,
    Paused,
    Capacity,
    AudioLimit(u32),
    RateLimited,
    Offline {
        refunded: bool,
    },
    Credits,
    Unconfirmed {
        job: Option<String>,
        reason: String,
        sign_in: bool,
    },
}

impl std::fmt::Display for PaidIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignIn => SessionExpired.fmt(f),
            Self::Unavailable => write!(
                f,
                "Hosted transcription and translation are unavailable. Try again later or choose a local service."
            ),
            Self::Paused => f.write_str("Hosted processing is paused. No credits were charged. Try again later or choose Local."),
            Self::Capacity => f.write_str("Hosted processing has reached its daily capacity. Try again after midnight UTC or choose Local."),
            Self::AudioLimit(minutes) => write!(f, "This recording would exceed your {minutes}-minute daily limit. Choose a shorter clip or use Local. The limit resets at midnight UTC."),
            Self::RateLimited => f.write_str("Too many hosted requests. Wait before trying again."),
            Self::Offline { refunded } => f.write_str(if *refunded {
                "Hosted inference is offline. All credits were refunded."
            } else {
                "Hosted inference is offline. No credits were charged."
            }),
            Self::Credits => write!(f, "Insufficient credits. Contribute to earn more."),
            Self::Unconfirmed { job, reason, .. } => {
                match job {
                    Some(id) => write!(f, "Job {id} is unconfirmed. ")?,
                    None => write!(f, "The request may have gone through. ")?,
                }
                write!(f, "{reason} Check your balance before retrying.")
            }
        }
    }
}
impl std::error::Error for PaidIssue {}

fn unconfirmed(job: Option<&str>, reason: impl ToString) -> anyhow::Error {
    PaidIssue::Unconfirmed {
        job: job.map(str::to_owned),
        reason: reason.to_string(),
        sign_in: false,
    }
    .into()
}

/// The submission is the only operation that can create a paid job.
/// A poll response may omit the id, but must never switch jobs.
fn finished(v: &Value, job: Option<&str>) -> Result<bool> {
    if let (Some(expected), Some(actual)) = (job, v.get("job_id")) {
        ensure!(
            actual.as_str() == Some(expected),
            unconfirmed(job, "Hosted job ID changed.")
        );
    }
    match v.get("status") {
        Some(Value::String(s)) if matches!(s.as_str(), "running" | "queued") => return Ok(false),
        Some(Value::String(s)) if matches!(s.as_str(), "failed" | "cancelled") => {
            if let Some(job) = job {
                bail!("Hosted job {job} {s}")
            }
            bail!("Hosted job {s}")
        }
        None => {}
        Some(Value::String(s)) if s == "completed" => {}
        _ => return Err(unconfirmed(job, "Unexpected hosted job status.")),
    }
    field(v, "text").map_err(|_| unconfirmed(job, "Missing result text."))?;
    Ok(true)
}

async fn poll_job(client: &Client, token: &str, job: &str) -> Result<Value> {
    let url = format!("{API}/v1/jobs/{job}");
    let interval = Duration::from_millis(1500);
    let mut delay = interval;
    let mut failures = 0;
    loop {
        tokio::time::sleep(delay).await;
        let result = execute(client.get(&url).bearer_auth(token)).await;
        let retry = match &result {
            Ok(r) => matches!(r.status().as_u16(), 429 | 502 | 503 | 504),
            Err(e) => e
                .downcast_ref::<reqwest::Error>()
                .is_some_and(|e| e.is_timeout() || e.is_connect() || e.is_request()),
        };
        if retry && failures < 3 {
            failures += 1;
            delay = interval * (1 << failures);
            if let Ok(r) = &result
                && let Some(value) = r.headers().get(reqwest::header::RETRY_AFTER)
            {
                let Some(seconds) = value.to_str().ok().and_then(|v| v.parse::<u64>().ok()) else {
                    return Err(unconfirmed(Some(job), "Hosted status check deferred."));
                };
                delay = delay.max(Duration::from_secs(seconds.min(181)));
            }
            continue;
        }
        let r = result.map_err(|_| unconfirmed(Some(job), "Could not reach the service."))?;
        let v = paid_result(r, Some(job)).await?;
        if finished(&v, Some(job))? {
            return Ok(v);
        }
        failures = 0;
        delay = interval;
    }
}

async fn paid_result(r: Response, job: Option<&str>) -> Result<Value> {
    let status = r.status();
    match status {
        StatusCode::UNAUTHORIZED if job.is_some() => bail!(PaidIssue::Unconfirmed {
            job: job.map(str::to_owned),
            reason: PaidIssue::SignIn.to_string(),
            sign_in: true,
        }),
        StatusCode::UNAUTHORIZED => bail!(PaidIssue::SignIn),
        StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS if job.is_none() => {
            let mut response = r;
            let mut body = Vec::new();
            let unknown = || {
                if status == StatusCode::TOO_MANY_REQUESTS {
                    PaidIssue::RateLimited.into()
                } else {
                    unconfirmed(None, format!("Hosted service returned {status}."))
                }
            };
            while let Some(chunk) = response.chunk().await.map_err(|_| unknown())? {
                if body.len() + chunk.len() > 128 {
                    return Err(unknown());
                }
                body.extend_from_slice(&chunk);
            }
            let message = std::str::from_utf8(&body).map_err(|_| unknown())?;
            if status == StatusCode::TOO_MANY_REQUESTS {
                let minutes = message
                    .strip_prefix("Daily audio limit (")
                    .and_then(|s| s.strip_suffix(" min/day) reached."))
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|n| (1..=1440).contains(n))
                    .ok_or_else(unknown)?;
                bail!(PaidIssue::AudioLimit(minutes));
            }
            let issue = match message {
                "Hosted inference is not ready yet. No credits charged."
                | "Live hosted engine is not ready yet. No credits charged." => {
                    PaidIssue::Offline { refunded: false }
                }
                "Hosted inference is not ready yet. Full credits refunded." => {
                    PaidIssue::Offline { refunded: true }
                }
                "Hosted inference is temporarily paused."
                | "Live hosted engine is busy or paused. No credits charged." => PaidIssue::Paused,
                "Daily hosted capacity reached. Try again tomorrow or run locally." => {
                    PaidIssue::Capacity
                }
                _ => return Err(unknown()),
            };
            bail!(issue)
        }
        StatusCode::NOT_FOUND if job.is_none() => bail!(PaidIssue::Unavailable),
        StatusCode::PAYMENT_REQUIRED if job.is_none() => bail!(PaidIssue::Credits),
        code if code.is_success() => r
            .json()
            .await
            .map_err(|_| unconfirmed(job, "Incomplete response.")),
        code if job.is_some() || code.is_server_error() || code == StatusCode::REQUEST_TIMEOUT => {
            Err(unconfirmed(job, format!("Hosted service returned {code}.")))
        }
        code => bail!("Hosted service returned {code}"),
    }
}

async fn complete(
    client: &Client,
    token: &str,
    req: RequestBuilder,
    queued: Option<&std::sync::mpsc::Sender<String>>,
) -> Result<Value> {
    let r = execute(req.bearer_auth(token))
        .await
        .map_err(|_| unconfirmed(None, "Connection interrupted."))?;
    let v = paid_result(r, None).await?;
    if finished(&v, None)? {
        return Ok(v);
    }
    let job = field(&v, "job_id")
        .and_then(id)
        .map_err(|_| unconfirmed(None, "Missing or invalid job ID."))?;
    if let Some(tx) = queued {
        let _ = tx.send(job.to_owned());
    }
    let result = tokio::time::timeout(Duration::from_secs(180), poll_job(client, token, job)).await;
    match result {
        Ok(result) => result,
        Err(_) => Err(unconfirmed(Some(job), "Status check timed out.")),
    }
}

fn http() -> Result<Client> {
    Ok(Client::builder()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(120))
        .build()?)
}

#[derive(Clone)]
pub struct Login {
    state: String,
    verifier: String,
    platform: &'static str,
    created: std::time::Instant,
    issued: std::time::SystemTime,
}
const LOGIN_LIFETIME: Duration = Duration::from_secs(600);

impl Login {
    pub fn expired(&self) -> bool {
        // Android's monotonic clock can pause during deep sleep. Keep both
        // deadlines so suspend or moving the clock back cannot extend login.
        self.created.elapsed() >= LOGIN_LIFETIME
            || self
                .issued
                .elapsed()
                .map_or(true, |age| age >= LOGIN_LIFETIME)
    }

    // Android may reclaim the Activity while the browser is in front.
    // Only pass this value directly to the dedicated Keystore bridge.
    #[cfg(any(target_os = "android", test))]
    pub fn android_checkpoint(&self) -> Result<String> {
        use std::time::SystemTime;
        ensure!(
            self.platform == "android" && !self.expired(),
            "Login expired. Start again."
        );
        let issued = self.issued.duration_since(SystemTime::UNIX_EPOCH)?;
        Ok(
            json!({"issued": issued.as_secs(), "state": self.state, "verifier": self.verifier})
                .to_string(),
        )
    }

    #[cfg(any(target_os = "android", test))]
    pub fn resume_android(checkpoint: &str) -> Result<Self> {
        use std::time::{Instant, SystemTime};
        let data: Value = serde_json::from_str(checkpoint)?;
        let issued = data["issued"].as_u64().context("Invalid login request")?;
        let age = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .checked_sub(Duration::from_secs(issued))
            .filter(|age| *age < LOGIN_LIFETIME)
            .context("Login expired. Start again.")?;
        let part = |key, len| -> Result<String> {
            let value = field(&data, key)?;
            ensure!(
                value.len() == len && value.bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid login request"
            );
            Ok(value.to_owned())
        };
        Ok(Self {
            state: part("state", 32)?,
            verifier: part("verifier", 64)?,
            platform: "android",
            issued: SystemTime::UNIX_EPOCH + Duration::from_secs(issued),
            created: Instant::now()
                .checked_sub(age)
                .context("Login expired. Start again.")?,
        })
    }

    pub fn new(platform: &'static str) -> Result<Self> {
        let mut random = [0u8; 48];
        getrandom::fill(&mut random)
            .map_err(|_| anyhow::anyhow!("System randomness unavailable"))?;
        let hex = |v: &[u8]| v.iter().map(|b| format!("{b:02x}")).collect::<String>();
        Ok(Self {
            state: hex(&random[..16]),
            verifier: hex(&random[16..]),
            platform,
            created: std::time::Instant::now(),
            issued: std::time::SystemTime::now(),
        })
    }
    pub fn url(&self, return_to: &str) -> String {
        let challenge = Sha256::digest(self.verifier.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let mut url = Url::parse(&format!("{API}/v1/auth/jtech/start")).expect("static Worker URL");
        url.query_pairs_mut()
            .append_pair("platform", self.platform)
            .append_pair("challenge", &challenge)
            .append_pair("state", &self.state)
            .append_pair("return_to", return_to);
        url.into()
    }
    pub fn callback(&self, link: &str, expected: &str) -> Result<String> {
        ensure!(!self.expired(), "Login expired. Start again.");
        let mut u = Url::parse(link)?;
        let pairs: Vec<_> = u.query_pairs().into_owned().collect();
        u.set_query(None);
        ensure!(
            u.as_str() == expected && pairs.len() == 2,
            "Unexpected login callback"
        );
        ensure!(
            pairs.iter().any(|(k, v)| k == "state" && v == &self.state),
            "Login request does not match this device"
        );
        pairs
            .into_iter()
            .find(|(k, v)| k == "code" && !v.trim().is_empty())
            .map(|(_, v)| v)
            .context("Missing JTech code")
    }
    /// A newly issued session is usable only after the native store reads it back.
    pub async fn finish<F>(self, code: &str, save: impl FnOnce(String) -> F) -> Result<String>
    where
        F: std::future::Future<Output = Result<()>>,
    {
        let token = self.exchange(code).await?;
        if save(token.clone()).await.is_err() {
            let cleanup = Hosted::new(token)?
                .post("auth/revoke")
                .timeout(Duration::from_secs(10));
            if send(cleanup).await.is_err() {
                bail!(
                    "Could not save this login. Revocation unconfirmed. Review Devices after signing in again."
                );
            }
            bail!(
                "Could not save this login. It was revoked. Unlock the device credential store and try again."
            );
        }
        Ok(token)
    }

    pub async fn exchange(&self, code: &str) -> Result<String> {
        ensure!(!self.expired(), "Login expired. Start again.");
        ensure!(!code.trim().is_empty(), "Enter the one-time code");
        let req = http()?.post(format!("{API}/v1/auth/exchange")).json(&json!({
            "platform": self.platform, "code": code.trim(), "verifier": self.verifier, "state": self.state
        }));
        let response = request(req).await.map_err(|err| {
            if err
                .downcast_ref::<reqwest::Error>()
                .is_some_and(|e| e.is_timeout() || e.is_connect() || e.is_request())
            {
                err.context("Couldn’t reach 3Yiddish. Check your connection and sign in again.")
            } else {
                err
            }
        })?;
        let token = field(&response, "token")?;
        valid(token)?;
        Ok(token.to_owned())
    }
}
fn valid(token: &str) -> Result<()> {
    ensure!(
        token.starts_with("3y_tok_")
            && token.len() > 7
            && token.bytes().all(|b| b.is_ascii_graphic()),
        "Hosted use requires JTech Forums login"
    );
    Ok(())
}
// Match JavaScript String.length in the Worker without splitting a surrogate pair.
pub fn check_correction(text: &str) -> Result<()> {
    let text = text.trim();
    ensure!(!text.is_empty(), "Transcript is empty");
    ensure!(
        text.encode_utf16().count() <= 4_000,
        "Shorten the correction to 4,000 characters or fewer."
    );
    Ok(())
}

pub fn check_archive_note(note: &str) -> Result<()> {
    ensure!(
        note.encode_utf16().count() <= 1_000,
        "Shorten the note to 1,000 characters or fewer. Your ZIP was not uploaded."
    );
    Ok(())
}

pub struct Clip {
    pub id: String,
    pub draft: String,
    pub audio: Vec<u8>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct Submission {
    pub submission_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub source_url: Option<String>,
    pub status: String,
    #[serde(default)]
    pub scan_status: Option<String>,
    #[serde(default)]
    pub credits_awarded: i64,
    #[serde(default)]
    pub admin_note: Option<String>,
    #[serde(default)]
    pub dispute_note: Option<String>,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct Notification {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub ref_id: Option<String>,
    #[serde(default)]
    pub read_at: Option<i64>,
    #[serde(default)]
    pub created_at: i64,
}
impl Notification {
    pub fn date_label(&self) -> String {
        ledger::date(self.created_at)
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct NotificationInbox {
    #[serde(default)]
    pub unread_count: u64,
    #[serde(default)]
    pub notifications: Vec<Notification>,
}

/// Strictly flat, technical-only diagnostic event (never carries paths, audio, transcripts, or tokens).
#[derive(Clone, Debug, serde::Serialize)]
pub struct DiagnosticEvent {
    pub app_version: String,
    pub platform: &'static str,
    pub event: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
}

impl DiagnosticEvent {
    pub fn new(
        platform: &'static str,
        event: &'static str,
        mode: Option<&'static str>,
        elapsed_ms: Option<u64>,
        status_code: Option<u16>,
    ) -> Self {
        Self {
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            platform,
            event,
            mode,
            elapsed_ms,
            status_code,
        }
    }
}

#[derive(Clone, serde::Deserialize)]
pub struct GatedModel {
    pub version: String,
    pub model_id: String,
    pub filename: String,
    pub bytes: u64,
    pub sha256: String,
    pub download_url: String,
    pub expires_at: i64,
}

impl std::fmt::Debug for GatedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatedModel")
            .field("version", &self.version)
            .field("model_id", &self.model_id)
            .field("filename", &self.filename)
            .field("bytes", &self.bytes)
            .field("download_url", &"<redacted>")
            .finish()
    }
}

pub fn format_submissions(items: &[Submission]) -> String {
    if items.is_empty() {
        return "No submissions yet.".into();
    }
    items
        .iter()
        .map(|s| {
            let label = if !s.filename.is_empty() {
                s.filename.as_str()
            } else {
                s.source_url.as_deref().unwrap_or(&s.submission_id)
            };
            let kind = if s.kind == "link" { "link" } else { "zip" };
            let mut line = format!("{} · [{}] {} · {}", s.submission_id, kind, s.status, label);
            if s.credits_awarded > 0 {
                line.push_str(&format!(
                    " (+{} cr)",
                    ledger::format_credits(s.credits_awarded)
                ));
            }
            if let Some(note) = s.admin_note.as_deref().filter(|n| !n.trim().is_empty()) {
                line.push_str(&format!("\n  Reviewer: {}", note.trim()));
            }
            if s.dispute_note
                .as_deref()
                .is_some_and(|n| !n.trim().is_empty())
            {
                line.push_str("\n  Dispute submitted");
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn format_notifications(inbox: &NotificationInbox) -> String {
    if inbox.notifications.is_empty() {
        return "No notifications yet.".into();
    }
    inbox
        .notifications
        .iter()
        .map(|n| {
            let dot = if n.read_at.is_none() { "● " } else { "  " };
            if n.body.trim().is_empty() {
                format!("{dot}{}  ({})", n.title, n.id)
            } else {
                format!("{dot}{}\n  {}\n  [{}]", n.title, n.body.trim(), n.id)
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}
pub struct Hosted {
    queued: Option<std::sync::mpsc::Sender<String>>,
    protected_machine: bool,
    client: Client,
    token: String,
}
impl Hosted {
    pub fn new(token: String) -> Result<Self> {
        valid(&token)?;
        Ok(Self {
            queued: None,
            protected_machine: true,
            client: http()?,
            token,
        })
    }
    /// Report the validated ID before polling so a client can stop waiting and resume by ID.
    pub fn with_job_notice(mut self, tx: std::sync::mpsc::Sender<String>) -> Self {
        self.queued = Some(tx);
        self
    }
    fn get(&self, route: &str) -> RequestBuilder {
        self.client
            .get(format!("{API}/v1/{route}"))
            .bearer_auth(&self.token)
    }
    fn post(&self, route: &str) -> RequestBuilder {
        self.client
            .post(format!("{API}/v1/{route}"))
            .bearer_auth(&self.token)
    }
    /// Single attempt only. A lost response may mean the Worker already rotated.
    /// The adapter must check that the stored login hasn't changed before replacing it.
    pub async fn renew<F>(&self, save: impl FnOnce(String, String) -> F) -> Result<()>
    where
        F: std::future::Future<Output = Result<()>>,
    {
        let response = execute(self.post("auth/refresh"))
            .await
            .context("Session renewal unconfirmed. Sign in again with JTech Forums.")?;
        ensure!(
            response.status() != StatusCode::NOT_FOUND,
            "Session renewal is unavailable on this server."
        );
        let value: Value = checked(response)?
            .json()
            .await
            .context("Incomplete session renewal. Sign in again with JTech Forums.")?;
        let next = field(&value, "token")?;
        valid(next)?;
        ensure!(next != self.token, "The server did not renew this session.");
        if save(self.token.clone(), next.to_owned()).await.is_err() {
            // A replacement that couldn't be stored must not stay signed in unattended.
            let cleanup = self
                .client
                .post(format!("{API}/v1/auth/revoke"))
                .bearer_auth(next)
                .timeout(Duration::from_secs(10));
            if send(cleanup).await.is_err() {
                bail!(
                    "Could not save or revoke the renewed login. Sign in again and review Devices."
                );
            }
            bail!("Could not save the renewed login. It was revoked. Sign in again if needed.");
        }
        Ok(())
    }
    pub async fn revoke(&self) -> Result<()> {
        send(self.post("auth/revoke")).await?;
        Ok(())
    }
    pub async fn devices(&self) -> Result<Vec<devices::Device>> {
        let reply = execute(self.get("auth/sessions")).await?;
        ensure!(
            reply.status() != StatusCode::NOT_FOUND,
            "Device management is unavailable on this server. You can still log out on this device."
        );
        let list: devices::List = checked(reply)?.json().await?;
        for device in &list.sessions {
            id(&device.session_id)?;
        }
        Ok(list.sessions)
    }
    pub async fn revoke_device(&self, device: &devices::Device) -> Result<()> {
        ensure!(!device.is_current, "Use Log out for this device");
        let key = id(&device.session_id)?;
        send(
            self.client
                .delete(format!("{API}/v1/auth/sessions/{key}"))
                .bearer_auth(&self.token),
        )
        .await?;
        Ok(())
    }
    pub async fn revoke_all(&self) -> Result<()> {
        send(self.post("auth/revoke-all")).await?;
        Ok(())
    }
    pub async fn credits(&self) -> Result<(String, i64)> {
        let v = request(self.get("credits").timeout(Duration::from_secs(15))).await?;
        Ok((
            field(&v, "jtech_username")?.to_owned(),
            v["balance_credits"].as_i64().context("Missing balance")?,
        ))
    }
    pub async fn ledger(&self) -> Result<ledger::History> {
        let reply = execute(self.get("credits/ledger").timeout(Duration::from_secs(15))).await?;
        let status = reply.status();
        // Partial history never establishes activity, consent or limits. Both
        // clients can still show a confirmed total from the balance endpoint.
        if status != StatusCode::NOT_FOUND && !status.is_server_error() {
            let reply = checked(reply)?;
            if let Ok(ledger) = reply.json().await {
                return Ok(ledger::History::Available(ledger));
            }
        }
        let (user, amount) = self.credits().await?;
        Ok(ledger::History::BalanceOnly(user, amount))
    }
    pub async fn clip(&self) -> Result<Clip> {
        let reply = execute(self.get("contribute/next")).await?;
        if reply.status() == StatusCode::NOT_FOUND {
            // The login-only broker also returns 404 for a missing route.
            // Only the review handler can confirm an empty queue.
            if reply.text().await.unwrap_or_default().trim()
                == "No clips awaiting review right now."
            {
                bail!("No review clips are available right now.");
            }
            bail!("Clip review is unavailable on this server. Try again later.");
        }
        let v: Value = checked(reply)?.json().await?;
        let key = id(field(&v, "clip_id")?)?;
        let mut r = send(self.get(&format!("contribute/clips/{key}/audio"))).await?;
        let mut audio = vec![];
        while let Some(chunk) = r.chunk().await? {
            ensure!(
                (audio.len() + chunk.len()) as u64 <= LIMIT,
                "Clip too large"
            );
            audio.extend_from_slice(&chunk);
        }
        Ok(Clip {
            id: key.into(),
            draft: field(&v, "text")?.to_owned(),
            audio,
        })
    }
    pub async fn correct(&self, key: &str, text: &str) -> Result<String> {
        check_correction(text)?;
        let reply = execute(
            self.post("contribute/correct")
                .json(&json!({"clip_id":id(key)?,"text":text.trim()})),
        )
        .await?;
        // Only a confirmed terminal state should discard the editable review.
        // A login-only Worker and an interrupted rollout can also return 404.
        let status = reply.status();
        if matches!(status, StatusCode::NOT_FOUND | StatusCode::CONFLICT) {
            let detail = reply.text().await.unwrap_or_default();
            match (status, detail.trim()) {
                (StatusCode::CONFLICT, "Already submitted for this clip.") => {
                    bail!(ReviewClosed::AlreadySubmitted)
                }
                (StatusCode::NOT_FOUND, "Clip not found or already closed.") => {
                    bail!(ReviewClosed::Unavailable)
                }
                _ => bail!("Correction not confirmed. Keep your edit and try again later."),
            }
        }
        let v = checked(reply)?.json().await?;
        Ok(field(&v, "status")?.to_owned())
    }
    pub async fn upload(
        &self,
        archive: Archive,
        note: &str,
        progress: impl Fn(UploadProgress) + Send + Clone + 'static,
    ) -> Result<String> {
        check_archive_note(note)?;
        let Archive { name, bytes, file } = archive;
        progress(UploadProgress::Preparing);
        let reply = execute(
            self.post("contribute/upload-url")
                .json(&json!({"filename":name,"bytes":bytes,"user_note":note})),
        )
        .await?;
        ensure!(
            reply.status() != StatusCode::NOT_FOUND,
            "Archive submissions are unavailable. Your ZIP was not uploaded."
        );
        let offer: Value = checked(reply)?.json().await?;
        let url = field(&offer, "upload_url")?;
        let submission = id(field(&offer, "submission_id")?)?;
        ensure!(url.starts_with("https://"), "Invalid upload URL");
        // Storage has its own authorization. Its errors say nothing about the
        // user's JTech session, and the signed URL must stay out of diagnostics.
        let stored = execute(
            self.client
                .put(url)
                .header("Content-Type", "application/zip")
                .header(reqwest::header::CONTENT_LENGTH, bytes)
                .timeout(Duration::from_secs(900))
                .body(archive::body(file, bytes, progress.clone())),
        )
        .await
        .context("ZIP transfer interrupted. Nothing was submitted for review.")?;
        ensure!(
            stored.status().is_success(),
            "ZIP storage returned {}. Nothing was submitted for review.",
            stored.status()
        );
        progress(UploadProgress::Submitting);
        let receipt = async {
            let v = request(
                self.post("contribute/finalize")
                    .json(&json!({"submission_id":submission})),
            )
            .await?;
            // Older Workers returned only the status.
            if let Some(id) = v.get("submission_id") {
                ensure!(id.as_str() == Some(submission), "Wrong submission receipt");
            }
            Ok::<_, anyhow::Error>(field(&v, "status")?.to_owned())
        };
        receipt.await.with_context(|| UnconfirmedUpload {
            submission_id: submission.to_owned(),
        })
    }
    /// Submit a public https:// media URL for review (Worker never fetches the URL).
    pub async fn submit_link(&self, url: &str, note: &str) -> Result<String> {
        let url = url.trim();
        ensure!(
            url.starts_with("https://") && url.len() <= 2000,
            "Enter a public https:// link."
        );
        check_archive_note(note)?;
        let v = request(
            self.post("contribute/link")
                .timeout(Duration::from_secs(20))
                .json(&json!({"url": url, "user_note": note.trim()})),
        )
        .await?;
        let sub_id = v["submission_id"].as_str().unwrap_or("");
        Ok(if sub_id.is_empty() {
            "Submitted link for review.".into()
        } else {
            format!("Submitted link for review ({sub_id}).")
        })
    }
    /// List your ZIP and link submissions along with reviewer notes and awards.
    pub async fn submissions(&self) -> Result<Vec<Submission>> {
        let v = request(
            self.get("contribute/submissions")
                .timeout(Duration::from_secs(15)),
        )
        .await?;
        serde_json::from_value(v["submissions"].clone()).context("Could not read submissions list.")
    }
    /// Submit a single appeal note on a rejected submission.
    pub async fn dispute_submission(&self, submission_id: &str, note: &str) -> Result<String> {
        let key = id(submission_id.trim())?;
        let note = note.trim();
        ensure!(
            note.chars().count() >= 4,
            "Enter a brief reason (at least 4 characters)."
        );
        check_archive_note(note)?;
        let v = request(
            self.post(&format!("contribute/submissions/{key}/dispute"))
                .timeout(Duration::from_secs(15))
                .json(&json!({"note": note})),
        )
        .await?;
        Ok(field(&v, "status").unwrap_or("disputed").to_owned())
    }
    /// Read your self-hosted 3Yiddish notification inbox (no external forum key required).
    pub async fn notifications(&self) -> Result<NotificationInbox> {
        let v = request(self.get("notifications").timeout(Duration::from_secs(15))).await?;
        serde_json::from_value(v).context("Could not read notifications.")
    }
    /// Mark one notification (or all when `None`) as read. Returns remaining unread count.
    pub async fn mark_notifications_read(&self, notification_id: Option<&str>) -> Result<u64> {
        let route = match notification_id {
            Some(nid) => format!("notifications/{}/read", id(nid.trim())?),
            None => "notifications/read-all".into(),
        };
        let v = request(self.post(&route).timeout(Duration::from_secs(15))).await?;
        Ok(v["unread_count"].as_u64().unwrap_or(0))
    }
    /// Emit a strictly flat technical diagnostic event when the user opted in.
    /// No-ops without network traffic on protected benchmark/playground machines.
    pub async fn send_diagnostic(&self, event: &DiagnosticEvent) -> Result<()> {
        if self.protected_machine {
            return Ok(());
        }
        let resp = execute(
            self.post("telemetry/diagnostics")
                .timeout(Duration::from_secs(5))
                .json(event),
        )
        .await?;
        if resp.status() == StatusCode::FORBIDDEN || resp.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        ensure!(
            resp.status().is_success(),
            "Diagnostics rejected ({})",
            resp.status()
        );
        Ok(())
    }
    /// Request a short-lived, IP-bound signed download link for the latest local model.
    pub async fn latest_model(&self) -> Result<GatedModel> {
        let v = request(self.get("models/latest").timeout(Duration::from_secs(20))).await?;
        let model: GatedModel =
            serde_json::from_value(v).context("Could not read model download metadata.")?;
        ensure!(
            model.download_url.starts_with("https://"),
            "Invalid model download URL."
        );
        ensure!(
            model.sha256.len() == 64 && model.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid model checksum."
        );
        Ok(model)
    }
    /// Check an existing submission once. Never upload input or create a job here.
    pub async fn job(&self, job: &str) -> Result<Value> {
        let job = job_id(job)?;
        let response = execute(self.get(&format!("jobs/{job}")))
            .await
            .map_err(|_| unconfirmed(Some(job), "Connection interrupted."))?;
        if response.status() == StatusCode::NOT_FOUND {
            bail!("Job not found for this account. Check the job ID.");
        }
        let mut value = paid_result(response, Some(job)).await?;
        if !finished(&value, Some(job))? {
            return Ok(json!({"job_id":job, "status":value["status"]}));
        }
        value["job_id"] = job.into();
        value["status"] = "completed".into();
        Ok(value)
    }
    pub async fn translate(&self, direction: &str, text: &str) -> Result<Value> {
        ensure!(
            matches!(direction, "yi-en" | "en-yi") && !text.trim().is_empty(),
            "Check translation direction and text"
        );
        ensure!(
            text.trim().encode_utf16().count() <= 20_000,
            "Translate up to 20,000 characters at once."
        );
        complete(
            &self.client,
            &self.token,
            self.client
                .post(format!("{API}/v1/transcribe"))
                .json(&json!({"mode":"translate","direction":direction,"text":text})),
            self.queued.as_ref(),
        )
        .await
    }
    /// A billable final must never be replayed automatically after an ambiguous failure.
    pub async fn live_chunk(
        &self,
        name: &str,
        bytes: Vec<u8>,
        speech_en: bool,
        is_final: bool,
        duration_ms: Option<u64>,
    ) -> Result<Value> {
        ensure!(
            !bytes.is_empty() && bytes.len() <= LIVE_LIMIT,
            "Live audio must be nonempty and at most 2 MiB"
        );
        let mut form = multipart::Form::new()
            .text("mode", if speech_en { "speech_en" } else { "stt" })
            .text("final", is_final.to_string());
        if let Some(ms) = duration_ms.or_else(|| wav::duration_ms(&bytes)) {
            form = form.text("duration_ms", ms.to_string());
        }
        let form = form.part(
            "file",
            multipart::Part::bytes(bytes).file_name(name.to_owned()),
        );
        let r = execute(
            self.post("live/chunk")
                .timeout(Duration::from_secs(30))
                .multipart(form),
        )
        .await
        .map_err(|_| unconfirmed(None, "Connection interrupted."))?;
        let value = match paid_result(r, None).await {
            Ok(v) => v,
            Err(e) if matches!(e.downcast_ref::<PaidIssue>(), Some(PaidIssue::SignIn)) => {
                bail!(SessionExpired)
            }
            Err(e) => return Err(e),
        };
        ensure!(
            value["status"] == "completed" && value["text"].is_string(),
            "Incomplete hosted live transcript"
        );
        Ok(value)
    }

    pub async fn transcribe(
        &self,
        name: &str,
        bytes: Vec<u8>,
        english: bool,
        private_note: bool,
    ) -> Result<Value> {
        ensure!(
            !bytes.is_empty() && bytes.len() as u64 <= LIMIT,
            "Choose audio up to 25 MiB"
        );
        let mut form = multipart::Form::new();
        if let Some(ms) = wav::duration_ms(&bytes) {
            form = form.text("duration_ms", ms.to_string());
        }
        let form = form
            .text(
                "private_note",
                (private_note || self.protected_machine).to_string(),
            )
            .text("mode", if english { "speech_en" } else { "stt" })
            .part(
                "file",
                multipart::Part::bytes(bytes).file_name(name.to_owned()),
            );
        complete(
            &self.client,
            &self.token,
            self.client
                .post(format!("{API}/v1/transcribe"))
                .multipart(form),
            self.queued.as_ref(),
        )
        .await
    }
}

/// Longer dictation uses a single Private Note job instead of splitting speech mid-word.
pub async fn dictate_audio(
    host: Option<&Hosted>,
    local: &LocalService,
    bytes: Vec<u8>,
) -> Result<String> {
    let response = match host {
        Some(h) if bytes.len() <= LIVE_LIMIT => {
            h.live_chunk("dictation.wav", bytes, false, true, None)
                .await?
        }
        Some(h) => h.transcribe("dictation.wav", bytes, false, true).await?,
        None => local.audio("dictation.wav", bytes, None, false).await?,
    };
    let text = field(&response, "text")?.trim();
    ensure!(!text.is_empty(), "No speech detected");
    Ok(text.to_owned())
}

pub const ANDROID_CALLBACK: &str = "threeyiddish://auth/callback";
#[cfg(not(target_os = "android"))]
pub mod desktop {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    fn entry(label: &str) -> Result<keyring::Entry> {
        Ok(keyring::Entry::new("org.tripleu.yiddish", label)?)
    }
    pub fn token(label: &str) -> Result<Option<String>> {
        match entry(label)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => bail!("Unlock your system credential store to use JTech Forums login"),
        }
    }
    fn replace_entry(store: &keyring::Entry, previous: &str, next: &str) -> Result<()> {
        ensure!(
            store.get_password()? == previous,
            "Login changed during renewal"
        );
        store.set_password(next)?;
        ensure!(
            store.get_password()? == next,
            "Could not verify renewed login"
        );
        Ok(())
    }
    pub async fn replace(label: &'static str, previous: String, next: String) -> Result<()> {
        tokio::task::spawn_blocking(move || replace_entry(&entry(label)?, &previous, &next)).await?
    }
    #[test]
    fn renewal_does_not_replace_another_login_or_undo_logout() -> Result<()> {
        let store =
            keyring::Entry::new_with_credential(Box::<keyring::mock::MockCredential>::default());
        store.set_password("fixture-a")?;
        replace_entry(&store, "fixture-a", "fixture-b")?;
        assert!(replace_entry(&store, "fixture-a", "stale").is_err());
        assert_eq!(store.get_password()?, "fixture-b");
        store.delete_credential()?;
        assert!(replace_entry(&store, "fixture-b", "stale").is_err());
        assert!(matches!(store.get_password(), Err(keyring::Error::NoEntry)));
        Ok(())
    }
    pub fn forget(label: &str) -> Result<()> {
        Ok(entry(label)?.delete_credential()?)
    }
    /// No Worker exchange or keyring write until the caller accepts this return.
    #[must_use = "finish an accepted sign-in or drop the return to cancel"]
    pub struct BrowserReturn {
        flow: Login,
        code: String,
    }

    fn save_entry(store: &keyring::Entry, token: &str) -> Result<()> {
        store.set_password(token)?;
        ensure!(
            store.get_password()? == token,
            "Could not verify saved login"
        );
        Ok(())
    }
    impl BrowserReturn {
        pub async fn finish(self) -> Result<String> {
            let label = self.flow.platform;
            self.flow
                .finish(&self.code, move |token| async move {
                    tokio::task::spawn_blocking(move || save_entry(&entry(label)?, &token)).await?
                })
                .await
        }
        #[cfg(test)]
        pub(crate) async fn finish_into(
            self,
            store: std::sync::Arc<keyring::Entry>,
        ) -> Result<String> {
            self.flow
                .finish(&self.code, move |token| {
                    let store = store.clone();
                    async move { save_entry(&store, &token) }
                })
                .await
        }
    }

    pub async fn login(label: &'static str) -> Result<BrowserReturn> {
        open_login(label, label == "cli").await
    }
    /// Interactive terminals redirect stderr to a log. Never print a broker URL there.
    pub async fn tui_login() -> Result<BrowserReturn> {
        open_login("cli", false).await
    }
    async fn open_login(label: &'static str, print_link: bool) -> Result<BrowserReturn> {
        open_login_with(label, print_link, |url| {
            webbrowser::open(url).map_err(anyhow::Error::from)
        })
        .await
    }
    pub(crate) async fn open_login_with(
        label: &'static str,
        print_link: bool,
        launch_browser: impl FnOnce(&str) -> Result<()>,
    ) -> Result<BrowserReturn> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let callback = format!("http://{}/callback", listener.local_addr()?);
        let flow = Login::new(label)?;
        let url = flow.url(&callback);
        if launch_browser(&url).is_err() {
            if print_link {
                eprintln!("Open the JTech Forums login link in a browser on this device\n{url}");
            } else {
                bail!("Could not open the browser")
            }
        }
        wait_for_return(listener, flow, callback).await
    }

    async fn wait_for_return(
        listener: tokio::net::TcpListener,
        flow: Login,
        callback: String,
    ) -> Result<BrowserReturn> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let remaining = LOGIN_LIFETIME.saturating_sub(flow.created.elapsed());
        ensure!(!remaining.is_zero(), "Login expired. Start again.");
        tokio::time::timeout(remaining, async {
            loop {
                let (mut stream, addr) = listener.accept().await?;
                if !addr.ip().is_loopback() {
                    continue;
                }
                let mut line = Vec::new();
                let mut reader = BufReader::new((&mut stream).take(4096));
                let read = reader.read_until(b'\n', &mut line);
                if !matches!(tokio::time::timeout(Duration::from_secs(2), read).await, Ok(Ok(_)))
                    || !line.ends_with(b"\n")
                {
                    continue;
                }
                let raw = String::from_utf8_lossy(&line);
                let Some((target, _)) = raw.strip_prefix("GET /callback?").and_then(|s| s.split_once(' ')) else {
                    continue;
                };
                if let Ok(code) = flow.callback(&format!("{callback}?{target}"), &callback) {
                    // Static handoff only. The exchange has not happened yet.
                    let reply = concat!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n",
                        "Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n",
                        "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\n",
                        "Connection: close\r\n\r\n",
                        include_str!("browser-return.html"),
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                    return Ok(BrowserReturn {flow, code});
                }
            }
        }).await.context("Login expired. Start again.")?
    }

    #[test]
    fn browser_return_can_be_cancelled_before_exchange() {
        use tokio::net::{TcpListener, TcpStream};
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let addr = listener.local_addr().unwrap();
                let callback = format!("http://{addr}/callback");
                let flow = Login::new("desktop").unwrap();
                let state = flow.state.clone();
                let task = tokio::spawn(wait_for_return(listener, flow, callback));
                let mut browser = TcpStream::connect(addr).await.unwrap();
                browser
                    .write_all(
                        format!("GET /callback?state={state}&code=fixture HTTP/1.1\r\n\r\n")
                            .as_bytes(),
                    )
                    .await
                    .unwrap();
                let pending = tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(pending.code, "fixture");
                // The same drop occurs when Cancel wins over an already queued browser reply.
                drop(pending);
                // The completed task owned the listener. Check EOF on the original
                // connection, since another test can already own the freed port.
                let mut reply = String::new();
                tokio::time::timeout(Duration::from_secs(2), browser.read_to_string(&mut reply))
                    .await
                    .expect("callback connection remained open")
                    .unwrap();
                assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"));
                assert!(reply.contains("Cache-Control: no-store"));
                assert!(reply.contains("Referrer-Policy: no-referrer"));
                assert!(reply.ends_with(include_str!("browser-return.html")));
                assert!(!reply.contains(&state) && !reply.contains("fixture"));

                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let mut late = Login::new("cli").unwrap();
                late.created -= LOGIN_LIFETIME;
                let callback = format!("http://{}/callback", listener.local_addr().unwrap());
                let link = format!("{callback}?state={}&code=late", late.state);
                assert!(late.callback(&link, &callback).is_err());
                assert!(wait_for_return(listener, late, callback).await.is_err());
            });
    }
}

const LOCAL: &str = "http://127.0.0.1:8793/v1";

/// The CLI may supply its configured service client. Slint defaults to loopback.
/// No access to the hosted credential is needed by this adapter.
#[derive(Clone)]
pub struct LocalService {
    preview: Option<PreviewFeed>,
    client: Client,
    base: String,
}
/// Each snapshot replaces the previous one, even if the UI is busy.
#[derive(Clone, Default)]
pub struct PreviewFeed(std::sync::Arc<std::sync::Mutex<Option<String>>>);
impl PreviewFeed {
    pub fn take(&self) -> Option<String> {
        self.0.lock().unwrap().take()
    }
}

impl LocalService {
    pub fn with_previews(mut self, feed: PreviewFeed) -> Self {
        self.preview = Some(feed);
        self
    }
    async fn completion(&self, request: RequestBuilder) -> Result<Value> {
        let Some(feed) = &self.preview else {
            return Ok(Self::execute(request).await?.json().await?);
        };
        let mut response = Self::execute(request.header("accept", "application/x-ndjson")).await?;
        if !response
            .headers()
            .get("content-type")
            .is_some_and(|h| h == "application/x-ndjson")
        {
            return Ok(response.json().await?);
        }
        let mut line = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            for &byte in &chunk[..] {
                if byte != b'\n' {
                    ensure!(line.len() < 8 * 1024 * 1024, "Progress frame is too large");
                    line.push(byte);
                } else if !line.is_empty() {
                    let mut frame: Value = serde_json::from_slice(&line)?;
                    line.clear();
                    if let Some(error) = frame["error"].as_str() {
                        bail!("{error}");
                    }
                    if frame["result"].is_object() {
                        return Ok(frame["result"].take());
                    }
                    if let Some(text) = frame["preview"].as_str() {
                        *feed.0.lock().unwrap() = Some(text.to_owned());
                    }
                }
            }
        }
        bail!("Connection closed before the final response")
    }

    pub fn new(client: Client, base: &str) -> Self {
        Self {
            client,
            preview: None,
            base: format!("{}/v1", base.trim_end_matches('/')),
        }
    }
    pub fn loopback() -> Result<Self> {
        Ok(Self {
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(600))
                .build()?,
            preview: None,
            base: LOCAL.to_owned(),
        })
    }
    async fn execute(req: RequestBuilder) -> Result<Response> {
        let r = req
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("Check the local 3Yiddish service")?;
        let status = r.status();
        if !status.is_success() {
            let body = r.json::<Value>().await.unwrap_or_default();
            bail!(
                "Service returned {status}: {}",
                body.pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("request failed")
            );
        }
        Ok(r)
    }
    pub async fn status(&self) -> Result<Value> {
        Ok(
            Self::execute(self.client.get(format!("{}/status", self.base)))
                .await?
                .json()
                .await?,
        )
    }
    pub async fn chat(
        &self,
        conversation: &mut Conversation,
        model: Option<&str>,
        input: &str,
    ) -> Result<Value> {
        let messages = conversation.attempt(input)?;
        let request = self
            .client
            .post(format!("{}/chat/completions", self.base))
            .json(&json!({"model":model,"messages":messages}));
        let response = self.completion(request).await?;
        let reply = answer(&response)?;
        conversation.messages = messages;
        conversation
            .messages
            .push(json!({"role":"assistant","content":reply}));
        Ok(response)
    }
    pub async fn audio(
        &self,
        name: &str,
        data: Vec<u8>,
        model: Option<&str>,
        reply: bool,
    ) -> Result<Value> {
        ensure!(
            !data.is_empty() && data.len() as u64 <= LIMIT,
            "Choose audio up to 25 MiB"
        );
        let mut form = multipart::Form::new().part(
            "file",
            multipart::Part::bytes(data).file_name(name.to_owned()),
        );
        if let Some(m) = model {
            form = form.text("model", m.to_owned())
        }
        let route = if reply { "chat" } else { "transcriptions" };
        let req = self
            .client
            .post(format!("{}/audio/{route}", self.base))
            .multipart(form);
        self.completion(req).await
    }
    pub async fn knowledge(&self, query: &str) -> Result<Value> {
        ensure!(!query.trim().is_empty(), "Enter a search phrase");
        let req = self
            .client
            .get(format!("{}/knowledge/search", self.base))
            .query(&[("q", query)]);
        Ok(Self::execute(req).await?.json().await?)
    }
    pub async fn speak(&self, text: &str) -> Result<Vec<u8>> {
        ensure!(!text.trim().is_empty(), "Enter text to read aloud");
        let req = self
            .client
            .post(format!("{}/audio/speech", self.base))
            .json(&json!({"input":text,"voice":"default","response_format":"wav"}));
        let mut response = Self::execute(req).await?;
        let mut bytes = Vec::new();
        while let Some(data) = response.chunk().await? {
            ensure!(
                bytes.len() + data.len() <= LIMIT as usize,
                "Speak response exceeds 25 MiB"
            );
            bytes.extend_from_slice(&data);
        }
        ensure!(
            bytes.len() >= 44 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE",
            "Service returned invalid WAV audio"
        );
        Ok(bytes)
    }
}

pub fn answer(response: &Value) -> Result<&str> {
    response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .context("Missing reply from the local chat service")
}
#[derive(Clone, Default)]
pub struct Conversation {
    messages: Vec<Value>,
}
impl Conversation {
    /// Restore only completed pairs. Drafts and interrupted requests are not context.
    pub fn from_pairs<'a>(turns: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut messages = Vec::new();
        for (user, reply) in turns {
            if !user.trim().is_empty() && !reply.trim().is_empty() {
                messages.push(json!({"role":"user","content":user}));
                messages.push(json!({"role":"assistant","content":reply}));
            }
        }
        Self { messages }
    }
    // Keep complete pairs within the service's message and character limits.
    fn attempt(&self, input: &str) -> Result<Vec<Value>> {
        let mut left = 16000usize
            .checked_sub(input.chars().count())
            .context("Message exceeds 16000 characters")?;
        ensure!(!input.trim().is_empty(), "Enter a message");
        let mut start = self.messages.len();
        for pair in self.messages.rchunks_exact(2).take(11) {
            let count = pair
                .iter()
                .map(|v| v["content"].as_str().unwrap_or_default().chars().count())
                .sum::<usize>();
            if count > left {
                break;
            }
            left -= count;
            start -= 2;
        }
        let mut next = self.messages[start..].to_vec();
        next.push(json!({"role":"user","content":input}));
        Ok(next)
    }
}

pub async fn local_engine(service: &LocalService, change: Option<&str>) -> Result<String> {
    let c = &service.client;
    if let Some(mode) = change {
        ensure!(matches!(mode, "cpu" | "gpu"), "Choose CPU or GPU");
        c.post(format!("{}/compute", service.base))
            .json(&json!({"mode":mode}))
            .send()
            .await?
            .error_for_status()
            .context("Compute switch failed. Check GPU availability.")?;
    }
    let v = service.status().await?;
    let mode = field(&v["compute"], "mode")?;
    let engine = field(&v["components"]["transcribe"], "status")?;
    Ok(format!(
        "3Yiddish {} · {} · {engine}",
        field(&v, "version")?,
        mode.to_uppercase()
    ))
}

/// Existing optional 3yiddish serve protocol. No Worker token on loopback.
pub async fn local(
    service: &LocalService,
    audio: Option<(String, Vec<u8>)>,
    text: &str,
    direction: &str,
) -> Result<String> {
    let req = if let Some((name, data)) = audio {
        return Ok(field(&service.audio(&name, data, None, false).await?, "text")?.to_owned());
    } else {
        ensure!(
            matches!(direction, "yi-en" | "en-yi"),
            "Invalid translation mode"
        );
        service
            .client
            .post(format!("{}/translate", service.base))
            .json(&json!({"text":text,"direction":direction}))
    };
    let value: Value = LocalService::execute(req).await?.json().await?;
    Ok(value["text"]
        .as_str()
        .context("Missing text in local response")?
        .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chat_keeps_complete_recent_pairs() {
        let mut chat = Conversation::default();
        for i in 0..13 {
            chat.messages
                .push(json!({"role":"user","content":i.to_string()}));
            chat.messages
                .push(json!({"role":"assistant","content":"answer"}));
        }
        let recent = chat.attempt("hello").unwrap();
        assert_eq!(recent.len(), 23);
        assert_eq!(recent[0]["content"], "2");
        assert_eq!(chat.attempt(&"א".repeat(16000)).unwrap().len(), 1);
        assert!(chat.attempt(&"א".repeat(16001)).is_err());
    }
    #[test]
    fn android_browser_return_keeps_binding_and_original_expiry() {
        let flow = Login::new("android").unwrap();
        let saved = flow.android_checkpoint().unwrap();
        let restored = Login::resume_android(&saved).unwrap();
        assert_eq!(flow.url(ANDROID_CALLBACK), restored.url(ANDROID_CALLBACK));
        assert!(
            restored
                .callback(
                    &format!("{ANDROID_CALLBACK}?code=fixture&state={}", flow.state),
                    ANDROID_CALLBACK
                )
                .is_ok()
        );
        // Simulate a suspended device with almost no process clock advance.
        let mut asleep = restored;
        asleep.issued -= LOGIN_LIFETIME;
        assert!(asleep.expired());
        assert!(asleep.android_checkpoint().is_err());
        assert!(
            asleep
                .callback(
                    &format!("{ANDROID_CALLBACK}?code=fixture&state={}", flow.state),
                    ANDROID_CALLBACK
                )
                .is_err()
        );
        let mut expired: Value = serde_json::from_str(&saved).unwrap();
        for time in [0, u64::MAX] {
            expired["issued"] = json!(time);
            assert!(Login::resume_android(&expired.to_string()).is_err());
        }
        assert!(Login::new("desktop").unwrap().android_checkpoint().is_err());
    }

    #[test]
    fn broker_binds_device_and_return_address() {
        let flow = Login::new("android").unwrap();
        let link = format!("{ANDROID_CALLBACK}?code=once&state={}", flow.state);
        assert_eq!(flow.callback(&link, ANDROID_CALLBACK).unwrap(), "once");
        assert!(
            Login::new("android")
                .unwrap()
                .callback(&link, ANDROID_CALLBACK)
                .is_err()
        );
        assert!(
            flow.callback(&link, "http://127.0.0.1:1234/callback")
                .is_err()
        );
        assert!(
            flow.callback(&(link + "&code=twice"), ANDROID_CALLBACK)
                .is_err()
        );
        assert!(!flow.url(ANDROID_CALLBACK).contains(&flow.verifier));
    }
}

#[test]
fn incremental_audio_requires_a_final_result_and_accepts_legacy_json() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for (mime, body) in [
            (
                "x-ndjson",
                "{\"preview\":\"א\"}\n{\"preview\":\"אַ גוטן\"}\n{\"result\":{\"text\":\"אַ גוטן טאָג\"}}\n",
            ),
            ("x-ndjson", "{\"preview\":\"partial\"}\n"),
            ("json", "{\"text\":\"legacy\"}"),
        ] {
            let (mut socket, _) = listener.accept().unwrap();
            let mut data = Vec::new();
            let mut buf = [0; 1024];
            loop {
                let n = socket.read(&mut buf).unwrap();
                assert!(n > 0);
                data.extend_from_slice(&buf[..n]);
                let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let headers = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
                assert!(headers.contains("accept: application/x-ndjson"));
                let len: usize = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if data.len() >= end + 4 + len {
                    break;
                }
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/{mime}\r\nConnection: close\r\n\r\n{body}").unwrap();
        }
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let feed = PreviewFeed::default();
            let service = LocalService::new(Client::builder().no_proxy().build().unwrap(), &base)
                .with_previews(feed.clone());
            let send = || service.audio("test.wav", vec![1], None, false);
            assert_eq!(send().await.unwrap()["text"], "אַ גוטן טאָג");
            assert_eq!(feed.take().as_deref(), Some("אַ גוטן"));
            assert!(send().await.is_err());
            assert_eq!(send().await.unwrap()["text"], "legacy");
        });
    server.join().unwrap();
}

#[test]
fn resolve_for_uses_majority_script_letters() {
    use Operation::*;
    for (text, want) in [
        ("I need the עירוב times tonight", TextYiddish),
        ("מיר גייען צום meeting היינט", TextEnglish),
        ("שלום", TextEnglish),
        ("hello", TextYiddish),
        ("", TextEnglish),
        ("   ", TextEnglish),
        ("12345!!!", TextEnglish),
        ("שלום test", TextEnglish),
        ("שָׁלוֹם test", TextEnglish),
        ("אָבֿ hello", TextYiddish),
        ("שלום 1234567890", TextEnglish),
        ("hello 1234567890", TextYiddish),
    ] {
        assert_eq!(
            Operation::resolve_for("Transcribe", false, text),
            want,
            "text={text:?}"
        );
    }
    assert_eq!(
        Operation::resolve_for("English to Yiddish", false, "שלום"),
        TextYiddish
    );
    assert_eq!(
        Operation::resolve_for("Yiddish to English", false, "hello"),
        TextEnglish
    );
    assert_eq!(
        Operation::resolve_for("Transcribe", true, "hello"),
        Transcribe
    );
}
