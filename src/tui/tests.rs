use super::*;

pub(super) fn rendered_text(terminal: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
    let buffer = terminal.backend().buffer();
    buffer
        .content
        .chunks(buffer.area.width as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn rounded_composer_keeps_the_first_letter_and_caret() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut state = Screen::default();
    state.input = "First draft".into();
    NERD_FOR_TEST.with(|n| n.set(Some(true)));
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|frame| {
        draw_plain(frame, &state);
    })
    .unwrap();
    NERD_FOR_TEST.with(|n| n.set(None));
    let text = rendered_text(&term);
    assert!(text.contains("First draft▏"), "{text}");
}

#[test]
fn refresh_keeps_the_chat_in_a_private_handoff() {
    let mut state = Screen::default();
    state.input = "א גוטן".into();
    state.plain_log = vec![(true, String::new()), (false, "א גוטן טאג".into())];
    state.voices.insert(
        0,
        Voice {
            path: PathBuf::from("/tmp/take.wav"),
            seconds: 3.0,
            peaks: vec![1, 2, 3],
        },
    );
    let path = Resume::capture(&state).save().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let resume: Resume = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    std::fs::remove_file(path).unwrap();
    let mut restored = Screen::default();
    resume.apply(&mut restored);
    assert_eq!(restored.input, state.input);
    assert_eq!(restored.plain_log, state.plain_log);
    assert_eq!(restored.voices[&0].seconds, 3.0);
    assert_eq!(restored.voices[&0].peaks, vec![1, 2, 3]);
}

/// Refresh hands over from the version that is running to the one just installed: a
/// workspace written by an older version (tabs, drafts, a phone pairing) still opens, and
/// only the chat is taken from it.
#[test]
fn a_workspace_from_an_older_version_still_opens() {
    let old = json!({
        "drafts": ["", "", "", "", "", "", ""], "review_cursor": 3, "correction": null,
        "phone_audio": true, "tab": 6, "input": "", "outputs": ["", "x", "", "", "", "", ""],
        "history": [{"role": "user", "content": "א גוטן"}],
        "pair": {"id": "old-pair", "join_url": "https://192.168.1.20:8796/#code"},
        "phone_status": {"connected": true}, "phone_transcript_revision": 4,
        "prompt": "", "scroll": 2, "comparison": null, "audio_path": "/tmp/a.wav",
        "read_line": "א גוטן", "read_pending": null, "read_result": null,
        "read_history": ["א גוטן"],
        "plain_log": [[true, ""], [false, "א גוטן טאג"]],
        "voices": [[0, "/tmp/take.wav", 3.0, [1, 2, 3]]]
    });
    let resume: Resume = serde_json::from_value(old).unwrap();
    let mut restored = Screen::default();
    resume.apply(&mut restored);
    assert_eq!(restored.plain_log.len(), 2);
    assert_eq!(restored.voices[&0].peaks, vec![1, 2, 3]);
    // The oldest kind, from before the chat was carried over.
    let resume: Resume = serde_json::from_value(json!({"tab": 1, "input": "x"})).unwrap();
    assert!(resume.plain_log.is_empty());
}

#[test]
fn scores_fold_heimish_spelling_choices() {
    assert_eq!(
        errors("כ'בין זעהענדיג יאהרן", "איך בין זעענדיג יארן").unwrap(),
        (0.0, 0.0)
    );
    assert!(errors("מקפיד", "מאכטערט").unwrap().1 > 0.5);
}

#[test]
fn error_rates_handle_yiddish_and_empty_references() {
    let (w, c) = errors("א גוטן שבת", "א גוטן").unwrap();
    assert!((w - 1.0 / 3.0).abs() < 1e-8);
    assert!(c > 0.);
    assert!(errors("", "א גוטן").is_err());
    assert_eq!(errors("שַׁבָּת!", "שבת").unwrap(), (0., 0.));
}

#[test]
fn plain_app_has_attach_record_send_and_copy() {
    for (width, height) in [(40, 16), (80, 24), (160, 50)] {
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        let mut state = Screen::default();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, &state)).unwrap();
        for action in [Click::Attach, Click::Record, Click::Key(KeyCode::Esc)] {
            assert!(
                hits.iter().any(|h| h.action == action),
                "{action:?} at {width}"
            );
        }
        state.input = "shiur.mp3".into();
        state.plain_log = vec![(false, "א גוטן טאג".into())];
        term.draw(|f| hits = draw_plain(f, &state)).unwrap();
        assert!(hits.iter().any(|h| h.action == Click::Key(KeyCode::Enter)));
        assert!(hits.iter().any(|h| h.action == Click::CopyAt(0)));
        for (i, a) in hits.iter().enumerate() {
            for b in &hits[i + 1..] {
                assert!(a.area.intersection(b.area).is_empty(), "{width}: overlap");
            }
        }
    }
}

#[test]
fn model_chip_shows_only_when_there_is_a_model_to_switch_to() {
    let show = |state: &Screen| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, state)).unwrap();
        for (i, a) in hits.iter().enumerate() {
            for b in &hits[i + 1..] {
                assert!(a.area.intersection(b.area).is_empty(), "overlap");
            }
        }
        let clickable = hits.iter().any(|h| h.action == Click::SwitchModel);
        (rendered_text(&term), clickable)
    };
    let mut state = Screen::default();
    let (text, clickable) = show(&state);
    assert!(!clickable && !text.contains("Ω"));
    state.model_switch = Some("Omnilingual".into());
    let (text, clickable) = show(&state);
    assert!(clickable && text.contains("Ω"));
}

/// Chat and Transcribe each keep their own messages and draft, and the Chat button is
/// there only where the service has a chat model set up.
#[test]
fn chat_and_transcribe_keep_their_own_messages() {
    let mut state = Screen::default();
    assert!(!chat_offered(&state));
    state.status = Some(json!({"components": {"schmooze": {"status": "placeholder"}}}));
    assert!(!chat_offered(&state));
    state.status = Some(json!({"components": {"schmooze": {"status": "configured-not-probed"}}}));
    assert!(chat_offered(&state));
    state.plain_log.push((false, "written down".into()));
    state.input = "a draft".into();
    switch_mode(&mut state);
    assert!(state.chat && state.plain_log.is_empty() && state.input.is_empty());
    state.plain_log.push((true, "a question".into()));
    // Refresh carries both sides and the side that was showing.
    let kept = Resume::capture(&state);
    let mut again = Screen::default();
    serde_json::from_slice::<Resume>(&serde_json::to_vec(&kept).unwrap())
        .unwrap()
        .apply(&mut again);
    assert!(again.chat);
    assert_eq!(again.plain_log, vec![(true, "a question".to_owned())]);
    switch_mode(&mut again);
    assert!(!again.chat);
    assert_eq!(again.plain_log, vec![(false, "written down".to_owned())]);
    assert_eq!(again.input, "a draft");
}

