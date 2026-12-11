mod chat;
mod speech;

pub(crate) use chat::has_yiddish_script;
#[cfg(test)]
use chat::heimish_spelling;
#[cfg(test)]
use chat::sentences;
use chat::validate_text;
#[cfg(test)]
use speech::normalize_speech_volume;

use crate::asr::Compute;
use crate::{
    config::Config,
    knowledge::{self, Entry},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Query, Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};
use tokio::sync::Semaphore;

pub(super) const MAX_TEXT: usize = 16_000;
pub(super) const MAX_AUDIO: usize = 25 * 1024 * 1024;
/// The installed model's version and its loaded engine.
pub(super) type LoadedEngine = (String, Arc<crate::asr::Engine>);
#[derive(Clone)]
pub struct App {
    pub(crate) config: Config,
    pub(crate) phone: crate::phone::PairHub,
    pub(super) entries: Vec<Entry>,
    pub(super) client: reqwest::Client,
    token: Option<String>,
    pub(crate) permits: Arc<Semaphore>,
    /// Extra backend request fields (e.g. llama.cpp `lora`, `temperature`) used by evaluation.
    pub sampling: serde_json::Map<String, Value>,
    /// In-process Transcribe engine for the installed model (version, engine); reloaded when
    /// the model store's current version changes.
    pub(super) asr: Arc<std::sync::Mutex<Option<LoadedEngine>>>,
    /// The user's GPU/CPU choice (true = GPU), read once at startup and changed by
    /// `POST /v1/compute`.
    pub(super) gpu_chosen: Arc<AtomicBool>,
    /// This binary has GPU support and the GPU has not failed during this run.
    pub(super) gpu_ok: Arc<AtomicBool>,
    /// Where the choice is saved.
    pub(super) compute_file: std::path::PathBuf,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComputeRequest {
    mode: String,
}
#[derive(Debug)]
pub struct Error(pub(super) StatusCode, pub(super) String);
impl Error {
    pub(super) fn bad(message: &str) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }
    pub(super) fn upstream(message: &str) -> Self {
        Self(StatusCode::BAD_GATEWAY, message.into())
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0, self.1)
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"error":{"message":self.1,"type":"three_yiddish_error"}})),
        )
            .into_response()
    }
}
pub(super) type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub role: String,
    pub content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatRequest {
    pub model: Option<String>,
    pub messages: Vec<Message>,
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub stream: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationRequest {
    pub text: String,
    pub direction: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeechRequest {
    pub input: String,
    pub model: Option<String>,
    pub voice: Option<String>,
    pub response_format: Option<String>,
}
#[derive(Serialize)]
pub struct Completion {
    pub text: String,
    pub model: String,
    pub usage: Value,
    pub finish_reason: String,
}
impl App {
    /// The phone pairing, for the program that runs the service to close when it stops.
    pub fn phone_hub(&self) -> crate::phone::PairHub {
        self.phone.clone()
    }
    pub fn new(config: Config) -> anyhow::Result<Self> {
        let token = config.token()?;
        let entries = if config.knowledge_path.is_empty() {
            Vec::new()
        } else {
            knowledge::load(&config.knowledge_path)?
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(config.timeout_seconds))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            config,
            phone: Default::default(),
            entries,
            client,
            token,
            permits: Arc::new(Semaphore::new(4)),
            sampling: Default::default(),
            asr: Default::default(),
            gpu_chosen: Arc::new(AtomicBool::new(crate::asr::preferred() == Compute::Gpu)),
            gpu_ok: Arc::new(AtomicBool::new(crate::asr::gpu_usable())),
            compute_file: crate::paths::compute(),
        })
    }
}
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn protect(State(app): State<App>, request: Request, next: Next) -> Response {
    if let Some(expected) = &app.token {
        let given = request
            .headers()
            .get(AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "));
        let ok = given.is_some_and(|token| constant_time_eq(token.as_bytes(), expected.as_bytes()));
        if !ok {
            return Error(StatusCode::UNAUTHORIZED, "Service token required".into())
                .into_response();
        }
    }
    let Ok(_permit) = app.permits.clone().try_acquire_owned() else {
        return Error(
            StatusCode::TOO_MANY_REQUESTS,
            "Service is busy; retry later".into(),
        )
        .into_response();
    };
    next.run(request).await
}
async fn audio(mut multipart: Multipart) -> Result<(Vec<u8>, Option<String>, String)> {
    let mut file = None;
    let mut model = None;
    let mut response_format = "json".to_owned();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| Error::bad("Invalid multipart upload"))?
    {
        match field.name() {
            Some("file") => {
                if file.is_some() {
                    return Err(Error::bad("Supply exactly one audio file"));
                }
                file = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|_| Error::bad("Cannot read audio upload"))?
                        .to_vec(),
                );
            }
            Some("model") => {
                model = Some(
                    field
                        .text()
                        .await
                        .map_err(|_| Error::bad("Invalid model alias"))?,
                );
            }
            Some("language") => {
                let lang = field
                    .text()
                    .await
                    .map_err(|_| Error::bad("Invalid language"))?;
                if !matches!(
                    lang.trim().to_ascii_lowercase().as_str(),
                    "" | "yi" | "yiddish" | "ydd"
                ) {
                    return Err(Error::bad("Only language=yi is supported"));
                }
            }
            Some("response_format") => {
                let fmt = field
                    .text()
                    .await
                    .map_err(|_| Error::bad("Invalid response_format"))?
                    .trim()
                    .to_ascii_lowercase();
                if !matches!(fmt.as_str(), "json" | "text" | "verbose_json") {
                    return Err(Error::bad(
                        "Supported response_format values: json, text, verbose_json",
                    ));
                }
                response_format = fmt;
            }
            Some("temperature" | "prompt") => {
                let _ = field
                    .text()
                    .await
                    .map_err(|_| Error::bad("Invalid multipart text field"))?;
            }
            _ => return Err(Error::bad("Unknown multipart field")),
        }
    }
    Ok((
        file.ok_or_else(|| Error::bad("Missing file field"))?,
        model,
        response_format,
    ))
}
#[derive(Deserialize)]
struct Search {
    q: String,
}
pub fn router(app: App) -> Router {
    let protected = Router::new()
        .route("/v1/status",get(|State(app):State<App>|async move {Json(json!({
            "name":"3Yiddish", "version":env!("CARGO_PKG_VERSION"),
            "reasoners":app.config.reasoners.keys().collect::<Vec<_>>(),
            "default_reasoner":app.config.default_reasoner,
            "components":{
                "schmooze":app.schmooze_status(),
                "transcribe":match &app.config.transcribe{
                    Some(e) if e.placeholder()=>json!({"status":"placeholder"}),
                    Some(_)=>json!({"status":"configured-not-probed"}),
                    None=>match crate::model::current(&crate::paths::models()){
                        Some((ver,..))=>json!({"status":"local","model":ver}),
                        None=>json!({"status":"not-configured"}),
                    },
                },
                "speak":{"status":match &app.config.speak{Some(e) if e.placeholder()=>"placeholder",Some(_)=>"configured-not-probed",None=>"not-configured"}}
            },
            "compute":app.compute_status(),
            "knowledge_entries":app.entries.len(),"model_fetching":"explicit-hf-helper","inference":"local-only"
        }))}))
        .route("/v1/compute",post(|State(app):State<App>,Json(input):Json<ComputeRequest>|async move {app.set_compute(&input.mode).map(Json)}))
        .route("/v1/chat/completions",post(|State(app):State<App>,Json(input):Json<ChatRequest>|async move {app.chat(input).await.map(Json)}))
        .route("/v1/audio/speech",post(|State(app):State<App>,Json(input):Json<SpeechRequest>|async move {app.speak(input).await}))
        .route("/v1/translate",post(|State(app):State<App>,Json(input):Json<TranslationRequest>|async move {app.translate(&input.text,&input.direction).await.map(Json)}))
        .route("/v1/knowledge/search",get(|State(app):State<App>,Query(query):Query<Search>|async move {validate_text(&query.q)?; Ok::<_,Error>(Json(knowledge::search(&app.entries,&query.q)))}))
        .route(
            "/v1/audio/transcriptions",
            post(|State(app): State<App>, form: Multipart| async move {
                let (bytes, _, response_format) = audio(form).await?;
                let val = app.transcribe(bytes).await?;
                if response_format == "text" {
                    let text = val["text"].as_str().unwrap_or_default().to_owned();
                    Ok::<Response, Error>(
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                            text,
                        )
                            .into_response(),
                    )
                } else {
                    Ok::<Response, Error>(Json(val).into_response())
                }
            }),
        )
        .route("/v1/audio/chat",post(|State(app):State<App>,form:Multipart|async move {let(bytes,model,_)=audio(form).await?;let transcript=app.transcribe(bytes).await?;let text=transcript["text"].as_str().unwrap_or_default();validate_text(text)?;let mut result=app.chat(ChatRequest{model,messages:vec![Message{role:"user".into(),content:text.into()}],max_tokens:None,stream:false}).await?;result["yiddish_engine"]["transcript"]=json!(text);Ok::<_,Error>(Json(result))}))
        .merge(crate::phone::controller(app.clone()))
        .route_layer(middleware::from_fn_with_state(app.clone(),protect));
    Router::new()
        .route(
            "/healthz",
            get(|| async {
                Json(json!({"status":"ok","service":"3Yiddish","backends_verified":false}))
            }),
        )
        .merge(protected)
        .layer(DefaultBodyLimit::max(MAX_AUDIO + 64 * 1024))
        .with_state(app)
}

