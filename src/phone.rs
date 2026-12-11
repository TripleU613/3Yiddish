//! The playground's phone page: record a phrase on the phone, read our draft, mark what is
//! wrong. Off until the app pairs a phone, and only where the playground is switched on.
//!
//! The page is served by a listener of its own that knows nothing but the playground. Every
//! address on it starts with an unguessable code (the one in the pairing link); anything else
//! gets an empty "not found". Phone browsers give the microphone only to a secure page, so
//! the link goes over Tailscale HTTPS when this computer has it; otherwise it is plain HTTP
//! on the private network and the page records with the phone's own recorder instead.
mod gateway;
mod tailscale;

pub use gateway::gateway;
pub(crate) use gateway::relay;

use crate::{
    freebench::{self, Store},
    service::App,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(super) const AUDIO_LIMIT: usize = 25 * 1024 * 1024;
/// The phone page's own port on this computer, and the Tailscale HTTPS port in front of it.
const PORT: u16 = 8796;
const HTTPS_PORT: u16 = 8443;

/// Is the playground open here: switched on by its owner (`3yiddish playground on`), or by
/// someone who accepted the Contribute explanation in the app (its current text: an earlier
/// one is shown the new one first, and their takes wait for them)?
pub fn playground() -> bool {
    owner() || accepted(&crate::paths::contribute_accepted())
}
/// The number of the Contribute explanation's text; raise it when what a contributor agrees
/// to changes. 2: accepting also switches on sharing (`share`).
pub const CONSENT: &str = "2";
pub fn accepted(file: &std::path::Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|text| text.trim() == CONSENT)
}

/// The owner's own set (`3yiddish playground on`): a fixed number of takes, kept apart from
/// what contributors record.
pub fn owner() -> bool {
    crate::paths::playground_marker().exists()
}

#[derive(Clone)]
pub struct PairHub {
    pub(super) state: Arc<Mutex<Hub>>,
    /// One change to the free bench at a time.
    pub(super) store: Arc<tokio::sync::Mutex<()>>,
    /// Where the takes are kept.
    folder: Arc<std::path::PathBuf>,
    /// Demo mode (THREE_YIDDISH_DEMO): canned drafts in a throwaway folder, never the real set.
    pub(super) demo: bool,
    /// Tests switch the playground on without the marker file.
    on: Option<bool>,
    /// How many takes make the set; 0 for a contributor, who just records as many as he likes.
    pub(super) goal: usize,
}
impl Default for PairHub {
    fn default() -> Self {
        if std::env::var_os("THREE_YIDDISH_DEMO").is_some() {
            let folder = std::env::temp_dir().join(format!("3yiddish-demo-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let mut hub = Self::at(folder).demo();
            if !owner() {
                hub.goal = 0;
            }
            hub.seed_demo();
            return hub;
        }
        if owner() {
            return Self::at(crate::paths::free_bench());
        }
        let mut hub = Self::at(crate::paths::contributions());
        hub.goal = 0;
        hub
    }
}
#[derive(Default)]
pub(super) struct Hub {
    open: Option<Open>,
    /// When the phone last asked for anything.
    pub(super) seen: Option<Instant>,
    /// The idea on the Record screen (a line of `IDEAS`), the same on the phone and in the app.
    idea: Option<usize>,
}

/// Everyday prompts for the Record screen, one per line (`#` starts a comment).
const IDEAS: &str = include_str!("../assets/phone/ideas.txt");
fn ideas() -> Vec<&'static str> {
    IDEAS
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}
/// Demo mode's drafts: the app's own demo lines, so nothing here passes for a real one.
pub(super) const DEMO_DRAFTS: [&str; 3] = [
    "א גוטן טאג, וואס מאכט איר?",
    "דאס איז א פרובע פון דעם עקראן, נישט קיין אמת'ע איבערשרייבונג.",
    "ווען מען רעדט אריין אין מיקראפאן, שרייבט עס זיך אויס דא אויף דער רעכטער זייט, שורה נאך שורה.",
];
/// A pairing that is live: the page is being served at `url`.
struct Open {
    url: String,
    /// `tailscale-https`, `tailscale-http` or `lan-http`.
    transport: &'static str,
    /// What the owner can do for a secure link, when this one is not.
    hint: String,
    /// The Tailscale HTTPS port this pairing set up, to take down again.
    https_port: Option<u16>,
    stop: tokio::sync::oneshot::Sender<()>,
}

#[derive(Debug)]
pub struct PairError(StatusCode, String);
impl IntoResponse for PairError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"error":{"message":self.1,"type":"phone_pair_error"}})),
        )
            .into_response()
    }
}
pub(super) type Result<T> = std::result::Result<T, PairError>;
pub(super) fn fail(code: StatusCode, message: impl Into<String>) -> PairError {
    PairError(code, message.into())
}
pub(super) fn broken(error: impl std::fmt::Display) -> PairError {
    fail(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

/// The code in the pairing link: made once and kept (owner-only file), so the same link
/// keeps working across Refresh and restarts. Unpair deletes it; the next pairing makes a
/// new one and the old link is dead.
fn code() -> anyhow::Result<String> {
    use std::io::Write;
    let path = crate::paths::pair_code();
    if let Ok(code) = std::fs::read_to_string(&path)
        && code.len() == CODE_LENGTH
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Ok(code);
    }
    let code = new_code(uuid::Uuid::new_v4().as_u128());
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&path)?.write_all(code.as_bytes())?;
    Ok(code)
}
/// Twenty capital letters and digits (over a hundred random bits). Capitals, because a QR
/// code of capitals and digits alone is small enough to show in a terminal.
const CODE_LENGTH: usize = 20;
fn new_code(mut random: u128) -> String {
    (0..CODE_LENGTH)
        .map(|_| {
            let digit = (random % 36) as u8;
            random /= 36;
            char::from(if digit < 10 {
                b'0' + digit
            } else {
                b'A' + digit - 10
            })
        })
        .collect()
}

