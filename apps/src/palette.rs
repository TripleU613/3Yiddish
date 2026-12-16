//! Terminal command order and shortcuts. Keep action identifiers separate from display text.
use super::{AppWindow, State, close, panel, visible_draft};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

pub(super) const MODES: &[&str] = &[
    "Transcribe",
    "Speech to English",
    "Local chat",
    "Yiddish to English",
    "English to Yiddish",
];

// Keep search vocabulary independent of the displayed label and current mode.
fn matches_alias(action: &str, label: &str, query: &str) -> bool {
    let aliases = match action {
        "Settings" => "preferences options",
        "New session" => "create start transcription transcribe",
        "New chat" => "create start conversation session",
        "Mode" => {
            "modes translate translation transcription transcribe speech to english yiddish local chat switch"
        }
        "Transcribe" => "mode transcription speech",
        "Speech to English" => "mode translate translation audio",
        "Local chat" => "mode conversation",
        "Yiddish to English" | "English to Yiddish" => "mode translate translation text",
        "Model" => "model models switcher frontier whisper omnilingual hosted local",
        "Service" => "hosted local engine server on-device ai model",
        "Account" => "login log in sign in logout log out balance jtech credits",
        "Hosted job" => "check status recover result unfinished",
        "Notifications" => "inbox messages replies alerts updates unread",
        "Submit link" => "contribute url youtube dropbox drive mega link earn",
        "My submissions" => "contribute status zip link review dispute appeal",
        "Local model" => "frontier v4 download gguf weights offline",
        "Models" => "offline local model gguf",
        "Credit history" => "credits ledger transactions usage daily audio limit",
        "Devices" => "sessions",
        "Hosted privacy" => "telemetry diagnostics consent model sharing training",
        "Sharing" => "local recordings privacy",
        "Local history" => "storage save",
        "Reading font" => "cousine appearance font install system",
        "Toggle wallpaper" => "wallpaper background appearance",
        "Chat settings" => "context",
        "Compute settings" => "performance compute cpu gpu",
        "Switch model" => "local",
        "App updates" => "version update",
        "About 3Yiddish" => "license",
        "Contribute" => "correct a clip transcript correction upload zip reward",
        "Convert saved JSON" => "open import terminal tui session transcript jsonl edit",
        "Open audio" => "open import attach audio file",
        "Sessions" => "find conversations history",
        "Private Note" if label.starts_with("enable") => "lock privacy audio attachment",
        "Private Note" => "unlock privacy audio attachment",
        "SubRip subtitles" => "subrip subtitles captions",
        "WebVTT subtitles" => "webvtt subtitles captions",
        "Plain text" => "plain text",
        "Markdown" => "markdown",
        "Current JSON" => "edited corrected visible",
        "Original JSON" => "raw unedited",
        "Record" => "microphone",
        "Live" => "captions transcribe live",
        _ => "",
    };
    !query.is_empty()
        && query.split_whitespace().all(|word| {
            label.contains(word)
                || aliases
                    .split_whitespace()
                    .any(|alias| alias.starts_with(word))
        })
}

// Match the terminal’s last matching message. Measure the original text up
// through the hit, since Unicode lowercasing can change byte offsets.
fn search_target(messages: &[super::Message], query: &str) -> Option<(usize, SharedString)> {
    if query.is_empty() {
        return None;
    }
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| {
            let body = message.body.as_str();
            let end = body.to_lowercase().rfind(query)? + query.len();
            let mut bytes = 0;
            let prefix = body.char_indices().find_map(|(start, ch)| {
                bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
                (bytes >= end).then(|| &body[..start + ch.len_utf8()])
            })?;
            Some((index, prefix.into()))
        })
}

