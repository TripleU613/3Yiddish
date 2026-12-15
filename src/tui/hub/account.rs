use super::*;
#[cfg(not(target_os = "android"))]
pub(super) async fn session() -> Result<Option<Api>> {
    let token = tokio::task::spawn_blocking(|| client::desktop::token("cli")).await??;
    token
        .map(|t| Ok(Api::new(t)?.with_home(&crate::paths::home()?)))
        .transpose()
}
#[cfg(target_os = "android")]
pub(super) async fn session() -> Result<Option<Api>> {
    bail!("Use the Android app for secure JTech sign-in")
}
pub(super) async fn connected() -> Result<Api> {
    session().await?.context("Sign in with JTech Forums first")
}
pub(super) async fn balance() -> Result<Reply> {
    let Some(h) = session().await? else {
        return Ok(Reply::SignedOut);
    };
    let (name, n) = match h.credits().await {
        Ok(pair) => pair,
        Err(e) if e.is::<client::SessionExpired>() => return Err(e),
        Err(_) => return Ok(Reply::UnknownBalance),
    };
    Ok(Reply::Balance(name, n))
}

pub(super) async fn request(
    action: Action,
    devices: Vec<client::devices::Device>,
    input: String,
    locked: bool,
) -> Result<Reply> {
    #[cfg(not(target_os = "android"))]
    use client::desktop;
    if action == Balance {
        return balance().await;
    }
    #[cfg(not(target_os = "android"))]
    if action == Login {
        return Ok(Reply::LoginReturn(desktop::tui_login().await?));
    }
    let h = connected().await?;
    match action {
        #[cfg(not(target_os = "android"))]
        Logout | All => {
            let result = if action == All {
                h.revoke_all().await?;
                Ok(())
            } else {
                h.revoke().await
            };
            tokio::task::spawn_blocking(|| desktop::forget("cli")).await??;
            if result.is_err() {
                return Ok(Reply::LocalLogout);
            }
            Ok(Reply::SignedOut)
        }
        #[cfg(not(target_os = "android"))]
        Renew => {
            h.renew(|old, new| desktop::replace("cli", old, new))
                .await?;
            Ok(Reply::Message("This session was renewed.".into()))
        }
        Devices | Revoke(_) => {
            if let Revoke(i) = action {
                h.revoke_device(devices.get(i).context("Refresh devices first")?)
                    .await?;
            }
            Ok(Reply::Devices(h.devices().await?))
        }
        History => {
            let (title, lines) = match h.ledger().await? {
                Ledger::BalanceOnly(user, n) => (
                    format!("@{user} · {} credits", format_credits(n)),
                    vec!["Activity is unavailable on this server.".into()],
                ),
                Ledger::Available(l) => {
                    let mut lines = vec![format!(
                        "Daily audio limit · {} minutes",
                        l.daily_audio_limit_min
                    )];
                    if l.entries.is_empty() {
                        lines.push("No activity yet.".into())
                    }
                    lines.extend(l.entries.iter().map(|entry| {
                        format!(
                            "{}  {}  {}  ·  {}",
                            entry.date(),
                            entry.change(),
                            entry.label(),
                            entry.balance_label()
                        )
                    }));
                    (
                        format!(
                            "@{} · {} credits",
                            l.jtech_username,
                            format_credits(l.balance_credits)
                        ),
                        lines,
                    )
                }
            };
            Ok(Reply::Page(Panel::info(&title, &lines.join("\n"))))
        }
        Privacy | Diagnostics(_) | Sharing(_) | Delete => {
            let p = match action {
                Delete => h.delete_telemetry().await?,
                Diagnostics(v) => {
                    let saved = h.privacy(Some(Change::Diagnostics(v))).await?;
                    if saved.consent_diagnostics && v {
                        let ev = client::DiagnosticEvent::new(
                            "tui",
                            "diagnostics_enabled",
                            None,
                            None,
                            Some(200),
                        );
                        let _ = h.send_diagnostic(&ev).await;
                    }
                    saved
                }
                Sharing(v) => h.privacy(Some(Change::ModelSharing(v))).await?,
                _ => h.privacy(None).await?,
            };
            let mut page = Panel::new("Hosted privacy", "Optional sharing for your JTech account");
            if locked {
                page.body =
                    "Private Note is required on this device. New sharing is disabled.".into();
            }
            if !locked || p.consent_diagnostics {
                page.toggle(
                    "Diagnostics",
                    p.consent_diagnostics,
                    Diagnostics(!p.consent_diagnostics),
                );
            }
            if !locked || p.consent_model_sharing {
                page.toggle(
                    "Model sharing",
                    p.consent_model_sharing,
                    Sharing(!p.consent_model_sharing),
                );
            }
            page.add("Turn off both and delete telemetry", Delete);
            Ok(Reply::Page(page))
        }
        Job => Ok(Reply::Job(h.job(&input).await?)),
        Clip => Ok(Reply::Clip(h.clip().await?)),
        Notifications => {
            let inbox = h.notifications().await?;
            let title = if inbox.unread_count > 0 {
                format!("Notifications · {} unread", inbox.unread_count)
            } else {
                "Notifications".into()
            };
            let mut p = Panel::info(&title, &client::format_notifications(&inbox));
            if inbox.unread_count > 0 {
                p.add("Mark all read", ReadAllNotifications);
            }
            p.add("Account", Account);
            Ok(Reply::Page(p))
        }
        ReadAllNotifications => {
            h.mark_notifications_read(None).await?;
            Ok(Reply::Message("All notifications marked read.".into()))
        }
        Submissions => {
            let items = h.submissions().await?;
            let has_rejected = items
                .iter()
                .any(|s| s.status == "rejected" && s.dispute_note.is_none());
            let mut p = Panel::info("My submissions", &client::format_submissions(&items));
            if has_rejected {
                p.add("Dispute a rejection", Dispute);
            }
            p.add("Earn credits", Earn);
            Ok(Reply::Page(p))
        }
        LocalModel => {
            let m = h.latest_model().await?;
            let gib = m.bytes as f64 / 1_073_741_824.0;
            let body = format!(
                "{} ({})\nFile: {}\nSize: {:.2} GiB\n\nRun `3yiddish model pull` to download and verify with your signed-in account.",
                m.version, m.model_id, m.filename, gib
            );
            Ok(Reply::Page(Panel::info("Local model", &body)))
        }
        _ => bail!("This operation requires the desktop client"),
    }
}
