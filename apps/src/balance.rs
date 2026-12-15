//! A balance read must never block the composer or replace an open dialog.
use super::{AppWindow, State, Update, close, panel, report, token};
use anyhow::Result;
use three_yiddish_client::{Hosted, SessionExpired, privacy::Preferences};
use tokio::sync::oneshot::{self, error::TryRecvError};
type Summary = (String, i64, Option<Preferences>);

#[derive(Default)]
pub(super) struct Balance {
    foreground: Option<Read<Update>>,
    hosted: bool,
    dirty: bool,
    background: Option<Read<Option<Summary>>>,
}

// Each dialog owns its reply. Closing drops even an already queued result.
struct Read<T> {
    task: tokio::task::JoinHandle<()>,
    reply: oneshot::Receiver<Result<T>>,
}

impl<T> Drop for Read<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Balance {
    pub(super) fn cancel_read(&mut self, u: &AppWindow) -> bool {
        if self.foreground.take().is_none() {
            return false;
        }
        u.set_busy(false);
        u.set_activity("".into());
        close(u);
        true
    }

    pub(super) fn invalidate(&mut self) {
        self.background = None;
        self.dirty = true;
    }

    pub(super) fn expired(&mut self, u: &AppWindow) -> bool {
        self.show(u, None);
        // Never replace a draft, contribution form or unrelated dialog.
        if matches!(
            u.get_panel().as_str(),
            "" | "Account"
                | "Credits"
                | "Credit history"
                | "JTech Forums"
                | "Devices"
                | "Hosted privacy"
                | "Hosted job"
                | "Local model"
                | "Notifications"
                | "My submissions"
        ) && u.get_answer().is_empty()
        {
            panel(
                u,
                "JTech Forums",
                &SessionExpired.to_string(),
                "",
                &["Log in with JTech Forums", "Log out"],
            );
            return true;
        }
        false
    }

    pub(super) fn show(&mut self, u: &AppWindow, amount: Option<i64>) {
        // Discard any older read, including one from a previous login.
        self.background = None;
        self.dirty = false;
        if amount.is_none() {
            u.set_username("".into());
            u.set_model_sharing(false);
        }
        u.set_short_balance(amount.map(short_credits).unwrap_or_default().into());
        u.set_balance(amount.map(three_yiddish_client::ledger::format_credits).unwrap_or_default().into());
        u.set_credit_status(if amount.is_some() { "" } else { "Sign in" }.into());
    }
}

impl State {
    pub(super) fn read_balance(
        &mut self,
        u: &AppWindow,
        label: &str,
        read: impl Future<Output = Result<Update>> + Send + 'static,
    ) {
        u.set_busy(true);
        u.set_activity(label.into());
        // A prior header lookup must not race a newer explicit request.
        self.balance.background = None;
        // A dismissed or failed lookup must not leave an indefinite loading label.
        if u.get_credit_status() == "…" {
            u.set_credit_status("Account".into());
        }
        let (tx, reply) = oneshot::channel();
        let task = self.rt.spawn(async move {
            let _ = tx.send(read.await);
        });
        self.balance.foreground = Some(Read { task, reply });
    }