#[test]
fn chat_is_offered_for_download_and_asks_first() {
    let mut state = Screen::default();
    // A fresh install: the service says chat runs here but is not downloaded.
    state.status = Some(json!({"components": {"schmooze": {"status": "not-installed"}}}));
    assert!(chat_offered(&state) && chat_missing(&state));
    let draw = |state: &Screen| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, state)).unwrap();
        (rendered_text(&term), hits)
    };
    // The chat button is in the top bar.
    assert!(draw(&state).1.iter().any(|h| h.action == Click::Mode));
    state.chat_size = Some(6_398_000_000);
    state.chat_card = true;
    let (text, hits) = draw(&state);
    assert!(text.contains("Download chat?"), "{text}");
    assert!(text.contains("about 6.4 GB"), "{text}");
    assert!(hits.iter().any(|h| h.action == Click::GetChat));
    assert!(hits.iter().any(|h| h.action == Click::ModelNotNow));
    // Once downloaded, the same button switches to chat.
    state.chat_card = false;
    state.status = Some(json!({"components": {"schmooze": {"status": "local"}}}));
    assert!(chat_offered(&state) && !chat_missing(&state));
}

#[test]
fn a_model_is_downloaded_only_after_saying_yes() {
    let listing = |version: &str, label: &str, size: u64, installed| crate::model::Listing {
        version: version.into(),
        label: label.into(),
        size,
        installed,
        tag: None,
        engine: if version == "o" {
            "omnilingual".into()
        } else {
            "whisper".into()
        },
    };
    let draw = |state: &Screen| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, state)).unwrap();
        (rendered_text(&term), hits)
    };
    // First open, nothing here: the question names the model and its size.
    let mut state = Screen::default();
    state.catalog = vec![
        listing("w", "Whisper-turbo", 574_041_195, false),
        listing("o", "Omnilingual", 1_031_923_598, false),
    ];
    state.model_card = Some(0);
    let (text, hits) = draw(&state);
    assert!(text.contains("Download Whisper-turbo?"), "{text}");
    assert!(text.contains("547 MB"), "{text}");
    assert!(hits.iter().any(|h| h.action == Click::GetModel(0)));
    assert!(hits.iter().any(|h| h.action == Click::ModelNotNow));
    // The other model, asked for with the model button.
    state.catalog[0].installed = true;
    state.model_card = Some(1);
    let (text, hits) = draw(&state);
    assert!(text.contains("Download Omnilingual?"), "{text}");
    assert!(text.contains("1 GB"), "{text}");
    assert!(hits.iter().any(|h| h.action == Click::GetModel(1)));
    // While it downloads, the bar fills in the middle of the top bar.
    state.model_card = None;
    state.progress = Some((
        "our Omnilingual-based model".into(),
        516_000_000,
        1_032_000_000,
    ));
    let (text, _) = draw(&state);
    assert!(
        text.contains("Downloading our Omnilingual-based model"),
        "{text}"
    );
    assert!(text.contains("50%"), "{text}");
    assert_eq!(
        progress_bar("chat", 1, 4),
        "Downloading chat ▕████░░░░░░░░░░░░▏ 25%"
    );
}

#[test]
fn the_refresh_button_offers_what_there_is_to_get() {
    let mut state = Screen::default();
    assert!(offer(&state).is_none());
    state.font_offer = true;
    assert_eq!(offer(&state).unwrap().0, Click::GetFont);
    state.model_update = Some("2027.1.1".into());
    assert_eq!(offer(&state).unwrap().0, Click::UpdateModel);
    state.app_update = Some("9.9.9".into());
    assert_eq!(offer(&state).unwrap().0, Click::UpdateApp);
    state.model_update = Some("first".into());
    assert_eq!(offer(&state).unwrap().0, Click::UpdateModel);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
    let mut hits = vec![];
    term.draw(|f| hits = draw_plain(f, &state)).unwrap();
    assert!(rendered_text(&term).contains("Speech model needed  ↓"));
    assert!(hits.iter().any(|h| h.action == Click::UpdateModel));
    // While it downloads, and once a new version waits to be started, it is Refresh again.
    state.upgrading = true;
    assert!(offer(&state).is_none());
    state.upgrading = false;
    state.restart_due = true;
    assert!(offer(&state).is_none());
}

#[test]
fn top_bar_chips_are_the_shape_of_the_buttons() {
    let buttons = [
        Click::Key(KeyCode::Esc),
        Click::Key(KeyCode::Char('r')),
        Click::Compute,
        Click::Play(PlayClick::Toggle),
        Click::SwitchModel,
        Click::Mode,
    ];
    for (look, nerd) in [(false, false), (false, true), (true, false)] {
        PHONE_LOOK.with(|o| o.set(look));
        NERD_FOR_TEST.with(|n| n.set(Some(nerd)));
        for (width, crowded) in [(100, false), (160, false), (100, true)] {
            let mut state = Screen::default();
            state.status = Some(json!({
                "compute": {"mode": "gpu", "gpu_available": true},
                "components": {"schmooze": {"status": "configured-not-probed"}},
            }));
            state.model_switch = Some("2026.11.11".into());
            if crowded {
                state.sharing = true;
                state.app_update = Some("9.9.9".into());
                state.model_update = Some("first".into());
                state.font_offer = true;
                state.notice = "Could not hear anything.".into();
            }
            let mut term =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
            let mut hits = vec![];
            term.draw(|f| hits = draw_plain(f, &state)).unwrap();
            let at = format!("look {look}, nerd {nerd}, {width} columns, crowded {crowded}");
            for (i, a) in hits.iter().enumerate() {
                for b in &hits[i + 1..] {
                    assert!(a.area.intersection(b.area).is_empty(), "{at}: overlap");
                }
            }
            let buffer = term.backend().buffer();
            // Each button's top and bottom rows: the left corner, the middle and the
            // right corner, with their colors.
            let edges = |area: Rect| {
                [area.y, area.bottom() - 1].map(|y| {
                    [area.x, area.x + 1, area.right() - 1].map(|x| {
                        let cell = &buffer[(x, y)];
                        (cell.symbol().to_owned(), cell.fg, cell.bg)
                    })
                })
            };
            let close = hits
                .iter()
                .find(|h| h.action == buttons[0])
                .unwrap_or_else(|| panic!("{at}: close"))
                .area;
            assert_eq!(close.height, 3, "{at}");
            for action in buttons {
                // With something to get, the refresh button is the way to get it.
                let action = if crowded && action == Click::Key(KeyCode::Char('r')) {
                    Click::UpdateModel
                } else {
                    action
                };
                let Some(hit) = hits.iter().find(|h| h.action == action) else {
                    // Crowded: the engine and Contribute chips give way first.
                    assert!(
                        crowded && matches!(action, Click::Compute | Click::Play(_)),
                        "{at}: {action:?} is missing"
                    );
                    continue;
                };
                assert_eq!(
                    (hit.area.y, hit.area.width, hit.area.height),
                    (close.y, close.width, close.height),
                    "{at}: {action:?}"
                );
                assert_eq!(edges(hit.area), edges(close), "{at}: {action:?}");
                // The text row's two end cells: a pill's caps, the plate's fill or the
                // outline's sides (the text between them has its own color).
                let ends = |area: Rect| {
                    [area.x, area.right() - 1].map(|x| {
                        let cell = &buffer[(x, area.y + 1)];
                        (cell.symbol().to_owned(), cell.bg)
                    })
                };
                assert_eq!(ends(hit.area), ends(close), "{at}: {action:?}");
            }
            let model = if nerd { "\u{f1b3}" } else { "≡" };
            assert!(rendered_text(&term).contains(model), "{at}");
        }
    }
    NERD_FOR_TEST.with(|n| n.set(None));
    PHONE_LOOK.with(|o| o.set(false));
    // Where the terminal draws pictures: every one of them three rows from the bar's top.
    let mut picker = ratatui_image::picker::Picker::halfblocks();
    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Kitty);
    GRAPHICS.with(|g| {
        *g.borrow_mut() = Some(Graphics {
            picker,
            cache: std::collections::HashMap::new(),
            dark: [29, 39, 52],
            exact: true,
        })
    });
    for width in [100, 160] {
        let mut state = Screen::default();
        state.status = Some(json!({
            "compute": {"mode": "gpu", "gpu_available": true},
            "components": {"schmooze": {"status": "configured-not-probed"}},
        }));
        state.model_switch = Some("Omnilingual".into());
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, &state)).unwrap();
        for (i, a) in hits.iter().enumerate() {
            for b in &hits[i + 1..] {
                assert!(a.area.intersection(b.area).is_empty(), "{width}: overlap");
            }
        }
        for action in buttons {
            let hit = hits.iter().find(|h| h.action == action);
            let hit = hit.unwrap_or_else(|| panic!("{width}: {action:?} is missing"));
            assert_eq!((hit.area.y, hit.area.height), (1, 3), "{width}: {action:?}");
        }
    }
    GRAPHICS.with(|g| *g.borrow_mut() = None);
}

