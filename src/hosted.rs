//! Terminal adapter for the same hosted client used by Slint.
use super::Command;
use anyhow::Result;
use std::path::PathBuf;
use three_yiddish_client::Hosted;
#[cfg(not(target_os = "android"))]
use three_yiddish_client::{field, file, ledger::format_credits};
#[cfg(not(target_os = "android"))]
use {
    anyhow::Context,
    std::{fs, io::Write},
};

#[derive(clap::Subcommand)]
pub enum Contribution {
    /// Save the next review clip. Prints its ID and suggested transcript.
    Next { output: PathBuf },
    /// Submit the text in a UTF-8 file for the given clip.
    Correct {
        clip_id: String,
        transcript: PathBuf,
    },
    /// Send an archive for review.
    Upload {
        zip: PathBuf,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Submit a public https:// media link (YouTube, Drive, Dropbox, Mega, etc.) for review.
    Link {
        url: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// List your ZIP and link submissions with status, reviewer notes and awards.
    Status,
    /// Submit a single appeal note for a rejected submission.
    Dispute { submission_id: String, note: String },
}

#[cfg(target_os = "android")]
pub async fn dispatch(cmd: &Command) -> Result<bool> {
    if matches!(
        cmd,
        Command::Login
            | Command::Logout
            | Command::Devices { .. }
            | Command::Privacy { .. }
            | Command::Job { .. }
            | Command::Credits { .. }
            | Command::Contribute { .. }
            | Command::Notifications { .. }
            | Command::Translate { hosted: true, .. }
            | Command::Transcribe { hosted: true, .. }
    ) {
        anyhow::bail!("Use the Slint Android app for secure JTech login on Android");
    }
    Ok(false)
}
#[cfg(not(target_os = "android"))]
pub async fn dispatch(cmd: &Command) -> Result<bool> {
    use Command::*;
    if !matches!(
        cmd,
        Login
            | Logout
            | Devices { .. }
            | Privacy { .. }
            | Job { .. }
            | Credits { .. }
            | Contribute { .. }
            | Notifications { .. }
            | Translate { hosted: true, .. }
            | Transcribe { hosted: true, .. }
    ) {
        return Ok(false);
    }

    use three_yiddish_client::desktop;
    if matches!(cmd, Login) {
        desktop::login("cli").await?.finish().await?;
        println!("Signed in with JTech Forums.");
        return Ok(true);
    }
    let token =
        desktop::token("cli")?.context("Hosted use requires 3yiddish login with JTech Forums")?;
    let hosted = Hosted::new(token)?.with_home(&three_yiddish::paths::home()?);
    match cmd {
        Privacy {
            diagnostics,
            model_sharing,
            delete_telemetry,
        } => {
            if *delete_telemetry {
                hosted.delete_telemetry().await?;
                println!("Both hosted opt-ins are off. The server confirmed the deletion request.");
                return Ok(true);
            }
            use three_yiddish_client::privacy::Change;
            let change = diagnostics
                .as_ref()
                .map(|s| Change::Diagnostics(s == "on"))
                .or_else(|| {
                    model_sharing
                        .as_ref()
                        .map(|s| Change::ModelSharing(s == "on"))
                });
            let saved = hosted.privacy(change).await?;
            if saved.consent_diagnostics && matches!(change, Some(Change::Diagnostics(true))) {
                let ev = three_yiddish_client::DiagnosticEvent::new(
                    "cli",
                    "diagnostics_enabled",
                    None,
                    None,
                    Some(200),
                );
                let _ = hosted.send_diagnostic(&ev).await;
            }
            let label = |on| if on { "on" } else { "off" };
            println!(
                "Hosted diagnostics {}\nHosted model sharing {}",
                label(saved.consent_diagnostics),
                label(saved.consent_model_sharing)
            );
        }
        Logout => {
            let result = hosted.revoke().await;
            desktop::forget("cli")?;
            result.context("Local session removed. Remote revocation unconfirmed")?;
        }
        Devices { renew: true, .. } => {
            hosted
                .renew(|old, new| desktop::replace("cli", old, new))
                .await?;
            println!("CLI session renewed.");
        }
        Devices {
            logout_all: true, ..
        } => {
            hosted.revoke_all().await?;
            desktop::forget("cli")?;
            println!("Signed out on all devices.");
        }
        Devices { revoke, .. } => {
            let sessions = hosted.devices().await?;
            if let Some(key) = revoke {
                let device = sessions
                    .iter()
                    .find(|d| d.session_id == *key)
                    .context("No matching active session")?;
                hosted.revoke_device(device).await?;
                println!("Signed out {}.", device.label());
            } else {
                for device in sessions {
                    let current = if device.is_current {
                        " (this device)"
                    } else {
                        ""
                    };
                    println!(
                        "{}  {}{}  ·  Last used {}  ·  Signed in {}",
                        device.session_id,
                        device.label(),
                        current,
                        device.last_used(),
                        device.created()
                    );
                }
            }
        }
        Job { id } => println!("{}", hosted.job(id).await?),
        Credits { history: true } => {
            use three_yiddish_client::ledger::History;
            let ledger = match hosted.ledger().await? {
                History::Available(ledger) => ledger,
                History::BalanceOnly(user, balance) => {
                    println!("@{user} · {} credits", format_credits(balance));
                    eprintln!("Credit history is unavailable on this server.");
                    return Ok(true);
                }
            };
            println!(
                "@{} · {} credits · {} min/day",
                ledger.jtech_username,
                format_credits(ledger.balance_credits),
                ledger.daily_audio_limit_min
            );
            if ledger.entries.is_empty() {
                println!("No credit activity yet.");
            }
            for entry in ledger.entries {
                println!(
                    "{}  {}  {}  ·  {}",
                    entry.date(),
                    entry.change(),
                    entry.label(),
                    entry.balance_label()
                );
            }
        }
        Credits { history: false } => {
            let (user, balance) = hosted.credits().await?;
            println!("@{user} · {} credits", format_credits(balance));
        }
        Contribute { action } => match action {
            Contribution::Next { output } => {
                let clip = hosted.clip().await?;
                fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(output)?
                    .write_all(&clip.audio)?;
                println!("{}\n{}", clip.id, clip.draft);
            }
            Contribution::Correct {
                clip_id,
                transcript,
            } => println!(
                "{}",
                hosted
                    .correct(clip_id, &fs::read_to_string(transcript)?)
                    .await?
            ),
            Contribution::Upload { zip, note } => {
                let archive = three_yiddish_client::Archive::open(zip)?;
                use std::io::IsTerminal;
                let interactive = std::io::stderr().is_terminal();
                let status = hosted
                    .upload(archive, note, move |stage| {
                        if interactive {
                            eprint!("\r{:<48}", stage.to_string());
                        }
                    })
                    .await;
                if interactive {
                    eprintln!();
                }
                println!("{}", status?);
            }
            Contribution::Link { url, note } => {
                println!("{}", hosted.submit_link(url, note).await?);
            }
            Contribution::Status => {
                let items = hosted.submissions().await?;
                println!("{}", three_yiddish_client::format_submissions(&items));
            }
            Contribution::Dispute {
                submission_id,
                note,
            } => {
                println!(
                    "Submission {}.",
                    hosted.dispute_submission(submission_id, note).await?
                );
            }
        },
        Notifications { read, read_all } => {
            if *read_all {
                let left = hosted.mark_notifications_read(None).await?;
                println!("Marked all notifications read ({left} unread).");
            } else if let Some(nid) = read {
                let left = hosted.mark_notifications_read(Some(nid)).await?;
                println!("Marked {nid} read ({left} unread).");
            } else {
                let inbox = hosted.notifications().await?;
                println!("Unread: {}", inbox.unread_count);
                println!("{}", three_yiddish_client::format_notifications(&inbox));
            }
        }
        Translate {
            direction, text, ..
        } => println!(
            "{}",
            field(&hosted.translate(direction, text).await?, "text")?
        ),
        Transcribe {
            files,
            speech_en,
            live_chunk,
            private_note,
            output,
            json,
            ..
        } => {
            write_results(files, output.as_ref(), async |path| {
                let (name, bytes) = file(path, false)?;
                let v = if *live_chunk {
                    hosted
                        .live_chunk(&name, bytes, *speech_en, true, None)
                        .await?
                } else {
                    hosted
                        .transcribe(&name, bytes, *speech_en, *private_note)
                        .await?
                };
                Ok(if *json {
                    v.to_string()
                } else {
                    field(&v, "text")?.to_owned()
                })
            })
            .await?;
        }
        _ => unreachable!(),
    }
    Ok(true)
}

/// Request a gated Frontier v4 signed download when signed in and no custom model index is set.
fn parse_token<R: std::io::Read>(reader: R) -> Result<Option<String>> {
    use std::io::Read;
    let mut raw = String::new();
    reader.take(4097).read_to_string(&mut raw)?;
    anyhow::ensure!(raw.len() <= 4096, "Session token exceeds limit");
    let trimmed = raw.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

/// Request a gated Frontier v4 signed download when signed in and no custom model index is set.
/// When `THREE_YIDDISH_TOKEN_STDIN=1` is passed by the Slint app, reads the active session token
/// once from piped stdin (never argv/env/disk) so both Android and desktop apps can pull gated
/// models without sharing the standalone CLI keyring entry.
pub async fn try_gated_model() -> Result<Option<three_yiddish_client::GatedModel>> {
    if std::env::var_os("THREE_YIDDISH_MODEL_INDEX").is_some() {
        return Ok(None);
    }
    let from_stdin =
        std::env::var_os("THREE_YIDDISH_TOKEN_STDIN").as_deref() == Some(std::ffi::OsStr::new("1"));
    let token = if from_stdin {
        tokio::task::spawn_blocking(|| parse_token(std::io::stdin())).await??
    } else {
        #[cfg(not(target_os = "android"))]
        {
            three_yiddish_client::desktop::token("cli").ok().flatten()
        }
        #[cfg(target_os = "android")]
        {
            None
        }
    };
    let Some(token) = token else {
        return Ok(None);
    };
    let hosted = Hosted::new(token)?.with_home(&three_yiddish::paths::home()?);
    match hosted.latest_model().await {
        Ok(model) => Ok(Some(model)),
        Err(err) if err.to_string().contains("404") || err.to_string().contains("Not found") => {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

#[cfg(not(target_os = "android"))]
async fn write_results(
    files: &[PathBuf],
    output: Option<&PathBuf>,
    transcribe: impl AsyncFn(&PathBuf) -> Result<String>,
) -> Result<()> {
    // Keep an existing destination intact until every paid result is safe.
    let partial = output.filter(|_| files.len() > 1).map(|dest| {
        let mut name = dest.as_os_str().to_owned();
        name.push(".partial");
        PathBuf::from(name)
    });
    if let Some(dest) = output
        && partial.is_some()
    {
        match dest.symlink_metadata() {
            Ok(meta) => {
                anyhow::ensure!(meta.is_file(), "Choose a regular batch output file")
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let mut staged = partial
        .as_ref()
        .map(|path| {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            opts.open(path).with_context(|| {
                format!(
                    "Cannot start batch. Check {} for earlier results",
                    path.display()
                )
            })
        })
        .transpose()?;
    for (i, path) in files.iter().enumerate() {
        let result = async {
            let line = transcribe(path).await?;
            if let Some(f) = &mut staged {
                writeln!(f, "{line}")?;
                f.flush()?;
            } else if let Some(dest) = output {
                fs::write(dest, format!("{line}\n"))?;
            } else {
                let mut out = std::io::stdout().lock();
                writeln!(out, "{line}")?;
                out.flush()?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(err) = result {
            drop(staged);
            let saved = match &partial {
                Some(p)
                    if i == 0
                        && p.metadata().is_ok_and(|m| m.len() == 0)
                        && fs::remove_file(p).is_ok() =>
                {
                    String::new()
                }
                Some(p) => format!(" Check {} for results.", p.display()),
                None => String::new(),
            };
            return Err(err.context(format!(
                        "Stopped at file {} of {} ({}). {i} completed.{saved} Check credits before retrying.",
                        i + 1, files.len(), path.display()
                    )));
        }
    }
    drop(staged);
    if let (Some(from), Some(to)) = (partial, output) {
        fs::rename(&from, to)
            .with_context(|| format!("All results saved in {}", from.display()))?;
    }
    Ok(())
}

#[cfg(all(test, not(target_os = "android")))]
#[tokio::test]
async fn interrupted_batch_keeps_completed_lines_and_protects_destination() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("3y-batch-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let dest = dir.join("result.jsonl");
    let partial = dir.join("result.jsonl.partial");
    let files = [PathBuf::from("a.wav"), PathBuf::from("b.wav")];
    fs::write(&dest, "original")?;
    let err = write_results(&files, Some(&dest), async |path| {
        anyhow::ensure!(path == &files[0], "offline");
        Ok("א".into())
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("2 of 2 (b.wav)"));
    assert_eq!(fs::read_to_string(&dest)?, "original");
    assert_eq!(fs::read_to_string(&partial)?, "א\n");
    assert!(
        write_results(&files, Some(&dest), async |_| panic!(
            "duplicate submission"
        ))
        .await
        .is_err()
    );
    fs::remove_file(&partial)?;
    assert!(
        write_results(&files, Some(&dest), async |_| anyhow::bail!("offline"))
            .await
            .is_err()
    );
    assert!(!partial.exists());
    write_results(&files, Some(&dest), async |path| {
        Ok(path.display().to_string())
    })
    .await?;
    assert_eq!(fs::read_to_string(&dest)?, "a.wav\nb.wav\n");
    assert!(!partial.exists());
    fs::remove_file(dest)?;
    fs::remove_dir(dir)?;
    Ok(())
}

#[test]
fn parse_stdin_token_trims_and_bounds() -> Result<()> {
    assert_eq!(
        parse_token("  tok_123 \n".as_bytes())?,
        Some("tok_123".into())
    );
    assert_eq!(parse_token(" \t\n".as_bytes())?, None);
    let oversized = vec![b'a'; 4097];
    assert!(parse_token(oversized.as_slice()).is_err());
    Ok(())
}
