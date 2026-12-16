//! Optional background staging. Never mutate the active session or interrupt recording.
use super::{AppWindow, State, history};
use anyhow::Result;
use std::{
    fs::{self, File},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use three_yiddish_client::updates::{self, Check, Package};

pub(super) struct Automatic {
    enabled: bool,
    due: Instant,
    running: Option<Job>,
    ready: Option<(Package, File)>,
    status: String,
}
struct Job {
    task: tokio::task::JoinHandle<()>,
    done: mpsc::Receiver<Result<Option<(Package, File)>>>,
    progress: Arc<AtomicU8>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn preference() -> Result<std::path::PathBuf> {
    Ok(history::data_dir()?.join("auto-download"))
}

impl Automatic {
    pub fn load() -> Self {
        Self {
            enabled: preference().is_ok_and(|p| p.is_file()),
            due: Instant::now() + Duration::from_secs(10),
            running: None,
            ready: None,
            status: String::new(),
        }
    }
    pub fn set(&mut self, enabled: bool) -> Result<()> {
        let path = preference()?;
        if enabled {
            fs::create_dir_all(history::data_dir()?)?;
            File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
        } else if let Err(e) = fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
        self.enabled = enabled;
        self.running = None;
        self.ready = None;
        self.status.clear();
        self.due = Instant::now();
        Ok(())
    }
    pub fn toggle(&self) -> &'static str {
        if self.enabled {
            "Disable auto-download"
        } else {
            "Enable auto-download"
        }
    }
    pub fn status(&self) -> String {
        if let Some(job) = &self.running {
            let percent = job.progress.load(Ordering::Relaxed);
            return if percent == 0 {
                "Checking GitHub…".into()
            } else {
                format!("Downloading · {percent}%")
            };
        }
        if let Some((package, _)) = &self.ready {
            return format!("Verified · {}", package.filename());
        }
        if self.status.is_empty() {
            return if self.enabled {
                "Auto-download is on"
            } else {
                "Auto-download is off"
            }
            .into();
        }
        self.status.clone()
    }
    pub fn has_package(&self) -> bool {
        self.ready.is_some()
    }
    pub fn review(&self) -> Result<(Package, File)> {
        let (package, file) = self
            .ready
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Check for updates first"))?;
        Ok((package.clone(), file.try_clone()?))
    }
    pub fn installed(&mut self) {
        self.ready = None;
        self.defer();
    }
    pub fn defer(&mut self) {
        self.running = None;
        self.due = Instant::now() + Duration::from_secs(86400);
    }
}

impl State {
    pub(super) fn poll_auto_update(&mut self, u: &AppWindow) {
        let auto = &mut self.automatic;
        if !auto.enabled || auto.ready.is_some() {
            return;
        }
        if let Some(job) = &auto.running {
            let result = match job.done.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    if u.get_panel() == "App updates" && !u.get_busy() {
                        let detail = self.update_detail();
                        if u.get_detail().as_str() != detail {
                            u.set_detail(detail.into());
                        }
                    }
                    return;
                }
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!("Update interrupted")),
            };
            auto.running = None;
            match result {
                Ok(Some(package)) => {
                    auto.ready = Some(package);
                    u.info("Update ready in Settings → App updates".into());
                }
                Ok(None) => auto.status = "No newer package listed.".into(),
                Err(_) => {
                    auto.status = "Automatic download unavailable. Check manually to retry.".into()
                }
            }
            if u.get_panel() == "App updates" && !u.get_busy() {
                self.update_panel(u);
            }
            return;
        }
        if Instant::now() < auto.due
            || u.get_busy()
            || u.get_recording()
            || u.get_live()
            || !matches!(u.get_panel().as_str(), "" | "App updates")
        {
            return;
        }
        auto.defer();
        let (tx, done) = mpsc::channel();
        let progress = Arc::new(AtomicU8::new(0));
        let meter = progress.clone();
        #[cfg(target_os = "android")]
        let cache = super::android::call(21, "");
        let task = self.rt.spawn(async move {
            let result = async {
                let Check::Available(package) = updates::check().await? else {
                    return Ok(None);
                };
                #[cfg(target_os = "android")]
                let mut file = tempfile::tempfile_in(cache?)?;
                #[cfg(not(target_os = "android"))]
                let mut file = tempfile::tempfile()?;
                package
                    .download(&mut file, |p| meter.store(p, Ordering::Relaxed))
                    .await?;
                Ok(Some((package, file)))
            }
            .await;
            let _ = tx.send(result);
        });
        auto.running = Some(Job {
            task,
            done,
            progress,
        });
    }
}