#[test]
fn engine_chip_shows_the_engine_and_switches_once() {
    let show = |state: &Screen, width: u16| {
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, state)).unwrap();
        for (i, a) in hits.iter().enumerate() {
            for b in &hits[i + 1..] {
                assert!(a.area.intersection(b.area).is_empty(), "{width}: overlap");
            }
        }
        let clickable = hits.iter().any(|h| h.action == Click::Compute);
        (rendered_text(&term), clickable)
    };
    let engine = |mode: &str, available: bool| {
        Some(json!({"compute": {"mode": mode, "gpu_available": available}}))
    };
    let mut state = Screen::default();
    // A service that says nothing about engines: no chip.
    state.status = Some(json!({"name": "3Yiddish"}));
    let (text, clickable) = show(&state, 80);
    assert!(!clickable && !text.contains("▦") && !text.contains("▣"));
    for width in [62, 80, 160] {
        state.status = engine("gpu", true);
        let (text, clickable) = show(&state, width);
        assert!(clickable && text.contains("▦"), "{width}");
        state.status = engine("cpu", true);
        let (text, clickable) = show(&state, width);
        assert!(clickable && text.contains("▣"), "{width}");
        // No graphics card: the chip is there, and is not a button.
        state.status = engine("cpu", false);
        let (text, clickable) = show(&state, width);
        assert!(!clickable && text.contains("▣"), "{width}");
    }
    // Crowded: everything else keeps its place, with or without the chip.
    state.status = engine("gpu", true);
    assert!(!show(&state, 40).0.contains("▦"));
    state.app_update = Some("9.9.9".into());
    state.model_update = Some("first".into());
    state.notice = "Could not hear anything.".into();
    state.busy = true;
    for width in [62, 70, 80, 100] {
        let (text, clickable) = show(&state, width);
        assert!(!clickable, "{width}: no switching while transcribing");
        assert!(text.contains("◌ Transcribing"), "{width}");
    }
    assert!(show(&state, 100).0.contains("Could not hear anything."));
    state.busy = false;
    // A click shows the other engine at once and asks the service once.
    assert_eq!(switch_compute(&mut state), Some(false));
    assert_eq!(compute(&state), Some((false, true)));
    assert_eq!(switch_compute(&mut state), None);
    let (text, clickable) = show(&state, 100);
    assert!(!clickable && text.contains("▣"));
    // Without a graphics card a click does nothing.
    state.compute_switch = None;
    state.status = engine("cpu", false);
    assert_eq!(switch_compute(&mut state), None);
    assert_eq!(compute(&state), Some((false, false)));
    // Demo mode pretends by itself when the service says nothing.
    state.status = None;
    assert_eq!(compute(&state), None);
    state.demo_gpu = Some(true);
    assert!(show(&state, 100).1);
    assert_eq!(switch_compute(&mut state), None);
    assert_eq!(compute(&state), Some((false, true)));
}

/// The phone look (Termux): every state, on screens from the narrowest allowed up to a
/// phone held upright, with the phone's own font and with a Nerd Font. Nothing overlaps,
/// no shape is built from half blocks (Termux draws those as bricks), and nothing runs
/// off the screen.
#[test]
fn phone_look_fits_narrow_screens_without_blocks_or_overlap() {
    PHONE_LOOK.with(|o| o.set(true));
    for nerd in [false, true] {
        NERD_FOR_TEST.with(|n| n.set(Some(nerd)));
        for width in 40..=64u16 {
            for height in [16u16, 22, 31, 52] {
                let plain = Screen::default();
                let mut first = Screen::default();
                first.model_update = Some("first".into());
                first.font_offer = true;
                let mut talking = Screen::default();
                talking.demo_rec = Some(std::time::Instant::now());
                talking.rec_started = Some(std::time::Instant::now());
                let mut alert = Screen::default();
                alert.notice = "Install the Termux:API app first.".into();
                alert.plain_log = vec![
                    (true, String::new()),
                    (false, "א גוטן טאג, וואס מאכט איר? ".repeat(4)),
                ];
                alert.voices.insert(
                    0,
                    Voice {
                        path: PathBuf::new(),
                        seconds: 7.0,
                        peaks: vec![40, 200, 90, 255],
                    },
                );
                let mut busy = Screen::default();
                busy.busy = true;
                busy.input = "/sdcard/Download/a.m4a".into();
                for (name, state) in [
                    ("plain", &plain),
                    ("first", &first),
                    ("talking", &talking),
                    ("alert", &alert),
                    ("busy", &busy),
                ] {
                    let at = format!("{name} {width}x{height} nerd={nerd}");
                    let mut term =
                        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                            .unwrap();
                    let mut hits = vec![];
                    term.draw(|f| hits = draw_plain(f, state)).unwrap();
                    let text = rendered_text(&term);
                    assert!(
                        !text.contains(['▄', '▀', '▐', '▌', '▗', '▖', '▝', '▘', '▔']),
                        "{at}: block shapes\n{text}"
                    );
                    assert!(text.contains("3YIDDISH"), "{at}\n{text}");
                    // Controls with the phone's font are outlines; pills with a Nerd Font.
                    assert_eq!(text.contains("╭───╮"), !nerd, "{at}\n{text}");
                    for (i, a) in hits.iter().enumerate() {
                        assert!(
                            a.area.right() <= width && a.area.bottom() <= height,
                            "{at}: {:?} off the screen",
                            a.action
                        );
                        for b in &hits[i + 1..] {
                            assert!(
                                a.area.intersection(b.area).is_empty(),
                                "{at}: {:?} over {:?}\n{text}",
                                a.action,
                                b.action
                            );
                        }
                    }
                    for action in [Click::Attach, Click::Key(KeyCode::Esc)] {
                        assert!(
                            hits.iter().any(|h| h.area.width > 0 && h.action == action)
                                || (action == Click::Attach
                                    && (name == "talking" || name == "busy")),
                            "{at}: {action:?}"
                        );
                    }
                    if name == "alert" {
                        // The alert is shown whole, on its own row.
                        assert!(
                            text.contains("Install the Termux:API app first."),
                            "{at}\n{text}"
                        );
                    }
                    if name == "first" {
                        // The refresh button is the way to get the model.
                        assert!(
                            hits.iter().any(|h| h.action == Click::UpdateModel)
                                && !hits
                                    .iter()
                                    .any(|h| h.action == Click::Key(KeyCode::Char('r'))),
                            "{at}\n{text}"
                        );
                    }
                    if let Ok(folder) = std::env::var("TUI_LAYOUT_DUMP_DIR") {
                        std::fs::create_dir_all(&folder).unwrap();
                        std::fs::write(
                            Path::new(&folder)
                                .join(format!("phone-{name}-{width}x{height}-nerd-{nerd}.txt")),
                            &text,
                        )
                        .unwrap();
                    }
                }
            }
        }
    }
    NERD_FOR_TEST.with(|n| n.set(None));
    PHONE_LOOK.with(|o| o.set(false));
}

