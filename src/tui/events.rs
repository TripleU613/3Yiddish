use super::*;

pub(super) fn apply(
    state: &mut Screen,
    update: Update,
    play_jobs: &mpsc::UnboundedSender<playground::Job>,
) {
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
                        && let Some(status) = state.status.as_mut().and_then(Value::as_object_mut)
                    {
                        status.insert("compute".into(), v);
                    }
                }
                Err(e) => state.notice = format!("Engine: {e}"),
            }
        }
        Update::AppAvailable(app) => state.app_update = app,
        Update::ModelAvailable(model) => {
            state.model_update = model;
        }
        Update::Catalog(list) => {
            state.catalog = list;
            state.hub.refresh_active_model();
            state.model_switch = model_switch_label(&state.catalog);
            hub::refresh_service_page(state);
        }
        Update::ModelReady(version, label) => {
            state.hub.active_model = Some((version, label.clone()));
            state.model_switch = Some(label);
            if state.hub.enabled {
                state.hub.hosted = false;
                state.hub.speech = false;
                state.hub.start_local();
                if state.chat {
                    switch_mode(state);
                }
            }
            hub::refresh_service_page(state);
        }
        Update::Progress(label, done, total) => {
            state.progress = Some((label, done, total));
        }
        Update::ChatSize(size) => state.chat_size = size,
        Update::ChatReady => {
            if !state.chat {
                switch_mode(state);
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
        Update::Play(answer) => playground::answer(state, answer, play_jobs),
        Update::Recorded(path, result) if state.play.pending.as_ref() == Some(&path) => {
            playground::recorded(state, path, result, play_jobs);
        }
        Update::Recorded(path, result) => {
            state.busy = false;
            match result {
                Ok((seconds, levels)) => {
                    state.voices.insert(
                        review::PREVIEW,
                        Voice {
                            path: path.clone(),
                            seconds,
                            peaks: peaks(&levels),
                        },
                    );
                    state.attachment = Some(path);
                    state.own_take = true;
                }
                Err(error) => {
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
                review::stage(state, path.into());
            }
        }
        Update::Preview(text) => state.preview.push(clean(&text)),
        Update::Heard(said, value) => {
            state.preview.clear();
            state
                .tracks
                .insert(state.plain_log.len(), transcript::parse(&said, &value));
            state.plain_log.push((true, said));
        }
        Update::Done(result) => {
            state.preview.clear();
            state.busy = false;
            match result {
                Ok(value) => {
                    state.notice.clear();
                    let answer = value["text"].as_str().unwrap_or_default().trim();
                    if answer.is_empty() {
                        state.notice = "Could not hear anything.".into();
                    } else {
                        if !state.chat {
                            state
                                .tracks
                                .insert(state.plain_log.len(), transcript::parse(answer, &value));
                        }
                        state.plain_log.push((false, answer.to_owned()));
                    }
                }
                Err(error) => state.notice = plain_alert(&error),
            }
        }
        Update::Dictated(result) => {
            state.busy = false;
            if state.hub.hosted {
                state.hub.refresh();
            }
            match result {
                Ok(text) => {
                    if !state.input.is_empty() && !state.input.ends_with(char::is_whitespace) {
                        state.input.push(' ');
                    }
                    state.input.push_str(&clean(&text));
                    state.editor = Default::default();
                    state.notice = "Dictation added to draft".into();
                }
                Err(error) => state.notice = plain_alert(&error),
            }
            state.notice_since = None;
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
                        if value["skipped"].as_bool().unwrap_or(false) {
                            if let Some(live) = &mut state.live {
                                live.in_flight = false;
                            }
                        } else {
                            let gpu_fallback = value["gpu_fallback"].as_bool().unwrap_or(false);
                            let srv_took = value["took_ms"].as_u64().unwrap_or(took_ms);
                            let srv_audio = value["audio_ms"].as_u64().unwrap_or(audio_ms);
                            let text = value["text"].as_str().unwrap_or_default().trim().to_owned();
                            if let Some(live) = &mut state.live {
                                live.record_result(kind, &text, srv_audio, srv_took, gpu_fallback);
                            }
                            if gpu_fallback && state.notice.is_empty() {
                                state.notice = "GPU unavailable — switched to CPU.".into();
                            }
                            sync_live_bubble(state);
                        }
                    }
                    Err(error) => {
                        let expired = error.is::<three_yiddish_client::SessionExpired>()
                            || matches!(
                                error.downcast_ref::<three_yiddish_client::PaidIssue>(),
                                Some(
                                    three_yiddish_client::PaidIssue::SignIn
                                        | three_yiddish_client::PaidIssue::Unconfirmed {
                                            sign_in: true,
                                            ..
                                        }
                                )
                            );
                        if state.live_host.is_some() {
                            archive_live(state);
                        } else if let Some(live) = &mut state.live {
                            live.in_flight = false;
                        }
                        if expired && state.hub.enabled && !state.hub.opened() {
                            hub::choose(state, hub::Action::Account);
                        }
                        state.notice = plain_alert(&error.to_string());
                        state.notice_since = None;
                    }
                }
            }
        }
    }
}

pub(super) fn expire_notice(state: &mut Screen, now: std::time::Instant) {
    // Alerts go away by themselves after a few seconds.
    if state.notice.is_empty() {
        state.notice_since = None;
    } else if state
        .notice_since
        .as_ref()
        .is_none_or(|(text, _)| *text != state.notice)
    {
        state.notice_since = Some((state.notice.clone(), now));
    } else if state
        .notice_since
        .as_ref()
        .is_some_and(|(_, at)| now.saturating_duration_since(*at).as_secs() >= 4)
    {
        state.notice.clear();
    }
}
