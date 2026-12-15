use super::{AppWindow, State, Update, panel};
use anyhow::{Context, Result};
use three_yiddish_client::companion::Companion;

pub(super) fn companion() -> Result<Companion> {
    #[cfg(target_os = "android")]
    {
        let location = super::android::call(18, "")?;
        let dir = match location.as_str() {
            "" => anyhow::bail!("Install the optional 3Yiddish Local Engine APK for this version to use local tools."),
            "untrusted" => anyhow::bail!("The Local Engine signature does not match this app. Remove it before installing a trusted copy."),
            "mismatch" => anyhow::bail!("Update the Local Engine APK to match this app version."),
            path => std::path::PathBuf::from(path),
        };
        anyhow::ensure!(dir.is_absolute() && dir.join("lib3yiddish_cli.so").is_file(), "Install the Local Engine APK for this device architecture.");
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
        #[cfg(target_os = "android")]
        if self.managed.is_none() && let Err(reason) = companion() {
            panel(
                u,
                "On-device AI",
                &format!("{reason}\n\nHosted works without it. Models are separate downloads."),
                "",
                &["Open Downloads", "Check again", "Use running service", "Close"],
            );
            return;
        }
        if self.managed.is_some() {
            panel(
                u,
                "On-device AI",
                "Running on this device. Closing the app stops speech recognition.",
                "",
                &["Diagnostics", "Compute settings", "Stop engine"],
            );
        } else if companion().is_ok() {
            panel(
                u,
                "On-device AI",
                "Run speech recognition on this device or connect to a service on port 8793.",
                "",
                &["Start engine", "Use running service", "Compute settings"],
            );
        } else {
            panel(
                u,
                "On-device AI",
                "Connect to a local service on port 8793. Hosted works without the local engine.",
                "",
                &["Use running service", "Compute settings"],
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