#[cfg(test)]
mod chat_text_tests {
    #[test]
    fn answers_are_split_into_sentences_and_written_without_vowel_marks() {
        assert_eq!(
            super::sentences("Make soup. It is good!  Why not?\nOk 3.5 cups"),
            vec!["Make soup.", "It is good!", "Why not?", "Ok 3.5 cups"]
        );
        assert_eq!(
            super::heimish_spelling("ַא גוטע ֿפַאר װאָס ײִדיש"),
            "א גוטע פאר וואס יידיש"
        );
        assert_eq!(super::heimish_spelling("ok, ס'איז־גוט"), "ok, ס'איז־גוט");
    }
}

#[cfg(test)]
mod authorization_tests {
    use super::*;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[test]
    fn speech_volume_boost_preserves_headers_silence_and_loud_audio() {
        fn wav(sample: i16) -> Vec<u8> {
            let mut bytes = b"RIFF".to_vec();
            bytes.extend_from_slice(&40u32.to_le_bytes());
            bytes.extend_from_slice(b"WAVEfmt ");
            bytes.extend_from_slice(&16u32.to_le_bytes());
            bytes.extend_from_slice(&1u16.to_le_bytes());
            bytes.extend_from_slice(&1u16.to_le_bytes());
            bytes.extend_from_slice(&16000u32.to_le_bytes());
            bytes.extend_from_slice(&32000u32.to_le_bytes());
            bytes.extend_from_slice(&2u16.to_le_bytes());
            bytes.extend_from_slice(&16u16.to_le_bytes());
            bytes.extend_from_slice(b"data");
            bytes.extend_from_slice(&4u32.to_le_bytes());
            bytes.extend_from_slice(&sample.to_le_bytes());
            bytes.extend_from_slice(&(-sample).to_le_bytes());
            bytes
        }
        let mut quiet = wav(800);
        let header = quiet[..44].to_vec();
        normalize_speech_volume(&mut quiet);
        assert_eq!(&quiet[..44], header);
        let raised = i16::from_le_bytes(quiet[44..46].try_into().unwrap());
        assert!((22000..=23000).contains(&raised));
        assert_eq!(
            i16::from_le_bytes(quiet[46..48].try_into().unwrap()),
            -raised
        );
        for sample in [0, 30000] {
            let mut bytes = wav(sample);
            let original = bytes.clone();
            normalize_speech_volume(&mut bytes);
            assert_eq!(bytes, original);
        }
        let mut malformed = wav(800);
        malformed[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        let original = malformed.clone();
        normalize_speech_volume(&mut malformed);
        assert_eq!(malformed, original);
    }

    /// A fresh-install app whose GPU/CPU choice lives in a temporary file, with the GPU
    /// present or not as the test says (whatever this binary was built with).
    fn compute_app(gpu: bool) -> (App, std::path::PathBuf) {
        let cfg =
            Config::load_or_default(std::path::Path::new("/nonexistent/config.toml")).unwrap();
        let mut app = App::new(cfg).unwrap();
        let dir = std::env::temp_dir().join(format!("3y-service-{}", uuid::Uuid::new_v4()));
        app.compute_file = dir.join("state").join("compute");
        app.gpu_ok = Arc::new(AtomicBool::new(gpu));
        app.gpu_chosen = Arc::new(AtomicBool::new(gpu));
        (app, dir)
    }

    async fn call(router: &Router, request: Request) -> (StatusCode, Value) {
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    fn set_compute(body: &str) -> Request {
        Request::builder()
            .method("POST")
            .uri("/v1/compute")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_owned()))
            .unwrap()
    }

