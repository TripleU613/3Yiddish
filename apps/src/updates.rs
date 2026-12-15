use super::{AppWindow, State, Update, panel};
use anyhow::{Context, Result};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
    mpsc,
};
use std::{
    fs::File,
    io::{Seek, Write},
};
use three_yiddish_client::updates::{self, Check, Package};

#[derive(Default)]
pub(super) struct Updater {
    transfer: Option<Transfer>,
    offer: Option<Package>,
    verified: Option<File>,
}

struct Transfer {
    task: tokio::task::JoinHandle<()>,
    progress: Arc<AtomicU8>,
    done: mpsc::Receiver<Result<Update>>,
}
impl Drop for Transfer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl State {
    // A separate channel keeps cancelled requests from updating a later screen.
    fn transfer(
        &mut self,
        u: &AppWindow,
        progress: Arc<AtomicU8>,
        job: impl Future<Output = Result<Update>> + Send + 'static,
    ) {
        let (tx, done) = mpsc::channel();
        let task = self.rt.spawn(async move {
            let _ = tx.send(job.await);
        });
        self.updater.transfer = Some(Transfer {
            task,
            progress,
            done,
        });
        u.set_busy(true);
    }

    pub(super) fn cancel_update(&mut self, u: &AppWindow) -> bool {
        if self.updater.transfer.take().is_none() {
            return false;
        }
        self.updater = Default::default();
        u.set_busy(false);
        u.set_download_percent(-1);
        super::close(u);
        true
    }

