use super::{AUDIO_LIMIT, DEMO_DRAFTS, Result, broken, fail};
use crate::{freebench, service::App};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// A take as the page gets it: the stored fields plus the draft split into words.
fn shown(take: &freebench::Take) -> Value {
    let mut value = serde_json::to_value(take).unwrap_or_default();
    value["words"] = json!(freebench::words(&take.draft));
    value
}

pub(super) async fn state(State(app): State<App>) -> Result<Json<Value>> {
    let _guard = app.phone.store.lock().await;
    let takes = app.phone.takes().load().map_err(broken)?;
    Ok(Json(json!({
        "goal": app.phone.goal,
        "reasons": freebench::REASONS,
        "items": takes.iter().map(shown).collect::<Vec<_>>(),
        "idea": app.phone.idea(),
        "demo": app.phone.demo,
        // A contributor's takes can be sent; the owner's own set never is.
        "can_send": app.phone.goal == 0,
        "name": std::fs::read_to_string(crate::paths::contributor_name()).unwrap_or_default().trim(),
    })))
}

/// Where contributors' takes go: a small relay that hands them to the project's dataset for
/// review. `$THREE_YIDDISH_RELAY` names another one (tests).
pub(crate) fn relay() -> String {
    std::env::var("THREE_YIDDISH_RELAY")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| RELAY.to_owned())
        .trim_end_matches('/')
        .to_owned()
}
const RELAY: &str = "https://3yiddish.tripleu.org";
/// The most takes in one request to the relay; a Send makes as many requests as it takes.
const SEND_MOST: usize = 20;
/// The most requests one Send makes (the rest go with the next Send).
const SEND_ROUNDS: usize = 10;

#[derive(Deserialize)]
pub(super) struct Sending {
    name: String,
}

/// Send: the contributor's reviewed takes that were not sent yet go to the relay, under the
/// name given. Only what he pressed Send for, and never the owner's own set.
pub(super) async fn send(
    State(app): State<App>,
    Json(sending): Json<Sending>,
) -> Result<Json<Value>> {
    if app.phone.goal != 0 {
        return Err(fail(StatusCode::FORBIDDEN, "This set is not sent anywhere"));
    }
    if app.phone.demo && std::env::var_os("THREE_YIDDISH_RELAY").is_none() {
        return Err(fail(StatusCode::FORBIDDEN, "Demo mode: nothing is sent"));
    }
    let name: String = sending
        .name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() || name.chars().count() > 40 {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "Give a name, up to 40 letters (any name will do)",
        ));
    }
    let _ = std::fs::write(crate::paths::contributor_name(), &name);
    // The relay may be waking up: its first answer can take a while.
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(broken)?;
    let mut sent = 0;
    for round in 0..SEND_ROUNDS {
        let takes = {
            let _guard = app.phone.store.lock().await;
            let mut takes = app.phone.takes().unsent().map_err(broken)?;
            takes.truncate(SEND_MOST);
            takes
        };
        if takes.is_empty() {
            break;
        }
        match send_round(&app, &client, &name, &takes).await {
            Ok(place) => {
                let done: Vec<(u32, String)> =
                    takes.iter().map(|t| (t.n, t.updated.clone())).collect();
                let _guard = app.phone.store.lock().await;
                app.phone.takes().mark_sent(&done, &place).map_err(broken)?;
                sent += takes.len();
            }
            // What went before this round stays sent; the rest goes with the next Send.
            Err(_) if round > 0 => break,
            Err(error) => return Err(error),
        }
    }
    if sent == 0 {
        return Err(fail(StatusCode::BAD_REQUEST, "Nothing new to send"));
    }
    let left = {
        let _guard = app.phone.store.lock().await;
        app.phone.takes().unsent().map_err(broken)?.len()
    };
    Ok(Json(json!({"sent": sent, "left": left})))
}

/// One request to the relay: 4 bytes (the manifest's length), the manifest (who, and each
/// take with its recording's size and SHA-256), then the recordings. Says where they went.
async fn send_round(
    app: &App,
    client: &reqwest::Client,
    name: &str,
    takes: &[freebench::Take],
) -> Result<String> {
    use sha2::Digest;
    let mut entries = Vec::new();
    let mut sound = Vec::new();
    for take in takes {
        let bytes = tokio::fs::read(app.phone.takes().audio(take.n))
            .await
            .map_err(broken)?;
        let sum: String = sha2::Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        entries.push(json!({"take": take, "size": bytes.len(), "sha256": sum}));
        sound.extend(bytes);
    }
    let manifest = serde_json::to_vec(&json!({
        "name": name,
        "app": env!("CARGO_PKG_VERSION"),
        "takes": entries,
    }))
    .map_err(broken)?;
    let len = u32::try_from(manifest.len()).map_err(|_| broken("Payload exceeds 4 GiB"))?;
    let mut body = len.to_be_bytes().to_vec();
    body.extend(manifest);
    body.extend(sound);
    let response = client
        .post(format!("{}/send", relay()))
        .header("content-type", "application/octet-stream")
        .body(body)
        .send()
        .await
        .map_err(|e| {
            fail(
                StatusCode::BAD_GATEWAY,
                if e.is_timeout() || e.is_connect() {
                    "Could not reach 3Yiddish. Check the internet connection and try again."
                        .to_owned()
                } else {
                    format!("Sending failed: {e}")
                },
            )
        })?;
    let status = response.status();
    let answer: Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        let why = answer["error"].as_str().unwrap_or("try again later");
        return Err(fail(
            StatusCode::BAD_GATEWAY,
            format!("3Yiddish did not take them: {why}"),
        ));
    }
    Ok(answer["id"].as_str().unwrap_or("sent").to_owned())
}