fn paired_state(url: &str, connected: bool) -> Screen {
    let mut state = Screen::default();
    state.playground = true;
    state.pair = Some(json!({
        "playground": true, "active": true, "connected": connected, "takes": 12, "all": 14,
        "goal": 100, "url": url, "transport": "tailscale-https", "secure": true, "hint": "",
    }));
    state
}
const PAIR_URL: &str = "https://desk.tail0a1b2c.ts.net:8443/0123456789ABCDEFGHIJ/";

/// Pair phone lives inside the playground, at the left of its Record bar (where the chat
/// has Attach): as big as the record button, gray until a phone is paired.
#[test]
fn phone_button_sits_in_the_playgrounds_record_bar() {
    let draw = |state: &Screen| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, state)).unwrap();
        for (i, a) in hits.iter().enumerate() {
            for b in &hits[i + 1..] {
                assert!(a.area.intersection(b.area).is_empty(), "overlap");
            }
        }
        (term, hits)
    };
    let spot =
        |hits: &[Hit], action: Click| hits.iter().find(|h| h.action == action).map(|h| h.area);
    // The chat has no phone button, with or without the playground.
    let mut chat = Screen::default();
    assert!(spot(&draw(&chat).1, Click::Pair).is_none());
    chat.playground = true;
    assert!(spot(&draw(&chat).1, Click::Pair).is_none());
    assert!(spot(&draw(&chat).1, Click::Attach).is_some());
    for (nerd, symbol) in [(false, "▯"), (true, "\u{f10b}")] {
        NERD_FOR_TEST.with(|n| n.set(Some(nerd)));
        let mut state = Screen::default();
        state.playground = true;
        state.play.view = true;
        let (term, hits) = draw(&state);
        assert!(
            rendered_text(&term).contains(symbol),
            "symbol for nerd={nerd}"
        );
        let (phone, record) = (
            spot(&hits, Click::Pair).unwrap(),
            spot(&hits, Click::Record).unwrap(),
        );
        assert_eq!(
            (phone.y, phone.height, phone.width),
            (record.y, record.height, record.width)
        );
        assert!(phone.x < record.x && spot(&hits, Click::Attach).is_none());
        let color = |state: &Screen| {
            let (term, _) = draw(state);
            let buffer = term.backend().buffer();
            buffer
                .content
                .iter()
                .find(|c| c.symbol() == symbol)
                .unwrap()
                .fg
        };
        assert_eq!(color(&state), Color::Gray);
        let mut paired = paired_state(PAIR_URL, false);
        paired.play.view = true;
        assert_eq!(color(&paired), THEME_ACCENT);
    }
    NERD_FOR_TEST.with(|n| n.set(None));
}

#[test]
fn pair_clicks_open_the_view_pair_once_and_unpair() {
    let (tx, _updates) = mpsc::unbounded_channel();
    let (compute, _c) = mpsc::unbounded_channel();
    let (pair, mut asked) = mpsc::unbounded_channel();
    let (play, _p) = mpsc::unbounded_channel();
    let mut state = Screen::default();
    state.playground = true;
    // First click: the view opens and a pairing is asked for, once.
    assert!(
        click(&mut state, Click::Pair, &tx, &compute, &pair, &play)
            .unwrap()
            .is_none()
    );
    assert!(state.pair_view && state.pair_busy);
    assert_eq!(asked.try_recv().ok(), Some(true));
    // The chip closes the view again; opening it once more does not pair twice.
    click(&mut state, Click::Pair, &tx, &compute, &pair, &play).unwrap();
    assert!(!state.pair_view);
    click(&mut state, Click::Pair, &tx, &compute, &pair, &play).unwrap();
    assert!(state.pair_view && asked.try_recv().is_err());
    // Paired: the chip only shows the view. Back leaves it; Unpair asks and leaves.
    state = paired_state(PAIR_URL, true);
    click(&mut state, Click::Pair, &tx, &compute, &pair, &play).unwrap();
    assert!(state.pair_view && asked.try_recv().is_err());
    click(&mut state, Click::PairBack, &tx, &compute, &pair, &play).unwrap();
    assert!(!state.pair_view);
    state.pair_view = true;
    click(&mut state, Click::Unpair, &tx, &compute, &pair, &play).unwrap();
    assert!(!state.pair_view && state.pair_busy);
    assert_eq!(asked.try_recv().ok(), Some(false));
}