    fn status() -> Request {
        Request::builder()
            .uri("/v1/status")
            .body(axum::body::Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn compute_switches_and_is_remembered() {
        let (app, dir) = compute_app(true);
        let file = app.compute_file.clone();
        let router = router(app);
        let (code, body) = call(&router, status()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(
            body["compute"],
            json!({"mode": "gpu", "gpu_available": true})
        );
        assert!(!file.exists(), "automatic until the user chooses");

        let (code, body) = call(&router, set_compute(r#"{"mode":"cpu"}"#)).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, json!({"mode": "cpu", "gpu_available": true}));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "cpu");
        let (_, body) = call(&router, status()).await;
        assert_eq!(body["compute"]["mode"], "cpu");

        let (code, body) = call(&router, set_compute(r#"{"mode":"gpu"}"#)).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, json!({"mode": "gpu", "gpu_available": true}));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "gpu");

        let (code, body) = call(&router, set_compute(r#"{"mode":"fast"}"#)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["type"], "three_yiddish_error");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "gpu");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn compute_refuses_gpu_when_there_is_none() {
        let (app, dir) = compute_app(false);
        let file = app.compute_file.clone();
        let router = router(app);
        let (_, body) = call(&router, status()).await;
        assert_eq!(
            body["compute"],
            json!({"mode": "cpu", "gpu_available": false})
        );
        let (code, body) = call(&router, set_compute(r#"{"mode":"gpu"}"#)).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(body["error"]["type"], "three_yiddish_error");
        assert!(body["error"]["message"].as_str().unwrap().contains("GPU"));
        assert!(!file.exists(), "a refused choice is not saved");
        let (code, body) = call(&router, set_compute(r#"{"mode":"cpu"}"#)).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, json!({"mode": "cpu", "gpu_available": false}));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "cpu");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn compute_falls_back_for_the_run_without_saving() {
        // What `local_engine` and `transcribe` do when the engine reports a GPU failure.
        let (app, dir) = compute_app(true);
        let file = app.compute_file.clone();
        app.gpu_ok.store(false, Ordering::Relaxed);
        let router = router(app);
        let (_, body) = call(&router, status()).await;
        assert_eq!(
            body["compute"],
            json!({"mode": "cpu", "gpu_available": false})
        );
        assert!(!file.exists(), "the driver may be fixed by the next run");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn compute_route_requires_the_service_token() {
        let (mut app, _dir) = compute_app(true);
        app.token = Some("fixture-service-token-at-least-24-characters".into());
        let file = app.compute_file.clone();
        let (code, _) = call(&router(app), set_compute(r#"{"mode":"cpu"}"#)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        assert!(!file.exists());
    }

    #[tokio::test]
    async fn private_endpoints_require_token_but_health_is_public() {
        // The built-in defaults, exactly what a fresh install runs with.
        let cfg =
            Config::load_or_default(std::path::Path::new("/nonexistent/config.toml")).unwrap();
        let mut app = App::new(cfg).unwrap();
        app.token = Some("fixture-service-token-at-least-24-characters".into());
        let router = router(app);
        let unauthorized = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/status")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        let health = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);
        let authorized = router
            .oneshot(
                Request::builder()
                    .uri("/v1/status")
                    .header(
                        AUTHORIZATION,
                        "Bearer fixture-service-token-at-least-24-characters",
                    )
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authorized.status(), StatusCode::OK);
        let body = authorized.into_body().collect().await.unwrap().to_bytes();
        let status: Value = serde_json::from_slice(&body).unwrap();
        // Nothing set up by hand: chat is the downloadable one (or none, on a phone).
        let chat = status["components"]["schmooze"]["status"].as_str().unwrap();
        assert!(
            matches!(chat, "not-installed" | "local" | "placeholder"),
            "{chat}"
        );
        assert_eq!(status["components"]["speak"]["status"], "not-configured");
    }

    #[test]
    fn constant_time_eq_verifies_exact_tokens() {
        assert!(constant_time_eq(b"secret-token", b"secret-token"));
        assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
        assert!(!constant_time_eq(b"secret-token", b"secret"));
    }

    #[test]
    fn normalize_speech_volume_ignores_non_riff_input() {
        let mut raw = b"NOTAWAVE12345678".to_vec();
        let copy = raw.clone();
        normalize_speech_volume(&mut raw);
        assert_eq!(raw, copy);
    }

    #[tokio::test]
    async fn transcriptions_accepts_openai_fields_and_response_format() {
        use axum::{body::Body, http::Request};
        let cfg =
            Config::load_or_default(std::path::Path::new("/nonexistent/config.toml")).unwrap();
        let app = App::new(cfg).unwrap();
        let router = router(app);

        let boundary = "----3yBoundary";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\nWAVDATA\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nydd\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"temperature\"\r\n\r\n0\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\ntext\r\n\
             --{boundary}--\r\n"
        );
        let req = Request::builder()
            .method("POST")
            .uri("/v1/audio/transcriptions")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(body))
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        // Transcribe backend is unconfigured in test, so parsing succeeded up to 503 SERVICE_UNAVAILABLE.
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

        let bad_fmt_body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\nWAVDATA\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\nsrt\r\n\
             --{boundary}--\r\n"
        );
        let bad_req = Request::builder()
            .method("POST")
            .uri("/v1/audio/transcriptions")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(bad_fmt_body))
            .unwrap();
        let bad_resp = router.oneshot(bad_req).await.unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    }
}
