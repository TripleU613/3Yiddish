mod hosted;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::PathBuf,
    time::Duration,
};
use three_yiddish::{
    config::Config,
    service::{App, router},
};

#[derive(Parser)]
#[command(
    version,
    about = "3Yiddish: Yiddish speech to text, on your own computer. Run `3yiddish` to open the app."
)]
struct Cli {
    #[arg(
        long,
        global = true,
        default_value = "http://127.0.0.1:8793",
        env = "THREE_YIDDISH_URL"
    )]
    server: String,
    #[arg(long, global = true, default_value = "config.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum ModelAction {
    /// Download the main model (or a specific version by name) from public URLs; verifies SHA-256.
    Pull {
        /// Optional published model version to download and activate directly without a token.
        version: Option<String>,
        /// Emit one JSON progress line per percent on stderr (used by the desktop/Android app).
        #[arg(long, hide = true)]
        progress_json: bool,
    },
    /// Show the installed model.
    Status,
    /// List installed Transcribe models (or the full switcher catalog with `--catalog`).
    List {
        /// Include all selectable published models alongside installed ones.
        #[arg(long)]
        catalog: bool,
        /// Skip fetching the remote index when listing `--catalog`.
        #[arg(long)]
        offline: bool,
        /// Print machine-readable JSON (used by the desktop/Android app).
        #[arg(long)]
        json: bool,
    },
    /// Switch active Transcribe model by installed version name.
    Use { version: String },
    /// Validate and install a local Frontier GGUF model file and make it active.
    Install {
        file: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        vad: Option<PathBuf>,
    },
    /// Remove an inactive installed model to free disk space.
    Remove { version: String },
    /// Quantize a Frontier F16/F32 GGUF file into a smaller preset.
    #[command(hide = true)]
    Quantize {
        input: PathBuf,
        output: PathBuf,
        #[arg(long)]
        preset: String,
        #[arg(long)]
        imatrix: Option<PathBuf>,
    },
    /// Switch back to the previous model.
    Rollback,
    /// Download chat (its thinking model, translator and their programs) to use it here.
    Chat,
}
#[derive(Subcommand)]
enum Command {
    /// Authorize this device through JTech Forums.
    Login,
    /// Revoke and forget this device's hosted session.
    Logout,
    /// List devices signed in to your JTech account.
    Devices {
        /// Renew this CLI login without changing other devices.
        #[arg(long, conflicts_with_all = ["revoke","logout_all"])]
        renew: bool,
        /// Sign out another device using its session ID.
        #[arg(long, value_name = "SESSION_ID", conflicts_with = "logout_all")]
        revoke: Option<String>,
        /// Sign out every device, including this CLI.
        #[arg(long)]
        logout_all: bool,
    },
    /// Check or change one hosted privacy setting. Both default to off.
    Privacy {
        /// Allow technical diagnostics without recordings or transcripts.
        #[arg(long, value_parser=["on","off"], conflicts_with="model_sharing")]
        diagnostics: Option<String>,
        /// Allow hosted recordings and transcripts to be used for training, except Private Notes.
        #[arg(long, value_parser=["on","off"])]
        model_sharing: Option<String>,
        /// Turn off both hosted opt-ins and delete diagnostics and open shared clips.
        #[arg(long, conflicts_with_all = ["diagnostics", "model_sharing"])]
        delete_telemetry: bool,
    },
    /// Check an existing hosted job once and print JSON without resubmitting.
    Job { id: String },
    /// Show your hosted balance.
    Credits {
        /// Include recent changes, balances and the daily audio limit.
        #[arg(long)]
        history: bool,
    },
    /// Earn credits with a clip correction, a ZIP archive, or a public media link.
    Contribute {
        #[command(subcommand)]
        action: hosted::Contribution,
    },
    /// Read or clear your self-hosted 3Yiddish notifications.
    Notifications {
        /// Mark a single notification ID as read.
        #[arg(long)]
        read: Option<String>,
        /// Mark all notifications as read.
        #[arg(long, conflicts_with = "read")]
        read_all: bool,
    },
    /// Run the HTTP service. Never starts or rents a model automatically.
    Serve {
        /// Run an app-owned service on a private port for the lifetime of the stdin pipe.
        #[arg(long,hide=true,conflicts_with_all=["listen","token_env"])]
        managed: bool,
        /// Address to listen on (overrides `listen` in config.toml, e.g. 0.0.0.0:8793).
        #[arg(long)]
        listen: Option<std::net::SocketAddr>,
        /// Environment variable holding the bearer token (defaults to THREE_YIDDISH_API_TOKEN when listening outside loopback).
        #[arg(long)]
        token_env: Option<String>,
    },
    /// Open the app (the same as running `3yiddish` alone).
    Tui {
        /// Use the local service instead of Hosted.
        #[arg(long)]
        local: bool,
        /// Open a copy of a 3Yiddish session JSON without loading audio or attachments.
        #[arg(long, value_name = "FILE")]
        open_session: Option<PathBuf>,
        /// No longer used; accepted so a Refresh from an older version still starts.
        #[arg(long, hide = true)]
        watch: Vec<String>,
    },
    /// Check service configuration status without loading models or making inference calls.
    Doctor,
    /// Chat once, or enter an interactive conversation when text is omitted.
    #[command(hide = true)]
    Chat {
        text: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Translate yi-en or en-yi.
    Translate {
        #[arg(long)]
        hosted: bool,
        #[arg(value_parser=["yi-en","en-yi"])]
        direction: String,
        text: String,
    },
    /// Transcribe one or more audio files; --reply runs the full language bridge.
    Transcribe {
        /// Use the paid JTech account instead of a local model.
        #[arg(long, conflicts_with_all = ["reply","compute","model"])]
        hosted: bool,
        /// Return English from a hosted recording.
        #[arg(long, requires = "hosted")]
        speech_en: bool,
        /// Submit each short clip as one paid Hosted Live final (maximum 2 MiB).
        #[arg(long, requires = "hosted", conflicts_with = "private_note")]
        live_chunk: bool,
        /// Exclude these recordings from hosted model sharing and transcript storage.
        #[arg(long, requires = "hosted")]
        private_note: bool,
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[arg(long)]
        reply: bool,
        #[arg(long)]
        model: Option<String>,
        /// Compute device override: gpu or cpu.
        #[arg(long)]
        compute: Option<String>,
        /// Emit JSON output with timing and engine metadata.
        #[arg(long)]
        json: bool,
        /// Write output to file instead of stdout.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Convert transcript JSON or JSON Lines without submitting audio again.
    Export {
        input: PathBuf,
        #[arg(long, default_value = "txt", value_parser = ["txt", "md", "srt", "vtt"])]
        format: String,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Download the latest Transcribe model, show the installed one, or roll back.
    Model {
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Push-to-talk: hold a key anywhere, speak, let go, and the Yiddish is typed where you are.
    Dictate {
        /// Tie this instance to the desktop app's lifetime.
        #[arg(long, hide = true, conflicts_with = "action")]
        managed: bool,
        /// start | stop | toggle (for compositor key bindings on Wayland)
        action: Option<String>,
        /// Hold-to-talk key: F1-F12, CapsLock, ScrollLock, Pause, RightAlt, RightCtrl, Insert
        #[arg(long, default_value = "F9")]
        key: String,
    },
    /// Update 3Yiddish itself to the latest release.
    Update {
        /// Check for a complete native app package instead of replacing the standalone CLI.
        #[arg(long)]
        app: bool,
        /// Save a verified app package to a new file for installation.
        #[arg(long, requires = "app")]
        output: Option<PathBuf>,
    },
    /// Install the Termux font or choose the desktop app's reading font.
    Font {
        /// Read or set the desktop app preference. Takes effect when the app opens.
        #[arg(long, value_parser = ["status", "system", "cousine"])]
        app: Option<String>,
    },
    /// Score transcripts made elsewhere against a test set, with the same measure as `bench`:
    /// HEARD is a JSON object {audio file name: transcript}.
    #[command(hide = true)]
    Score { gold: PathBuf, heard: PathBuf },
    /// Score the installed (or given) model on a test set: gold.json [{n, gold, audio}].
    Bench {
        gold: PathBuf,
        audio: PathBuf,
        #[arg(long)]
        model: Option<PathBuf>,
        #[arg(long)]
        vad: Option<PathBuf>,
        /// Compute device override: gpu or cpu.
        #[arg(long)]
        compute: Option<String>,
        /// Print totals only (for public CI logs).
        #[arg(long)]
        summary: bool,
    },
    /// The owner's benchmark: speak freely into a paired phone and correct the draft.
    /// `on` shows Pair phone in the app, `off` hides it, `status` says where things stand.
    #[command(hide = true)]
    Playground {
        #[arg(value_parser = ["on", "off", "status", "enrollment", "accept-v2"], default_value = "status")]
        action: String,
    },
    /// Sharing what you transcribe with 3Yiddish: `on` (terminal only), `off` (also deletes what is
    /// waiting), `status`, `now` (send what is waiting), or `include-app` (terminal and local app).
    Share {
        #[arg(value_parser = ["on", "off", "status", "now", "include-app"], default_value = "status")]
        action: String,
        #[arg(long, hide = true)]
        app_ready: bool,
        #[arg(long, hide = true)]
        app_input: bool,
    },
    /// Search the local cultural notes.
    #[command(hide = true)]
    Knowledge { query: String },
    /// Run the fixed Schmooze conversation suite against the local model worker.
    #[command(hide = true)]
    Eval {
        #[arg(long, default_value = "docs/evaluation/schmooze-suite.toml")]
        suite: PathBuf,
        /// LoRA scales to compare, e.g. --scales 0,0.5,1
        #[arg(long, value_delimiter = ',', default_value = "1")]
        scales: Vec<f32>,
        /// Report path; defaults to docs/evaluation/schmooze-eval-<unix>.json
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Synthesize Yiddish speech to a WAV file using the local Speak model.
    #[command(hide = true)]
    Speak {
        text: String,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Persistent stdio JSON-lines inference worker for serverless hosting.
    #[command(hide = true)]
    WorkerStdio {
        #[arg(long)]
        model: PathBuf,
        #[arg(long, default_value = "gpu")]
        compute: String,
    },
}
async fn response(response: reqwest::Response) -> Result<Value> {
    let status = response.status();
    let body: Value = response.json().await.context("Invalid service response")?;
    if !status.is_success() {
        bail!(
            "Service returned {status}: {}",
            body.pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("request failed")
        );
    }
    Ok(body)
}
#[tokio::main]
async fn main() -> Result<()> {
    // Chat's helpers hold a model in memory: they end with the app even when it is ended from
    // outside (its terminal closed, a kill), not only when it quits.
    #[cfg(unix)]
    tokio::spawn(async {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut hup)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
        ) else {
            return;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
        three_yiddish::chat::stop();
        std::process::exit(143);
    });
    #[cfg(windows)]
    tokio::spawn(async {
        if let Ok(mut close) = tokio::signal::windows::ctrl_close()
            && close.recv().await.is_some()
        {
            three_yiddish::chat::stop();
        }
    });
    // A bare `3yiddish` opens the app.
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.len() == 1 {
        args.push("tui".into());
    }
    let mut cli = Cli::parse_from(args);
    // Read relative paths before entering the app home. A refresh has its own
    // newer workspace and must not re-import an older copy of the original.
    let imported = match &cli.command {
        Command::Tui {
            open_session: Some(path),
            ..
        } if std::env::var_os("THREE_YIDDISH_TUI_RESUME").is_none() => {
            Some(three_yiddish_client::session::TerminalFile::read(path)?)
        }
        _ => None,
    };
    if let Command::WorkerStdio { model, compute } = &cli.command {
        let model = model.clone();
        let compute = compute.clone();
        return tokio::task::spawn_blocking(move || run_worker_stdio(&model, &compute)).await?;
    }
    if hosted::dispatch(&cli.command).await? {
        return Ok(());
    }
    if let Command::Export {
        input,
        format,
        output,
    } = &cli.command
    {
        use three_yiddish_client::export;
        let rows = export::parse(&std::fs::read(input)?)?;
        let data = export::render(
            rows.iter().map(|v| export::Row {
                mine: false,
                text: v["text"].as_str().unwrap_or_default(),
                source: Some(v),
            }),
            format,
        )?;
        if let Some(path) = output {
            std::fs::write(path, data)?;
        } else {
            print!("{data}");
        }
        return Ok(());
    }
    if let Command::Dictate {
        action,
        key,
        managed,
    } = &cli.command
    {
        if let Some(action) = action {
            if !matches!(action.as_str(), "start" | "stop" | "toggle") {
                bail!("Use: 3yiddish dictate [start|stop|toggle]");
            }
            return three_yiddish::dictate::send(action);
        }
        three_yiddish::paths::enter_home()?;
        // Runs on the main thread: macOS needs the keyboard listener there.
        if *managed {
            return three_yiddish::dictate::run_managed(key, &cli.server);
        }
        return three_yiddish::dictate::run(key, &cli.server);
    }
    if let Command::Font { app } = &cli.command {
        if let Some(choice) = app {
            anyhow::ensure!(
                !three_yiddish::font::termux(),
                "Choose Reading font inside the Android app"
            );
            let dirs = directories::ProjectDirs::from("org", "TripleU", "3Yiddish")
                .context("No local app data directory")?;
            let enabled = three_yiddish_client::font::cousine(
                dirs.data_local_dir(),
                match choice.as_str() {
                    "system" => Some(false),
                    "cousine" => Some(true),
                    _ => None,
                },
            )?;
            println!("{}", if enabled { "Cousine" } else { "System" });
            return Ok(());
        }
        if !three_yiddish::font::termux() {
            println!("This is for Termux on a phone; here the terminal's own font is used.");
            return Ok(());
        }
        tokio::task::spawn_blocking(|| three_yiddish::font::install(&mut |_, _| {}))
            .await?
            .map_err(online)?;
        println!("The font is in place. To undo:");
        println!("  {}", three_yiddish::font::UNDO);
        return Ok(());
    }
    if let Command::Update { app, output } = &cli.command {
        if *app {
            return three_yiddish::update::app(output.as_deref()).await;
        }
        match tokio::task::spawn_blocking(three_yiddish::update::update)
            .await?
            .map_err(online)?
        {
            Some(version) => {
                println!("Updated to 3Yiddish {version}. Restart it to use the new version.")
            }
            None => println!("3Yiddish {} is the latest.", env!("CARGO_PKG_VERSION")),
        }
        return Ok(());
    }
    if let Command::Share {
        action,
        app_ready,
        app_input,
    } = &cli.command
    {
        use three_yiddish::share;
        three_yiddish::paths::enter_home()?;
        let owner = three_yiddish::phone::owner();
        if *app_ready {
            if share::includes_app() && share::active() {
                println!("ready");
            }
            return Ok(());
        }
        if *app_input {
            return share::receive_app().await;
        }
        match action.as_str() {
            "include-app" => {
                share::include_app()?;
                println!("{}", share::WHAT);
            }
            "on" if owner => {
                bail!("This computer has the owner's playground switched on; it never shares.")
            }
            "on" => {
                share::set(true)?;
                println!("{}\n", share::WHAT);
            }
            "off" => share::set(false)?,
            "now" if share::active() => {
                let sent =
                    share::send(&share::Queue::here(), &share::relay(), true, share::active).await;
                println!("Sent {sent}.");
            }
            _ => {}
        }
        let items = share::Queue::here().items();
        let bytes: u64 = items.iter().map(|i| i.bytes).sum();
        println!(
            "Sharing: {}",
            match (owner, share::answer()) {
                (true, _) => "never on this computer (the owner's playground is on)",
                (false, Some(true)) => "on",
                (false, Some(false)) => "off",
                (false, None) => "off (not asked yet)",
            }
        );
        println!(
            "Local app sharing: {}",
            if share::on() && share::includes_app() {
                "on"
            } else {
                "off"
            }
        );
        if !items.is_empty() {
            println!(
                "Waiting to be sent: {} ({:.1} MB)",
                items.len(),
                bytes as f64 / 1e6
            );
        }
        if share::on() {
            println!("{}", share::OFF);
        }
        return Ok(());
    }
    if let Command::Playground { action } = &cli.command {
        let home = three_yiddish::paths::enter_home()?;
        let marker = three_yiddish::paths::playground_marker();
        // Local companion only. No browser or phone endpoint can change sharing.
        if matches!(action.as_str(), "enrollment" | "accept-v2") {
            use three_yiddish::{phone, share};
            if action == "accept-v2" && !phone::playground() {
                if phone::CONSENT != "2" {
                    bail!("Update the app to read the latest contribution terms");
                }
                share::accept_contribute()?;
            }
            if phone::playground() {
                println!("ready");
            } else {
                println!("required-{}", phone::CONSENT);
            }
            return Ok(());
        }
        match action.as_str() {
            "on" => std::fs::write(&marker, "")?,
            "off" => {
                let _ = std::fs::remove_file(&marker);
                // The pairing link dies too, and nothing of it stays on Tailscale.
                three_yiddish::phone::forget();
            }
            _ => {}
        }
        let folder = home.join(three_yiddish::paths::free_bench());
        let takes = three_yiddish::freebench::Store::new(&folder).load()?;
        let count = |status: &str| takes.iter().filter(|t| t.status == status).count();
        println!(
            "Playground: {}",
            if marker.exists() {
                "on (Pair phone shows in the app; Refresh an app that is open)"
            } else {
                "off"
            }
        );
        println!("Takes: {}", folder.display());
        println!(
            "{} of {} done ({} correct, {} fixed); {} to review, {} tossed",
            count("correct") + count("fixed"),
            three_yiddish::freebench::GOAL,
            count("correct"),
            count("fixed"),
            count("pending"),
            count("tossed")
        );
        println!("A held-out exam: these takes are never training data.");
        return Ok(());
    }
    if let Command::Score { gold, heard } = &cli.command {
        println!(
            "{}",
            three_yiddish_client::score::transcripts(
                &std::fs::read(gold)?,
                &std::fs::read(heard)?
            )?
        );
        return Ok(());
    }
    if let Command::Bench {
        gold,
        audio,
        model,
        vad,
        compute,
        summary,
    } = &cli.command
    {
        let summary = *summary;
        let compute_override = match compute {
            Some(c) => Some(
                three_yiddish::asr::Compute::parse(c)
                    .context("Unknown --compute mode (use gpu or cpu)")?,
            ),
            None => None,
        };
        let (gold, audio, model, vad) = (gold.clone(), audio.clone(), model.clone(), vad.clone());
        let report = tokio::task::spawn_blocking(move || -> Result<serde_json::Value> {
            // This command stays in the user's folder, so the home's files are named in full.
            let home = three_yiddish::paths::home()?;
            let (model, vad) = match model {
                Some(m) => (m, vad),
                None => {
                    let (_, m, v) = three_yiddish::model::current(&home.join(three_yiddish::paths::models()))
                        .context("No model installed; pass --model")?;
                    (m, vad.or(v))
                }
            };
            let compute = compute_override
                .unwrap_or_else(|| three_yiddish::asr::preferred_at(&home.join(three_yiddish::paths::compute())));
            let engine = three_yiddish::asr::Engine::load(&model, vad.as_deref(), compute)?;
            let items: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(&gold)?)?;
            let mut scores = Vec::new();
            let mut total_audio_s = 0.0f64;
            let bench_start = std::time::Instant::now();
            for item in &items {
                let file = audio.join(item["audio"].as_str().context("gold item without audio")?);
                let pcm = three_yiddish::asr::decode(std::fs::read(&file)?)?;
                total_audio_s += pcm.len() as f64 / 16_000.0;
                let heard = engine.transcribe(&pcm)?;
                let (_, cer) = three_yiddish::tui::errors(item["gold"].as_str().unwrap_or_default(), &heard)?;
                scores.push(serde_json::json!({"n": item["n"], "score": (1.0 - cer).max(0.0), "heard": heard}));
            }
            let took_s = bench_start.elapsed().as_secs_f64();
            let rtf = if total_audio_s > 0.0 {
                (took_s / total_audio_s * 1000.0).round() / 1000.0
            } else {
                0.0
            };
            let mean = scores.iter().filter_map(|s| s["score"].as_f64()).sum::<f64>() / scores.len().max(1) as f64;
            // The engine is named after the run: a GPU that failed shows up as "cpu" here.
            let mut report = serde_json::json!({
                "readings": scores.len(),
                "score": (mean * 1000.0).round() / 10.0,
                "engine": engine.compute().name(),
                "audio_s": (total_audio_s * 10.0).round() / 10.0,
                "took_s": (took_s * 100.0).round() / 100.0,
                "rtf": rtf,
            });
            if !summary {
                report["items"] = scores.into();
            }
            Ok(report)
        })
        .await??;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    // Commands that run fully on this machine, in the app's home folder. Resolve path args first!
    let abs_files: Vec<PathBuf> = match &cli.command {
        Command::Transcribe { files, .. } => files
            .iter()
            .map(std::path::absolute)
            .collect::<std::io::Result<Vec<_>>>()?,
        _ => Vec::new(),
    };
    let abs_output: Option<PathBuf> = match &cli.command {
        Command::Transcribe {
            output: Some(p), ..
        } => Some(std::path::absolute(p)?),
        _ => None,
    };
    let abs_model_file: Option<PathBuf> = match &cli.command {
        Command::Transcribe { model: Some(m), .. } => {
            let p = PathBuf::from(m);
            p.exists().then(|| std::path::absolute(&p)).transpose()?
        }
        _ => None,
    };
    let abs_install_paths: Option<(PathBuf, Option<PathBuf>)> = match &cli.command {
        Command::Model {
            action: ModelAction::Install { file, vad, .. },
        } => Some((
            std::path::absolute(file)?,
            vad.as_ref().map(std::path::absolute).transpose()?,
        )),
        _ => None,
    };
    let abs_quant_paths: Option<(PathBuf, PathBuf, Option<PathBuf>)> = match &cli.command {
        Command::Model {
            action:
                ModelAction::Quantize {
                    input,
                    output,
                    imatrix,
                    ..
                },
        } => Some((
            std::path::absolute(input)?,
            std::path::absolute(output)?,
            imatrix.as_ref().map(std::path::absolute).transpose()?,
        )),
        _ => None,
    };
    if matches!(
        cli.command,
        Command::Tui { .. }
            | Command::Serve { .. }
            | Command::Model { .. }
            | Command::Transcribe { .. }
    ) {
        // An explicit --config is relative to where the user is; the default lives in the home.
        let explicit = cli.config != std::path::Path::new("config.toml");
        let config = std::path::absolute(&cli.config)?;
        let home = three_yiddish::paths::enter_home()?;
        cli.config = if explicit {
            config
        } else {
            home.join("config.toml")
        };
    }
    let models = three_yiddish::paths::models();
    if let Command::Model { action } = &cli.command {
        match action {
            ModelAction::Pull {
                version: requested,
                progress_json,
            } => {
                let progress_json = *progress_json;
                let requested = requested.clone();
                let gated = if requested.is_some() {
                    None
                } else {
                    hosted::try_gated_model().await?
                };
                let (mut last, mut file) = (u64::MAX, String::new());
                let (mut base, mut prev_total) = (0u64, 0u64);
                let version = tokio::task::spawn_blocking(move || {
                    let catalog_total = requested.as_deref().and_then(|v| {
                        three_yiddish::model::catalog_offline(&models)
                            .into_iter()
                            .find(|l| l.version == v)
                            .map(|l| l.size)
                    });
                    let mut on_progress = |name: &str, done: u64, total: u64| {
                        if file != name {
                            if !file.is_empty() && !progress_json {
                                eprintln!();
                            }
                            base = base.saturating_add(prev_total);
                            file = name.to_owned();
                            last = u64::MAX;
                        }
                        prev_total = total;
                        let (overall_done, overall_total) = match catalog_total {
                            Some(t) if t >= base.saturating_add(done) && t > 0 => {
                                (base.saturating_add(done), t)
                            }
                            _ => (done, total),
                        };
                        let pct = overall_done.saturating_mul(100) / overall_total.max(1);
                        if pct != last {
                            last = pct;
                            if progress_json {
                                eprintln!(
                                    "{}",
                                    serde_json::json!({
                                        "file": name,
                                        "done": overall_done,
                                        "total": overall_total,
                                        "percent": pct.min(100),
                                    })
                                );
                            } else {
                                eprint!("\r{name}: {pct}%   ");
                            }
                        }
                    };
                    if let Some(ver) = requested.as_deref() {
                        three_yiddish::model::pull_one(&models, ver, &mut on_progress)
                    } else if let Some(m) = gated {
                        three_yiddish::model::pull_gated(
                            &models,
                            &m.version,
                            &m.filename,
                            m.bytes,
                            &m.sha256,
                            &m.download_url,
                            &mut on_progress,
                        )
                    } else {
                        three_yiddish::model::pull(&models, &mut on_progress)
                    }
                })
                .await?
                .map_err(|error| {
                    if !progress_json {
                        eprintln!();
                    }
                    online(error)
                })?;
                if !progress_json {
                    eprintln!();
                }
                println!("Transcribe model {version} is installed and active.");
            }
            ModelAction::Status => {
                match three_yiddish::model::current(&std::env::current_dir()?.join(&models)) {
                    Some((version, path, vad)) => {
                        let size_gib = std::fs::metadata(&path)
                            .map(|m| m.len() as f64 / 1_073_741_824.0)
                            .unwrap_or(0.0);
                        println!(
                            "Transcribe model {version} ({size_gib:.2} GiB)\n  {}\n  VAD: {}",
                            path.display(),
                            vad.map_or("none".into(), |v| v.display().to_string())
                        );
                        if path
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
                            && let Ok(info) = three_yiddish::frontier::inspect(&path)
                        {
                            println!(
                                "  GGUF: enc={}, dec={}, vocab={}, tensors={}",
                                info["enc_quant"].as_str().unwrap_or("?"),
                                info["dec_quant"].as_str().unwrap_or("?"),
                                info["vocab_size"],
                                info["n_tensors"],
                            );
                        }
                    }
                    None => println!("No Transcribe model installed. Run: 3yiddish model pull"),
                }
                println!("Engine: {}", three_yiddish::asr::preferred().label());
                if let Some(gpu) = three_yiddish::asr::gpu_name() {
                    println!("GPU: {gpu}");
                }
            }
            ModelAction::List {
                catalog,
                offline,
                json,
            } => {
                let root = std::env::current_dir()?.join(&models);
                if *catalog {
                    let online = !*offline;
                    let resp = tokio::task::spawn_blocking(move || {
                        three_yiddish::model::catalog_response(&root, online)
                    })
                    .await?;
                    if *json {
                        println!("{}", serde_json::to_string(&resp)?);
                    } else {
                        for m in &resp.models {
                            let mark = if m.active { "*" } else { " " };
                            let state = if m.active {
                                "active"
                            } else if m.installed {
                                "installed"
                            } else {
                                "download"
                            };
                            let sub =
                                three_yiddish_client::models::display_subtitle(m.size, &m.tag);
                            println!("{mark} {}  ({})  {}  [{state}]", m.version, m.label, sub);
                        }
                    }
                } else {
                    let list = three_yiddish::model::detailed_list(&root);
                    if *json {
                        let items: Vec<_> = list
                            .iter()
                            .map(|m| {
                                serde_json::json!({
                                    "version": m.version,
                                    "label": m.label,
                                    "active": m.active,
                                    "local": m.local,
                                    "engine": m.engine,
                                    "size": m.size,
                                })
                            })
                            .collect();
                        println!("{}", serde_json::to_string(&items)?);
                    } else if list.is_empty() {
                        println!("No Transcribe models installed.");
                    } else {
                        for m in list {
                            let mark = if m.active { "*" } else { " " };
                            let size_str = if m.size >= 1_073_741_824 {
                                format!("{:.2} GiB", m.size as f64 / 1_073_741_824.0)
                            } else {
                                format!("{:.1} MiB", m.size as f64 / 1_048_576.0)
                            };
                            let quant = m.gguf.as_ref().map_or(String::new(), |g| {
                                format!(
                                    " [enc={} dec={} vocab={}]",
                                    g["enc_quant"].as_str().unwrap_or("?"),
                                    g["dec_quant"].as_str().unwrap_or("?"),
                                    g["vocab_size"],
                                )
                            });
                            println!(
                                "{mark} {}  ({})  engine={}{}  size={size_str}",
                                m.version, m.label, m.engine, quant
                            );
                        }
                    }
                }
            }
            ModelAction::Use { version } => {
                let root = std::env::current_dir()?.join(&models);
                three_yiddish::model::use_version(&root, version)?;
                println!("Now using {version}");
            }
            ModelAction::Install { name, label, .. } => {
                let (src, vad) = abs_install_paths.context("Missing GGUF path")?;
                let root = std::env::current_dir()?.join(&models);
                let name = name.clone();
                let label = label.clone();
                let version = tokio::task::spawn_blocking(move || {
                    three_yiddish::model::install_local_gguf(
                        &root,
                        &src,
                        name.as_deref(),
                        label.as_deref(),
                        vad.as_deref(),
                    )
                })
                .await??;
                println!("Installed and activated {version}");
            }
            ModelAction::Remove { version } => {
                let root = std::env::current_dir()?.join(&models);
                three_yiddish::model::remove(&root, version)?;
                println!("Removed {version}.");
            }
            ModelAction::Quantize { preset, .. } => {
                let (input, output, imatrix) = abs_quant_paths.context("Missing quantize paths")?;
                let preset = preset.clone();
                let t0 = std::time::Instant::now();
                let in_bytes = std::fs::metadata(&input).map(|m| m.len()).unwrap_or(0);
                let (info, out_bytes) = tokio::task::spawn_blocking(move || -> Result<_> {
                    three_yiddish::frontier::quantize(
                        &input,
                        &output,
                        &preset,
                        imatrix.as_deref(),
                    )?;
                    let out_bytes = std::fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
                    let info = three_yiddish::frontier::inspect(&output)?;
                    Ok((info, out_bytes))
                })
                .await??;
                let dt = t0.elapsed().as_secs_f64();
                println!(
                    "Quantized {:.2} GiB -> {:.2} GiB in {dt:.1}s (enc={}, dec={}, vocab={}, tensors={})",
                    in_bytes as f64 / 1_073_741_824.0,
                    out_bytes as f64 / 1_073_741_824.0,
                    info["enc_quant"].as_str().unwrap_or("?"),
                    info["dec_quant"].as_str().unwrap_or("?"),
                    info["vocab_size"],
                    info["n_tensors"],
                );
            }
            ModelAction::Rollback => {
                println!("Now using {}", three_yiddish::model::rollback(&models)?);
            }
            ModelAction::Chat => {
                let mut last = 101;
                tokio::task::spawn_blocking(move || {
                    three_yiddish::chat::pull(&mut |done, total| {
                        let pct = done * 100 / total.max(1);
                        if pct != last {
                            last = pct;
                            eprint!("\rChat: {pct}%   ");
                        }
                    })
                })
                .await??;
                eprintln!();
                println!("Chat is downloaded; open the app and click the chat button.");
            }
        }
        return Ok(());
    }
    if let Command::Transcribe {
        reply: false,
        model: model_arg,
        compute: compute_arg,
        json: as_json,
        ..
    } = &cli.command
    {
        let resolved_model: Option<(String, PathBuf, Option<PathBuf>)> =
            if let Some(path) = &abs_model_file {
                Some((
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("local")
                        .to_owned(),
                    path.clone(),
                    None,
                ))
            } else if let Some(ver) = model_arg {
                three_yiddish::model::get_version(&models, ver)
            } else {
                three_yiddish::model::current(&models)
            };
        if let Some((ver_label, model_path, vad_path)) = resolved_model {
            let compute = match compute_arg {
                Some(c) => three_yiddish::asr::Compute::parse(c)
                    .context("Unknown --compute mode (use gpu or cpu)")?,
                None => three_yiddish::asr::preferred(),
            };
            let as_json = *as_json;
            let files = abs_files;
            let out_path = abs_output;
            let rendered = tokio::task::spawn_blocking(move || -> Result<String> {
                let load_t0 = std::time::Instant::now();
                let engine =
                    three_yiddish::asr::Engine::load(&model_path, vad_path.as_deref(), compute)?;
                let load_ms = u64::try_from(load_t0.elapsed().as_millis()).unwrap_or(u64::MAX);
                let mut rows = Vec::with_capacity(files.len());
                let mut plain_lines = Vec::with_capacity(files.len());
                for file in &files {
                    let bytes = std::fs::read(file)
                        .with_context(|| format!("Cannot read audio file {}", file.display()))?;
                    let pcm = three_yiddish::asr::decode(bytes)?;
                    let audio_ms = u64::try_from(pcm.len())
                        .unwrap_or(u64::MAX)
                        .saturating_mul(1000)
                        / 16_000;
                    let st = std::time::Instant::now();
                    let text = engine.transcribe(&pcm)?;
                    let took_ms = u64::try_from(st.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let rtf = if audio_ms > 0 {
                        ((took_ms as f64 / audio_ms as f64) * 1000.0).round() / 1000.0
                    } else {
                        0.0
                    };
                    if files.len() == 1 {
                        plain_lines.push(text.clone());
                    } else {
                        plain_lines.push(format!("{}\t{text}", file.display()));
                    }
                    rows.push(json!({
                        "file": file.display().to_string(),
                        "text": text,
                        "audio_ms": audio_ms,
                        "took_ms": took_ms,
                        "load_ms": load_ms,
                        "rtf": rtf,
                        "engine": engine.compute().name(),
                        "model": ver_label,
                    }));
                }
                if as_json {
                    let payload = if rows.len() == 1 {
                        serde_json::to_string_pretty(&rows[0])?
                    } else {
                        serde_json::to_string_pretty(&rows)?
                    };
                    Ok(payload)
                } else {
                    Ok(plain_lines.join("\n"))
                }
            })
            .await??;
            if let Some(dest) = out_path {
                std::fs::write(&dest, format!("{rendered}\n"))?;
            } else {
                println!("{rendered}");
            }
            return Ok(());
        } else if abs_model_file.is_none() && model_arg.is_some() {
            bail!(
                "Model '{}' is neither an existing file nor an installed model version",
                model_arg.as_deref().unwrap_or_default()
            );
        }
    }
    if let Command::Eval {
        suite,
        scales,
        output,
    } = &cli.command
    {
        let cases = three_yiddish::eval::load(suite)?;
        let report = three_yiddish::eval::run(Config::load(&cli.config)?, &cases, scales, |line| {
            println!("{line}")
        })
        .await?;
        let output = output.clone().unwrap_or_else(|| {
            format!(
                "docs/evaluation/schmooze-eval-{}.json",
                report["created_unix"]
            )
            .into()
        });
        std::fs::write(&output, serde_json::to_string_pretty(&report)? + "\n")?;
        for run in report["runs"].as_array().into_iter().flatten() {
            println!(
                "scale {}: {}/{} checked passed, {} for review {}",
                run["lora_scale"], run["passed"], run["checked"], run["review"], run["by_kind"]
            );
        }
        println!("Report: {}", output.display());
        return Ok(());
    }
    if let Command::Serve {
        listen,
        token_env,
        managed,
    } = cli.command
    {
        let mut config = Config::load_or_default(&cli.config)?;
        if managed {
            config.listen = "127.0.0.1:0".parse()?;
            config.api_token_env = Some(three_yiddish_client::companion::SESSION_ENV.into());
            let listener = tokio::net::TcpListener::bind(config.listen).await?;
            let app = App::new(config)?;
            let phone = app.phone_hub();
            println!("3YIDDISH_READY {}", listener.local_addr()?.port());
            io::stdout().flush()?;
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                use std::io::Read;
                let _ = io::stdin().read_exact(&mut [0u8; 1]);
                let _ = tx.send(());
            });
            axum::serve(listener, router(app))
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await?;
            phone.shutdown().await;
            three_yiddish::chat::stop();
            return Ok(());
        }
        if let Some(addr) = listen {
            config.listen = addr;
        }
        if let Some(env_name) = token_env {
            config.api_token_env = Some(env_name);
        } else if !config.listen.ip().is_loopback() && config.api_token_env.is_none() {
            config.api_token_env = Some("THREE_YIDDISH_API_TOKEN".into());
        }
        return serve(config, true).await;
    }
    let url = reqwest::Url::parse(&cli.server)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
    {
        bail!("Invalid service URL");
    }
    if url.scheme() == "http"
        && !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    {
        bail!("Use HTTPS for a remote service");
    }
    let token = std::env::var("THREE_YIDDISH_TOKEN").ok();
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(token) = token {
        headers.insert(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {token}").parse()?,
        );
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(600))
        .build()?;
    let base = cli.server.trim_end_matches('/');
    match cli.command {
        Command::Login
        | Command::Logout
        | Command::Devices { .. }
        | Command::Privacy { .. }
        | Command::Job { .. }
        | Command::Credits { .. }
        | Command::Contribute { .. }
        | Command::Notifications { .. }
        | Command::Serve { .. }
        | Command::Export { .. }
        | Command::Eval { .. }
        | Command::Model { .. }
        | Command::Update { .. }
        | Command::Font { .. }
        | Command::Dictate { .. }
        | Command::Score { .. }
        | Command::Playground { .. }
        | Command::Share { .. }
        | Command::WorkerStdio { .. }
        | Command::Bench { .. } => unreachable!(),
        Command::Tui { local, .. } => {
            // Hosted sessions never need to load a local model or start a listener.
            let (start, wait) = tokio::sync::oneshot::channel();
            let config_path = cli.config.clone();
            let probe = client.clone();
            let endpoint = base.to_owned();
            let service = tokio::spawn(async move {
                if wait.await.is_err() {
                    return;
                }
                if endpoint == "http://127.0.0.1:8793"
                    && probe
                        .get(format!("{endpoint}/v1/status"))
                        .send()
                        .await
                        .is_err()
                {
                    match Config::load_or_default(&config_path) {
                        Ok(config) => {
                            if let Err(e) = serve(config, false).await {
                                eprintln!("Local service stopped: {e}")
                            }
                        }
                        Err(e) => eprintln!("Local service configuration: {e}"),
                    }
                }
            });
            let result = three_yiddish::tui::run_interactive(
                client,
                base.to_owned(),
                imported,
                Some(start),
                local,
            )
            .await;
            service.abort();
            result?;
        }
        Command::Doctor => {
            let service = three_yiddish_client::LocalService::new(client, base);
            println!(
                "{}",
                serde_json::to_string_pretty(&service.status().await?)?
            );
        }
        Command::Knowledge { query } => {
            let service = three_yiddish_client::LocalService::new(client, base);
            println!(
                "{}",
                serde_json::to_string_pretty(&service.knowledge(&query).await?)?
            );
        }
        Command::Translate {
            direction, text, ..
        } => {
            let result = response(
                client
                    .post(format!("{base}/v1/translate"))
                    .json(&json!({"direction":direction,"text":text}))
                    .send()
                    .await?,
            )
            .await?;
            println!("{}", result["text"].as_str().unwrap_or_default());
        }
        Command::Speak { text, output } => {
            let service = three_yiddish_client::LocalService::new(client, base);
            let audio = service.speak(&text).await?;
            // Never overwrite an existing recording or output file.
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&output)?;
            file.write_all(&audio)?;
            println!("{}", output.display());
        }
        Command::Transcribe {
            files,
            reply,
            model,
            json: as_json,
            ..
        } => {
            let files = if abs_files.is_empty() {
                files
            } else {
                abs_files
            };
            anyhow::ensure!(!files.is_empty(), "Missing audio file");
            let service = three_yiddish_client::LocalService::new(client, base);
            let mut rows = Vec::new();
            for file in files {
                let (name, data) = three_yiddish_client::file(&file, false)?;
                let result = service.audio(&name, data, model.as_deref(), reply).await?;
                rows.push(result);
            }
            let rendered = if as_json {
                if rows.len() == 1 {
                    serde_json::to_string_pretty(&rows[0])?
                } else {
                    serde_json::to_string_pretty(&rows)?
                }
            } else {
                rows.iter()
                    .map(|v| {
                        if reply {
                            three_yiddish_client::answer(v)
                        } else {
                            three_yiddish_client::field(v, "text")
                        }
                    })
                    .collect::<Result<Vec<_>>>()?
                    .join("\n")
            };
            if let Some(dest) = abs_output {
                std::fs::write(&dest, format!("{rendered}\n"))?;
            } else {
                println!("{rendered}");
            }
        }
        Command::Chat {
            text,
            model,
            json: show_json,
        } => {
            let interactive = text.is_none();
            let mut next = text;
            let mut conversation = three_yiddish_client::Conversation::default();
            let service = three_yiddish_client::LocalService::new(client, base);
            loop {
                let text = if let Some(text) = next.take() {
                    text
                } else {
                    print!("you> ");
                    io::stdout().flush()?;
                    let mut line = String::new();
                    if io::stdin().read_line(&mut line)? == 0 {
                        break;
                    }
                    let line = line.trim();
                    if matches!(line, "/quit" | "/exit") {
                        break;
                    }
                    if line == "/clear" {
                        conversation = Default::default();
                        continue;
                    }
                    if line.is_empty() {
                        continue;
                    }
                    line.to_owned()
                };
                match service
                    .chat(&mut conversation, model.as_deref(), &text)
                    .await
                {
                    Ok(value) => {
                        if show_json {
                            println!("{}", serde_json::to_string_pretty(&value)?);
                        } else {
                            println!("{}", three_yiddish_client::answer(&value)?);
                        }
                    }
                    Err(error) => {
                        if !interactive {
                            return Err(error);
                        }
                        eprintln!("{error}");
                    }
                }
                if !interactive {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// A download that failed, said in one line (see `model::plain_error`).
fn online(error: anyhow::Error) -> anyhow::Error {
    anyhow::anyhow!(three_yiddish::model::plain_error(&error))
}

/// The HTTP API. `3yiddish serve` runs it in the
/// foreground (and says where it listens); the TUI starts it in the background when nothing
/// is listening yet.
async fn serve(config: Config, announce: bool) -> Result<()> {
    // Chat helpers a crashed run left behind go first, before anything else can fail.
    tokio::task::spawn_blocking(three_yiddish::chat::stop_stale).await?;
    let listen = config.listen;
    let app = App::new(config)?;
    // A phone link left on Tailscale by a run that ended badly is taken down first.
    tokio::task::spawn_blocking(three_yiddish::phone::reconcile).await?;
    let listener = tokio::net::TcpListener::bind(listen).await?;
    // Inside the app the screen is about to take over the terminal; a line printed here would
    // be left on it.
    if announce {
        eprintln!("3Yiddish listening on {listen}; request content and credentials are not logged");
    }
    let phone = app.phone_hub();
    // Chat's helpers stop after ten quiet minutes, so an idle app holds no model in memory.
    tokio::spawn(async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let _ = tokio::task::spawn_blocking(|| {
                three_yiddish::chat::rest_if_idle(std::time::Duration::from_secs(600))
            })
            .await;
        }
    });
    axum::serve(listener, router(app))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    // A paired phone's page goes off Tailscale with the service; its link is kept.
    phone.shutdown().await;
    three_yiddish::chat::stop();
    Ok(())
}

fn handle_worker_line(engine: &three_yiddish::frontier::Engine, raw_line: &str) -> Value {
    let req: Value = match serde_json::from_str(raw_line) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "error": format!("Invalid JSON request: {e}")}),
    };
    let mode = req.get("mode").and_then(Value::as_str).unwrap_or("");
    let started = std::time::Instant::now();
    match mode {
        "health" => {
            json!({"ok": true, "ready": true, "engine": engine.compute().name()})
        }
        "translate" => {
            let Some(direction) = req.get("direction").and_then(Value::as_str) else {
                return json!({"ok": false, "error": "Missing direction (yi-en or en-yi)"});
            };
            if !matches!(direction, "yi-en" | "en-yi") {
                return json!({"ok": false, "error": "direction must be yi-en or en-yi"});
            }
            let text = req.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if text.is_empty() {
                return json!({"ok": false, "error": "Missing non-empty text"});
            }
            match engine.translate(direction, text) {
                Ok(out) => {
                    let took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    json!({"ok": true, "text": out, "took_ms": took_ms})
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }
        "stt" | "speech_en" => {
            let Some(audio_path) = req.get("audio_path").and_then(Value::as_str) else {
                return json!({"ok": false, "error": "Missing audio_path"});
            };
            let bytes = match std::fs::read(audio_path) {
                Ok(b) => b,
                Err(e) => {
                    return json!({"ok": false, "error": format!("Cannot read audio_path: {e}")});
                }
            };
            let pcm = match three_yiddish::asr::decode(bytes) {
                Ok(p) => p,
                Err(e) => return json!({"ok": false, "error": format!("Cannot decode audio: {e}")}),
            };
            let audio_ms = u64::try_from(pcm.len())
                .unwrap_or(u64::MAX)
                .saturating_mul(1000)
                / 16_000;
            let speech_en = mode == "speech_en";
            match engine.transcribe_ex(&pcm, speech_en) {
                Ok((text, words)) => {
                    let took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let words_json: Vec<Value> = words
                        .into_iter()
                        .map(|(word, start, end, confidence)| {
                            json!({
                                "word": word,
                                "start": start,
                                "end": end,
                                "confidence": confidence,
                            })
                        })
                        .collect();
                    json!({
                        "ok": true,
                        "text": text,
                        "audio_ms": audio_ms,
                        "took_ms": took_ms,
                        "words": words_json,
                    })
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }
        other => json!({"ok": false, "error": format!("Unsupported mode: {other}")}),
    }
}

fn run_worker_stdio(model: &std::path::Path, compute_str: &str) -> Result<()> {
    use std::io::BufRead;
    let compute = three_yiddish::asr::Compute::parse(compute_str)
        .ok_or_else(|| anyhow::anyhow!("compute must be gpu or cpu"))?;
    let t0 = std::time::Instant::now();
    let engine = three_yiddish::frontier::Engine::load(model, compute)?;
    let load_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);

    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{}",
        json!({"ready": true, "engine": engine.compute().name(), "load_ms": load_ms})
    )?;
    out.flush()?;

    let stdin = io::stdin();
    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = handle_worker_line(&engine, trimmed);
        writeln!(out, "{resp}")?;
        out.flush()?;
    }
    Ok(())
}
