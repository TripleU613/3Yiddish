use super::{Screen, Update, clean};
use crossterm::event::KeyCode;
#[cfg(not(target_os = "android"))]
use std::path::Path;
#[cfg(target_os = "android")]
use std::{path::Path, time::Duration};
use tokio::sync::mpsc;

/// Pasted or dropped text: a path to an audio file is attached and sent; anything else is
/// typed into the box.
pub(super) fn attach_text(state: &mut Screen, text: &str) {
    let first = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default();
    let mut path = first
        .trim()
        .trim_matches(|c| c == '\'' || c == '"')
        .to_owned();
    if let Some(rest) = path.strip_prefix("file://") {
        path = percent_decode(rest);
    }
    if Path::new(&path).is_file() {
        state.input = path;
        state.pending_key = Some(KeyCode::Enter);
    } else {
        state.input.push_str(&clean(text).replace('\n', " "));
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(v) = text
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Ctrl+V: a copied file (from a file manager) or copied text.
pub(super) fn paste_clipboard(state: &mut Screen) {
    match clipboard_text() {
        Some(text) if !text.trim().is_empty() => attach_text(state, &text),
        _ => state.notice = "Nothing to paste.".into(),
    }
}

/// What is on the clipboard: a copied file (its address) or text.
pub(super) fn clipboard_text() -> Option<String> {
    let run = |args: &[&str]| {
        std::process::Command::new("wl-paste")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    if std::env::var_os("WAYLAND_DISPLAY").is_some() && run(&["--version"]).is_some() {
        if run(&["--list-types"]).is_some_and(|t| t.contains("text/uri-list")) {
            run(&["-n", "-t", "text/uri-list"])
        } else {
            run(&["-n"])
        }
    } else {
        clipboard_get()
    }
}

#[cfg(not(target_os = "android"))]
fn clipboard_get() -> Option<String> {
    arboard::Clipboard::new().ok().and_then(|mut c| {
        c.get()
            .file_list()
            .ok()
            .and_then(|f| f.first().map(|p| p.display().to_string()))
            .or_else(|| c.get_text().ok())
    })
}

/// Android: the phone's clipboard through Termux:API.
#[cfg(target_os = "android")]
fn clipboard_get() -> Option<String> {
    crate::audio::termux("termux-clipboard-get", &[], None, 3).ok()
}

#[cfg(not(target_os = "android"))]
pub(super) fn copy_text(state: &mut Screen, text: &str, _tx: &mpsc::UnboundedSender<Update>) {
    if state.clipboard.is_none() {
        state.clipboard = arboard::Clipboard::new().ok();
    }
    state.notice = match state
        .clipboard
        .as_mut()
        .map(|c| c.set_text(text.to_owned()))
    {
        Some(Ok(())) => "Copied.".into(),
        _ => "Cannot reach the clipboard.".into(),
    };
}

/// Android: the phone's clipboard through Termux:API, asked in the background so the screen
/// never waits for the phone (it answers in a fraction of a second). The bubble lights up
/// at once; "Copied." is said when the phone has taken it, or what is missing.
#[cfg(target_os = "android")]
pub(super) fn copy_text(_state: &mut Screen, text: &str, tx: &mpsc::UnboundedSender<Update>) {
    let (text, tx) = (text.to_owned(), tx.clone());
    std::thread::spawn(move || {
        let said = match crate::audio::termux("termux-clipboard-set", &[], Some(&text), 4) {
            Ok(_) => "Copied.".to_owned(),
            Err(error) => error.to_string(),
        };
        let _ = tx.send(Update::Notice(said));
    });
}

/// Open the system file picker in the background; the choice comes back as `Update::Picked`.
pub(super) fn pick_file(tx: mpsc::UnboundedSender<Update>) {
    std::thread::spawn(move || {
        // Android: the phone's own file picker, through Termux:API. The command returns at
        // once and the chosen file is copied here when the user picks one (never, if they
        // back out), so the file is waited for.
        #[cfg(target_os = "android")]
        {
            let folder = Path::new("state/picked");
            let _ = std::fs::create_dir_all(folder);
            let Ok(file) = std::path::absolute(folder.join(uuid::Uuid::new_v4().to_string()))
            else {
                return;
            };
            let name = file.to_string_lossy().into_owned();
            if let Err(error) = crate::audio::termux("termux-storage-get", &[&name], None, 5) {
                let _ = tx.send(Update::Notice(error.to_string()));
                return;
            }
            let size = || std::fs::metadata(&file).map_or(0, |m| m.len());
            for _ in 0..1500 {
                std::thread::sleep(Duration::from_millis(200));
                let before = size();
                if before > 0 {
                    // Still being copied while it grows.
                    std::thread::sleep(Duration::from_millis(300));
                    if size() == before {
                        let _ = tx.send(Update::Picked(Some(name)));
                        return;
                    }
                }
            }
        }
        // Linux: the desktop's own picker (works on GNOME, KDE, Hyprland, ...).
        #[cfg(target_os = "linux")]
        {
            let picked = rfd::FileDialog::new()
                .set_title("Pick a recording")
                .add_filter(
                    "Audio",
                    &["wav", "mp3", "m4a", "flac", "ogg", "opus", "aac", "mp4"],
                )
                .add_filter("All files", &["*"])
                .pick_file();
            if let Some(path) = picked {
                let _ = tx.send(Update::Picked(Some(path.display().to_string())));
                return;
            }
        }
        #[cfg(not(target_os = "android"))]
        let attempts: Vec<(&str, Vec<&str>)> = if cfg!(target_os = "macos") {
            vec![(
                "osascript",
                vec![
                    "-e",
                    "POSIX path of (choose file with prompt \"Pick a recording\")",
                ],
            )]
        } else if cfg!(windows) {
            vec![(
                "powershell",
                vec![
                    "-NoProfile",
                    "-Command",
                    "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Filter = 'Audio|*.wav;*.mp3;*.m4a;*.flac;*.ogg|All files|*.*'; if ($d.ShowDialog() -eq 'OK') { $d.FileName }",
                ],
            )]
        } else {
            vec![
                (
                    "zenity",
                    vec!["--file-selection", "--title=Pick a recording"],
                ),
                ("kdialog", vec!["--getopenfilename", "."]),
            ]
        };
        #[cfg(not(target_os = "android"))]
        {
            let mut picked = None;
            for (program, args) in attempts {
                if let Ok(out) = std::process::Command::new(program).args(&args).output() {
                    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    if out.status.success() && !path.is_empty() {
                        picked = Some(path);
                    }
                    break;
                }
            }
            let _ = tx.send(Update::Picked(picked));
        }
    });
}
