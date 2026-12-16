use super::*;
use ratatui::{Terminal, backend::TestBackend};

fn screen() -> Screen {
    let mut s = Screen::default();
    s.hub.enabled = true;
    s.hub.hosted = true;
    s
}

fn render(s: &mut Screen, w: u16, h: u16) -> (String, Vec<Hit>) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut hits = vec![];
    term.draw(|f| {
        hits = draw_plain(f, s);
        draw(s, f);
    })
    .unwrap();
    (super::super::tests::rendered_text(&term), hits)
}
fn press(s: &mut Screen, code: KeyCode) {
    input(s, Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

#[test]
fn hosted_start_and_signed_out_send_keep_local_service_asleep() {
    for (w, h) in [(24, 10), (39, 12), (40, 16), (86, 22), (150, 40)] {
        let mut s = screen();
        let (start, mut rx) = oneshot::channel();
        s.hub.local_start = Some(start);
        s.model_update = Some("first".into());
        s.input = "hello".into();
        let (ui, hits) = render(&mut s, w, h);
        assert!(
            !ui.contains("Hosted") && !ui.contains("Sign in") && !ui.contains("speech model"),
            "{ui}"
        );
        for a in [Click::Account, Click::Service] {
            let hit = hits.iter().find(|x| x.action == a).unwrap();
            assert!(hit.area.y <= 2 && hit.area.right() <= w);
        }
        submit(&mut s, None);
        assert!(!s.busy && s.hub.opened() && s.input == "hello");
        assert!(render(&mut s, w, h).0.contains("JTech"), "{w}");
        press(&mut s, KeyCode::Esc);
        assert!(rx.try_recv().is_err());
        choose(&mut s, Local);
        assert!(rx.try_recv().is_ok() && !s.hub.hosted);
        assert_eq!(s.input, "hello");
    }
}

#[test]
fn account_keeps_balance_off_header_and_requires_revoke_confirmation() {
    let mut s = screen();
    s.hub
        .apply(Reply::Balance("example".into(), 1234), false)
        .unwrap();
    let (header, _) = render(&mut s, 100, 24);
    assert!(!header.contains("@example") && !header.contains("credits"));
    choose(&mut s, Account);
    let (page, _) = render(&mut s, 100, 24);
    assert!(
        page.contains("credits")
            && page.contains("Credit history")
            && page.contains("Earn credits")
    );
    choose(&mut s, All);
    press(&mut s, KeyCode::Enter);
    assert!(s.hub.work.is_none() && s.hub.account.is_some());
    let items = commands(&s);
    for a in [Devices, Privacy, Job, Archive, Clip, Files, History, Logout] {
        assert!(items.iter().any(|(_, item)| *item == a));
    }
}

#[test]
fn route_tracks_payload_without_relabeling_a_draft() {
    let mut s = screen();
    s.hub.account = Some(("example".into(), Some(1)));
    choose(&mut s, Speech);
    assert_eq!(s.hub.operation(true, ""), client::Operation::SpeechEnglish);
    assert_eq!(s.hub.operation(false, ""), client::Operation::TextEnglish);
    choose(&mut s, Yiddish);
    assert_eq!(s.hub.operation(false, ""), client::Operation::TextYiddish);
    assert_eq!(s.hub.operation(true, ""), client::Operation::Transcribe);
    choose(&mut s, Private);
    s.attachment = Some("note.wav".into());
    choose(&mut s, Local);
    assert!(s.hub.hosted && s.hub.is_private());
}

#[test]
fn hub_operation_auto_detects_draft_direction() {
    let mut s = screen();
    s.hub.hosted = true;
    assert_eq!(
        s.hub.operation(false, "I need the עירוב times tonight"),
        client::Operation::TextYiddish
    );
    assert_eq!(
        s.hub.operation(false, "מיר גייען צום meeting היינט"),
        client::Operation::TextEnglish
    );
    assert_eq!(
        s.hub.operation(false, "hello"),
        client::Operation::TextYiddish
    );
    assert_eq!(
        s.hub.operation(false, "שלום"),
        client::Operation::TextEnglish
    );
    assert_eq!(s.hub.operation(false, ""), client::Operation::TextEnglish);
    assert_eq!(s.hub.route(false, "hello"), "Hosted · English to Yiddish");
    assert_eq!(s.hub.route(false, "שלום"), "Hosted · Yiddish to English");
    s.hub.to_yiddish = true;
    assert_eq!(
        s.hub.operation(false, "שלום"),
        client::Operation::TextYiddish
    );
}

#[tokio::test]
async fn cancelled_paid_request_remembers_only_the_job_and_preserves_the_take() {
    let mut s = screen();
    s.attachment = Some("take.wav".into());
    s.own_take = true;
    s.busy = true;
    let (tx, reply) = oneshot::channel();
    let (job, queued) = sync::channel();
    s.hub.submission = Some(Submission {
        started: std::time::Instant::now(),
        task: tokio::spawn(std::future::pending()),
        reply,
        queued,
        source: Source::Audio("take.wav".into()),
        private: true,
    });
    job.send("job1".into()).unwrap();
    cancel(&mut s);
    assert!(tx.send(Ok(json!({"text":"late"}))).is_err());
    assert_eq!(s.hub.job_id, "job1");
    assert!(s.own_take && !s.busy && s.plain_log.is_empty());
    assert_eq!(s.attachment.as_deref(), Some(Path::new("take.wav")));
    assert!(render(&mut s, 80, 24).0.contains("Check job status"));
    press(&mut s, KeyCode::Enter);
    assert_eq!(s.hub.panel.as_ref().unwrap().value(), "job1");
}

#[tokio::test]
async fn private_audio_is_not_in_either_saved_tab_or_bulk_export() {
    let mut s = screen();
    s.attachment = Some("private.wav".into());
    s.input = "typed draft".into();
    let p = Submission {
        started: std::time::Instant::now(),
        task: tokio::spawn(async {}),
        reply: oneshot::channel().1,
        queued: sync::channel().1,
        source: Source::Audio("private.wav".into()),
        private: true,
    };
    finish(&mut s, &p, json!({"text":"secret"})).unwrap();
    s.plain_log.push((false, "public".into()));
    s.tracks.insert(2, vec![]);
    assert_eq!(s.input, "typed draft");
    assert_eq!(
        sessions::format_export(&s, "txt", None).unwrap().trim(),
        "public"
    );
    for _ in 0..2 {
        let capture = Resume::capture(&s);
        let json = serde_json::to_string(&capture).unwrap();
        assert!(
            !json.contains("secret") && !json.contains("private.wav") && json.contains("public")
        );
        let tracks = if s.chat {
            capture.other_tracks
        } else {
            capture.tracks
        };
        assert!(tracks.contains_key(&0));
        switch_mode(&mut s);
    }
}

#[tokio::test]
async fn interrupted_login_cannot_apply_late_result() {
    let mut s = screen();
    let (tx, rx) = oneshot::channel::<()>();
    s.hub.panel = Some(Panel::new("Login", "Waiting"));
    s.hub.launch(
        async move {
            rx.await?;
            Ok(Reply::Balance("late".into(), 1))
        },
        true,
    );
    press(&mut s, KeyCode::Esc);
    let _ = tx.send(());
    tokio::task::yield_now().await;
    assert!(!poll(&mut s) && s.hub.account.is_none() && !s.hub.opened());
}

#[test]
fn signed_out_microphone_actions_keep_hosted_and_leave_mic_closed() {
    for action in 0..3 {
        let mut s = screen();
        match action {
            0 => super::super::reader::toggle(&mut s, false),
            1 => start_live(&mut s, false),
            _ => choose(&mut s, Dictate),
        }
        assert!(s.live.is_none() && s.recording.is_none() && s.hub.hosted);
        assert!(render(&mut s, 80, 24).0.contains("Sign in"));
    }
}

#[test]
fn chat_keeps_the_speech_route_and_drafts() {
    let mut s = screen();
    s.hub.account = Some(("example".into(), Some(1)));
    s.input = "draft".into();
    choose(&mut s, Speech);
    choose(&mut s, LocalChat);
    assert!(s.chat && s.hub.hosted && s.hub.speech);
    choose(&mut s, English);
    assert!(!s.chat && s.hub.hosted && !s.hub.speech);
    assert_eq!(s.input, "draft");
    choose(&mut s, Local);
    choose(&mut s, Yiddish);
    assert!(!s.hub.hosted);
    choose(&mut s, Speech);
    assert!(!s.hub.hosted && s.hub.opened());
    choose(&mut s, ConfirmSpeech);
    assert!(LiveHost::selected(&s).unwrap().english);
}

#[test]
fn dictated_text_stays_in_the_current_draft() {
    let mut s = screen();
    s.hub.hosted = false;
    s.busy = true;
    s.input = "existing".into();
    s.other_input = "other".into();
    let (tx, _) = mpsc::unbounded_channel();
    events::apply(&mut s, Update::Dictated(Ok("שלום".into())), &tx);
    assert_eq!(s.input, "existing שלום");
    assert_eq!(s.other_input, "other");
    assert!(s.plain_log.is_empty() && !s.busy);
}

#[test]
fn paid_failures_offer_recovery_and_never_resend() {
    let mut s = screen();
    s.hub.account = Some(("example".into(), Some(100)));
    s.hub.panel = Some(s.hub.failure(&client::PaidIssue::Credits.into()));
    assert!(render(&mut s, 80, 24).0.contains("Earn credits"));
    s.hub.panel = Some(
        s.hub.failure(
            &client::PaidIssue::Unconfirmed {
                job: Some("pending-1".into()),
                reason: "Offline".into(),
                sign_in: false,
            }
            .into(),
        ),
    );
    press(&mut s, KeyCode::Enter);
    assert_eq!(s.hub.panel.as_ref().unwrap().value(), "pending-1");
    s.hub.panel = Some(s.hub.failure(&client::PaidIssue::SignIn.into()));
    assert!(s.hub.account.is_none() && s.hub.account_icon().0 == "sign-in");
    assert!(!s.hub.submitting() && s.hub.work.is_none());
}

#[tokio::test]
async fn stopping_a_batch_completes_only_the_active_file() -> Result<()> {
    use axum::{Json, Router, routing::post};
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir)?;
    let path = dir.join("sample.wav");
    std::fs::write(&path, crate::asr::wav(&[0.; 800])?)?;
    let (send, mut received) = mpsc::unbounded_channel();
    let router = Router::new().route(
        "/v1/audio/transcriptions",
        post(move || async move {
            send.send(()).unwrap();
            Json(json!({"text":"first"}))
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let mut s = screen();
    s.hub.hosted = false;
    s.hub.local_api = Some(client::LocalService::new(
        reqwest::Client::new(),
        &format!("http://{}", listener.local_addr()?),
    ));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    choose(&mut s, Files);
    input(
        &mut s,
        Event::Paste(format!("{}\n{}", path.display(), path.display())),
    );
    press(&mut s, KeyCode::Enter);
    assert!(render(&mut s, 80, 24).0.contains("2 files"));
    assert!(!s.busy);
    choose(&mut s, StartFiles(true));
    cancel(&mut s);
    assert!(s.hub.batching());
    tokio::time::timeout(Duration::from_secs(5), async {
        while s.busy {
            tokio::task::yield_now().await;
            poll(&mut s);
        }
    })
    .await?;
    assert_eq!(s.plain_log.len(), 2, "{}", s.notice);
    assert_eq!(s.plain_log[1].1, "first");
    assert!(received.try_recv().is_ok() && received.try_recv().is_err());
    assert!(s.notice.contains("1 of 2") && Resume::capture(&s).plain_log.is_empty());
    server.abort();
    std::fs::remove_file(path)?;
    std::fs::remove_dir(dir)?;
    Ok(())
}

#[test]
fn unavailable_balance_does_not_prompt_for_another_login() {
    let mut s = screen();
    s.hub.apply(Reply::UnknownBalance, true).unwrap();
    assert_eq!(s.hub.account_icon().0, "profile");
    assert!(s.hub.summary().contains("unavailable"));
    assert!(commands(&s).iter().any(|(_, a)| *a == Logout));
}
#[test]
fn hosted_retry_requires_a_new_decision() {
    let mut s = screen();
    s.hub.account = Some(("tester".into(), Some(1)));
    retry(&mut s, 1);
    assert!(s.hub.opened() && !s.busy);
    choose(&mut s, Close);
    assert!(!s.hub.opened() && !s.hub.submitting());
}

#[test]
fn batch_paste_keeps_terminal_line_separators() {
    let mut panel = Panel::form("Batch", "", String::new(), "Review files", ReviewFiles);
    panel.input(Event::Paste("one.wav\rtwo.wav\r\nthree.wav".into()));
    assert_eq!(panel.value(), "one.wav\ntwo.wav\nthree.wav");
}

#[test]
fn service_badges_share_a_single_tab_stop() {
    let mut s = screen();
    s.hub.speech = true;
    s.hub.private = true;
    let (_, hits) = render(&mut s, 100, 24);
    s.focus = Some(Click::Service);
    crate::tui::navigation::advance(&mut s, &hits, false);
    assert_ne!(s.focus, Some(Click::Service));
}

#[tokio::test]
async fn login_cancel_save_lock_and_logout_transitions() {
    let mut s = screen();
    // Waiting on browser is cancelable via Esc and never sets an account.
    s.hub.panel = Some(Panel::new(
        "3Yiddish",
        "Finish signing in with JTech Forums in your browser. Esc cancels.",
    ));
    s.hub.launch(std::future::pending(), true);
    assert!(s.hub.work.as_ref().unwrap().cancel);
    press(&mut s, KeyCode::Esc);
    assert!(s.hub.work.is_none() && s.hub.account.is_none());

    // Saving an accepted session is NOT cancelable via Esc.
    s.hub.panel = Some(Panel::new("JTech Forums", "Saving your session…"));
    let (tx, rx) = oneshot::channel::<()>();
    s.hub.launch(
        async move {
            let _ = rx.await;
            Ok(Reply::Balance("fixture".into(), 150))
        },
        false,
    );
    press(&mut s, KeyCode::Esc);
    assert!(s.hub.work.is_some());
    let _ = tx.send(());
    tokio::time::timeout(Duration::from_secs(2), async {
        while !poll(&mut s) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(s.hub.account, Some(("fixture".into(), Some(150))));
    assert!(render(&mut s, 80, 24).0.contains("150 credits"));

    #[cfg(not(target_os = "android"))]
    {
        s.hub.apply(Reply::LocalLogout, true).unwrap();
        assert!(s.hub.account.is_none());
        assert!(render(&mut s, 80, 24).0.contains("Signed out locally"));
    }

    s.hub.account = Some(("fixture".into(), Some(150)));
    s.hub.job_id = "job-old".into();
    s.hub.apply(Reply::SignedOut, true).unwrap();
    assert!(s.hub.account.is_none() && s.hub.job_id.is_empty());
    assert!(render(&mut s, 80, 24).0.contains("JTech Forums sign-in"));
}

#[tokio::test]
async fn contribution_clip_zip_link_and_dispute_round_trips() -> Result<()> {
    let mut s = screen();
    s.hub.account = Some(("fixture".into(), Some(150)));
    choose(&mut s, Earn);
    let earn = render(&mut s, 80, 24).0;
    for label in [
        "Correct a clip",
        "Upload a ZIP",
        "Submit a link",
        "My submissions",
    ] {
        assert!(earn.contains(label), "{earn}");
    }

    // Clip staging, oversized rejection, transient retry keeping edited draft, and cleanup.
    s.hub.apply(
        Reply::Clip(client::Clip {
            id: "c1".into(),
            draft: "שלום".into(),
            audio: crate::asr::wav(&[0.0; 160])?,
        }),
        true,
    )?;
    let wav_path = s.hub.clip_path.clone().unwrap();
    assert!(wav_path.is_file());
    let oversized = "א".repeat(4001);
    s.hub.panel = Some(Panel::form(
        "Correct a clip",
        "",
        oversized,
        "Submit",
        Correct,
    ));
    assert!(s.hub.perform(Correct, false).is_err());
    assert!(s.hub.clip.is_some() && wav_path.is_file());

    // Simulate transient error during Correct: keeps clip and edited draft.
    s.hub.clip.as_mut().unwrap().draft = "שלום עליכם".into();
    s.hub.panel = Some(Panel::new("Earn credits", "Submitting correction…"));
    s.hub
        .launch(async { Err(anyhow::anyhow!("transient 503")) }, false);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !poll(&mut s) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(s.hub.panel.as_ref().unwrap().value(), "שלום עליכם");
    assert!(wav_path.is_file());

    // ReviewClosed clears clip and removes temp WAV.
    s.hub.launch(
        async { Err(client::ReviewClosed::AlreadySubmitted.into()) },
        false,
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while !poll(&mut s) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(s.hub.clip.is_none() && !wav_path.exists());

    // Successful message also cleans up a staged clip.
    s.hub.apply(
        Reply::Clip(client::Clip {
            id: "c2".into(),
            draft: "גוט".into(),
            audio: crate::asr::wav(&[0.0; 160])?,
        }),
        true,
    )?;
    let wav2 = s.hub.clip_path.clone().unwrap();
    s.hub.apply(Reply::Message("pending".into()), true)?;
    assert!(s.hub.clip.is_none() && !wav2.exists());

    // ZIP staging, note limit check, progress display, and UnconfirmedUpload receipt.
    #[cfg(not(target_os = "android"))]
    {
        let dir = std::env::temp_dir().join(format!("3y-tui-zip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir)?;
        let zip_path = dir.join("sample.zip");
        std::fs::write(&zip_path, b"PK\x03\x04demo")?;
        choose(&mut s, Archive);
        input(&mut s, Event::Paste(zip_path.display().to_string()));
        choose(&mut s, Note);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !poll(&mut s) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(s.hub.archive.is_some());
        assert!(render(&mut s, 80, 24).0.contains("sample.zip"));
        s.hub.panel = Some(Panel::form(
            "Review ZIP",
            "",
            "א".repeat(1001),
            "Send",
            Upload,
        ));
        assert!(s.hub.perform(Upload, false).is_err());
        assert!(s.hub.archive.is_some());

        let (ptx, prx) = sync::channel();
        let (utx, urx) = oneshot::channel::<Result<Reply>>();
        s.hub.upload_progress = Some(prx);
        s.hub.panel = Some(Panel::new("Earn credits", "Uploading for review…"));
        s.hub.launch(async move { urx.await? }, false);
        ptx.send(client::UploadProgress::Uploading(50)).unwrap();
        assert!(poll(&mut s));
        assert!(s.hub.panel.as_ref().unwrap().body.contains("50"));

        utx.send(Err(anyhow::Error::msg(client::UnconfirmedUpload {
            submission_id: "sub_999".into(),
        })))
        .ok();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !poll(&mut s) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(s.hub.account.is_some());
        assert!(render(&mut s, 80, 24).0.contains("sub_999"));
        let _ = std::fs::remove_file(zip_path);
        let _ = std::fs::remove_dir(dir);
    }

    // SubmitLink form opens and Dispute rejects missing reason cleanly.
    choose(&mut s, SubmitLink);
    assert!(render(&mut s, 80, 24).0.contains("Submit a link"));
    choose(&mut s, Dispute);
    input(&mut s, Event::Paste("sub_only".into()));
    assert!(s.hub.perform(SendDispute, false).is_err());
    Ok(())
}

#[tokio::test]
async fn paid_job_completion_recovery_and_no_silent_local_switch() -> Result<()> {
    let mut s = screen();
    s.hub.account = Some(("fixture".into(), Some(150)));
    s.input = "א גוטן".into();
    let (tx, reply) = oneshot::channel();
    let (qtx, queued) = sync::channel();
    s.hub.submission = Some(Submission {
        started: std::time::Instant::now(),
        task: tokio::spawn(std::future::pending()),
        reply,
        queued,
        source: Source::Text("א גוטן".into()),
        private: false,
    });
    s.busy = true;
    qtx.send("job_42".into()).unwrap();
    tx.send(Ok(json!({"text": "Good day", "job_id": "job_42"})))
        .unwrap();
    assert!(poll(&mut s));
    assert!(!s.busy && s.input.is_empty());
    assert_eq!(s.hub.job_id, "job_42");
    assert_eq!(
        s.plain_log,
        vec![(true, "א גוטן".into()), (false, "Good day".into())]
    );
    // Completed hosted job invalidates cached balance and starts a background refresh.
    assert_eq!(s.hub.account, Some(("fixture".into(), None)));
    assert!(s.hub.work.is_some());
    s.hub.work = None;

    // Recovered hosted job stays in the panel and never enters plain_log or saved history.
    s.hub.apply(
        Reply::Job(json!({"job_id": "job_99", "status": "running"})),
        true,
    )?;
    assert!(render(&mut s, 80, 24).0.contains("Check again"));
    s.hub.apply(
        Reply::Job(json!({"job_id": "job_99", "status": "completed", "text": "recovered only"})),
        true,
    )?;
    assert!(render(&mut s, 80, 24).0.contains("recovered only"));
    assert!(!s.plain_log.iter().any(|(_, t)| t.contains("recovered")));
    assert!(!serde_json::to_string(&Resume::capture(&s))?.contains("recovered"));

    // No PaidIssue ever silently switches from Hosted to Local.
    for issue in [
        client::PaidIssue::Unavailable,
        client::PaidIssue::Offline { refunded: false },
        client::PaidIssue::Offline { refunded: true },
        client::PaidIssue::AudioLimit(15),
        client::PaidIssue::Paused,
        client::PaidIssue::Capacity,
        client::PaidIssue::RateLimited,
        client::PaidIssue::Credits,
    ] {
        s.hub.hosted = true;
        s.hub.account = Some(("fixture".into(), Some(100)));
        let (tx, reply) = oneshot::channel();
        s.hub.submission = Some(Submission {
            started: std::time::Instant::now(),
            task: tokio::spawn(std::future::pending()),
            reply,
            queued: sync::channel().1,
            source: Source::Text("test".into()),
            private: false,
        });
        s.busy = true;
        tx.send(Err(issue.into())).unwrap();
        assert!(poll(&mut s));
        assert!(s.hub.hosted && !s.busy);
    }
    Ok(())
}

#[tokio::test]
async fn model_switcher_defaults_to_hosted_asks_before_download_and_fits_widths() {
    let mut s = screen();
    s.catalog = crate::model::bundled_catalog()
        .into_iter()
        .filter(|m| m.engine.as_deref() != Some("omnilingual") || cfg!(feature = "omni"))
        .map(|m| crate::model::Listing {
            size: m.files.iter().map(|f| f.size).sum(),
            label: m.label.unwrap_or_else(|| m.version.clone()),
            version: m.version,
            installed: false,
            tag: m.tag,
            engine: m.engine.unwrap_or_else(|| "whisper".into()),
        })
        .collect();
    assert!(
        commands(&s)
            .iter()
            .any(|(name, a)| *name == "Model" && *a == Service)
    );

    choose(&mut s, Service);
    for (w, h) in [(80, 24), (40, 30)] {
        let (ui, _) = render(&mut s, w, h);
        assert!(ui.contains("Hosted"), "{w}x{h}:\n{ui}");
        assert!(ui.contains("Frontier 7B"), "{w}x{h}:\n{ui}");
        assert!(ui.contains("Frontier v4"), "{w}x{h}:\n{ui}");
        assert!(ui.contains("Frontier v3"), "{w}x{h}:\n{ui}");
        assert!(ui.contains("Whisper-turbo"), "{w}x{h}:\n{ui}");
        if cfg!(feature = "omni") {
            assert!(ui.contains("Omnilingual"), "{w}x{h}:\n{ui}");
        }
        assert!(
            !ui.contains("Live streams microphone audio"),
            "no explanatory paragraph: {ui}"
        );
        assert!(
            !ui.contains("Hosted · Frontier v4"),
            "never hard-code hosted model name: {ui}"
        );
    }

    // Picking an uninstalled model opens confirmation instead of silently switching or downloading.
    choose(&mut s, PickModel(1));
    assert!(s.hub.hosted, "must stay hosted before confirming download");
    assert_eq!(s.model_card, Some(1));
    let (confirm_ui, hits) = render(&mut s, 80, 24);
    assert!(confirm_ui.contains("Download Frontier v4?"), "{confirm_ui}");
    assert!(hits.iter().any(|h| h.action == Click::GetModel(1)));
    assert!(hits.iter().any(|h| h.action == Click::ModelNotNow));

    // Selecting Hosted keeps default hosted state.
    s.model_card = None;
    choose(&mut s, Hosted);
    assert!(s.hub.hosted);
}