    pub(super) fn poll_balance(&mut self, u: &AppWindow) {
        if let Some(read) = &mut self.balance.foreground {
            let result = match read.reply.try_recv() {
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Closed) => Err(anyhow::anyhow!("Balance check interrupted")),
                Ok(result) => result,
            };
            self.balance.foreground = None;
            report(u, self.apply(u, result));
            return;
        }
        let active = u.get_service() == "Hosted";
        let watch = &mut self.balance;
        if watch.hosted != active {
            watch.hosted = active;
            watch.invalidate();
        }
        if !active || u.get_busy() {
            return;
        }
        if watch.dirty {
            watch.dirty = false;
            let (tx, reply) = oneshot::channel();
            // Android JNI handles belong to the activity thread. Desktop
            // keychain access can wait for an unlock, so keep it off the UI.
            #[cfg(target_os = "android")]
            let stored = token();
            let task = self.rt.spawn(async move {
                let result = async {
                    #[cfg(not(target_os = "android"))]
                    let stored = tokio::task::spawn_blocking(token).await?;
                    let Some(value) = stored? else {
                        return Ok(None);
                    };
                    let (user, amount, prefs) = Hosted::new(value)?.ledger().await?.summary();
                    Ok(Some((user, amount, prefs)))
                }
                .await;
                let _ = tx.send(result);
            });
            watch.background = Some(Read { task, reply });
        }
        if let Some(read) = &mut watch.background {
            match read.reply.try_recv() {
                Ok(Ok(Some((user, amount, prefs)))) => {
                    if let Some(p) = prefs {
                        u.set_model_sharing(p.consent_model_sharing);
                    }
                    u.set_username(user.into());
                    watch.show(u, Some(amount));
                }
                Ok(Ok(None)) => watch.show(u, None),
                Ok(Err(error)) if error.is::<SessionExpired>() => watch.show(u, None),
                Err(TryRecvError::Empty) => {}
                _ => {
                    watch.background = None;
                    u.set_balance("".into());
                    u.set_credit_status("Account".into());
                }
            }
        }
    }
}

// Truncate the fractional digit so a compact balance never promises extra credit.
fn short_credits(amount: i64) -> String {
    let value = amount.unsigned_abs();
    let group = (value.max(1).ilog10() / 3) as usize;
    if group == 0 {
        return amount.to_string();
    }
    let scale = 1000_u64.pow(group as u32);
    let whole = value / scale;
    let tenth = value % scale / (scale / 10);
    let suffix = ["", "K", "M", "B", "T", "Qa", "Qi"][group];
    let sign = if amount < 0 { "-" } else { "" };
    if tenth == 0 || whole >= 100 {
        format!("{sign}{whole}{suffix}")
    } else {
        format!("{sign}{whole}.{tenth}{suffix}")
    }
}

#[cfg(test)]
pub(super) fn check_dialog_reads(state: &mut State, u: &AppWindow) -> Result<()> {
    // Dropping the background read cancels its future even when no reply arrives.
    let (tx, reply) = oneshot::channel();
    let task = state.rt.spawn(async move {
        let _hold = tx;
        std::future::pending::<()>().await;
    });
    let cancelled = task.abort_handle();
    state.balance.background = Some(Read { task, reply });
    u.set_credit_status("…".into());
    state.read_balance(u, "Loading credit history", std::future::pending());
    assert!(state.balance.cancel_read(u));
    assert_eq!(u.get_credit_status(), "Account");
    state.rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !cancelled.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
    })?;
    u.set_draft("unsent".into());
    state.balance.show(u, Some(100));
    for cancel in [true, false] {
        panel(u, "Credits", "", "", &["Credit history", "Account"]);
        state.read_balance(u, "Loading credit history", async {
            Ok(Update::Account("fixture".into(), 250, None))
        });
        // Finish the worker before the UI tick to exercise a queued reply.
        let task = &mut state.balance.foreground.as_mut().unwrap().task;
        state.rt.block_on(task)?;
        assert!(u.get_busy());
        if cancel {
            state.command(u, "Close")?;
        }
        state.poll_balance(u);
        assert!(!u.get_busy() && u.get_activity().is_empty());
        assert_eq!(u.get_draft(), "unsent");
        assert_eq!(u.get_balance(), if cancel { "100" } else { "250" });
        assert_eq!(u.get_panel(), if cancel { "" } else { "JTech Forums" });
    }
    close(u);
    Ok(())
}

#[test]
fn compact_credits_stay_within_the_badge() {
    assert_eq!(short_credits(999_999), "999K");
    assert_eq!(short_credits(1_299_999_999), "1.2B");
    assert_eq!(short_credits(-10_000_000), "-10M");
    assert_eq!(short_credits(i64::MIN), "-9.2Qi");
}