/// A Tailscale entry left behind by a run that ended without tidying up (a closed window, a
/// crash) is taken down. Called when the service starts, before anything can pair.
pub fn reconcile() {
    let record = crate::paths::pair_serve();
    if let Ok(port) = std::fs::read_to_string(&record) {
        if let Ok(port) = port.trim().parse() {
            tailscale::unserve(port);
        }
        let _ = std::fs::remove_file(record);
    }
}

/// Unpair from the command line (`3yiddish playground off`): the link dies with its code.
pub fn forget() {
    reconcile();
    let _ = std::fs::remove_file(crate::paths::pair_code());
}

impl PairHub {
    /// A hub that keeps its takes in `folder`.
    pub fn at(folder: impl Into<std::path::PathBuf>) -> Self {
        Self {
            state: Default::default(),
            store: Default::default(),
            folder: Arc::new(folder.into()),
            demo: false,
            on: None,
            goal: freebench::GOAL,
        }
    }
    /// The same hub with the playground switched on whatever the marker file says (tests).
    pub fn switched_on(mut self) -> Self {
        self.on = Some(true);
        self
    }
    /// The same hub in demo mode: canned drafts, nothing is sent to a model.
    pub fn demo(mut self) -> Self {
        self.demo = true;
        self
    }
    fn on(&self) -> bool {
        self.on.unwrap_or_else(playground)
    }
    pub(super) fn takes(&self) -> Store {
        Store::new(self.folder.as_ref())
    }
    /// Demo mode starts with one take fixed and one to review, so every screen can be judged
    /// at a glance. The sound is quiet and made up: there is nothing to hear.
    fn seed_demo(&self) {
        let store = self.takes();
        let pcm: Vec<f32> = (0..16_000 * 3)
            .map(|i| (i as f32 / 23.0).sin() * (i as f32 / 4000.0).sin() * 0.02)
            .collect();
        let model = json!({"name": "demo", "engine": "demo"});
        let _ = store.add(&pcm, DEMO_DRAFTS[1], model.clone());
        let _ = store.review(
            1,
            freebench::Review {
                marks: vec![freebench::Mark {
                    start: 6,
                    end: 7,
                    heard: String::new(),
                    right: Some("עקראן".into()),
                    reason: "wrong".into(),
                    note: String::new(),
                }],
                typed: None,
                toss: false,
            },
        );
        let _ = store.add(&pcm, DEMO_DRAFTS[2], model);
    }
    /// The idea now on the Record screen; one is picked when there is none yet.
    pub(super) fn idea(&self) -> &'static str {
        let ideas = ideas();
        if ideas.is_empty() {
            return "";
        }
        let mut hub = self.state.lock().expect("pair hub mutex poisoned");
        let at = *hub
            .idea
            .get_or_insert_with(|| (uuid::Uuid::new_v4().as_u128() % ideas.len() as u128) as usize);
        ideas[at % ideas.len()]
    }
    /// Another idea, never the same one twice in a row; both screens show it from now on.
    pub(super) fn next_idea(&self) -> &'static str {
        let count = ideas().len();
        if count > 1 {
            let mut hub = self.state.lock().expect("pair hub mutex poisoned");
            let step = 1 + (uuid::Uuid::new_v4().as_u128() % (count as u128 - 1)) as usize;
            hub.idea = Some(hub.idea.map_or(step, |now| now + step) % count);
        }
        self.idea()
    }
    fn snapshot(&self) -> Value {
        let hub = self.state.lock().expect("pair hub mutex poisoned");
        let (takes, all) = self.takes().count();
        let mut value = json!({
            "playground": playground(),
            "active": hub.open.is_some(),
            "connected": hub.open.is_some()
                && hub.seen.is_some_and(|at| at.elapsed() < Duration::from_secs(12)),
            "takes": takes,
            "all": all,
            "goal": self.goal,
        });
        if let Some(open) = &hub.open {
            value["url"] = json!(open.url);
            value["transport"] = json!(open.transport);
            value["secure"] = json!(open.transport == "tailscale-https");
            value["hint"] = json!(open.hint);
        }
        value
    }

    /// Start serving the phone page and say where. Already paired: the same answer again.
    async fn open(&self, app: &App) -> Result<Value> {
        if !playground() {
            return Err(fail(StatusCode::NOT_FOUND, "The playground is off"));
        }
        if self
            .state
            .lock()
            .expect("pair hub mutex poisoned")
            .open
            .is_some()
        {
            return Ok(self.snapshot());
        }
        let code = code().map_err(broken)?;
        let phone = app.config.phone.clone().unwrap_or_default();
        let (port, https) = (
            phone.port.unwrap_or(PORT),
            phone.https_port.unwrap_or(HTTPS_PORT),
        );
        let node = tokio::task::spawn_blocking(tailscale::node)
            .await
            .map_err(broken)?;
        let bind = |ip: IpAddr| async move {
            tokio::net::TcpListener::bind(SocketAddr::new(ip, port))
                .await
                .map_err(|e| {
                    fail(
                        StatusCode::SERVICE_UNAVAILABLE,
                        format!("Cannot open port {port} for the phone: {e}"),
                    )
                })
        };
        let local = IpAddr::from([127, 0, 0, 1]);
        let (listener, origin, transport, hint, https_port) = match node {
            // Tailscale HTTPS in front of a listener nothing else can reach.
            Some(node) if node.certificates => {
                let listener = bind(local).await?;
                match tokio::task::spawn_blocking(move || tailscale::serve(https, port))
                    .await
                    .map_err(broken)?
                {
                    Ok(()) => {
                        let _ = std::fs::write(crate::paths::pair_serve(), https.to_string());
                        let origin = if https == 443 {
                            format!("https://{}", node.name)
                        } else {
                            format!("https://{}:{https}", node.name)
                        };
                        (listener, origin, "tailscale-https", String::new(), Some(https))
                    }
                    Err(hint) => {
                        drop(listener);
                        (
                            bind(node.ip).await?,
                            format!("http://{}:{port}", node.ip),
                            "tailscale-http",
                            hint,
                            None,
                        )
                    }
                }
            }
            Some(node) => (
                bind(node.ip).await?,
                format!("http://{}:{port}", node.ip),
                "tailscale-http",
                "For a secure link, switch on HTTPS Certificates for your tailnet\n(Tailscale admin console, DNS page), then pair again.".to_owned(),
                None,
            ),
            None => {
                let ip = tailscale::lan_address().ok_or_else(|| {
                    fail(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "This computer is not on a network the phone can reach",
                    )
                })?;
                (
                    bind(ip).await?,
                    format!("http://{ip}:{port}"),
                    "lan-http",
                    String::new(),
                    None,
                )
            }
        };
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let page = gateway(app.clone(), &code);
        tokio::spawn(async move {
            let served = axum::serve(listener, page)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await;
            if let Err(error) = served {
                eprintln!("Phone page stopped: {error}");
            }
        });
        let mut hub = self.state.lock().expect("pair hub mutex poisoned");
        hub.seen = None;
        hub.open = Some(Open {
            url: format!("{origin}/{code}/"),
            transport,
            hint,
            https_port,
            stop,
        });
        drop(hub);
        Ok(self.snapshot())
    }

    /// The service is stopping: the page goes, the link's code stays for next time.
    pub async fn shutdown(&self) {
        self.close(false).await;
    }
    /// Stop serving the page. `forget` also throws the link's code away (Unpair); without it
    /// the same link works again the next time the app pairs (quitting the app).
    async fn close(&self, forget: bool) -> Value {
        let open = self
            .state
            .lock()
            .expect("pair hub mutex poisoned")
            .open
            .take();
        if let Some(open) = open {
            let _ = open.stop.send(());
            if let Some(port) = open.https_port {
                let _ = tokio::task::spawn_blocking(move || tailscale::unserve(port)).await;
                let _ = std::fs::remove_file(crate::paths::pair_serve());
            }
        }
        if forget {
            let _ = std::fs::remove_file(crate::paths::pair_code());
        }
        self.snapshot()
    }
}