    pub(super) fn progress(&mut self, u: &AppWindow) -> Result<()> {
        let Some(t) = &self.updater.transfer else {
            return Ok(());
        };
        if self.updater.offer.is_some() {
            let percent = t.progress.load(Ordering::Relaxed) as i32;
            if u.get_download_percent() != percent {
                u.set_download_percent(percent);
            }
        }
        let result = match t.done.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(_) => Err(anyhow::anyhow!("Update interrupted")),
        };
        self.updater.transfer = None;
        u.set_download_percent(-1);
        self.apply(u, result)
    }

    pub(super) fn update_detail(&self) -> String {
        let status = self.automatic.status();
        if status.starts_with("Auto-download is ") {
            format!("v{}", updates::APP_VERSION)
        } else {
            format!("v{} · {status}", updates::APP_VERSION)
        }
    }
    pub(super) fn update_panel(&mut self, u: &AppWindow) {
        self.updater = Updater::default();
        let action = if self.automatic.has_package() {
            "Review update"
        } else {
            "Check for updates"
        };
        panel(
            u,
            "App updates",
            &self.update_detail(),
            "",
            &[action, self.automatic.toggle()],
        );
    }

    pub(super) fn updates(&mut self, u: &AppWindow, action: &str) -> Result<()> {
        match action {
            "App updates" => self.update_panel(u),
            "Enable auto-download" | "Disable auto-download" => {
                self.automatic.set(action == "Enable auto-download")?;
                self.update_panel(u);
            }
            "Review update" => {
                let (package, file) = self.automatic.review()?;
                self.updater.offer = Some(package);
                self.verified(u, file);
            }
            "Check for updates" => {
                self.automatic.defer();
                self.transfer(u, Arc::default(), async {
                    Ok(Update::Release(updates::check().await?))
                })
            }
            "Download update" => {
                let package = self
                    .updater
                    .offer
                    .clone()
                    .context("Check for updates first")?;
                #[cfg(target_os = "android")]
                let mut file = tempfile::tempfile_in(super::android::call(21, "")?)?;
                #[cfg(not(target_os = "android"))]
                let mut file = tempfile::tempfile()?;
                let progress = Arc::new(AtomicU8::new(0));
                self.transfer(u, progress.clone(), async move {
                    package
                        .download(&mut file, |p| progress.store(p, Ordering::Relaxed))
                        .await?;
                    file.rewind()?;
                    Ok(Update::Verified(file))
                });
            }
            #[cfg(not(target_os = "android"))]
            "Install update" => {
                let mut file = self
                    .updater
                    .verified
                    .as_ref()
                    .context("Download the update first")?
                    .try_clone()?;
                self.named_job(u, "Preparing update", async move {
                    tokio::task::spawn_blocking(move || {
                        file.rewind()?;
                        install(&mut file)?;
                        Ok(Update::InstallerStarted)
                    })
                    .await?
                });
            }
            "Save package" => {
                let name = self
                    .updater
                    .offer
                    .as_ref()
                    .context("Check for updates first")?
                    .filename();
                #[cfg(target_os = "android")]
                super::android::call(30, name)?;
                #[cfg(not(target_os = "android"))]
                if let Some(path) = rfd::FileDialog::new().set_file_name(name).save_file() {
                    anyhow::ensure!(
                        path.extension() == std::path::Path::new(name).extension(),
                        "Keep the package extension"
                    );
                    self.save_package(u, move || {
                        File::create_new(path).context("Choose a new file in a writable folder")
                    })?;
                }
            }
            _ => self.dictate(u, action)?,
        }
        Ok(())
    }

    pub(super) fn release(&mut self, u: &AppWindow, check: Check) {
        let message = check.message();
        if let Check::Available(package) = check {
            self.updater.offer = Some(package);
            panel(
                u,
                "Update available",
                &message,
                "",
                &["Download update", "Close"],
            );
        } else {
            panel(
                u,
                "App updates",
                &message,
                "",
                &["Check for updates", self.automatic.toggle()],
            );
        }
    }

    pub(super) fn verified(&mut self, u: &AppWindow, file: File) {
        self.updater.verified = Some(file);
        let mut actions = vec!["Save package", "Close"];
        if can_install() {
            actions.insert(0, "Install update");
        }
        let detail = if can_install() {
            if cfg!(target_os = "linux") {
                "Replace the installed AppImage for the next launch, or save a separate copy."
            } else {
                "Open the system installer or save a separate copy."
            }
        } else {
            "Save the package and open it to install."
        };
        let release = self
            .updater
            .offer
            .clone()
            .map(|p| Check::Available(p).message())
            .unwrap_or_default();
        panel(
            u,
            "Download verified",
            &format!("{release}\n\nSHA-256 verified. {detail}"),
            "",
            &actions,
        );
    }

    pub(super) fn save_package(
        &mut self,
        u: &AppWindow,
        open: impl FnOnce() -> Result<File> + Send + 'static,
    ) -> Result<()> {
        let mut file = self
            .updater
            .verified
            .as_ref()
            .context("Download the update first")?
            .try_clone()?;
        self.job(u, async move {
            tokio::task::spawn_blocking(move || {
                let mut output = open()?;
                file.rewind()?;
                std::io::copy(&mut file, &mut output)?;
                output.flush()?;
                Ok(Update::PackageSaved)
            })
            .await?
        });
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn managed() -> Option<std::path::PathBuf> {
    let installed = directories::BaseDirs::new()?
        .home_dir()
        .join(".local/bin/3yiddish-app");
    let running = std::path::PathBuf::from(std::env::var_os("APPIMAGE")?);
    (running == installed && installed.symlink_metadata().ok()?.is_file()).then_some(installed)
}

fn can_install() -> bool {
    #[cfg(target_os = "linux")]
    return managed().is_some();
    #[cfg(not(target_os = "linux"))]
    return cfg!(any(target_os = "macos", target_os = "windows"));
}

#[cfg(target_os = "linux")]
fn install(file: &mut File) -> Result<()> {
    let target = managed().context("Save the AppImage to install manually")?;
    replace_image(file, &target)
}

#[cfg(target_os = "linux")]
fn replace_image(file: &mut File, target: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = target.parent().context("Missing installation directory")?;
    let mut next = tempfile::NamedTempFile::new_in(dir)?;
    std::io::copy(file, &mut next)?;
    next.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o755))?;
    next.as_file().sync_all()?;
    next.persist(target)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn install(file: &mut File) -> Result<()> {
    let dir = super::history::data_dir()?.join("updates");
    std::fs::create_dir_all(&dir)?;
    let ext = if cfg!(target_os = "windows") {
        ".msi"
    } else {
        ".pkg"
    };
    let mut next = tempfile::Builder::new()
        .prefix("3yiddish-")
        .suffix(ext)
        .tempfile_in(dir)?;
    std::io::copy(file, &mut next)?;
    next.as_file().sync_all()?;
    let path = next.into_temp_path();
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("/usr/bin/open");
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let root = std::env::var_os("SystemRoot").context("Missing Windows directory")?;
        let mut cmd =
            std::process::Command::new(std::path::PathBuf::from(root).join("System32/msiexec.exe"));
        cmd.arg("/i");
        cmd
    };
    cmd.arg(path.as_os_str()).spawn()?;
    path.keep()?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn replacing_appimage_preserves_open_version() -> Result<()> {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("3yiddish-app");
    std::fs::write(&path, "old")?;
    let mut opened = File::open(&path)?;
    let mut file = tempfile::tempfile()?;
    file.write_all(b"new")?;
    file.rewind()?;
    replace_image(&mut file, &path)?;
    let mut old = String::new();
    opened.read_to_string(&mut old)?;
    assert_eq!(old, "old");
    assert_eq!(std::fs::read(&path)?, b"new");
    assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o755);
    Ok(())
}
