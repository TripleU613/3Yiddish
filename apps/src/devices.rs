//! Keep opaque broker IDs out of displayed labels and resolve selections
//! against the exact list that was shown, never a refreshed row position.
use super::{AppWindow, DeviceRow, State, Update, hosted, panel};
use anyhow::{Context, Result, ensure};
use slint::{ModelRc, VecModel};
use three_yiddish_client::devices::Device;

#[cfg(target_os = "android")]
pub(super) async fn save_login(next: String) -> Result<()> {
    save_android(None, next).await
}

#[cfg(target_os = "android")]
async fn save_renewal(previous: String, next: String) -> Result<()> {
    save_android(Some(previous), next).await
}

#[cfg(target_os = "android")]
async fn save_android(previous: Option<String>, next: String) -> Result<()> {
    // The activity JNI handle lives on the Slint event thread.
    let (tx, rx) = tokio::sync::oneshot::channel();
    slint::invoke_from_event_loop(move || {
        let result = (|| {
            if let Some(previous) = previous {
                ensure!(
                    super::token()?.as_ref() == Some(&previous),
                    "Login changed during renewal"
                );
            }
            super::android::call(11, &next)?;
            ensure!(
                super::token()?.as_ref() == Some(&next),
                "Could not verify saved login"
            );
            Ok(())
        })();
        let _ = tx.send(result);
    })?;
    rx.await?
}

#[cfg(not(target_os = "android"))]
async fn save_renewal(previous: String, next: String) -> Result<()> {
    three_yiddish_client::desktop::replace("desktop", previous, next).await
}

impl State {
    pub(super) fn show_devices(&mut self, u: &AppWindow, sessions: Vec<Device>) {
        let rows = sessions
            .iter()
            .map(|d| DeviceRow {
                label: d.label().into(),
                last: d.last_used().into(),
                phone: d.platform == "android",
                current: d.is_current,
            })
            .collect::<Vec<_>>();
        self.devices = sessions;
        panel(
            u,
            "Devices",
            "Last active",
            "",
            &["Log out everywhere", "Account"],
        );
        u.set_device_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub(super) fn manage_device(&mut self, u: &AppWindow, action: &str) -> Result<()> {
        match action {
            "Devices" => {
                let h = hosted()?;
                panel(u, "Devices", "", "", &[]);
                self.job(u, async move { Ok(Update::Devices(h.devices().await?)) });
            }
            "Renew session" => {
                ensure!(
                    u.get_panel() == "Device details"
                        && self
                            .devices
                            .get(self.selected_device)
                            .is_some_and(|d| d.is_current),
                    "Select this device first"
                );
                let h = hosted()?;
                self.balance.invalidate();
                self.job(u, async move {
                    h.renew(save_renewal).await?;
                    Ok(Update::Renewed)
                });
            }
            "Log out everywhere" => {
                panel(
                    u,
                    "Log out everywhere?",
                    "This signs you out on every device, including this one. Your local transcripts stay on this device.",
                    "",
                    &["Confirm logout", "Cancel"],
                );
            }
            "Confirm logout" => {
                ensure!(u.get_panel() == "Log out everywhere?", "Open Devices first");
                let h = hosted()?;
                self.job(u, async move {
                    h.revoke_all().await?;
                    Ok(Update::SignedOut(Ok(())))
                });
            }
            "Log out device" => {
                ensure!(u.get_panel() == "Device details", "Select a device first");
                let device = self
                    .devices
                    .get(self.selected_device)
                    .context("Select a device first")?
                    .clone();
                let h = hosted()?;
                self.job(u, async move {
                    h.revoke_device(&device).await?;
                    Ok(Update::DeviceRemoved)
                });
            }
            "Back to devices" | "Cancel" => {
                let rows = std::mem::take(&mut self.devices);
                self.show_devices(u, rows);
            }
            _ => {
                ensure!(u.get_panel() == "Devices", "Open Devices first");
                let index = action
                    .strip_prefix("Device ")
                    .context("Select a device")?
                    .parse::<usize>()?;
                let device = self.devices.get(index).context("Select a device")?;
                let detail = format!(
                    "{}{}\nSigned in {}\nLast active {}",
                    device.label(),
                    if device.is_current {
                        " · This device"
                    } else {
                        ""
                    },
                    device.created(),
                    device.last_used()
                );
                panel(
                    u,
                    "Device details",
                    &detail,
                    "",
                    if device.is_current {
                        &["Renew session", "Log out", "Back to devices"]
                    } else {
                        &["Log out device", "Back to devices"]
                    },
                );
                self.selected_device = index;
            }
        }
        Ok(())
    }
}
