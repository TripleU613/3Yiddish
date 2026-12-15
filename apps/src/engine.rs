use super::{AppWindow, State, Update, panel};
use anyhow::{Context, Result};
use three_yiddish_client::companion::Companion;

pub(super) fn companion() -> Result<Companion> {
    #[cfg(target_os = "android")]
    {
        let dir = std::path::PathBuf::from(super::android::call(18, "")?);
        let home = std::path::PathBuf::from(super::android::call(19, "")?);
        Companion::new(dir.join("lib3yiddish_cli.so"), Some(home))
    }
    #[cfg(not(target_os = "android"))]
    {
        let exe = match std::env::var_os("THREE_YIDDISH_CLI") {
            Some(path) => std::path::PathBuf::from(path),
            None => std::env::current_exe()?
                .with_file_name(format!("3yiddish-cli{}", std::env::consts::EXE_SUFFIX)),
        };
        Companion::new(exe, None)
    }
}

impl State {
    pub(super) fn engine_panel(&self, u: &AppWindow) {
        if self.managed.is_some() {
            panel(
                u,
                "On-device AI",
                "Running on this device. Closing the app stops speech recognition.",
                "",
                &[
                    "Diagnostics",
                    #[cfg(not(target_os = "android"))]
                    "Compute settings",
                    "Stop engine",
                ],
            );
        } else if companion().is_ok() {
            panel(
                u,
                "On-device AI",
                if cfg!(target_os = "android") {
                    "Run speech recognition directly on this device."
                } else {
                    "Run speech recognition on this device or connect to a running local service."
                },
                "",
                &[
                    "Start engine",
                    "Use running service",
                    #[cfg(not(target_os = "android"))]
                    "Compute settings",
                ],
            );
        } else {
            panel(
                u,
                "On-device AI",
                "Connect to a running local service. Hosted works without on-device AI.",
                "",
                &[
                    "Use running service",
                    #[cfg(not(target_os = "android"))]
                    "Compute settings",
                ],
            );
        }
    }
    pub(super) fn start(&mut self, u: &AppWindow, restoring: bool) -> Result<()> {
        if self.managed.is_some() {
            return Ok(());
        }
        anyhow::ensure!(
            !u.get_phone_active(),
            "Unpair the phone before switching engines"
        );
        let helper = companion()?;
        self.job(u, async move {
            let child = tokio::task::spawn_blocking(move || helper.start()).await??;
            child
                .service
                .status()
                .await
                .context("The local engine did not respond")?;
            Ok(Update::Started(Box::new(child), restoring))
        });
        Ok(())
    }
    pub(super) fn stop(&mut self, u: &AppWindow) -> Result<()> {
        let fallback = three_yiddish_client::LocalService::loopback()?;
        let child = self.managed.take().context("No app-owned engine")?;
        #[cfg(not(target_os = "android"))]
        self.reset_phone(u);
        self.local = fallback;
        self.job(u, async move {
            tokio::task::spawn_blocking(move || drop(child)).await?;
            Ok(Update::Stopped)
        });
        Ok(())
    }
}
