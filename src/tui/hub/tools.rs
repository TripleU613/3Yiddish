use super::*;

impl Hub {
    pub(super) fn stage_audio(&mut self, data: &[u8]) -> Result<()> {
        use std::io::Write;
        self.clear_clip();
        let path = std::env::temp_dir().join(format!("3y-{}.wav", uuid::Uuid::new_v4()));
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&path)?;
        self.clip_path = Some(path);
        file.write_all(data)?;
        Ok(())
    }

    pub(super) fn tools(&mut self, action: Action, value: String, confirmed: bool) -> Result<()> {
        if action == Score {
            self.panel = Some(Panel::form(
                "Score transcripts",
                "Reference JSON path",
                String::new(),
                "Next",
                Heard,
            ));
        } else if action == Heard {
            self.reference = Some(PathBuf::from(value.trim_matches('"')));
            self.panel = Some(Panel::form(
                "Score transcripts",
                "Transcript JSON path",
                String::new(),
                "Calculate score",
                Calculate,
            ));
        } else if action == Calculate {
            let gold = self.reference.clone().context("Select a reference")?;
            let heard = PathBuf::from(value.trim_matches('"'));
            self.panel = Some(Panel::new("Score transcripts", "Reading files…"));
            self.launch(
                async move {
                    let score = tokio::task::spawn_blocking(move || {
                        let (_, gold) = client::file(&gold, false)?;
                        let (_, heard) = client::file(&heard, false)?;
                        client::score::transcripts(&gold, &heard)
                    })
                    .await??;
                    Ok(Reply::Page(Panel::new(
                        "Transcript score",
                        &format!("{score:.1}%"),
                    )))
                },
                true,
            );
        } else if !confirmed && matches!(action, Knowledge | Speak) {
            let (name, button) = if action == Speak {
                ("Read aloud", "Speak")
            } else {
                ("Knowledge", "Search")
            };
            self.panel = Some(
                Panel::form(
                    name,
                    "Local service · Enter text",
                    String::new(),
                    button,
                    Confirm,
                )
                .confirming(action),
            );
        } else {
            let api = self
                .local_api
                .clone()
                .context("Local service unavailable")?;
            self.panel = Some(Panel::new("Local service", "Working…"));
            self.launch(
                async move {
                    let (title, v) = match action {
                        Knowledge => ("Knowledge", api.knowledge(&value).await?),
                        Speak => return Ok(Reply::Audio(api.speak(&value).await?)),
                        _ => ("Diagnostics", api.status().await?),
                    };
                    Ok(Reply::Page(Panel::new(
                        title,
                        &serde_json::to_string_pretty(&v)?,
                    )))
                },
                true,
            );
        }
        Ok(())
    }
}

pub(in crate::tui) fn translate_local(s: &mut Screen) {
    let Some(api) = s.hub.local_api.clone() else {
        return;
    };
    let text = s.input.trim().to_owned();
    let dir = if s.hub.operation(false, &text) == client::Operation::TextYiddish {
        "en-yi"
    } else {
        "yi-en"
    };
    let source = Source::Text(text.clone());
    let (tx, reply) = oneshot::channel();
    let task = tokio::spawn(async move {
        let result = client::local(&api, None, &text, dir)
            .await
            .map(|text| json!({"text":text}));
        let _ = tx.send(result);
    });
    s.hub.submission = Some(Submission {
        started: std::time::Instant::now(),
        task,
        reply,
        queued: sync::channel().1,
        source,
        private: false,
    });
    s.busy = true;
    s.notice.clear();
}