/// The pairing view: the QR code is whole or not there at all (a cut code cannot be
/// scanned), the address is always readable, and Back / Unpair are always clickable.
#[test]
fn pairing_view_never_clips_the_qr_code() {
    let code = qr_lines(PAIR_URL).unwrap();
    let (qr_w, qr_h) = (code[0].width(), code.len());
    // Small enough for a plain 80 by 24 window.
    assert!(qr_w <= 33 && qr_h <= 17, "{qr_w} by {qr_h}");
    assert!(code.iter().all(|line| line.width() == qr_w));
    let modules = qr_modules(PAIR_URL).unwrap();
    // What is on the screen, read back as modules: the cells inside the code's outline
    // (its light border is drawn all round), two modules to a cell.
    let read_back = |buffer: &ratatui::buffer::Buffer| -> Option<Vec<Vec<bool>>> {
        let drawn = |c: &ratatui::buffer::Cell| {
            ["█", "▀", "▄"].contains(&c.symbol()) && c.fg == Color::Gray
        };
        let width = buffer.area.width as usize;
        let cells: Vec<(usize, usize)> = buffer
            .content
            .iter()
            .enumerate()
            .filter(|(_, c)| drawn(c))
            .map(|(i, _)| (i % width, i / width))
            .collect();
        let (x0, y0) = (
            cells.iter().map(|c| c.0).min()?,
            cells.iter().map(|c| c.1).min()?,
        );
        let (x1, y1) = (
            cells.iter().map(|c| c.0).max()?,
            cells.iter().map(|c| c.1).max()?,
        );
        let mut rows = Vec::new();
        for y in y0..=y1 {
            let (mut top, mut bottom) = (Vec::new(), Vec::new());
            for x in x0..=x1 {
                let cell = &buffer.content[y * width + x];
                // Nothing is filled in behind the code.
                assert_eq!(cell.bg, Color::Reset);
                top.push(!["█", "▀"].contains(&cell.symbol()));
                bottom.push(!["█", "▄"].contains(&cell.symbol()));
            }
            rows.push(top);
            rows.push(bottom);
        }
        Some(rows)
    };
    for look in [false, true] {
        PHONE_LOOK.with(|o| o.set(look));
        for (width, height, shown) in [
            (80u16, 24u16, true),
            (100, 30, true),
            (160, 50, true),
            (60, 40, true),
            (44, 34, true),
            (40, 16, false),
            (50, 20, false),
            (70, 22, false),
            (200, 23, true),
        ] {
            let mut state = paired_state(PAIR_URL, false);
            state.pair_view = true;
            let mut term =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            let mut hits = vec![];
            term.draw(|f| hits = draw_plain(f, &state)).unwrap();
            let buffer = term.backend().buffer();
            let size = format!("{width} by {height}");
            match read_back(buffer) {
                // Whole, and module for module the code the address makes.
                Some(rows) => {
                    assert!(shown, "{size}: a code where none fits");
                    assert_eq!(rows.len(), qr_h * 2, "{size}");
                    assert_eq!(&rows[..modules.len()], &modules[..], "{size}");
                }
                None => assert!(!shown, "{size}: no code"),
            }
            let screen = rendered_text(&term);
            let flat: String = screen
                .replace(['█', '▀', '▄'], " ")
                .split_whitespace()
                .collect();
            assert!(flat.contains("0123456789ABCDEFGHIJ"), "{size}: address");
            assert_eq!(flat.contains("Makethewindowbigger"), !shown, "{size}");
            assert!(screen.contains("Waiting for the phone"), "{size}");
            for action in [Click::PairBack, Click::Unpair] {
                let hit = hits.iter().find(|h| h.action == action);
                let hit = hit.unwrap_or_else(|| panic!("{size}: {action:?} missing"));
                assert!(hit.area.right() <= width && hit.area.bottom() <= height);
            }
            // Nothing of the chat's typing bar is left to click.
            assert!(!hits.iter().any(|h| h.action == Click::Record));
            for (i, a) in hits.iter().enumerate() {
                for b in &hits[i + 1..] {
                    assert!(a.area.intersection(b.area).is_empty(), "{size}: overlap");
                }
            }
        }
    }
    PHONE_LOOK.with(|o| o.set(false));
    // A plain link says so, and shows what to do about it.
    let mut state = paired_state("http://100.116.154.30:8796/0123456789ABCDEFGHIJ/", true);
    state.pair_view = true;
    if let Some(pair) = state.pair.as_mut() {
        pair["transport"] = json!("tailscale-http");
        pair["hint"] = json!(
            "For a secure link, allow Tailscale once, then pair again:\nsudo tailscale set --operator=me"
        );
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
    term.draw(|f| {
        draw_plain(f, &state);
    })
    .unwrap();
    let screen = rendered_text(&term);
    assert!(screen.contains("sudo tailscale set --operator=me"));
    assert!(screen.contains("Phone connected") && screen.contains("12 of 100 takes done"));
    // Not paired yet (the click is on its way), and Refresh brings the view back.
    let mut state = Screen::default();
    state.playground = true;
    state.pair_view = true;
    state.pair_busy = true;
    term.draw(|f| {
        draw_plain(f, &state);
    })
    .unwrap();
    assert!(rendered_text(&term).contains("Opening a link for the phone"));
    let resume: Resume =
        serde_json::from_slice(&serde_json::to_vec(&Resume::capture(&state)).unwrap()).unwrap();
    let mut restored = Screen::default();
    resume.apply(&mut restored);
    assert!(restored.pair_view);
}

#[test]
fn nerd_font_is_told_from_the_font_file_itself() {
    assert!(names_nerd_font(b"\0\0Cousine Nerd Font Mono\0"));
    let wide: Vec<u8> = "JetBrainsMono Nerd Font"
        .bytes()
        .flat_map(|b| [0, b])
        .collect();
    assert!(names_nerd_font(&wide));
    assert!(!names_nerd_font(b"Droid Sans Mono"));
}

/// The terminal's answers arrive in one piece: all of it is read (not just what one
/// buffered read happened to take), nothing after it is taken, and a terminal that
/// answers nothing does not hold up the start.
#[cfg(unix)]
#[test]
fn terminal_reply_is_read_whole_and_never_waited_for_long() {
    let pipe = || {
        let mut fds = [0; 2];
        // SAFETY: a fresh pipe; both ends are closed below.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        (fds[0], fds[1])
    };
    let (read, write) = pipe();
    // Termux: no palette answer, the background, then the attributes; a key follows.
    let reply = b"\x1b]11;rgb:0000/0000/0000\x07\x1b[?64;1;2;6;9;15;18;21;22cq";
    // SAFETY: writes the bytes above to the pipe just made.
    unsafe { libc::write(write, reply.as_ptr().cast(), reply.len()) };
    let begun = std::time::Instant::now();
    let text = read_reply(read, Duration::from_secs(5)).unwrap();
    assert!(begun.elapsed() < Duration::from_secs(1));
    assert!(text.ends_with("22c") && text.contains("]11;rgb:0000"));
    // No palette: no theme, and the defaults are used.
    assert_eq!(parse_theme(&text), None);
    // The key after the answer is still there for the app.
    let mut key = 0u8;
    // SAFETY: reads one byte from the pipe.
    assert_eq!(unsafe { libc::read(read, (&raw mut key).cast(), 1) }, 1);
    assert_eq!(key, b'q');
    // A desktop terminal answers everything.
    let full = b"\x1b]4;4;rgb:8080/a0a0/ffff\x07\x1b]4;1;rgb:ffff/4040/4040\x07\x1b]11;rgb:1010/1010/2020\x07\x1b[?62;4c";
    // SAFETY: as above.
    unsafe { libc::write(write, full.as_ptr().cast(), full.len()) };
    let (accent, record, _) =
        parse_theme(&read_reply(read, Duration::from_secs(5)).unwrap()).unwrap();
    assert_eq!((accent, record), ([0x80, 0xa0, 0xff], [0xff, 0x40, 0x40]));
    // Silence: given up on after the limit.
    let begun = std::time::Instant::now();
    assert_eq!(read_reply(read, Duration::from_millis(150)), None);
    assert!(begun.elapsed() < Duration::from_secs(2));
    // SAFETY: the two ends of the pipe made above.
    unsafe {
        libc::close(read);
        libc::close(write);
    }
}

#[test]
fn live_mode_button_and_honest_lag_warning_behave_correctly() {
    use crate::tui::live::{LivePace, LiveSession};

    let draw = |state: &Screen, width: u16, height: u16| {
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, state)).unwrap();
        for (i, a) in hits.iter().enumerate() {
            for b in &hits[i + 1..] {
                assert!(
                    a.area.intersection(b.area).is_empty(),
                    "{width}x{height}: overlap"
                );
            }
        }
        (rendered_text(&term), hits)
    };

    // Both tabs expose Live across compact, narrow and wide desktop panes.
    for (w, h) in [(24, 10), (40, 16), (80, 24), (160, 50)] {
        let mut state = Screen::default();
        let (_, hits) = draw(&state, w, h);
        assert!(hits.iter().any(|hit| hit.action == Click::Live), "{w}x{h}");
        state.chat = true;
        let (_, hits) = draw(&state, w, h);
        assert!(
            hits.iter().any(|hit| hit.action == Click::Live),
            "chat {w}x{h}"
        );
    }

    // Live keeping up: shows Live status and NO lag warning.
    let mut state = Screen::default();
    state.plain_log = vec![(false, "שלום עליכם".into())];
    state.live = Some(LiveSession::new(1, true, None));
    let (screen, _) = draw(&state, 120, 30);
    assert!(screen.contains("● Live"), "{screen}");
    assert!(!screen.contains("falling behind"), "{screen}");
    assert!(!screen.contains("too slow"), "{screen}");

    // Live lagging behind real time (same full accuracy, delayed): shows header status.
    if let Some(live) = &mut state.live {
        live.pace = LivePace::Lagging;
    }
    for (w, h) in [(40, 16), (120, 30), (160, 50)] {
        let (screen, _) = draw(&state, w, h);
        assert!(
            screen
                .lines()
                .take(5)
                .any(|row| row.contains("Live · delayed")),
            "{w}x{h}: missing warning:\n{screen}"
        );
    }

    // Live skipping backlog: warns of audio loss in the header.
    if let Some(live) = &mut state.live {
        live.pace = LivePace::Skipping;
    }
    let (screen, _) = draw(&state, 120, 30);
    assert!(
        screen
            .lines()
            .take(5)
            .any(|row| row.contains("Live · audio skipped")),
        "{screen}"
    );
}

