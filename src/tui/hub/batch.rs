use super::*;
use std::collections::VecDeque;
#[derive(Default)]
pub(super) struct Batch {
    files: VecDeque<PathBuf>,
    total: usize,
    private: bool,
    stop: bool,
}

impl Batch {
    fn prepare(paths: &str) -> Result<Self> {
        let files = paths
            .lines()
            .map(|s| s.trim().trim_matches(['\'', '"']))
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect::<VecDeque<_>>();
        anyhow::ensure!(!files.is_empty(), "Paste one path per line");
        for path in &files {
            let info = path
                .metadata()
                .context("Cannot open one of the selected files")?;
            anyhow::ensure!(
                info.is_file() && (1..=client::LIMIT).contains(&info.len()),
                "Each recording must be nonempty and at most 25 MiB"
            );
        }
        Ok(Self {
            total: files.len(),
            files,
            ..Self::default()
        })
    }
    pub(super) fn active(&self) -> bool {
        self.total != 0
    }
    pub(super) fn stop(&mut self) {
        self.stop = true;
    }
    pub(super) fn progress(&self) -> String {
        if self.stop {
            "Stopping after this file".into()
        } else {
            format!("File {} / {}", self.total - self.files.len(), self.total)
        }
    }
}
pub(super) fn handle(s: &mut Screen, action: Action) -> Result<()> {
    if s.chat || s.attachment.is_some() {
        bail!("Finish the attachment and switch to transcription first")
    }
    if s.hub.hosted && s.hub.account.is_none() {
        s.hub.panel = Some(s.hub.account_page());
        return Ok(());
    }
    match action {
        Files => {
            s.hub.panel = Some(Panel::form(
                "Batch transcription",
                "Paste audio paths, one per line.",
                String::new(),
                "Review files",
                ReviewFiles,
            ))
        }
        ReviewFiles => {
            let input = s.hub.panel.as_ref().context("Choose recordings")?.value();
            let batch = Batch::prepare(&input)?;
            let mode = s.hub.operation(true, "").label();
            let service = if s.hub.hosted {
                "Hosted · Each file uses credits"
            } else {
                "Local · No hosted credits"
            };
            let mut panel = Panel::new(
                "Review batch",
                &format!("{} files · {mode}\n{service}\n{input}", batch.total),
            );
            if !s.hub.is_private() {
                panel.add("Start batch", StartFiles(false));
            }
            panel.add("Start private batch", StartFiles(true));
            panel.add("Cancel", Close);
            s.hub.batch = batch;
            s.hub.panel = Some(panel);
        }
        StartFiles(private) => {
            s.hub.batch.private = private || s.hub.is_private();
            s.hub.panel = None;
            next(s);
        }
        _ => unreachable!(),
    }
    Ok(())
}
pub(super) fn next(s: &mut Screen) {
    let b = &mut s.hub.batch;
    if !b.stop
        && let Some(path) = b.files.pop_front()
    {
        let private = b.private;
        launch_submission(
            s,
            Source::Retry(Voice {
                path,
                seconds: 0.,
                peaks: vec![],
            }),
            private,
        );
        return;
    }
    s.notice = format!(
        "Batch · {} of {} complete",
        b.total - b.files.len(),
        b.total
    );
    s.hub.batch = Batch::default();
    if s.hub.hosted {
        s.hub.refresh();
    }
}
