//! Exercise the actual HTTP requests against a local stand-in. No external network,
//! credentials, browser, or production endpoint overrides in the shipped clients.
use super::*;
use std::{
    cell::Cell,
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
};

// Each contract runs on a current-thread runtime, including in parallel CI.
thread_local! {
    static SERVER: Cell<Option<SocketAddr>> = const { Cell::new(None) };
}

pub(super) fn loopback(builder: RequestBuilder) -> Result<RequestBuilder> {
    let mut request = builder.build()?;
    let url = request.url_mut();
    ensure!(matches!(
        url.host_str(),
        Some("3yiddish.tripleu.org" | "yiddish.tripleu.org" | "storage.invalid" | "fixture.r2.cloudflarestorage.com")
    ));
    ensure!(url.scheme() == "https");
    let addr = SERVER.get().context("No local test server")?;
    *url = Url::parse(&format!(
        "http://{addr}{}",
        &url.as_str()[url.origin().ascii_serialization().len()..]
    ))?;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?;
    Ok(RequestBuilder::from_parts(client, request))
}

#[test]
fn broker_credits_jobs_and_contributions() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    SERVER.set(Some(listener.local_addr()?));
    let login = Login::new("android")?;
    let url = Url::parse(&login.url(ANDROID_CALLBACK))?;
    assert_eq!(url.path(), "/api/v1/auth/jtech/start");
    let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(params["return_to"], ANDROID_CALLBACK);
    let code = login.callback(
        &format!("{ANDROID_CALLBACK}?code=once&state={}", params["state"]),
        ANDROID_CALLBACK,
    )?;
    let server = std::thread::spawn(move || -> Result<()> {
        let mut patches = [
            json!({"consent_diagnostics":true}),
            json!({"consent_model_sharing":true}),
            json!({"consent_model_sharing":false}),
        ]
        .into_iter();
        let mut expected_login = ["locked", "offline", "once"].into_iter();
        let mut expected_bearer = "";
        let mut chunks = [
            ("stt", "false", "1000"),
            ("speech_en", "true", "999"),
            ("stt", "true", "1000"),
            ("stt", "true", "1000"),
            ("stt", "true", "1000"),
            ("stt", "true", "1000"),
            ("stt", "true", "1000"),
            ("stt", "true", "1000"),
            ("stt", "true", "1000"),
        ]
        .into_iter();
        for (route, status, reply) in [
            ("POST /api/v1/auth/exchange", 200, r#"{"token":"3y_tok_locked"}"#),
            ("POST /api/v1/auth/revoke", 204, ""),
            ("POST /api/v1/auth/exchange", 200, r#"{"token":"3y_tok_offline"}"#),
            ("POST /api/v1/auth/revoke", 503, ""),
            (
                "POST /api/v1/auth/exchange",
                200,
                r#"{"token":"3y_tok_fixture"}"#,
            ),
            (
                "GET /api/v1/credits",
                200,
                r#"{"jtech_username":"fixture","balance_credits":12}"#,
            ),
            (
                "GET /api/v1/credits/ledger",
                200,
                r#"{"jtech_username":"fixture","balance_credits":12,"daily_audio_limit_min":15,"entries":[],"preferences":{"consent_diagnostics":false,"consent_model_sharing":false}}"#,
            ),
            (
                "PATCH /api/v1/account/preferences",
                200,
                r#"{"consent_diagnostics":true,"consent_model_sharing":false}"#,
            ),
            (
                "PATCH /api/v1/account/preferences",
                200,
                r#"{"consent_diagnostics":true,"consent_model_sharing":true}"#,
            ),
            (
                "PATCH /api/v1/account/preferences",
                200,
                r#"{"consent_diagnostics":true,"consent_model_sharing":true}"#,
            ),
            ("DELETE /api/v1/account/telemetry", 202, ""),
            ("GET /api/v1/credits/ledger", 503, "History unavailable"),
            ("GET /api/v1/credits", 200, r#"{"jtech_username":"fixture","balance_credits":10000}"#),
            ("GET /api/v1/credits/ledger", 200, "{}"),
            ("GET /api/v1/credits", 200, r#"{"jtech_username":"fixture","balance_credits":0}"#),
            ("GET /api/v1/credits/ledger", 401, ""),
            ("GET /api/v1/credits/ledger", 404, "Not found"),
            (
                "GET /api/v1/credits",
                200,
                r#"{"jtech_username":"fixture","balance_credits":12}"#,
            ),
            (
                "GET /api/v1/credits/ledger",
                200,
                r#"{"jtech_username":"fixture","balance_credits":12,"daily_audio_limit_min":15,"entries":[{"delta":-5,"balance_after":12,"created_at":1704067200,"reason":"stt_hold"},{"delta":15,"balance_after":17,"created_at":1704067100,"reason":"correction_reward"}]}"#,
            ),
            (
                "POST /api/v1/live/chunk",
                200,
                r#"{"status":"completed","text":"","balance_credits":12}"#,
            ),
            (
                "POST /api/v1/live/chunk",
                200,
                r#"{"status":"completed","text":"hello","words":[],"audio_ms":999,"credits_charged":1,"balance_credits":11}"#,
            ),
            (
                "POST /api/v1/live/chunk",
                200,
                r#"{"status":"completed","text":"שלום"}"#,
            ),
            ("POST /api/v1/live/chunk", 503, ""),
            (
                "POST /api/v1/live/chunk",
                402,
                "Insufficient credits. Earn credits in Contribute.",
            ),
            (
                "POST /api/v1/live/chunk",
                429,
                "Daily audio limit (15 min/day) reached.",
            ),
            (
                "POST /api/v1/live/chunk",
                503,
                "Live hosted engine is not ready yet. No credits charged.",
            ),
            (
                "POST /api/v1/live/chunk",
                503,
                "Live hosted engine is busy or paused. No credits charged.",
            ),
            ("POST /api/v1/live/chunk", 401, ""),
            (
                "POST /api/v1/transcribe",
                202,
                r#"{"status":"queued","job_id":"j1"}"#,
            ),
            ("GET /api/v1/jobs/j1", 503, ""),
            ("GET /api/v1/jobs/j1", 200, r#"{"status":"running"}"#),
            (
                "GET /api/v1/jobs/j1",
                200,
                r#"{"status":"completed","text":"שלום"}"#,
            ),
            (
                "GET /api/v1/jobs/j1",
                200,
                r#"{"status":"running","text":"partial"}"#,
            ),
            (
                "GET /api/v1/jobs/j1",
                200,
                r#"{"status":"completed","text":"שלום"}"#,
            ),
            (
                "GET /api/v1/jobs/j1",
                200,
                r#"{"job_id":"other","text":"wrong"}"#,
            ),
            (
                "GET /api/v1/jobs/j1",
                200,
                r#"{"status":"completed","text":""}"#,
            ),
            ("GET /api/v1/jobs/j1", 404, ""),
            ("POST /api/v1/transcribe", 200, r#"{"text":"hello"}"#),
            (
                "POST /api/v1/transcribe",
                200,
                r#"{"status":"pending_review","text":"partial"}"#,
            ),
            ("POST /api/v1/transcribe", 404, "Not found"),
            ("POST /api/v1/transcribe", 402, ""),
            (
                "POST /api/v1/transcribe",
                429,
                "Daily audio limit (15 min/day) reached.",
            ),
            ("POST /api/v1/transcribe", 429, "Try again later"),
            (
                "POST /api/v1/transcribe",
                503,
                "Hosted inference is temporarily paused.",
            ),
            (
                "POST /api/v1/transcribe",
                503,
                "Daily hosted capacity reached. Try again tomorrow or run locally.",
            ),
            (
                "POST /api/v1/transcribe",
                503,
                "Hosted inference is not ready yet. No credits charged.",
            ),
            (
                "POST /api/v1/transcribe",
                503,
                "Hosted inference is not ready yet. Full credits refunded.",
            ),
            ("POST /api/v1/transcribe", 503, ""),
            ("POST /api/v1/transcribe", 0, ""),
            ("POST /api/v1/transcribe", 401, ""),
            (
                "POST /api/v1/transcribe",
                200,
                r#"{"status":"running","job_id":"j2"}"#,
            ),
            ("GET /api/v1/jobs/j2", 401, ""),
            (
                "GET /api/v1/contribute/next",
                200,
                r#"{"clip_id":"c1","text":"draft"}"#,
            ),
            ("GET /api/v1/contribute/clips/c1/audio", 200, "RIFF"),
            ("POST /api/v1/contribute/correct", 404, "Not found"),
            ("POST /api/v1/contribute/correct", 409, "Try later"),
            (
                "POST /api/v1/contribute/correct",
                200,
                r#"{"status":"pending"}"#,
            ),
            (
                "POST /api/v1/contribute/upload-url",
                200,
                r#"{"submission_id":"rejected","upload_url":"https://storage.invalid/archive"}"#,
            ),
            ("PUT /archive", 401, ""),
            (
                "POST /api/v1/contribute/upload-url",
                200,
                r#"{"submission_id":"s1","upload_url":"https://storage.invalid/archive"}"#,
            ),
            ("PUT /archive", 200, ""),
            (
                "POST /api/v1/contribute/finalize",
                200,
                r#"{"status":"review"}"#,
            ),
            (
                "GET /api/v1/auth/sessions",
                200,
                r#"{"sessions":[
              {"session_id":"ses_1","platform":"cli","device_label":"cli","is_current":true,"created_at":1704067200,"last_used_at":1704067200,"ip_country":null},
              {"session_id":"ses_2","platform":"android","device_label":"Phone","is_current":false,"created_at":1704067200,"last_used_at":1704067200,"ip_country":"US"}]}"#,
            ),
            ("DELETE /api/v1/auth/sessions/ses_2", 204, ""),
            ("POST /api/v1/auth/revoke-all", 204, ""),
            ("POST /api/v1/auth/revoke", 204, ""),
            ("GET /api/v1/credits", 401, ""),
        ] {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(4)))?;
            let mut reader = BufReader::new(&stream);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                ensure!(reader.read_line(&mut headers)? > 0);
            }
            assert_eq!(headers.lines().next().unwrap(), format!("{route} HTTP/1.1"));
            let headers = headers.to_ascii_lowercase();
            if route.ends_with("exchange") || route == "PUT /archive" {
                assert!(!headers.contains("authorization:"));
            } else {
                assert!(headers.contains(&format!("authorization: bearer 3y_tok_{expected_bearer}\r\n")));
            }
            let n = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .unwrap_or("0")
                .parse()?;
            let mut bytes = vec![0; n];
            reader.read_exact(&mut bytes)?;
            let body = if route == "POST /api/v1/live/chunk"
                || (route == "POST /api/v1/transcribe" && status == 202)
            {
                String::from_utf8_lossy(&bytes).into_owned()
            } else {
                String::from_utf8(bytes)?
            };
            let json = || serde_json::from_str::<Value>(&body).unwrap();
            match route {
                "PATCH /api/v1/account/preferences" => assert_eq!(Some(json()), patches.next()),
                "POST /api/v1/auth/exchange" => {
                    let v = json();
                    assert_eq!(v["platform"], "android");
                    let code = expected_login.next().unwrap();
                    assert_eq!(v["code"], code);
                    expected_bearer = if code == "once" { "fixture" } else { code };
                    if code == "once" {
                        assert_eq!(v["state"], params["state"]);
                        let hash = Sha256::digest(v["verifier"].as_str().unwrap().as_bytes());
                        assert_eq!(
                            hash.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                            params["challenge"]
                        );
                    }
                }
                "POST /api/v1/live/chunk" => {
                    let (mode, last, ms) = chunks.next().unwrap();
                    for (name, value) in [("mode", mode), ("final", last), ("duration_ms", ms)] {
                        assert!(body.contains(&format!("name=\"{name}\"\r\n\r\n{value}\r\n")));
                    }
                    assert!(body.contains("name=\"file\"; filename=\"") && body.contains("RIFF"));
                }
                "POST /api/v1/transcribe" if status == 202 => {
                    assert!(
                        body.contains("name=\"mode\"\r\n\r\nstt")
                            && body.contains("filename=\"sample.wav\"")
                            && body.contains("name=\"private_note\"\r\n\r\ntrue")
                            && body.contains("name=\"duration_ms\"\r\n\r\n1000")
                            && body.contains("RIFF")
                    );
                }
                "POST /api/v1/transcribe" => assert_eq!(
                    json(),
                    json!({"mode":"translate","direction":"yi-en","text":"שלום"})
                ),
                "POST /api/v1/contribute/correct" => {
                    assert_eq!(json(), json!({"clip_id":"c1","text":"corrected"}))
                }
                "POST /api/v1/contribute/upload-url" => assert_eq!(
                    json(),
                    json!({"filename":"data.zip","bytes":131072,"user_note":"note"})
                ),
                "PUT /archive" => {
                    assert!(headers.contains("content-type: application/zip"));
                    assert_eq!(body, "PK\x03\x04data".repeat(16384));
                }
                "POST /api/v1/contribute/finalize" => {
                    assert_eq!(json(), json!({"submission_id":"s1"}))
                }
                _ => {}
            }
            if status == 0 {
                // Simulate losing the connection after receiving the paid body.
                continue;
            }
            write!(
                stream,
                "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            )?;
        }
        Ok(())
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let home = tempfile::tempdir()?;
            for (code, expected) in [("locked", "It was revoked"), ("offline", "Revocation unconfirmed")] {
                let error = Login::new("android")?.finish(code, |_| async {
                    bail!("fixture storage failure")
                }).await.unwrap_err();
                assert!(error.to_string().contains(expected));
            }
            let saved = login.finish(&code, |value| async move {
                assert_eq!(value, "3y_tok_fixture");
                Ok(())
            }).await?;
            let hosted = Hosted::new(saved)?.with_home(home.path());
            assert_eq!(hosted.credits().await?, ("fixture".into(), 12));
            use privacy::{Change, Preferences};
            assert_eq!(hosted.privacy(None).await?, Preferences { consent_diagnostics:false, consent_model_sharing:false });
            let diag = hosted.privacy(Some(Change::Diagnostics(true))).await?;
            assert!(diag.consent_diagnostics && !diag.consent_model_sharing);
            let share = hosted.privacy(Some(Change::ModelSharing(true))).await?;
            assert!(share.consent_diagnostics && share.consent_model_sharing);
            assert!(hosted.privacy(Some(Change::ModelSharing(false))).await.is_err());
            assert!(hosted.delete_telemetry().await.is_err());
            std::fs::create_dir_all(home.path().join("state/free-bench"))?;
            let hosted = hosted.with_home(home.path());
            assert!(hosted.privacy(Some(Change::ModelSharing(true))).await.is_err());
            assert!(hosted.privacy(Some(Change::Diagnostics(true))).await.is_err());
            assert_eq!(hosted.ledger().await?.summary(), ("fixture".into(), 10000, None));
            assert_eq!(hosted.ledger().await?.summary(), ("fixture".into(), 0, None));
            assert!(hosted.ledger().await.is_err_and(|e| e.is::<SessionExpired>()));
            assert!(matches!(hosted.ledger().await?, ledger::History::BalanceOnly(user, 12) if user == "fixture"));
            let ledger::History::Available(ledger) = hosted.ledger().await? else { panic!("Missing ledger"); };
            assert_eq!(ledger.daily_audio_limit_min, 15);
            assert_eq!(ledger.entries[0].delta, -5);
            assert_eq!(ledger.entries[0].date(), "2024-01-01 00:00 UTC");
            assert_eq!(ledger.entries[1].label(), "Transcript correction");
            assert_eq!(ledger.entries[1].balance_after, 17);
            let (notice, queued) = std::sync::mpsc::channel();
            let hosted = hosted.with_job_notice(notice);
            let clip = || wav::sample(16_000,1,16_000);
            assert!(hosted.live_chunk("empty.wav", vec![], false,true,None).await.is_err());
            assert!(hosted.live_chunk("large.wav", vec![0;LIVE_LIMIT+1], false,true,None).await.is_err());
            assert_eq!(hosted.live_chunk("live.wav", clip(), false,false,None).await?["text"], "");
            assert_eq!(hosted.live_chunk("live.wav", clip(), true,true,Some(999)).await?["balance_credits"], 11);
            let local = LocalService::loopback()?;
            assert_eq!(dictate_audio(Some(&hosted),&local,clip()).await?, "שלום");
            assert!(dictate_audio(Some(&hosted),&local,clip()).await.unwrap_err().to_string().contains("503"));
            let live_err = || hosted.live_chunk("live.wav", clip(), false, true, None);
            assert!(matches!(
                live_err().await.unwrap_err().downcast::<PaidIssue>().unwrap(),
                PaidIssue::Credits
            ));
            assert!(matches!(
                live_err().await.unwrap_err().downcast::<PaidIssue>().unwrap(),
                PaidIssue::AudioLimit(15)
            ));
            let offline = live_err().await.unwrap_err().downcast::<PaidIssue>().unwrap();
            assert!(matches!(offline, PaidIssue::Offline { refunded: false }));
            assert!(offline.to_string().contains("No credits were charged"));
            let paused = live_err().await.unwrap_err().downcast::<PaidIssue>().unwrap();
            assert!(matches!(paused, PaidIssue::Paused));
            assert!(paused.to_string().contains("No credits were charged"));
            assert!(live_err().await.is_err_and(|e| e.is::<SessionExpired>()));
            assert_eq!(
                hosted
                    .transcribe("sample.wav", wav::sample(48_000, 1, 48_000), false, false)
                    .await?["text"],
                "שלום"
            );
            assert_eq!(queued.try_recv()?, "j1");
            assert!(hosted.job("../credits").await.is_err());
            assert_eq!(hosted.job("j1").await?, json!({"status":"running","job_id":"j1"}));
            assert_eq!(hosted.job(" j1 ").await?["text"], "שלום");
            assert!(hosted.job("j1").await.is_err());
            assert_eq!(hosted.job("j1").await?["text"], "");
            assert!(hosted.job("j1").await.unwrap_err().to_string().contains("not found"));
            assert_eq!(hosted.translate("yi-en", "שלום").await?["text"], "hello");
            assert!(
                hosted
                    .translate("yi-en", "שלום")
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("Unexpected hosted job status")
            );
            let translate = || hosted.translate("yi-en", "שלום");
            let issue = |e: anyhow::Error| e.downcast::<PaidIssue>().unwrap();
            assert!(matches!(issue(translate().await.unwrap_err()), PaidIssue::Unavailable));
            assert!(matches!(
                issue(translate().await.unwrap_err()),
                PaidIssue::Credits
            ));
            assert!(matches!(issue(translate().await.unwrap_err()), PaidIssue::AudioLimit(15)));
            assert!(matches!(issue(translate().await.unwrap_err()), PaidIssue::RateLimited));
            assert!(matches!(issue(translate().await.unwrap_err()), PaidIssue::Paused));
            assert!(matches!(issue(translate().await.unwrap_err()), PaidIssue::Capacity));
            // Each failure consumes exactly one POST in the ordered fixture.
            for expected in [false, true] {
                assert!(matches!(issue(translate().await.unwrap_err()),
                    PaidIssue::Offline { refunded } if refunded == expected));
            }
            for expected in ["503", "Connection interrupted"] {
                let error = issue(translate().await.unwrap_err());
                assert!(matches!(error, PaidIssue::Unconfirmed { job: None, .. }));
                assert!(error.to_string().contains(expected));
                assert!(error.to_string().contains("balance before retrying"));
            }
            assert!(matches!(
                issue(translate().await.unwrap_err()),
                PaidIssue::SignIn
            ));
            assert!(matches!(issue(translate().await.unwrap_err()),
                PaidIssue::Unconfirmed { job: Some(id), sign_in: true, .. } if id == "j2"));
            let clip = hosted.clip().await?;
            assert_eq!(clip.audio, b"RIFF");
            for _ in 0..2 {
                let error = hosted.correct(&clip.id, " corrected ").await.unwrap_err();
                assert!(!error.is::<ReviewClosed>());
                assert!(error.to_string().contains("Correction not confirmed"));
            }
            assert_eq!(hosted.correct(&clip.id, " corrected ").await?, "pending");
            use UploadProgress::*;
            for accepted in [false, true] {
                let (tx, rx) = std::sync::mpsc::channel();
                let archive = Archive::stage(
                    "data.zip".into(),
                    &b"PK\x03\x04data".repeat(16384)[..],
                    &std::env::temp_dir(),
                )?;
                let result = hosted
                    .upload(archive, "note", move |step| tx.send(step).unwrap())
                    .await;
                let mut expected = vec![Preparing, Uploading(0), Uploading(50), Confirming];
                if accepted {
                    assert_eq!(result?, "review");
                    expected.push(Submitting);
                } else {
                    let error = result.unwrap_err();
                    assert!(!error.is::<SessionExpired>());
                    assert!(error.to_string().contains("ZIP storage returned 401"));
                }
                assert_eq!(rx.try_iter().collect::<Vec<_>>(), expected);
            }
            let devices = hosted.devices().await?;
            assert_eq!(devices[0].label(), "CLI");
            assert!(hosted.revoke_device(&devices[0]).await.is_err());
            assert_eq!(devices[1].last_used(), "2024-01-01 00:00 UTC · US");
            hosted.revoke_device(&devices[1]).await?;
            hosted.revoke_all().await?;
            hosted.revoke().await?;
            assert!(
                hosted
                    .credits()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("Session expired")
            );
            server.join().unwrap()
        })
}

#[test]
fn contribution_limits_match_worker_string_lengths() -> Result<()> {
    let note = "א".repeat(998) + "🎙";
    check_archive_note(&note)?;
    assert!(check_archive_note(&(note.clone() + "א")).is_err());
    let words = note.repeat(4);
    check_correction(&format!("  {words}  "))?;
    assert!(check_correction(&(words + "א")).is_err());
    let home = tempfile::tempdir()?;
    let stage = |length| Archive::stage("א".repeat(length) + ".zip", &b"PK\x03\x04data"[..], home.path());
    stage(176)?;
    assert!(stage(177).is_err());
    Ok(())
}

#[test]
fn queued_results_stay_bound_to_the_original_job() {
    let value = json!({"status":"completed", "job_id":"j2", "text":"unrelated"});
    assert!(finished(&value, Some("j1")).is_err());
    assert!(finished(&value, Some("j2")).unwrap());
    for status in ["failed", "cancelled", "unknown"] {
        assert!(finished(&json!({"status":status, "text":"partial"}), Some("j1")).is_err());
    }
}

#[test]
#[ignore = "requires Node 22.13+ and the broker checkout, run by CI"]
fn native_login_against_worker() -> Result<()> {
    run_worker("native-test.mjs", "login", async {
            let home = tempfile::tempdir()?;
            let mut clients = vec![];
            for (platform, storage_failure) in [
                ("cli", false),
                ("desktop", false),
                ("android", true),
                ("android", false),
            ] {
                let callback = if platform == "android" {
                    ANDROID_CALLBACK
                } else {
                    "http://127.0.0.1:49152/callback"
                };
                let flow = Login::new(platform)?;
                let reply = execute(http()?.get(flow.url(callback))).await?;
                ensure!(
                    reply.status() == StatusCode::FOUND,
                    "Missing browser return for {platform}"
                );
                let link = reply
                    .headers()
                    .get("location")
                    .context("Missing redirect")?
                    .to_str()?;
                let flow = if platform == "android" {
                    Login::resume_android(&flow.android_checkpoint()?)?
                } else {
                    flow
                };
                let code = flow.callback(link, callback)?;
                let mut saved = None;
                let result = flow.finish(&code, |value| {
                    let result = if storage_failure {
                        Err(anyhow::anyhow!("Synthetic device storage failure"))
                    } else {
                        saved = Some(value);
                        Ok(())
                    };
                    std::future::ready(result)
                }).await;
                if storage_failure {
                    ensure!(result.unwrap_err().to_string().contains("It was revoked"));
                    ensure!(saved.is_none());
                    continue;
                }
                ensure!(saved.as_ref() == Some(&result?), "Stored session mismatch");
                let hosted = Hosted::new(saved.context("Session missing")?)?.with_home(home.path());
                ensure!(
                    hosted.credits().await? == ("Fixture".into(), 0),
                    "Wrong account"
                );
                clients.push(hosted);
            }
            // The login-only checkout has no ledger. The Phase 1 Worker must
            // share each consent change across all three native sessions.
            if Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../broker/migrations/0003_phase1_hosted.sql")
                .is_file()
            {
                // Synthetic stores only. Check the replacement works and a storage
                // failure revokes only the replacement, leaving other devices alone.
                let current = clients[0]
                    .devices()
                    .await?
                    .into_iter()
                    .find(|d| d.is_current)
                    .context("Missing current device")?;
                let mut stored = None;
                clients[0]
                    .renew(|_, next| {
                        stored = Some(next);
                        std::future::ready(Ok(()))
                    })
                    .await?;
                clients[0] =
                    Hosted::new(stored.context("Replacement missing")?)?.with_home(home.path());
                let rows = clients[0].devices().await?;
                ensure!(rows.len() == 3 && rows.iter().filter(|d| d.is_current).count() == 1);
                ensure!(rows.iter().all(|d| d.session_id != current.session_id));
                use privacy::{Change, Preferences};
                let off = Preferences {
                    consent_diagnostics: false,
                    consent_model_sharing: false,
                };
                assert_eq!(clients[0].privacy(None).await?, off);
                clients[0].privacy(Some(Change::Diagnostics(true))).await?;
                let both = clients[1].privacy(Some(Change::ModelSharing(true))).await?;
                assert!(both.consent_diagnostics && both.consent_model_sharing);
                assert_eq!(clients[2].privacy(None).await?, both);
                for account in &clients {
                    let ledger::History::Available(history) = account.ledger().await? else {
                        bail!("Phase 1 ledger fell back to the login-only balance");
                    };
                    ensure!(history.jtech_username == "Fixture" && history.balance_credits == 0);
                    ensure!(history.entries.is_empty() && history.preferences == Some(both));
                }
                let model = clients[2].privacy(Some(Change::Diagnostics(false))).await?;
                assert!(!model.consent_diagnostics && model.consent_model_sharing);
                clients[1]
                    .privacy(Some(Change::ModelSharing(false)))
                    .await?;
                assert_eq!(clients[0].privacy(None).await?, off);
                clients[0].privacy(Some(Change::Diagnostics(true))).await?;
                clients[1].privacy(Some(Change::ModelSharing(true))).await?;
                assert_eq!(clients[2].delete_telemetry().await?, off);
                assert_eq!(clients[0].privacy(None).await?, off);
                assert_eq!(clients[1].privacy(None).await?, off);
                let android = clients.pop().unwrap();
                let err = android
                    .renew(|_, _| async { bail!("Synthetic write failure") })
                    .await
                    .unwrap_err();
                ensure!(err.to_string().contains("It was revoked"));
                let remaining = clients[1].devices().await?;
                ensure!(remaining.len() == 2 && remaining.iter().all(|d| d.platform != "android"));
            }
            // Revoking one device must leave the other two signed in.
            for hosted in clients {
                hosted.credits().await?;
                hosted.revoke().await?;
                ensure!(
                    hosted
                        .credits()
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("Session expired")
                );
            }
            Ok(())
        })
}

#[test]
#[ignore = "requires Node 22.13+ and the broker checkout"]
fn private_notes_against_worker() -> Result<()> {
    paid_worker("privacy", async {
        let home = tempfile::tempdir()?;
        let client = fixture_account(home.path()).await?;
        ensure!(client.credits().await?.1 == 150);
        client.privacy(Some(crate::privacy::Change::ModelSharing(true))).await?;
        // Two minutes declared, one minute settled. Only shared audio earns 2 back.
        for (private, balance) in [(false, 142), (true, 132)] {
            let result = client.transcribe("take.wav", wav::sample(8000, 1, 960000), false, private).await?;
            ensure!(result["text"] == "שלום");
            let replay = client.job(field(&result, "job_id")?).await?;
            ensure!(replay["text"] == if private { "" } else { "שלום" });
            ensure!(client.credits().await?.1 == balance);
        }
        client.delete_telemetry().await?;
        client.revoke().await?;
        Ok(())
    })
}

#[test]
#[ignore = "requires Node 22.13+ and the broker checkout"]
fn review_rewards_against_worker() -> Result<()> {
    paid_worker("review", async {
        let home = tempfile::tempdir()?;
        let owner = fixture_account(home.path()).await?;
        let first = fixture_account(home.path()).await?;
        let second = fixture_account(home.path()).await?;
        owner.privacy(Some(crate::privacy::Change::ModelSharing(true))).await?;
        let audio = wav::sample(8000, 1, 240000);
        owner.transcribe("review.wav", audio.clone(), false, false).await?;
        let empty = owner.clip().await.err().context("Owner received own clip")?;
        ensure!(empty.to_string() == "No review clips are available right now.");
        let clip = first.clip().await?;
        ensure!(clip.audio == audio && clip.draft == "שלום");
        let correction = "שלום עליכם";
        ensure!(owner.correct(&clip.id, correction).await.is_err());
        ensure!(first.correct(&clip.id, correction).await? == "pending");
        let duplicate = first.correct(&clip.id, correction).await.unwrap_err();
        ensure!(duplicate.downcast_ref() == Some(&crate::ReviewClosed::AlreadySubmitted));
        ensure!(first.credits().await?.1 == 150);
        ensure!(first.clip().await.is_err());
        ensure!(second.clip().await?.id == clip.id);
        ensure!(second.correct(&clip.id, correction).await? == "pending");
        let closed = first.correct(&clip.id, correction).await.unwrap_err();
        ensure!(closed.downcast_ref() == Some(&crate::ReviewClosed::Unavailable));
        for reviewer in [first, second] {
            let crate::ledger::History::Available(history) = reviewer.ledger().await? else {
                anyhow::bail!("Missing review ledger");
            };
            ensure!(history.balance_credits == 165);
            ensure!(history.entries.iter().filter(|e| e.delta == 15).count() == 1);
            reviewer.revoke().await?;
        }
        owner.revoke().await?;
        Ok(())
    })
}

#[test]
#[ignore = "requires Node 22.13+ and the broker checkout"]
fn zip_review_against_worker() -> Result<()> {
    paid_worker("zip", async {
        let home = tempfile::tempdir()?;
        let owner = fixture_account(home.path()).await?;
        for mismatch in [false, true] {
            let archive = Archive::stage(
                "demo.zip".into(),
                &b"PK\x03\x04demo"[..],
                home.path(),
            )?;
            let result = owner.upload(archive, "Sample recording", |_| {}).await;
            if mismatch {
                let err = result.unwrap_err();
                let upload = err.downcast_ref::<UnconfirmedUpload>().context("Missing ZIP ID")?;
                ensure!(upload.submission_id.starts_with("sub_"));
                ensure!(err.to_string().contains(&upload.submission_id));
                ensure!(err.root_cause().to_string() == "Wrong submission receipt");
            } else {
                ensure!(result? == "review");
            }
        }
        ensure!(owner.credits().await?.1 == 150);
        owner.revoke().await?;
        Ok(())
    })
}

#[cfg(not(target_os = "android"))]
#[test]
#[ignore = "requires Node 22.13+ and the broker checkout"]
fn tui_login_stub_browser_and_mock_keyring_against_worker() -> Result<()> {
    run_worker("native-test.mjs", "tui-login", async {
        use std::sync::Arc;
        use tokio::io::AsyncWriteExt;
        let home = tempfile::tempdir()?;
        let store = Arc::new(keyring::Entry::new_with_credential(
            Box::<keyring::mock::MockCredential>::default(),
        ));
        // Failing browser launcher in TUI mode (print_link=false) fails cleanly.
        let err = match desktop::open_login_with("cli", false, |_| bail!("no browser")).await {
            Ok(_) => bail!("expected browser launch error"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("Could not open the browser"));
        assert!(matches!(store.get_password(), Err(keyring::Error::NoEntry)));

        // Cancel before exchange: drop BrowserReturn without touching keyring.
        let drive_stub = |url: &str| -> Result<()> {
            let start = url.to_owned();
            tokio::spawn(async move {
                let Ok(client) = http() else { return };
                let Ok(resp) = execute(client.get(&start)).await else {
                    return;
                };
                let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
                    return;
                };
                let Ok(parsed) = Url::parse(loc) else { return };
                let Some(port) = parsed.port() else { return };
                let target = format!(
                    "{}?{}",
                    parsed.path(),
                    parsed.query().unwrap_or_default()
                );
                if let Ok(mut s) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                    let _ = s
                        .write_all(format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
                        .await;
                }
            });
            Ok(())
        };
        let cancelled = desktop::open_login_with("cli", false, drive_stub).await?;
        drop(cancelled);
        assert!(matches!(store.get_password(), Err(keyring::Error::NoEntry)));

        // Accepted browser return writes to isolated MockCredential and works against Worker.
        let accepted = desktop::open_login_with("cli", false, drive_stub).await?;
        let token = accepted.finish_into(store.clone()).await?;
        assert_eq!(store.get_password()?, token);
        let hosted = Hosted::new(token)?.with_home(home.path());
        assert_eq!(hosted.credits().await?, ("Fixture".into(), 0));
        hosted.revoke().await?;
        assert!(hosted.credits().await.is_err());
        Ok(())
    })
}

#[test]
#[ignore = "requires Node 22.13+ and the broker checkout"]
fn links_submissions_inbox_and_model_against_worker() -> Result<()> {
    paid_worker("inbox", async {
        let home = tempfile::tempdir()?;
        let user = fixture_account(home.path()).await?;
        let receipt = user
            .submit_link("https://example.org/shiur.mp3", "Sample link")
            .await?;
        assert!(!receipt.is_empty());
        let subs = user.submissions().await?;
        assert!(
            subs.iter()
                .any(|s| s.kind == "link" && s.status == "review" && s.submission_id.starts_with("lnk_"))
        );
        // Duplicate link is rejected cleanly.
        assert!(
            user.submit_link("https://example.org/shiur.mp3", "Duplicate")
                .await
                .is_err()
        );
        let box1 = user.notifications().await?;
        user.mark_notifications_read(None).await?;
        let box2 = user.notifications().await?;
        assert!(box2.unread_count <= box1.unread_count);
        assert_eq!(box2.unread_count, 0);
        // latest_model returns signed metadata when staged or a clean error when absent;
        // if present, Debug formatting must redact download_url.
        if let Ok(model) = user.latest_model().await {
            let dbg = format!("{model:?}");
            assert!(dbg.contains("<redacted>") && !dbg.contains(&model.download_url));
        }
        user.revoke().await?;
        Ok(())
    })
}

async fn fixture_account(home: &Path) -> Result<Hosted> {
    let callback = "http://127.0.0.1:49152/callback";
    let flow = Login::new("desktop")?;
    let reply = execute(http()?.get(flow.url(callback))).await?;
    let link = reply.headers().get("location").context("Missing redirect")?.to_str()?;
    let code = flow.callback(link, callback)?;
    let token = flow.finish(&code, |_| std::future::ready(Ok(()))).await?;
    Ok(Hosted::new(token)?.with_home(home))
}

fn paid_worker(case: &str, test: impl std::future::Future<Output = Result<()>>) -> Result<()> {
    if !Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../broker/migrations/0003_phase1_hosted.sql")
        .is_file()
    {
        // Exercise the deployed login-only contract instead of counting an
        // unexecuted paid test as a pass. Never send traffic off loopback.
        return run_worker("native-test.mjs", case, async {
            let home = tempfile::tempdir()?;
            let account = fixture_account(home.path()).await?;
            match case {
                "privacy" => {
                    let reply = account.transcribe(
                        "private.wav", wav::sample(8000, 1, 8000), false, true,
                    ).await.unwrap_err();
                    ensure!(matches!(reply.downcast_ref::<PaidIssue>(), Some(PaidIssue::Unavailable)));
                }
                "review" => {
                    let error = account.clip().await.err().context("Unexpected review clip")?;
                    ensure!(error.to_string().contains("Clip review is unavailable"));
                }
                "zip" => {
                    let archive = Archive::stage(
                        "demo.zip".into(), &b"PK\x03\x04demo"[..], home.path(),
                    )?;
                    let error = account.upload(archive, "Sample recording", |_| {}).await.unwrap_err();
                    ensure!(error.to_string().contains("Your ZIP was not uploaded"));
                }
                _ => bail!("Missing login-only check for {case}"),
            }
            ensure!(account.credits().await? == ("Fixture".into(), 0));
            account.revoke().await
        });
    }
    run_worker("../crates/client/tests/paid-worker.mjs", case, test)
}

fn run_worker(script: &str, case: &str, test: impl std::future::Future<Output = Result<()>>) -> Result<()> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("node")
        .arg(script)
        .arg(case)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../broker"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line)?;
    let port = line.trim().parse::<u16>()?;
    SERVER.set(Some(SocketAddr::from(([127, 0, 0, 1], port))));
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(test);
    SERVER.set(None);
    drop(child.stdin.take());
    ensure!(
        child.wait()?.success(),
        "Local Worker fixture exited abnormally"
    );
    result
}
