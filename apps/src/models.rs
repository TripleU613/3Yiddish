//! Unified model switcher state, catalog refresh, and progress-tracked downloads for Slint.
use super::{
    AppWindow, ModelRow, State, Update, close, engine::companion, panel, use_local_service,
};
use anyhow::{Context, Result, bail};
use slint::{ModelRc, VecModel};
use std::{
    io::{BufRead, BufReader},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc,
    },
};
use three_yiddish_client::models::{self, CatalogResponse, ModelEntry, Platform};

pub(super) struct Switcher {
    pub(super) entries: Vec<ModelEntry>,
    pub(super) active_version: Option<String>,
    pub(super) has_omni: bool,
    pub(super) loaded: bool,
    pending_download: Option<(String, String, u64)>,
    transfer: Option<Transfer>,
    catalog_rx: Option<mpsc::Receiver<Result<CatalogResponse>>>,
}

impl Default for Switcher {
    fn default() -> Self {
        Self {
            entries: models::builtin_catalog(),
            active_version: None,
            has_omni: Platform::current().has_omni,
            loaded: false,
            pending_download: None,
            transfer: None,
            catalog_rx: None,
        }
    }
}

struct Transfer {
    cancel: Arc<AtomicBool>,
    child: Arc<Mutex<Option<std::process::Child>>>,
    progress: Arc<AtomicU8>,
    done: mpsc::Receiver<Result<Update>>,
}

impl Transfer {
    fn abort(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Ok(mut slot) = self.child.lock()
            && let Some(child) = slot.as_mut()
        {
            let _ = child.kill();
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.abort();
    }
}

impl Switcher {
    pub(super) fn active_label(&self) -> Option<&str> {
        let ver = self.active_version.as_deref()?;
        self.entries
            .iter()
            .find(|e| e.version == ver)
            .map(|e| e.label.as_str())
            .or(Some(ver))
    }

    fn platform(&self) -> Platform {
        Platform::with_omni(self.has_omni)
    }

    pub(super) fn rows(&self, hosted: bool) -> Vec<ModelRow> {
        models::build_rows(
            &self.entries,
            hosted,
            self.active_version.as_deref(),
            &self.platform(),
        )
        .into_iter()
        .map(|r| ModelRow {
            version: r.version.into(),
            label: r.name.into(),
            subtitle: r.subtitle.into(),
            badge: r.state_label.into(),
            hosted: r.hosted,
            active: r.active,
            installed: r.installed,
        })
        .collect()
    }
}

impl State {
    pub(super) fn sync_model_labels(&self, u: &AppWindow) {
        let hosted = u.get_service() == "Hosted";
        let mode = u.get_mode();
        let active = self.models.active_label();
        u.set_active_model_label(models::active_chip_label(hosted, active, &mode, false).into());
        u.set_active_model_compact(models::active_chip_label(hosted, active, &mode, true).into());
    }

    pub(super) fn populate_model_rows(&self, u: &AppWindow) {
        let hosted = u.get_service() == "Hosted";
        u.set_model_rows(ModelRc::new(VecModel::from(self.models.rows(hosted))));
    }

    pub(super) fn apply_model_catalog(&mut self, u: &AppWindow, resp: CatalogResponse) {
        self.models.entries = if resp.models.is_empty() {
            models::builtin_catalog()
        } else {
            resp.models
        };
        self.models.active_version = resp.active;
        self.models.has_omni = resp.has_omni;
        self.models.loaded = true;
        self.sync_model_labels(u);
        let p = u.get_panel();
        if p == "Service" || p == "Mode" {
            self.populate_model_rows(u);
        }
    }

    pub(super) fn apply_model_activated(&mut self, u: &AppWindow, version: String, label: String) {
        self.models.active_version = Some(version.clone());
        if let Some(entry) = self
            .models
            .entries
            .iter_mut()
            .find(|e| e.version == version)
        {
            entry.installed = true;
            entry.active = true;
        }
        for entry in &mut self.models.entries {
            if entry.version != version {
                entry.active = false;
            }
        }
        use_local_service(u);
        self.remember_side(u);
        self.sync_model_labels(u);
        close(u);
        u.info(format!("Now using {label}").into());
        self.refresh_model_catalog(false);
    }

    pub(super) fn refresh_model_catalog(&mut self, online: bool) {
        let Ok(helper) = companion() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.models.catalog_rx = Some(rx);
        self.rt.spawn_blocking(move || {
            let mut cmd = helper.command();
            cmd.args(["model", "list", "--catalog", "--json"]);
            if !online {
                cmd.arg("--offline");
            }
            let res = super::tools::output(&mut cmd).and_then(|raw| {
                serde_json::from_str::<CatalogResponse>(&raw)
                    .context("Could not read the model catalog")
            });
            let _ = tx.send(res);
        });
    }