impl State {
    pub(super) fn palette(&mut self, u: &AppWindow, page: &str, query: &str) {
        let query = query.trim().to_lowercase();
        self.palette_actions.clear();
        self.session_query.clear();
        if page == "Sessions" {
            self.session_query.push_str(&query);
        }
        let mut rows = Vec::new();
        let mut add = |name: &str, key: &str, action: &str, body_match: bool| {
            let label = name.to_lowercase();
            let rank = if page == "Sessions" {
                if !body_match {
                    return;
                }
                0
            } else if query.is_empty() || label.split(" · ").next() == Some(query.as_str()) {
                0
            } else if label.contains(&query) || key.to_lowercase().contains(&query) {
                1
            } else if matches_alias(action, &label, &query) {
                2
            } else {
                return;
            };
            rows.push((
                rank,
                SharedString::from(name),
                SharedString::from(key),
                action.to_owned(),
            ));
        };
        let credit_links = [
            ("Credit history", "Credit history"),
            ("Hosted job", "Hosted job"),
            ("Contribute · earn credits", "Contribute"),
        ];
        // Offer direct destinations while searching, without adding five rows
        // to the unfiltered terminal menu. Exact names outrank generic links.
        if page != "Sessions" && !query.is_empty() {
            for &mode in MODES {
                add(mode, "", mode, false);
            }
        }
        if page == "Sessions" {
            for (i, session) in self.sessions.iter().enumerate() {
                let number = i + 1;
                let name = if session.name.is_empty() {
                    format!("Untitled {number}")
                } else {
                    session.name.clone()
                };
                let label = if session.folder.is_empty() {
                    name
                } else {
                    format!("{} / {name}", session.folder)
                };
                let [here, other] = session.search_sides(&label, &query);
                for (show, chat) in [(here, session.chatting), (other, !session.chatting)] {
                    if show {
                        let kind = if chat { "chat" } else { "transcribe" };
                        let side = if !super::CHAT_AVAILABLE {
                            ""
                        } else if chat {
                            "Chat"
                        } else {
                            "Transcribe"
                        };
                        let title = if i == self.index && chat == session.chatting {
                            format!("✓  {label}")
                        } else {
                            label.clone()
                        };
                        add(&title, side, &format!("Session {number} {kind}"), true);
                    }
                }
            }
        } else if page == "Settings" {
            let offline_action = if cfg!(target_os = "android") {
                "Local model"
            } else {
                "Models"
            };
            for (label, action) in [
                (format!("Mode · {}", u.get_mode()), "Mode"),
                (format!("Service · {}", u.get_service()), "Service"),
                ("Offline model".into(), offline_action),
                ("Privacy".into(), "Hosted privacy"),
                ("Local history".into(), "Local history"),
                ("Chat settings".into(), "Chat settings"),
                ("Compute · CPU / GPU".into(), "Compute settings"),
                ("App updates".into(), "App updates"),
            ] {
                if cfg!(target_os = "android")
                    && matches!(action, "Chat settings" | "Compute settings")
                {
                    continue;
                }
                add(&label, "", action, false);
            }
            if !query.is_empty() {
                add("Account and credits", "", "Account", false);
                for (title, target) in credit_links {
                    add(title, "", target, false);
                }
                add("Devices", "", "Devices", false);
                add("Sharing settings · local recordings", "", "Sharing", false);
                add("Reading font", "", "Reading font", false);
                add(
                    if u.get_rain() {
                        "Turn off Yiddish rain"
                    } else {
                        "Resume Yiddish rain"
                    },
                    "",
                    "Toggle wallpaper",
                    false,
                );
                if !cfg!(target_os = "android") {
                    add("Switch model", "", "Switch model", false);
                }
                add("About 3Yiddish", "", "About 3Yiddish", false);
            }
        } else {
            add(
                "Search sessions and transcripts",
                "Ctrl+F",
                "Sessions",
                false,
            );
            add("Settings", "", "Settings", false);
            add(&format!("Mode · {}", u.get_mode()), "", "Mode", false);
            add(
                &format!("Model · {}", u.get_active_model_label()),
                "",
                "Model",
                false,
            );
            add(
                if u.get_rain() {
                    "Turn off Yiddish rain"
                } else {
                    "Resume Yiddish rain"
                },
                "",
                "Toggle wallpaper",
                false,
            );
            for (name, key, action) in [
                ("New session", "", "New session"),
                ("New chat", "", "New chat"),
                ("Rename session", "", "Rename session"),
                ("Organize session in folder", "", "Set folder"),
                ("Transcribe audio file", "Ctrl+O", "Open audio"),
                ("Open transcript or session · JSON", "", "Convert saved JSON"),
                ("Open Playground", "", "Open Playground"),
                ("Hosted privacy", "", "Hosted privacy"),
                ("Sharing settings", "", "Sharing"),
                ("Refresh", "Ctrl+R", "Refresh app"),
                ("Send", "Enter", "Send"),
                (
                    if u.get_own_take() {
                        "Record again"
                    } else {
                        "Record audio"
                    },
                    "F10",
                    "Record",
                ),
                ("Live Captions", "F11", "Live"),
                (
                    "Switch chat / transcription",
                    "",
                    "Switch chat / transcription",
                ),
                ("Pair phone", "", "Pair phone"),
                ("Switch CPU / GPU", "", "Compute settings"),
                ("Switch model", "", "Switch model"),
                ("Download model", "", "Download model"),
                ("Update app", "", "App updates"),
                ("Reading font", "", "Reading font"),
                ("Remove attachment", "", "Remove"),
                ("Live Reader", "F9", "Live Reader"),
                ("Copy last transcript", "Ctrl+Y", "Copy last transcript"),
                ("Copy last message", "", "Copy last message"),
                ("Jump to latest", "Ctrl+End", "Jump to latest"),
                ("About 3Yiddish", "", "About 3Yiddish"),
                ("Quit", if cfg!(target_os = "android") { "" } else { "Ctrl+Q" }, "Quit"),
            ] {
                if (!u.get_file().is_empty()
                    && (matches!(action, "Open audio" | "Live" | "Live Reader")
                        || action == "Record" && !u.get_own_take()))
                    || (action == "Remove" && u.get_file().is_empty())
                    || (action == "Send"
                        && u.get_file().is_empty()
                        && visible_draft(u).trim().is_empty())
                    || (matches!(action, "Pair phone" | "Open Playground" | "Compute settings")
                        && cfg!(target_os = "android"))
                    || (action == "Copy last transcript"
                        && self.sessions[self.index].last_transcript().is_none())
                    || (action == "Copy last message"
                        && self.sessions[self.index].messages.is_empty())
                {
                    continue;
                }
                let label = if action == "Sharing" {
                    "Sharing settings · local recordings"
                } else {
                    name
                };
                add(label, key, action, false);
            }
            if !u.get_file().is_empty() {
                add("Review attachment", "Space", "Play", false);
                if u.get_own_take() {
                    add("Trim silence", "T", "Trim", false);
                }
            }
            let session = &self.sessions[self.index];
            if u.get_file().is_empty()
                && session
                    .messages
                    .iter()
                    .any(|m| !m.mine && !m.body.trim().is_empty())
            {
                add(
                    "Correct transcript word",
                    "F2",
                    "Correct transcript word",
                    false,
                );
                if !session.corrections.is_empty() {
                    add("Undo correction", "Ctrl+Z", "Undo correction", false);
                }
            }
            if !session.voices.is_empty() {
                add("Replay / pause latest recording", "", "Latest voice", false);
            }
            if self.player.is_some() {
                let paused = u.global::<super::Transport>().get_paused();
                add(
                    if paused {
                        "Resume playback"
                    } else {
                        "Pause playback"
                    },
                    "Alt+P",
                    "Pause",
                    false,
                );
                for (label, key, action) in [
                    ("Back 5 seconds", "Alt+←", "Back"),
                    ("Forward 5 seconds", "Alt+→", "Forward"),
                    ("Playback speed", "Alt+S", "Speed"),
                    ("Loop start / end / clear", "Alt+B", "Loop"),
                ] {
                    add(label, key, action, false);
                }
            }
            if self.palette_formats.text {
                add("Export transcript · TXT", "", "Plain text", false);
                add("Export transcript · MD", "", "Markdown", false);
                if self.palette_formats.current {
                    add("Export JSON · Current", "", "Current JSON", false);
                }
                if self.palette_formats.original {
                    add("Export JSON · Original", "", "Original JSON", false);
                }
                if self.palette_formats.subtitles {
                    add("Export transcript · SRT", "", "SubRip subtitles", false);
                    add("Export transcript · VTT", "", "WebVTT subtitles", false);
                }
            }
            for action in [
                "Export",
                "Account",
                "Notifications",
                "Local model",
                "Devices",
                "Contribute",
                "Service",
                "Local history",
                "Dictation",
                "Batch transcription",
                "Knowledge",
                "Speak",
                "Score transcripts",
                "Offline benchmark",
                "Chat evaluation",
                "Diagnostics",
                "Local tools",
                "Chat settings",
            ] {
                if cfg!(target_os = "android")
                    && matches!(
                        action,
                        "Knowledge"
                            | "Speak"
                            | "Score transcripts"
                            | "Offline benchmark"
                            | "Chat evaluation"
                            | "Chat settings"
                    )
                {
                    continue;
                }
                match action {
                    "Account" => add("Account · JTech Forums and credits", "", action, false),
                    "Contribute" => {
                        for (title, target) in credit_links {
                            add(title, "", target, false);
                        }
                    }
                    "Service" => add(&format!("Service · {}", u.get_service()), "", action, false),
                    "Export" => add(action, "Ctrl+E", action, false),
                    _ => add(action, "", action, false),
                }
            }
        }
        // The attachment lock is contextual. Keep it out of session search.
        if !u.get_file().is_empty()
            && u.get_mode() != "Chat"
            && (page == "Commands" || (page == "Settings" && !query.is_empty()))
        {
            let label = if u.get_private_note() {
                "Disable Private Note"
            } else {
                "Enable Private Note"
            };
            add(label, "", "Private Note", false);
        }
        // Keep labels, shortcuts and dispatch targets together when ranking Enter's first hit.
        rows.sort_by_key(|row| row.0);
        let mut entries = Vec::with_capacity(rows.len());
        let mut keys = Vec::with_capacity(rows.len());
        for (_, name, key, action) in rows {
            entries.push(name);
            keys.push(key);
            self.palette_actions.push(action);
        }
        u.set_shortcuts(ModelRc::new(VecModel::from(keys)));
        u.set_actions(ModelRc::new(VecModel::from(entries)));
    }
    pub(super) fn open_palette(&mut self, u: &AppWindow, page: &str) {
        self.current().draft = visible_draft(u);
        self.changed();
        // Validate once per opening, never on each search keystroke.
        self.palette_formats = if page == "Commands" {
            super::exports::session_formats(self.current())
        } else {
            Default::default()
        };
        panel(u, page, "", "", &[]);
        self.palette(u, page, "");
    }
    pub(super) fn choose_entry(&mut self, u: &AppWindow, index: i32) -> anyhow::Result<()> {
        if let Some(action) = self.palette_actions.get(index as usize).cloned() {
            let from_settings = u.get_panel() == "Settings";
            let query = std::mem::take(&mut self.session_query);
            close(u);
            match action.as_str() {
                _ if action.starts_with("Session ") => {
                    self.command(u, &action)?;
                    if let Some((index, prefix)) = search_target(&self.current().messages, &query) {
                        u.set_match_prefix(prefix);
                        u.set_match_message(index as i32);
                    }
                }
                "Latest voice" => {
                    if let Some(&i) = self.current().voices.keys().next_back() {
                        self.action(u, i, "Replay")?;
                    }
                }
                "Pause" | "Back" | "Forward" | "Speed" | "Loop" => {
                    if let Some(player) = &self.player {
                        player.command(&action, 0.);
                    }
                }
                "Plain text" | "Markdown" | "SubRip subtitles" | "WebVTT subtitles"
                | "Current JSON" | "Original JSON" => {
                    self.export_target = super::exports::Target::Session;
                    self.save_transcript(u, &action)?;
                }
                _ => {
                    self.command(u, &action)?;
                    if from_settings && !u.get_panel().is_empty() && u.get_panel() != "Settings" {
                        if self.back_stack.last().map(String::as_str) != Some("Settings") {
                            self.back_stack.push("Settings".into());
                        }
                        self.sync_back(u);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    fn matches_action(action: &str, name: &str, query: &str) -> bool {
        let label = name.to_lowercase();
        label.contains(query) || super::matches_alias(action, &label, query)
    }

    #[test]
    fn export_search_accepts_format_names_and_caption_terms() {
        let srt = |query| matches_action("SubRip subtitles", "Export transcript · SRT", query);
        let vtt = |query| matches_action("WebVTT subtitles", "Export transcript · VTT", query);
        assert!(srt("export subtitles") && vtt("captions"));
        assert!(srt("subrip") && !vtt("subrip"));
        assert!(vtt("webvtt") && !srt("webvtt"));
        assert!(matches_action("Markdown", "Export transcript · MD", "markdown"));
        assert!(matches_action("Plain text", "Export transcript · TXT", "plain text"));
    }

    #[test]
    fn credit_search_separates_activity_from_earning() {
        let ledger = |q| matches_action("Credit history", "Credit history", q);
        let earn = |q| matches_action("Contribute", "Contribute · earn credits", q);
        for q in [
            "credits history",
            "daily limit",
            "credit usage",
            "transactions",
        ] {
            assert!(ledger(q) && !earn(q));
        }
        assert!(earn("earn credits") && !ledger("earn credits"));
    }

    #[test]
    fn transcript_target_uses_last_hit_and_original_unicode_offsets() {
        let messages = ["שלום", "İ שלום און שלום וועלט", "No match"].map(|body| crate::Message {
            body: body.into(),
            ..Default::default()
        });
        let (index, prefix) = super::search_target(&messages, "שלום").unwrap();
        assert_eq!(index, 1);
        assert_eq!(prefix, "İ שלום און שלום");
        assert!(super::search_target(&messages, "").is_none());
        assert!(super::search_target(&messages, "draft only").is_none());
    }

    #[test]
    fn session_search_keeps_drafts_on_their_own_side() {
        let mut session = crate::Session {
            draft: "Shared speech".into(),
            ..Default::default()
        };
        session.switch();
        session.draft = "Shared chat".into();
        assert_eq!(session.search_sides("Lesson", ""), [true, false]);
        assert_eq!(session.search_sides("Lesson", "lesson"), [true, false]);
        assert_eq!(session.search_sides("Lesson", "shared"), [true, true]);
        assert_eq!(session.search_sides("Lesson", "speech"), [false, true]);
        session.switch();
        assert_eq!(session.search_sides("Lesson", "chat"), [false, true]);
        assert_eq!(session.draft, "Shared speech");
    }

    #[test]
    fn settings_search_distinguishes_local_from_hosted_sharing() {
        let local = |q| matches_action("Sharing", "Sharing settings · local recordings", q);
        let hosted = |q| matches_action("Hosted privacy", "Hosted privacy", q);
        assert!(local("privacy") && hosted("privacy"));
        for q in ["model sharing", "telemetry", "hosted privacy"] {
            assert!(hosted(q) && !local(q));
        }
        assert!(local("local sharing") && !hosted("local sharing"));
    }

    #[test]
    fn mode_and_font_search() {
        assert!(matches_action("Mode", "Mode · Chat", "switch mode"));
        assert!(matches_action("Speech to English", "Speech to English", "translate audio"));
        assert!(matches_action("English to Yiddish", "English to Yiddish", "translate text"));
        assert!(!matches_action("Local chat", "Local chat", "new chat"));
        assert!(matches_action(
            "Reading font",
            "Reading font",
            "install font"
        ));
        assert!(matches_action("New chat", "New chat", "start conversation"));
        assert!(!matches_action("New session", "New session", "new chat"));
        assert!(matches_action(
            "Copy last message",
            "Copy last message",
            "copy message"
        ));
    }

    #[test]
    fn search_works_across_labels_and_aliases() {
        assert!(matches_action(
            "Mode",
            "Mode · Chat",
            "translate to english"
        ));
        assert!(matches_action(
            "Open audio",
            "Transcribe audio file",
            "open file"
        ));
        assert!(matches_action(
            "Account",
            "Account and credits",
            "jtech login"
        ));
        assert!(!matches_action(
            "Account",
            "Account and credits",
            "jtech nonsense"
        ));
    }
}