#[derive(Deserialize)]
struct Closing {
    /// Keep the link's code for next time.
    #[serde(default)]
    keep: bool,
}
/// While the playground is off its addresses on the service do not exist.
async fn switched_on(State(app): State<App>, request: Request, next: Next) -> Response {
    if app.phone.on() {
        next.run(request).await
    } else {
        fail(StatusCode::NOT_FOUND, "The playground is off").into_response()
    }
}
/// The app's side, on the service's own (local) address: pair, look, unpair; and the
/// playground itself, through the very handlers the phone's page uses, so the takes have one
/// writer. These requests do not count as the phone being there.
pub fn controller(app: App) -> Router<App> {
    let playground = Router::new()
        .route("/v1/playground/state", get(gateway::state))
        .route(
            "/v1/playground/takes",
            post(gateway::upload).layer(DefaultBodyLimit::max(AUDIO_LIMIT)),
        )
        .route(
            "/v1/playground/takes/{n}",
            post(gateway::review).delete(gateway::remove),
        )
        .route("/v1/playground/audio/{n}", get(gateway::audio))
        .route("/v1/playground/idea", post(gateway::another_idea))
        .route("/v1/playground/send", post(gateway::send))
        .route_layer(middleware::from_fn_with_state(app, switched_on));
    Router::new().merge(playground).route(
        "/v1/pair",
        get(|State(app): State<App>| async move { Json(app.phone.snapshot()) })
            .post(|State(app): State<App>| async move { app.phone.open(&app).await.map(Json) })
            .delete(
                |State(app): State<App>, Query(closing): Query<Closing>| async move {
                    Json(app.phone.close(!closing.keep).await)
                },
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn call(
        page: &Router,
        method: &str,
        path: &str,
        body: Vec<u8>,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body))
            .unwrap();
        let response = page.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes().to_vec();
        (parts.status, parts.headers, bytes)
    }

    /// The page answers only under its code, and its few requests keep the free bench.
    #[tokio::test]
    async fn the_page_lives_under_its_code_and_keeps_the_takes() {
        let folder = std::env::temp_dir().join(format!("3y-phone-{}", uuid::Uuid::new_v4()));
        let config = crate::config::Config::load_or_default(std::path::Path::new(
            "/nonexistent/config.toml",
        ))
        .unwrap();
        let mut app = App::new(config).unwrap();
        app.phone = PairHub::at(&folder);
        let code = "0123456789ABCDEFGHIJ";
        let page = gateway(app.clone(), code);
        // Without the code there is nothing: no page, no script, no data.
        for path in [
            "/",
            "/app.js",
            "/api/state",
            "/0123456789ABCDEFGHII/",
            "/0123456789ABCDEFGHIJ0/api/state",
            "/0123456789abcdefghij/",
        ] {
            let (status, _, body) = call(&page, "GET", path, vec![]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
            assert!(body.is_empty(), "{path}");
        }
        assert!(app.phone.state.lock().unwrap().seen.is_none());
        let (status, headers, _) = call(&page, "GET", &format!("/{code}"), vec![]).await;
        assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
        assert_eq!(headers["location"], format!("/{code}/").as_str());
        let (status, headers, body) = call(&page, "GET", &format!("/{code}/"), vec![]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            String::from_utf8(body)
                .unwrap()
                .contains("3Yiddish playground")
        );
        assert!(
            headers["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("script-src 'self'")
        );
        assert_eq!(headers["cache-control"], "no-store");
        assert!(app.phone.state.lock().unwrap().seen.is_some());
        for file in ["app.js", "recorder.js", "style.css"] {
            let (status, _, body) = call(&page, "GET", &format!("/{code}/{file}"), vec![]).await;
            assert!(status == StatusCode::OK && body.len() > 200, "{file}");
        }
        let api = |path: &str| format!("/{code}/api/{path}");
        let json = |body: &[u8]| serde_json::from_slice::<Value>(body).unwrap();
        let (_, _, body) = call(&page, "GET", &api("state"), vec![]).await;
        assert_eq!(json(&body)["items"], json!([]));
        assert_eq!(json(&body)["goal"], 100);
        // Something that is not a recording is turned away before any model is asked.
        let (status, _, body) = call(&page, "POST", &api("takes"), b"not audio".to_vec()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            json(&body)["error"]["message"]
                .as_str()
                .unwrap()
                .contains("format")
        );
        // A take (put there as an upload would) is shown with its words, reviewed and removed.
        app.phone
            .takes()
            .add(
                &[0.2; 16_000],
                "איינס צוויי דריי",
                json!({"name": "test", "engine": "cpu"}),
            )
            .unwrap();
        let (_, _, body) = call(&page, "GET", &api("state"), vec![]).await;
        assert_eq!(
            json(&body)["items"][0]["words"],
            json!(["איינס", "צוויי", "דריי"])
        );
        assert_eq!(json(&body)["items"][0]["status"], "pending");
        let review = json!({"marks": [{"start": 1, "end": 2, "right": "פיר", "reason": "wrong", "note": ""}], "typed": null, "toss": false});
        let (status, _, body) = call(
            &page,
            "POST",
            &api("takes/1"),
            review.to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["final"], "איינס פיר דריי");
        assert_eq!(json(&body)["status"], "fixed");
        assert_eq!(json(&body)["held_out"], true);
        let bad = json!({"marks": [{"start": 2, "end": 9, "right": "x", "reason": "wrong"}]});
        let (status, _, _) =
            call(&page, "POST", &api("takes/1"), bad.to_string().into_bytes()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // Anything bigger than a review has no business here.
        let (status, _, _) = call(&page, "POST", &api("takes/1"), vec![b' '; 300 * 1024]).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        let (status, headers, body) = call(&page, "GET", &api("audio/1"), vec![]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "audio/wav");
        assert_eq!(&body[..4], b"RIFF");
        assert_eq!(app.phone.snapshot()["takes"], 1);
        let (status, _, _) = call(&page, "DELETE", &api("takes/1"), vec![]).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = call(&page, "GET", &api("audio/1"), vec![]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = call(&page, "GET", &api("audio/..%2f..%2fx"), vec![]).await;
        assert_ne!(status, StatusCode::OK);
        // Not paired, as the app sees it; and pairing is refused where the playground is off.
        assert_eq!(app.phone.snapshot()["active"], false);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn pairing_codes_are_long_and_fit_a_small_qr_code() {
        let code = new_code(uuid::Uuid::new_v4().as_u128());
        assert_eq!(code.len(), CODE_LENGTH);
        assert!(
            code.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        );
        assert_ne!(code, new_code(uuid::Uuid::new_v4().as_u128()));
        assert_eq!(new_code(0), "0".repeat(CODE_LENGTH));
        assert_eq!(&new_code(35 + 36 * 10)[..2], "ZA");
    }
    /// A command that prints, then hangs with something else holding its output open, is cut
    /// off at the deadline and what it printed is still read.
    #[cfg(unix)]
    #[test]
    fn a_command_that_hangs_is_cut_off_and_still_heard() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("3y-ts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let script = folder.join("tailscale");
        std::fs::write(
            &script,
            "#!/bin/sh\necho visit https://login.tailscale.com/f/serve?node=x\nsleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Only this test sets the variable, and only it runs the command.
        unsafe { std::env::set_var("THREE_YIDDISH_TAILSCALE", &script) };
        let started = Instant::now();
        let (ok, said) = tailscale::run(&["serve"], Duration::from_millis(400)).unwrap();
        unsafe { std::env::remove_var("THREE_YIDDISH_TAILSCALE") };
        assert!(!ok && started.elapsed() < Duration::from_secs(5));
        assert!(tailscale::advice(&said).ends_with("https://login.tailscale.com/f/serve?node=x"));
        std::fs::remove_dir_all(folder).unwrap();
    }
    #[test]
    fn a_tailscale_port_in_other_use_is_left_alone() {
        let ours = "http://127.0.0.1:8796";
        let status = |proxy: &str| {
            json!({"TCP": {"8443": {"HTTPS": true}}, "Web": {"work.example.ts.net:8443": {"Handlers": {"/": {"Proxy": proxy}}}}}).to_string()
        };
        assert!(!tailscale::taken("{}", 8443, ours));
        assert!(!tailscale::taken("", 8443, ours));
        assert!(!tailscale::taken(&status(ours), 8443, ours));
        assert!(tailscale::taken(
            &status("http://127.0.0.1:3000"),
            8443,
            ours
        ));
        assert!(!tailscale::taken(
            &status("http://127.0.0.1:3000"),
            8444,
            ours
        ));
        // A port forwarded as plain TCP, with no web handler at all.
        assert!(tailscale::taken(
            r#"{"TCP": {"8443": {"TCPForward": "127.0.0.1:22"}}}"#,
            8443,
            ours
        ));
    }
    #[test]
    fn tailscale_refusals_become_one_thing_to_do() {
        let denied = "Access denied: serve config denied\n\nUse 'sudo tailscale serve --bg --https=8443 http://127.0.0.1:8796'\nTo not require root, use 'sudo tailscale set --operator=$USER' once.";
        let advice = tailscale::advice(denied);
        assert!(advice.contains("sudo tailscale set --operator="));
        assert!(!advice.contains("$USER") || std::env::var("USER").is_err());
        let off = "Serve is not enabled on your tailnet.\nTo enable, visit:\n\n         https://login.tailscale.com/f/serve?node=abc\n";
        assert!(tailscale::advice(off).ends_with("https://login.tailscale.com/f/serve?node=abc"));
        assert!(
            tailscale::advice("\n  something else broke\nmore").ends_with("something else broke")
        );
    }
}