#[test]
fn composer_and_controls_survive_resizing_and_keep_transparency() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut state = Screen::default();
    state.input = "one\nא גוטן\nthird".into();
    state.plain_log.push((false, "history".into()));
    for (w, h) in [(24, 10), (31, 14), (39, 20), (40, 16), (64, 20), (96, 30)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            let hits = draw_plain(f, &state);
            for hit in hits {
                assert_eq!(hit.area.intersection(f.area()), hit.area);
            }
        })
        .unwrap();
        let text = rendered_text(&term);
        assert!(text.contains("third▏"), "{text}");
        if h >= 18 || w < 40 {
            assert!(text.contains("one") && text.contains("ןטוג א"), "{text}");
        }
        assert_eq!(term.backend().buffer()[(0, h - 1)].bg, Color::Reset);
    }
}

#[test]
fn hover_actions_find_the_source_and_retry_only_on_request() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut state = Screen::default();
    state.plain_log = vec![(true, String::new()), (false, "test transcript".into())];
    let path = std::env::temp_dir().join(format!("{}.wav", uuid::Uuid::new_v4()));
    std::fs::write(&path, crate::asr::wav(&[0.; 800]).unwrap()).unwrap();
    state.voices.insert(
        0,
        Voice {
            path: path.clone(),
            seconds: 0.05,
            peaks: vec![0],
        },
    );
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let mut hits = vec![];
    term.draw(|f| hits = draw_plain(f, &state)).unwrap();
    let rect = hits
        .iter()
        .find(|h| h.action == Click::CopyAt(1))
        .unwrap()
        .area;
    assert!(!hits.iter().any(|h| h.action == Click::Retry(1)));
    state.hover = Some(messages::Hover::at(&hits, rect.x, rect.bottom()));
    term.draw(|f| hits = draw_plain(f, &state)).unwrap();
    assert!(!hits.iter().any(|h| h.action == Click::Retry(1)));
    state.hover = Some(messages::Hover::at(&hits, rect.x, rect.y));
    term.draw(|f| {
        hits = draw_plain(f, &state);
    })
    .unwrap();
    let text = rendered_text(&term);
    let row = text.lines().nth(usize::from(rect.bottom())).unwrap();
    assert!(!row.contains("Copy") && !row.contains("Retry"));
    for (n, action) in [
        Click::CopyAt(1),
        Click::Edit(1),
        Click::VoiceToggle(0),
        Click::Retry(1),
        Click::Export(1),
    ]
    .into_iter()
    .enumerate()
    {
        let x = rect.x + sat_u16(n) * 3 + 1;
        assert_eq!(hit_at(&hits, x, rect.bottom()), Some(action));
        assert_ne!(term.backend().buffer()[(x, rect.bottom())].symbol(), " ");
    }
    let retry = hits
        .iter()
        .find(|h| h.action == Click::Retry(1))
        .unwrap()
        .area;
    assert_eq!(retry.y, rect.bottom());
    state.hover = Some(messages::Hover::at(&hits, retry.x, retry.y));
    term.draw(|f| hits = draw_plain(f, &state)).unwrap();
    assert_eq!(hit_at(&hits, retry.x, retry.y), Some(Click::Retry(1)));
    state.hover = Some(messages::Hover::at(&hits, 0, 0));
    term.draw(|f| hits = draw_plain(f, &state)).unwrap();
    assert!(!hits.iter().any(|h| h.action == Click::Retry(1)));
    assert!(!rendered_text(&term).contains("Ctrl+K"));
    assert_eq!(state.plain_log.len(), 2);
    assert!(matches!(messages::retry(&mut state,1),Some(Job::Transcribe(p, _)) if p==path));
    assert_eq!(state.voices[&2].path, path);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn recording_is_reviewed_before_submission_and_editor_survives_tab_switch() {
    let mut state = Screen::default();
    let (tx, _) = mpsc::unbounded_channel();
    state.editor.insert(&mut state.input, "א גוטן");
    state.editor.key(
        &mut state.input,
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
    );
    events::apply(
        &mut state,
        Update::Recorded("new.wav".into(), Ok((2., vec![0.3, 0.5]))),
        &tx,
    );
    assert!(state.own_take && !state.busy && state.plain_log.is_empty());
    assert_eq!(state.attachment.as_deref(), Some(Path::new("new.wav")));
    switch_mode(&mut state);
    assert!(state.input.is_empty() && state.attachment.is_none());
    switch_mode(&mut state);
    assert!(state.own_take);
    let voice = review::take(&mut state).unwrap();
    assert_eq!(voice.seconds, 2.);
    state.editor.insert(&mut state.input, "x");
    assert_eq!(state.input, "א גוטxן");
}

