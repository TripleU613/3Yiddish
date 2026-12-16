use super::*;

/// What a click does. Most act at once; the rest come back as the key that does the same.
pub(super) fn click(
    state: &mut Screen,
    action: Click,
    tx: &mpsc::UnboundedSender<Update>,
    compute_actions: &mpsc::UnboundedSender<bool>,
    pair_actions: &mpsc::UnboundedSender<bool>,
    play_jobs: &mpsc::UnboundedSender<playground::Job>,
) -> Result<Option<KeyEvent>> {
    let code = match action {
        Click::Account | Click::Service => {
            hub::choose(
                state,
                if action == Click::Account {
                    hub::Action::Account
                } else {
                    hub::Action::Service
                },
            );
            return Ok(None);
        }
        Click::CancelTranscription => {
            stream::Pending::cancel(state);
            return Ok(None);
        }
        Click::Commands => {
            return Ok(Some(KeyEvent::new(
                KeyCode::Char('k'),
                KeyModifiers::CONTROL,
            )));
        }
        Click::Key(code) => code,
        Click::Play(action) => {
            let was = state.play.view;
            let done = playground::click(state, action, play_jobs);
            // The Contribute button says where it took you.
            if action == PlayClick::Toggle && state.play.view != was && state.notice.is_empty() {
                state.notice = if state.play.view {
                    "Contribute: say a few things and fix the words."
                } else if state.chat {
                    "Back to the chat."
                } else {
                    "Back to transcribing."
                }
                .into();
            }
            return done;
        }
        Click::Pair => {
            // The chip opens the view, and closes it again.
            state.pair_view = !state.pair_view;
            if state.pair_view && !paired(state) && !state.pair_busy {
                pair_actions.send(true)?;
                state.pair_busy = true;
            }
            return Ok(None);
        }
        Click::PairBack => {
            state.pair_view = false;
            return Ok(None);
        }
        Click::Unpair => {
            if !state.pair_busy {
                pair_actions.send(false)?;
                state.pair_busy = true;
            }
            state.pair_view = false;
            return Ok(None);
        }
        Click::Record => KeyCode::F(10),
        Click::Live => KeyCode::F(11),
        Click::Compute => {
            if let Some(gpu) = switch_compute(state) {
                compute_actions.send(gpu)?;
                state.notice = if gpu {
                    "Now running on the graphics card."
                } else {
                    "Now running on the processor."
                }
                .into();
            }
            return Ok(None);
        }
        Click::RemoveAttachment => {
            review::discard(state);
            return Ok(None);
        }
        Click::Attach => {
            pick_file(tx.clone());
            return Ok(None);
        }
        Click::VoiceToggle(index) => {
            voice_toggle(state, index);
            return Ok(None);
        }
        Click::VoiceSeek(index, permille) => {
            voice_seek(state, index, permille);
            return Ok(None);
        }
        Click::Message(i) => {
            state.hover = Some(messages::Hover::Message(i));
            return Ok(None);
        }
        Click::Retry(i) => {
            state.retry = Some(i);
            state.hover = None;
            return Ok(None);
        }
        Click::Edit(i) => {
            state.hover = None;
            state.edit_mode = true;
            state.notice = "Click a word to correct it".into();
            if state
                .plain_log
                .get(i)
                .is_some_and(|(_, text)| text.split_whitespace().count() == 1)
            {
                transcript::select(state, i, 0, true);
            }
            return Ok(None);
        }
        Click::Export(i) => {
            state.notice = match sessions::export(state, "txt", Some(i)) {
                Ok(path) => format!("Saved {}", path.display()),
                Err(e) => e.to_string(),
            };
            return Ok(None);
        }
        Click::Word(i, n) => {
            transcript::select(state, i, n, state.edit_mode);
            return Ok(None);
        }
        Click::CopyAt(index) => {
            if let Some((_, text)) = state.plain_log.get(index).cloned() {
                copy_text(state, &text, tx);
                state.copied = Some((index, std::time::Instant::now()));
            }
            return Ok(None);
        }
        Click::UpdateApp => {
            state.upgrading = true;
            state.notice = "Downloading the new version…".into();
            let tx = tx.clone();
            std::thread::spawn(move || {
                let text = match crate::update::update() {
                    Ok(Some(v)) => format!("Updated to {v}. Click Refresh to start it."),
                    Ok(None) => "Already up to date.".into(),
                    Err(e) => crate::model::plain_error(&e),
                };
                let _ = tx.send(Update::Upgrade(text, true));
            });
            state.app_update = None;
            return Ok(None);
        }
        Click::UpdateModel
            if state.model_update.as_deref() == Some("first")
                && state.catalog.first().is_some_and(|m| !m.installed) =>
        {
            state.model_card = Some(0);
            return Ok(None);
        }
        Click::UpdateModel => {
            state.upgrading = true;
            let tx = tx.clone();
            let label = state.model_update.take();
            std::thread::spawn(move || {
                let mut last = 101;
                let result = crate::model::pull_updates(
                    &crate::paths::models(),
                    &mut |name, done, total| {
                        let pct = done * 100 / total.max(1);
                        if pct != last {
                            last = pct;
                            let _ = tx.send(Update::Upgrade(
                                format!("Downloading {name}: {pct}%"),
                                false,
                            ));
                        }
                    },
                );
                let text = match result {
                    Ok(v) => format!("Model {v} is installed and active."),
                    Err(e) => {
                        let _ = tx.send(Update::Again(label));
                        crate::model::plain_error(&e)
                    }
                };
                let _ = tx.send(Update::Upgrade(text, true));
            });
            return Ok(None);
        }
        Click::Mode if !state.chat && chat_missing(state) => {
            // Chat is not here yet: ask before downloading it.
            match state.chat_size {
                Some(_) => state.chat_card = true,
                None => {
                    state.notice =
                        "Chat cannot be downloaded right now; check the connection.".into()
                }
            }
            return Ok(None);
        }
        Click::GetChat => {
            state.chat_card = false;
            state.upgrading = true;
            state.progress = Some(("chat".into(), 0, state.chat_size.unwrap_or(0)));
            let tx = tx.clone();
            std::thread::spawn(move || {
                let result = crate::chat::pull(&mut |done, total| {
                    let _ = tx.send(Update::Progress("chat".into(), done, total));
                });
                let text = match result {
                    Ok(()) => {
                        let _ = tx.send(Update::ChatReady);
                        "Chat is ready: talk or type, and it answers in Yiddish.".to_owned()
                    }
                    Err(e) => crate::model::plain_error(&e),
                };
                let _ = tx.send(Update::Upgrade(text, true));
            });
            return Ok(None);
        }
        Click::Mode => {
            switch_mode(state);
            state.notice = if state.chat {
                "Chat: talk or type, and it answers."
            } else {
                "Transcribe: it writes down what you say."
            }
            .into();
            return Ok(None);
        }
        Click::SwitchModel if state.hub.enabled => {
            hub::choose(state, hub::Action::Service);
            return Ok(None);
        }
        Click::SwitchModel if !state.catalog.is_empty() => {
            let root = crate::paths::models();
            let now = crate::model::current(&root).map(|(v, ..)| v);
            let at = state
                .catalog
                .iter()
                .position(|m| Some(&m.version) == now.as_ref());
            let next = at.map_or(0, |i| (i + 1) % state.catalog.len());
            let pick = state.catalog[next].clone();
            if pick.installed {
                match crate::model::use_version(&root, &pick.version) {
                    Ok(()) => {
                        state.notice = format!("Now using {}.", pick.label);
                        state.model_switch = model_switch_label(&state.catalog);
                    }
                    Err(e) => state.notice = crate::model::plain_error(&e),
                }
            } else {
                state.model_card = Some(next);
            }
            return Ok(None);
        }
        Click::ModelNotNow => {
            state.model_card = None;
            state.chat_card = false;
            return Ok(None);
        }
        Click::GetModel(index) => {
            state.model_card = None;
            let Some(pick) = state.catalog.get(index).cloned() else {
                return Ok(None);
            };
            state.upgrading = true;
            let what = pick.label.clone();
            state.progress = Some((what.clone(), 0, pick.size));
            let tx = tx.clone();
            std::thread::spawn(move || {
                let root = crate::paths::models();
                // The download goes file by file; the bar shows the whole model.
                let (mut base, mut file, mut last) = (0u64, String::new(), (0u64, 0u64));
                let result =
                    crate::model::pull_one(&root, &pick.version, &mut |name, done, total| {
                        if name != file {
                            base += last.1;
                            file = name.to_owned();
                        }
                        last = (done, total);
                        let _ = tx.send(Update::Progress(what.clone(), base + done, pick.size));
                    });
                let text = match result {
                    Ok(_) => {
                        let _ =
                            tx.send(Update::ModelReady(pick.version.clone(), pick.label.clone()));
                        format!("Now using {}.", pick.label)
                    }
                    Err(e) => crate::model::plain_error(&e),
                };
                let _ = tx.send(Update::Catalog(crate::model::catalog(&root)));
                let _ = tx.send(Update::Upgrade(text, true));
            });
            return Ok(None);
        }
        Click::SwitchModel => {
            match crate::model::switch_next(&crate::paths::models()) {
                Ok((_, label)) => {
                    state.notice = format!("Now using our {label}-based model.");
                    state.model_switch = model_switch_label(&state.catalog);
                }
                Err(e) => state.notice = crate::model::plain_error(&e),
            }
            return Ok(None);
        }
        Click::GetFont => {
            state.upgrading = true;
            state.font_offer = false;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut last = 101;
                let result = crate::font::install(&mut |done, total| {
                    let pct = done * 100 / total.max(1);
                    if pct != last {
                        last = pct;
                        let _ =
                            tx.send(Update::Upgrade(format!("Getting the font: {pct}%"), false));
                    }
                });
                // The buttons follow the new font from the next frame.
                NERD.store(0, std::sync::atomic::Ordering::Relaxed);
                let text = match result {
                    Ok(()) => "The font is in place.".to_owned(),
                    Err(e) => {
                        let _ = tx.send(Update::Again(None));
                        crate::model::plain_error(&e)
                    }
                };
                let _ = tx.send(Update::Upgrade(text, true));
            });
            return Ok(None);
        }
    };
    Ok(Some(KeyEvent::new(
        code,
        if matches!(code, KeyCode::Char('r')) {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        },
    )))
}
