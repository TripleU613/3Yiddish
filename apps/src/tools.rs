//! Explicit local operations. Use the installed CLI's validation and storage rules.
use super::{AppWindow, State, Update, engine::companion, panel};
use anyhow::{Context, Result, bail, ensure};
use std::process::{Command, Stdio};

pub(super) fn finish(command: &mut Command) -> Result<Update> {
    Ok(Update::Report(output(command)?))
}

fn parse_output(result: &std::process::Output) -> Result<String> {
    if !result.status.success() {
        let errors = String::from_utf8_lossy(&result.stderr);
        let message = errors
            .lines()
            .find_map(|s| s.strip_prefix("Error: "))
            .unwrap_or("The local command failed");
        bail!("{}", message.chars().take(250).collect::<String>())
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

pub(super) fn output(command: &mut Command) -> Result<String> {
    let result = command
        .stderr(Stdio::piped())
        .output()
        .context("Unable to run the 3Yiddish companion")?;
    parse_output(&result)
}

#[derive(Default, Clone)]
pub(super) struct Install {
    name: String,
    label: String,
    #[cfg(target_os = "android")]
    pub(super) vad: Option<(String, String)>,
    #[cfg(not(target_os = "android"))]
    vad: Option<std::path::PathBuf>,
}

impl Install {
    pub(super) fn show(&self, u: &AppWindow) {
        #[cfg(target_os = "android")]
        let vad = self.vad.as_ref().map(|v| v.0.as_str());
        #[cfg(not(target_os = "android"))]
        let vad = self.vad.as_ref().and_then(|p| p.file_name()?.to_str());
        let mut details = Vec::new();
        if !self.name.is_empty() {
            details.push(format!("Version · {}", self.name));
        }
        if !self.label.is_empty() {
            details.push(format!("Label · {}", self.label));
        }
        if let Some(file) = vad {
            details.push(format!("Voice detection · {file}"));
        }
        panel(
            u,
            "Install GGUF",
            "Choosing a GGUF validates, copies and activates it.",
            "",
            &[
                "Choose model file",
                "Version name",
                "Display label",
                if self.vad.is_some() {
                    "Remove VAD"
                } else {
                    "Choose VAD file"
                },
                "Close",
            ],
        );
        u.set_results(details.join("\n").into());
    }

    fn arguments(&self, cmd: &mut Command, path: &std::path::Path, vad: Option<&std::path::Path>) {
        cmd.args(["model", "install"]).arg(path);
        for (key, value) in [("--name", &self.name), ("--label", &self.label)] {
            if !value.is_empty() {
                cmd.arg(format!("{key}={value}"));
            }
        }
        if let Some(file) = vad {
            cmd.arg("--vad").arg(file);
        }
    }
}

impl State {
    fn pull_model(&self, u: &AppWindow) -> Result<()> {
        let session = super::token().ok().flatten();
        let mut cmd = companion()?.command();
        cmd.args(["model", "pull"]);
        if session.is_some() {
            cmd.env("THREE_YIDDISH_TOKEN_STDIN", "1")
                .stdin(Stdio::piped());
        }
        self.named_job(u, "Downloading model", async move {
            tokio::task::spawn_blocking(move || {
                let Some(tok) = session else {
                    return finish(&mut cmd);
                };
                let mut child = cmd
                    .stderr(Stdio::piped())
                    .spawn()
                    .context("Unable to run the 3Yiddish companion")?;
                if let Some(mut stdin) = child.stdin.take() {
                    use std::io::Write;
                    let _ = stdin.write_all(tok.as_bytes());
                }
                drop(tok);
                let result = child
                    .wait_with_output()
                    .context("Unable to run the 3Yiddish companion")?;
                Ok(Update::Report(parse_output(&result)?))
            })
            .await?
        });
        Ok(())
    }
    fn tool(&self, u: &AppWindow, args: &[&str]) -> Result<()> {
        let mut cmd = companion()?.command();
        cmd.args(args);
        self.job(u, async move {
            tokio::task::spawn_blocking(move || finish(&mut cmd)).await?
        });
        Ok(())
    }
    pub(super) fn tools(&mut self, u: &AppWindow, c: &str) -> Result<()> {
        match c {
            "Local tools" => panel(
                u,
                c,
                "Manage this device with the bundled CLI.",
                "",
                &[
                    "Local engine",
                    "Models",
                    "Sharing",
                    #[cfg(not(target_os = "android"))]
                    "Owner playground",
                    #[cfg(not(target_os = "android"))]
                    "Offline benchmark",
                    #[cfg(not(target_os = "android"))]
                    "Chat evaluation",
                    #[cfg(not(target_os = "android"))]
                    "Score transcripts",
                    "Diagnostics",
                ],
            ),
            "Models" => panel(
                u,
                c,
                "Manage local models. Hosted use does not require a download.",
                "",
                &[
                    "Model status",
                    "Installed models",
                    "Switch model",
                    "Install GGUF",
                    "Download model",
                    #[cfg(not(target_os = "android"))]
                    "Download chat",
                    "Roll back",
                    "Remove model",
                    #[cfg(not(target_os = "android"))]
                    "Quantize GGUF",
                ],
            ),
            "Installed models" => self.tool(u, &["model", "list"])?,
            "Model status" => self.tool(u, &["model", "status"])?,
            "Switch model" => panel(
                u,
                c,
                "Use an installed version from the model list.",
                "Version",
                &["Activate version", "Installed models"],
            ),
            "Remove model" => panel(
                u,
                c,
                "Delete an inactive version from this device. This cannot be undone.",
                "Version",
                &["Delete version", "Installed models"],
            ),
            "Activate version" | "Delete version" => {
                let name = super::visible_answer(u);
                let name = name.trim();
                ensure!(!name.is_empty(), "Enter a version");
                self.tool(
                    u,
                    &[
                        "model",
                        if c == "Activate version" {
                            "use"
                        } else {
                            "remove"
                        },
                        "--",
                        name,
                    ],
                )?;
            }
            "Roll back" => panel(
                u,
                c,
                "Switch back to the previous transcription model?",
                "",
                &["Restore previous model", "Close"],
            ),
            "Restore previous model" => self.tool(u, &["model", "rollback"])?,
            "Download model" => panel(
                u,
                c,
                "Download and activate the latest transcription model? The download can be several gigabytes.",
                "",
                &["Download and activate", "Close"],
            ),
            "Download and activate" => self.pull_model(u)?,
            "Download chat" => {
                if !super::CHAT_AVAILABLE {
                    u.info("Local chat is only available on desktop.".into());
                    super::close(u);
                    return Ok(());
                }
                panel(
                    u,
                    c,
                    "Download the public chat model and local helper programs? This can use several gigabytes.",
                    "",
                    &["Download chat files", "Close"],
                );
            }
            "Download chat files" => self.tool(u, &["model", "chat"])?,
            "Install GGUF" => {
                self.install = Install::default();
                self.install.show(u);
            }
            "Version name" | "Display label" => {
                let name = c == "Version name";
                panel(
                    u,
                    c,
                    if name {
                        "Letters A–Z, digits, dots, underscores and hyphens. Leave blank to use the filename."
                    } else {
                        "Optional title shown in the model list."
                    },
                    c,
                    &[
                        if name { "Save version" } else { "Save label" },
                        "Back to import",
                    ],
                );
                u.set_answer(
                    if name {
                        self.install.name.as_str()
                    } else {
                        self.install.label.as_str()
                    }
                    .into(),
                );
            }
            "Save version" | "Save label" => {
                let value = super::visible_answer(u).trim().to_owned();
                if c == "Save version" {
                    self.install.name = value;
                } else {
                    self.install.label = value;
                }
                self.install.show(u);
            }
            "Back to import" => self.install.show(u),
            "Remove VAD" => {
                self.install.vad = None;
                self.install.show(u);
            }
            "Choose VAD file" => {
                #[cfg(target_os = "android")]
                super::android::call(29, "")?;
                #[cfg(not(target_os = "android"))]
                if let Some(path) = rfd::FileDialog::new().pick_file() {
                    self.install.vad = Some(path);
                    self.install.show(u);
                }
            }
            "Choose model file" => {
                #[cfg(target_os = "android")]
                super::android::call(20, "")?;
                #[cfg(not(target_os = "android"))]
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("GGUF", &["gguf"])
                    .pick_file()
                {
                    let mut cmd = companion()?.command();
                    self.install
                        .arguments(&mut cmd, &path, self.install.vad.as_deref());
                    self.job(u, async move {
                        tokio::task::spawn_blocking(move || finish(&mut cmd)).await?
                    });
                }
            }
            "Sharing" => panel(
                u,
                c,
                "Choose which local recordings to share. Hosted jobs, live captions and voice chat are excluded.",
                "",
                &[
                    "Sharing status",
                    "Terminal only",
                    "Include local app",
                    "Stop sharing",
                    "Send queue",
                ],
            ),
            "Sharing status" => self.tool(u, &["share", "status"])?,
            "Include local app" => {
                panel(
                    u,
                    "Share local transcriptions",
                    "Applies to both the terminal and local app, including batches. Stop sharing deletes the waiting queue.",
                    "",
                    &["Enable both", "Close"],
                );
                u.set_results(three_yiddish_client::TERMINAL_SHARING.into());
            }
            "Enable both" => self.tool(u, &["share", "include-app"])?,
            "Terminal only" => {
                panel(
                    u,
                    "Terminal sharing",
                    "Only new terminal transcriptions will be added. Earlier app recordings stay queued until sent or deleted.",
                    "",
                    &["Enable terminal sharing", "Close"],
                );
                u.set_results(three_yiddish_client::TERMINAL_SHARING.into());
            }
            "Enable terminal sharing" => self.tool(u, &["share", "on"])?,
            "Stop sharing" => panel(
                u,
                c,
                "Stop sharing in the terminal and app and delete all waiting recordings?",
                "",
                &["Disable and delete queue", "Close"],
            ),
            "Disable and delete queue" => self.tool(u, &["share", "off"])?,
            "Send queue" => panel(
                u,
                c,
                "Send the pending local recordings, transcripts and technical details to 3Yiddish now?",
                "",
                &["Send queued recordings", "Close"],
            ),
            "Send queued recordings" => self.tool(u, &["share", "now"])?,
            "Owner playground" => panel(
                u,
                c,
                "Manage the local benchmark and review progress on this device.",
                "",
                &[
                    "Open Playground",
                    "Playground status",
                    #[cfg(not(target_os = "android"))]
                    "Pair phone",
                    "Enable playground",
                    "Disable playground",
                ],
            ),
            #[cfg(not(target_os = "android"))]
            "Pair phone" => {
                panel(
                    u,
                    c,
                    "Check phone status using the local engine.",
                    "",
                    &["Pair phone", "Local engine", "Close"],
                );
                self.phone_request(u, three_yiddish_client::pairing::Action::Status);
            }
            #[cfg(not(target_os = "android"))]
            "Start phone page" => {
                self.phone_request(u, three_yiddish_client::pairing::Action::Open)
            }
            #[cfg(not(target_os = "android"))]
            "Unpair phone" => self.phone_request(u, three_yiddish_client::pairing::Action::Unpair),
            "Playground status" => self.tool(u, &["playground", "status"])?,
            "Enable playground" => panel(
                u,
                c,
                "Enable the owner benchmark on this device? This disables terminal sharing.",
                "",
                &["Enable owner mode", "Close"],
            ),
            "Enable owner mode" => self.tool(u, &["playground", "on"])?,
            "Disable playground" => panel(
                u,
                c,
                "Disable owner mode and forget the CLI phone pairing? Check your terminal sharing preference afterward.",
                "",
                &["Disable and unpair", "Close"],
            ),
            "Disable and unpair" => {
                ensure!(!u.get_phone_active(), "Unpair the phone first");
                self.tool(u, &["playground", "off"])?;
            }
            "Chat evaluation"
            | "Local chat worker"
            | "Use this worker"
            | "Use CLI configuration"
            | "Standard suite"
            | "Choose TOML suite"
            | "Run evaluation"
            | "Review replies"
            | "Export evaluation" => self.evaluation(u, c)?,
            _ => self.conversion(u, c)?,
        }
        Ok(())
    }

    #[cfg(target_os = "android")]
    pub(super) fn install_android(&self, u: &AppWindow, uri: &str) -> Result<()> {
        let provider = super::android::DocumentProvider::new()?;
        let uri = uri.to_owned();
        let cache = std::path::PathBuf::from(super::android::call(21, "")?);
        let mut cmd = companion()?.command();
        let options = self.install.clone();
        self.named_job(u, "Installing model", async move {
            tokio::task::spawn_blocking(move || {
                let (name, mut input) = provider.open(&uri)?;
                ensure!(
                    name.to_lowercase().ends_with(".gguf")
                        && std::path::Path::new(&name).file_name() == Some(name.as_ref()),
                    "Choose a GGUF file"
                );
                let vad = options
                    .vad
                    .as_ref()
                    .map(|(_, uri)| provider.document(uri, false))
                    .transpose()?;
                let staging = tempfile::tempdir_in(cache)?;
                let path = staging.path().join(&name);
                std::io::copy(&mut input, &mut std::fs::File::create_new(&path)?)?;
                let vad_path = staging.path().join("vad.bin");
                if let Some(mut file) = vad {
                    std::io::copy(&mut file, &mut std::fs::File::create_new(&vad_path)?)?;
                }
                options.arguments(
                    &mut cmd,
                    &path,
                    options.vad.as_ref().map(|_| vad_path.as_path()),
                );
                finish(&mut cmd).map_err(|error| {
                    let message = error.to_string();
                    if message.starts_with("Cannot open GGUF") {
                        anyhow::anyhow!(
                            "Could not read {name}. Choose a complete Frontier GGUF file."
                        )
                    } else {
                        anyhow::anyhow!(
                            "{}",
                            message.replace(&format!("{}/", staging.path().display()), "")
                        )
                    }
                })
            })
            .await?
        });
        Ok(())
    }
}

#[test]
fn model_install_preserves_cli_defaults_and_explicit_options() {
    use std::path::Path;
    let file = Path::new("test file.gguf");
    let mut cmd = Command::new("3yiddish-cli");
    let mut options = Install::default();
    options.arguments(&mut cmd, file, None);
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        ["model", "install", "test file.gguf"]
    );
    options.name = "my-1".into();
    options.label = "ייִדיש 1".into();
    let mut cmd = Command::new("3yiddish-cli");
    options.arguments(&mut cmd, file, Some(Path::new("voice detection.bin")));
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        [
            "model",
            "install",
            "test file.gguf",
            "--name=my-1",
            "--label=ייִדיש 1",
            "--vad",
            "voice detection.bin"
        ]
    );
}