#[test]
fn pagination_reaches_every_short_message() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut state = Screen::default();
    for i in 0..60 {
        state.plain_log.push((false, format!("note-{i:02}")));
    }
    let mut term = Terminal::new(TestBackend::new(64, 24)).unwrap();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..65 {
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, &state)).unwrap();
        for h in hits {
            if let Click::CopyAt(i) = h.action {
                seen.insert(i);
            }
        }
        if seen.contains(&0) {
            break;
        }
        state.history.page(true);
    }
    assert_eq!(seen.len(), 60);
}

#[test]
fn volume_feedback_previews_downloads_and_notices_follow_events() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut state = Screen::default();
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    let (tx, _) = mpsc::unbounded_channel();
    state.demo_rec = Some(std::time::Instant::now());
    state.levels = vec![0.; 16];
    let mut hits = vec![];
    term.draw(|f| hits = draw_plain(f, &state)).unwrap();
    let mic = hits
        .iter()
        .find(|h| h.action == Click::Record)
        .unwrap()
        .area;
    let sample = |t: &Terminal<TestBackend>| {
        (mic.y..mic.bottom())
            .flat_map(|y| (mic.x..mic.right()).map(move |x| t.backend().buffer()[(x, y)].clone()))
            .collect::<Vec<_>>()
    };
    let quiet = sample(&term);
    state.levels.fill(0.9);
    term.draw(|f| {
        draw_plain(f, &state);
    })
    .unwrap();
    if crate::audio::LIVE_LEVEL {
        assert_ne!(quiet, sample(&term));
    }
    state.demo_rec = None;
    state.busy = true;
    events::apply(
        &mut state,
        Update::Preview("recording in progress".into()),
        &tx,
    );
    assert!(state.preview.visible().starts_with("record"));
    assert!(state.plain_log.is_empty());
    events::apply(&mut state, Update::Done(Ok(json!({"text":"result"}))), &tx);
    assert!(state.preview.visible().is_empty());
    assert_eq!(state.plain_log, [(false, "result".to_string())]);
    events::apply(&mut state, Update::Progress("model".into(), 25, 100), &tx);
    term.draw(|f| {
        draw_plain(f, &state);
    })
    .unwrap();
    assert!(rendered_text(&term).contains("25%"));
    state.progress = None;
    let now = std::time::Instant::now();
    for message in ["Saved", "Could not open file"] {
        events::apply(&mut state, Update::Notice(message.into()), &tx);
        events::expire_notice(&mut state, now);
        term.draw(|f| {
            draw_plain(f, &state);
        })
        .unwrap();
        assert!(rendered_text(&term).contains(message));
        events::expire_notice(&mut state, now + Duration::from_secs(5));
        assert!(state.notice.is_empty());
    }
}

#[test]
fn inline_correction_has_one_word_one_action_row_and_keeps_the_draft() {
    use ratatui::{Terminal, backend::TestBackend};
    for (width, height) in [(24, 10), (40, 16), (286, 45)] {
        let mut s = Screen::default();
        s.plain_log.push((false, "העי, וואס איז נייעס?".into()));
        s.tracks
            .insert(0, transcript::parse(&s.plain_log[0].1, &json!({})));
        s.input = "unsent draft".into();
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut draw = |s: &Screen| {
            let mut hits = vec![];
            term.draw(|f| {
                hits = draw_plain(f, s);
            })
            .unwrap();
            (rendered_text(&term), hits)
        };
        for key in [KeyCode::Esc, KeyCode::Enter] {
            transcript::select(&mut s, 0, 2, true);
            let (text, hits) = draw(&s);
            assert_eq!(text.matches("זיא").count(), 1, "{text}");
            assert_eq!(text.matches("Save").count(), 1);
            assert_eq!(text.matches("Cancel").count(), 1);
            assert!(!text.contains("unsent draft"));
            assert_eq!(hits.len(), 2);
            for c in "זענען".chars() {
                transcript::handle(&mut s, KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
            }
            let (text, hits) = draw(&s);
            assert!(text.contains("▏ןענעז"), "{text}");
            let button = hits.iter().find(|h| h.action == Click::Key(key)).unwrap();
            let Some(Click::Key(code)) = hit_at(&hits, button.area.x + 2, button.area.y) else {
                panic!()
            };
            transcript::handle(&mut s, KeyEvent::new(code, KeyModifiers::NONE));
            assert_eq!(s.input, "unsent draft");
            assert_eq!(
                s.plain_log[0].1,
                if key == KeyCode::Esc {
                    "העי, וואס איז נייעס?"
                } else {
                    "העי, וואס זענען נייעס?"
                }
            );
        }
    }
}

#[test]
fn recording_signal_uses_measured_levels_and_fits_the_composer() {
    let mut state = Screen::default();
    state.levels = vec![0.; 100];
    let quiet = voice::meter(&state, 32);
    assert_eq!(quiet.width(), 32);
    if crate::audio::LIVE_LEVEL {
        state.levels.push(1.);
        let loud = voice::meter(&state, 32);
        assert_eq!(loud.width(), 32);
        assert_ne!(quiet.spans.last(), loud.spans.last());
        assert!(loud.to_string().ends_with("⣿"));
    }
}

#[test]
fn wide_header_and_composer_share_both_edges() {
    use ratatui::{Terminal, backend::TestBackend};
    for width in [280, 281] {
        let mut term = Terminal::new(TestBackend::new(width, 40)).unwrap();
        term.draw(|f| {
            let mut state = Screen::default();
            state.plain_log = vec![(false, "reply".into()), (true, "sent".into())];
            let hits = draw_plain(f, &state);
            assert_eq!(
                hits.iter()
                    .find(|h| h.action == Click::CopyAt(0))
                    .unwrap()
                    .area
                    .x,
                2
            );
            assert_eq!(
                hits.iter()
                    .find(|h| h.action == Click::Message(1))
                    .unwrap()
                    .area
                    .right(),
                width - 2
            );
            let edges = |y| {
                let row = hits.iter().filter(|h| h.area.y == y);
                (
                    row.clone().map(|h| h.area.x).min().unwrap(),
                    row.map(|h| h.area.right()).max().unwrap(),
                )
            };
            let left = 2;
            assert_eq!(edges(1).1, width - 2);
            assert_eq!(edges(35), (left, width - 2));
            assert_eq!(f.buffer_mut()[(left, 2)].symbol(), "3");
        })
        .unwrap();
    }
}

#[test]
fn thinking_yields_to_streamed_text() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut picker = ratatui_image::picker::Picker::halfblocks();
    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Kitty);
    GRAPHICS.with(|g| {
        *g.borrow_mut() = Some(Graphics {
            picker,
            cache: Default::default(),
            dark: [40; 3],
            exact: true,
        })
    });
    let mut state = Screen::default();
    state.chat = true;
    state.busy = true;
    let mut term = Terminal::new(TestBackend::new(84, 25)).unwrap();
    term.draw(|f| {
        draw_plain(f, &state);
    })
    .unwrap();
    let animated = GRAPHICS.with(|g| {
        let mut g = g.borrow_mut();
        let cache = &mut g.as_mut().unwrap().cache;
        let found = cache.keys().any(|(key, _, _)| key.starts_with("thinking-"));
        cache.clear();
        found
    });
    state.preview.push("hello".into());
    term.draw(|f| {
        draw_plain(f, &state);
    })
    .unwrap();
    let graphics = GRAPHICS.with(|g| g.borrow_mut().take().unwrap());
    assert!(animated);
    assert!(
        !graphics
            .cache
            .keys()
            .any(|(key, _, _)| key.starts_with("thinking-"))
    );
    assert!(
        rendered_text(&term).contains(state.preview.visible())
            && !state.preview.visible().is_empty()
    );
}

