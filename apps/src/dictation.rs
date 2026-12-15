use super::{AppWindow, State, panel};
#[cfg(not(target_os = "android"))]
use super::{
    client::dictation::{Helper, KEYS},
    engine::companion,
};
use anyhow::Result;

#[derive(Default)]
pub(super) struct Dictation {
    pub(super) draft: bool,
    pub(super) hosted: Option<three_yiddish_client::Hosted>,
    #[cfg(not(target_os = "android"))]
    helper: Option<Helper>,
    #[cfg(not(target_os = "android"))]
    key: Option<&'static str>,
}

#[cfg(not(target_os = "android"))]
impl Dictation {
    pub(super) fn poll(&mut self, u: &AppWindow) {
        let Some(helper) = self.helper.as_mut() else {
            return;
        };
        match helper.poll() {
            Ok(Some(label)) => {
                u.set_dictation(format!("{} · {label}", self.key.unwrap_or("F9")).into())
            }
            Ok(None) => (),
            Err(error) => {
                self.helper = None;
                u.set_dictation("".into());
                u.warn(error.to_string().into());
                if u.get_panel() == "Desktop dictation" {
                    self.show(u);
                }
            }
        }
    }

    fn show(&self, u: &AppWindow) {
        let key = self.key.unwrap_or("F9");
        let active = self.helper.is_some();
        #[cfg(target_os = "linux")]
        let symbol = match key {
            "CapsLock" => "Caps_Lock",
            "ScrollLock" => "Scroll_Lock",
            "RightAlt" => "Alt_R",
            "RightCtrl" => "Control_R",
            other => other,
        };
        #[cfg(target_os = "linux")]
        let instructions = format!(
            "Assign {key} in your desktop shortcuts to run 3yiddish dictate toggle. Press once to record and again to insert. On Wayland install wtype.\n\nFor Hyprland hold-to-talk instead, use\nbind = , {symbol}, exec, 3yiddish dictate start\nbindr = , {symbol}, exec, 3yiddish dictate stop"
        );
        #[cfg(not(target_os = "linux"))]
        let instructions = format!(
            "Hold {key} anywhere to record. Release to type into the focused field. Allow microphone and keyboard access if asked."
        );
        let actions: &[&str] = if active {
            &["Stop dictation", "Close"]
        } else {
            &["Enable dictation", "Choose shortcut", "Close"]
        };
        panel(
            u,
            "Desktop dictation",
            "The microphone stays open after first use. Text goes into the focused app. Closing 3Yiddish stops this helper.",
            "",
            actions,
        );
        u.set_results(
            format!("{instructions}\n\nUses the local service on port 8793 or an installed model.")
                .into(),
        );
    }
}

impl State {
    pub(super) fn dictate(&mut self, u: &AppWindow, c: &str) -> Result<()> {
        match c {
            "Dictation" => {
                panel(
                    u,
                    c,
                    if u.get_service() == "Hosted" {
                        if cfg!(target_os = "android") {
                            "Hosted dictation uploads audio and uses credits. Review the draft before sending."
                        } else {
                            "Hosted dictation uploads audio and uses credits. Review the draft before sending. Desktop dictation stays local."
                        }
                    } else {
                        "Dictate with the local engine. Review the draft before sending."
                    },
                    "",
                    &[
                        "Dictate into draft",
                        #[cfg(not(target_os = "android"))]
                        "Desktop dictation",
                        "Local engine",
                        "Close",
                    ],
                );
            }
            #[cfg(not(target_os = "android"))]
            "Desktop dictation" => self.dictation.show(u),
            #[cfg(not(target_os = "android"))]
            "Choose shortcut" => panel(
                u,
                c,
                "Choose a hold-to-talk key. Linux shortcuts must also be set in desktop settings.",
                "",
                KEYS,
            ),
            #[cfg(not(target_os = "android"))]
            "Enable dictation" => {
                let key = self.dictation.key.unwrap_or("F9");
                self.dictation.helper = Some(Helper::start(&companion()?, key)?);
                u.set_dictation(format!("{key} · Starting").into());
                self.dictation.show(u);
            }
            #[cfg(not(target_os = "android"))]
            "Stop dictation" => {
                self.dictation.helper = None;
                u.set_dictation("".into());
                super::close(u);
            }
            #[cfg(not(target_os = "android"))]
            key if KEYS.contains(&key) => {
                self.dictation.key = KEYS.iter().copied().find(|&k| k == key);
                self.dictation.show(u);
            }
            _ => self.tools(u, c)?,
        }
        Ok(())
    }
}