    pub(super) fn pick_model(&mut self, u: &AppWindow, version: &str) -> Result<()> {
        if version.is_empty() {
            self.models.pending_download = None;
            return self.command(u, "Hosted");
        }
        let Some(entry) = self
            .models
            .entries
            .iter()
            .find(|e| e.version == version)
            .cloned()
        else {
            bail!("That model is not available on this device.");
        };
        if !self
            .models
            .platform()
            .supports(&entry.engine, &entry.exclude_platforms)
        {
            bail!("That model is not supported on this device.");
        }
        if entry.installed {
            let helper = companion()?;
            let ver = entry.version.clone();
            let label = entry.label.clone();
            self.named_job(u, "Switching model", async move {
                tokio::task::spawn_blocking(move || {
                    let mut cmd = helper.command();
                    cmd.args(["model", "use", "--", &ver]);
                    super::tools::output(&mut cmd)?;
                    Ok(Update::ModelActivated(ver, label))
                })
                .await?
            });
            return Ok(());
        }
        // Never download silently; ask first with the exact size.
        let (title, detail) = models::confirm_download(&entry.label, entry.size);
        self.models.pending_download = Some((entry.version, entry.label, entry.size));
        panel(u, &title, &detail, "", &["Download model now", "Cancel"]);
        Ok(())
    }

    pub(super) fn start_model_download(&mut self, u: &AppWindow) -> Result<()> {
        let Some((version, label, _size)) = self.models.pending_download.take() else {
            bail!("Choose a model first.");
        };
        let helper = companion()?;
        let cancel = Arc::new(AtomicBool::new(false));
        let child_slot: Arc<Mutex<Option<std::process::Child>>> = Arc::new(Mutex::new(None));
        let progress = Arc::new(AtomicU8::new(0));
        let (tx, done) = mpsc::channel();
        let cancel_bg = cancel.clone();
        let child_bg = child_slot.clone();
        let progress_bg = progress.clone();
        let label_bg = label.clone();
        let version_bg = version.clone();
        self.rt.spawn_blocking(move || {
            let result = (|| -> Result<Update> {
                let mut cmd = helper.command();
                cmd.args(["model", "pull", "--progress-json", "--", &version_bg])
                    .stderr(Stdio::piped())
                    .stdout(Stdio::null());
                let mut child = cmd
                    .spawn()
                    .context("Unable to run the 3Yiddish companion")?;
                let stderr = child
                    .stderr
                    .take()
                    .context("Unable to read download progress")?;
                if let Ok(mut slot) = child_bg.lock() {
                    *slot = Some(child);
                }
                if cancel_bg.load(Ordering::Relaxed)
                    && let Ok(mut slot) = child_bg.lock()
                    && let Some(c) = slot.take()
                {
                    let mut c = c;
                    let _ = c.kill();
                    let _ = c.wait();
                    bail!("Download cancelled.");
                }
                let mut last_error: Option<String> = None;
                for line in BufReader::new(stderr).lines() {
                    if cancel_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(line) = line else { break };
                    let trimmed = line.trim();
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed)
                        && let Some(pct) = v["percent"].as_u64()
                    {
                        progress_bg.store(pct.min(100) as u8, Ordering::Relaxed);
                    } else if let Some(msg) = trimmed.strip_prefix("Error: ") {
                        last_error = Some(msg.chars().take(250).collect());
                    }
                }
                let mut child = child_bg
                    .lock()
                    .ok()
                    .and_then(|mut s| s.take())
                    .context("Download process missing")?;
                if cancel_bg.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!("Download cancelled.");
                }
                let status = child
                    .wait()
                    .context("Unable to wait for the 3Yiddish companion")?;
                if !status.success() {
                    bail!(
                        "{}",
                        last_error.unwrap_or_else(|| "Model download failed.".into())
                    );
                }
                Ok(Update::ModelActivated(version_bg, label_bg))
            })();
            let _ = tx.send(result);
        });
        self.models.transfer = Some(Transfer {
            cancel,
            child: child_slot,
            progress,
            done,
        });
        panel(u, &format!("Downloading {label}"), "", "", &["Cancel"]);
        u.set_busy(true);
        u.set_download_percent(0);
        Ok(())
    }

    pub(super) fn cancel_model_download(&mut self, u: &AppWindow) -> bool {
        self.models.pending_download = None;
        let Some(t) = self.models.transfer.take() else {
            return false;
        };
        t.abort();
        u.set_busy(false);
        u.set_download_percent(-1);
        close(u);
        u.info("Download cancelled. Resume any time.".into());
        true
    }

    pub(super) fn poll_models(&mut self, u: &AppWindow) -> Result<()> {
        if let Some(rx) = &self.models.catalog_rx {
            match rx.try_recv() {
                Ok(Ok(resp)) => {
                    self.models.catalog_rx = None;
                    self.apply_model_catalog(u, resp);
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.models.catalog_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let Some(t) = &self.models.transfer else {
            return Ok(());
        };
        let pct = i32::from(t.progress.load(Ordering::Relaxed));
        if u.get_download_percent() != pct {
            u.set_download_percent(pct);
        }
        let result = match t.done.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(_) => Err(anyhow::anyhow!("Model download interrupted.")),
        };
        self.models.transfer = None;
        u.set_busy(false);
        u.set_download_percent(-1);
        match result {
            Ok(Update::ModelActivated(ver, label)) => {
                self.apply_model_activated(u, ver, label);
                Ok(())
            }
            Ok(other) => self.apply(u, Ok(other)),
            Err(err) => {
                close(u);
                Err(err)
            }
        }
    }
}