#[test]
fn hover_and_transcription_render_in_each_terminal_mode() {
    use ratatui::{Terminal, backend::TestBackend};
    use ratatui_image::picker::{Picker, ProtocolType};
    for (protocol, phone, nerd) in [
        (None, false, false),
        (None, false, true),
        (None, true, false),
        (None, true, true),
        (Some(ProtocolType::Kitty), false, false),
        (Some(ProtocolType::Sixel), false, false),
        (Some(ProtocolType::Iterm2), false, false),
    ] {
        PHONE_LOOK.with(|v| v.set(phone));
        NERD_FOR_TEST.with(|v| v.set(Some(nerd)));
        GRAPHICS.with(|v| {
            *v.borrow_mut() = protocol.map(|kind| {
                let mut picker = Picker::halfblocks();
                picker.set_protocol_type(kind);
                Graphics {
                    picker,
                    cache: Default::default(),
                    dark: [40; 3],
                    exact: kind == ProtocolType::Kitty,
                }
            })
        });
        let mut state = Screen::default();
        state.rain_off = true;
        let mut term = Terminal::new(TestBackend::new(96, 28)).unwrap();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, &state)).unwrap();
        let close = hits
            .iter()
            .find(|h| h.action == Click::Key(KeyCode::Esc))
            .unwrap()
            .area;
        let button = |term: &Terminal<TestBackend>| {
            (close.y..close.bottom())
                .flat_map(|y| {
                    (close.x..close.right()).map(move |x| term.backend().buffer()[(x, y)].clone())
                })
                .collect::<Vec<_>>()
        };
        let normal = button(&term);
        state.hover = Some(messages::Hover::Pointer {
            x: close.x,
            y: close.y,
            menu: None,
            since: std::time::Instant::now() - std::time::Duration::from_secs(1),
        });
        term.draw(|f| {
            hits = draw_plain(f, &state);
            navigation::highlight(f, &state, &hits);
        })
        .unwrap();
        assert!(
            button(&term) != normal,
            "{protocol:?} phone={phone} nerd={nerd}"
        );
        assert!(rendered_text(&term).contains("Close"));
        state.hover = None;
        state.busy = true;
        term.draw(|f| {
            hits = draw_plain(f, &state);
            navigation::highlight(f, &state, &hits);
        })
        .unwrap();
        assert!(!rendered_text(&term).contains("Close"));
        let text = rendered_text(&term);
        let wave = text.lines().find(|l| l.contains('✦')).unwrap().trim();
        assert_eq!(wave.chars().count(), usize::from(thinking::WIDTH));
        GRAPHICS.with(|g| *g.borrow_mut() = None);
        PHONE_LOOK.with(|v| v.set(false));
        NERD_FOR_TEST.with(|v| v.set(None));
    }
}

#[test]
fn reader_from_chat_preserves_both_drafts() {
    let mut s = Screen::default();
    s.chat = true;
    s.input = "unsent chat".into();
    s.other_input = "transcription draft".into();
    s.plain_log.push((false, "chat reply".into()));
    reader::toggle(&mut s, true);
    assert!(!s.chat);
    assert!(s.live.as_ref().unwrap().reader.is_some());
    s.live.as_mut().unwrap().push_demo_text("שלום");
    stop_live(&mut s);
    assert_eq!(s.input, "transcription draft");
    assert_eq!(s.plain_log, [(false, "שלום".to_owned())]);
    switch_mode(&mut s);
    assert_eq!(s.input, "unsent chat");
    assert_eq!(s.plain_log, [(false, "chat reply".to_owned())]);
}

#[test]
fn compact_commands_and_audio_controls_follow_the_draft() {
    use ratatui::{Terminal, backend::TestBackend};
    for (width, height) in [(24, 10), (31, 12), (48, 14), (80, 24)] {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut state = Screen::default();
        let mut hits = vec![];
        term.draw(|f| hits = draw_plain(f, &state)).unwrap();
        for action in [Click::Commands, Click::Attach, Click::Record] {
            assert!(
                hits.iter().any(|h| h.action == action),
                "{width}: {action:?}"
            );
        }
        state.input = "draft".into();
        term.draw(|f| hits = draw_plain(f, &state)).unwrap();
        assert!(hits.iter().any(|h| h.action == Click::Key(KeyCode::Enter)));
        assert!(!hits.iter().any(|h| h.action == Click::Record));
        let mut menu = palette::Palette::commands(&state, &hits);
        term.draw(|f| menu.draw(f)).unwrap();
        assert!(rendered_text(&term).contains("Commands"));
        assert_eq!(state.input, "draft");
    }
}

#[test]
fn tiny_pane_can_decline_but_cannot_accept_clipped_terms() {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(24, 10)).unwrap();
    let mut state = Screen::default();
    state.share_card = Some(ShareCard::Ask);
    let mut hits = vec![];
    term.draw(|f| hits = draw_plain(f, &state)).unwrap();
    assert!(rendered_text(&term).contains("Sharing is off"));
    assert!(
        hits.iter()
            .any(|h| h.action == Click::Play(PlayClick::Share(false)))
    );
    assert!(
        !hits
            .iter()
            .any(|h| h.action == Click::Play(PlayClick::Share(true)))
    );
}

#[test]
fn cancelling_discards_late_replies_and_restores_the_original_take() {
    for (width, height) in [(24, 10), (80, 24)] {
        let mut state = Screen::default();
        state.input = "later draft".into();
        state.busy = true;
        let path = PathBuf::from("synthetic.wav");
        state.voices.insert(
            0,
            Voice {
                path: path.clone(),
                seconds: 2.,
                peaks: vec![1],
            },
        );
        state.plain_log.push((true, String::new()));
        let Job::Transcribe(_, replies) = stream::Pending::start(&mut state, path.clone(), true)
        else {
            unreachable!()
        };
        state.preview.push("partial".into());
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        term.draw(|f| {
            let hits = draw_plain(f, &state);
            assert!(hits.iter().any(|h| h.action == Click::CancelTranscription));
        })
        .unwrap();
        stream::Pending::cancel(&mut state);
        assert!(
            replies
                .send(Update::Done(Ok(json!({"text":"late"}))))
                .is_err()
        );
        assert!(!state.busy && state.preview.visible().is_empty());
        assert!(state.plain_log.is_empty() && state.own_take);
        assert_eq!(state.input, "later draft");
        assert_eq!(review::take(&mut state).unwrap().path, path);
    }
}