/// "Another idea", from the phone or the app: the one idea both show changes.
pub(super) async fn another_idea(State(app): State<App>) -> Json<Value> {
    Json(json!({"idea": app.phone.next_idea()}))
}

/// A new recording: stored as 16 kHz mono whatever the phone sent, with our model's draft.
pub(super) async fn upload(State(app): State<App>, bytes: Bytes) -> Result<Json<Value>> {
    if bytes.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "The recording is empty"));
    }
    let pcm = tokio::task::spawn_blocking(move || crate::asr::decode(bytes.to_vec()))
        .await
        .map_err(broken)?
        .map_err(|_| {
            fail(
                StatusCode::BAD_REQUEST,
                "This recording's format cannot be read",
            )
        })?;
    let seconds = pcm.len() as f32 / 16_000.0;
    if seconds < 0.4 {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "Too short: nothing was recorded",
        ));
    }
    if seconds > 600.0 {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "Too long: keep a take under ten minutes",
        ));
    }
    let (draft, model) = if app.phone.demo {
        let n = app.phone.takes().count().1;
        (
            DEMO_DRAFTS[n % DEMO_DRAFTS.len()].to_owned(),
            json!({"name": "demo", "engine": "demo"}),
        )
    } else {
        let wav = crate::asr::wav(&pcm).map_err(broken)?;
        app.draft(wav)
            .await
            .map_err(|e| fail(StatusCode::BAD_GATEWAY, e.to_string()))?
    };
    let _guard = app.phone.store.lock().await;
    let take = app.phone.takes().add(&pcm, &draft, model).map_err(broken)?;
    Ok(Json(shown(&take)))
}

pub(super) async fn review(
    State(app): State<App>,
    Path(n): Path<u32>,
    Json(review): Json<freebench::Review>,
) -> Result<Json<Value>> {
    let _guard = app.phone.store.lock().await;
    let take = app
        .phone
        .takes()
        .review(n, review)
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(shown(&take)))
}

pub(super) async fn remove(State(app): State<App>, Path(n): Path<u32>) -> Result<Json<Value>> {
    let _guard = app.phone.store.lock().await;
    app.phone
        .takes()
        .delete(n)
        .map_err(|e| fail(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({"deleted": n})))
}

pub(super) async fn audio(State(app): State<App>, Path(n): Path<u32>) -> Result<Response> {
    let bytes = tokio::fs::read(app.phone.takes().audio(n))
        .await
        .map_err(|_| fail(StatusCode::NOT_FOUND, "No such recording"))?;
    Ok(([(header::CONTENT_TYPE, "audio/wav")], bytes).into_response())
}

async fn headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let h = response.headers_mut();
    for (name, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("x-robots-tag", "noindex"),
        ("permissions-policy", "microphone=(self), camera=()"),
        (
            "content-security-policy",
            "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; media-src 'self' blob:; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    ] {
        h.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    response
}

/// Runs for addresses that carry the code only: notes that the phone is there, and keeps the
/// number of requests at once small.
async fn admit(State(app): State<App>, request: Request, next: Next) -> Response {
    let Ok(_permit) = app.permits.clone().try_acquire_owned() else {
        return fail(StatusCode::TOO_MANY_REQUESTS, "Busy; try again").into_response();
    };
    app.phone.state.lock().unwrap().seen = Some(Instant::now());
    next.run(request).await
}

fn file(kind: &'static str, body: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, kind)], body)
}

/// The phone page and its few requests, all under `/<code>/`. Everything else: not found.
pub fn gateway(app: App, code: &str) -> Router {
    const JS: &str = "text/javascript; charset=utf-8";
    let at = |path: &str| format!("/{code}{path}");
    let home = at("/");
    Router::new()
        .route(
            &at(""),
            get(move || async move { Redirect::permanent(&home) }),
        )
        .route(
            &at("/"),
            get(|| async { Html(include_str!("../../assets/phone/index.html")) }),
        )
        .route(
            &at("/app.js"),
            get(|| async { file(JS, include_str!("../../assets/phone/app.js")) }),
        )
        .route(
            &at("/recorder.js"),
            get(|| async { file(JS, include_str!("../../assets/phone/recorder.js")) }),
        )
        .route(
            &at("/style.css"),
            get(|| async {
                file(
                    "text/css; charset=utf-8",
                    include_str!("../../assets/phone/style.css"),
                )
            }),
        )
        .route(&at("/api/state"), get(state))
        .route(
            &at("/api/takes"),
            post(upload).layer(DefaultBodyLimit::max(AUDIO_LIMIT)),
        )
        .route(&at("/api/takes/{n}"), post(review).delete(remove))
        .route(&at("/api/audio/{n}"), get(audio))
        .route(&at("/api/idea"), post(another_idea))
        .route_layer(middleware::from_fn_with_state(app.clone(), admit))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn(headers))
        .with_state(app)
}
