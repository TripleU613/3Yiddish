use super::*;

#[derive(Default)]
pub(super) struct Screen {
    pub(super) hub: hub::Hub,
    pub(super) private_rows: std::collections::BTreeSet<usize>,
    pub(super) other_private_rows: std::collections::BTreeSet<usize>,
    pub(super) rain_off: bool,
    /// Terminal window currently lacks focus; background rain freezes to avoid idle GPU/CPU redraws.
    pub(super) unfocused: bool,
    /// Frozen rain timestamp while unfocused or idle so the wallpaper stays still without repainting.
    pub(super) rain_paused_at: Option<f32>,
    pub(super) pending: Option<stream::Pending>,
    pub(super) preview: stream::Preview,
    pub(super) hover: Option<super::messages::Hover>,
    pub(super) retry: Option<usize>,
    pub(super) palette: Option<palette::Palette>,
    pub(super) session: sessions::Session,
    pub(super) tracks: transcript::Tracks,
    pub(super) other_tracks: transcript::Tracks,
    pub(super) correction: Option<transcript::Correction>,
    pub(super) corrections: Vec<(usize, usize, String)>,
    pub(super) other_corrections: Vec<(usize, usize, String)>,
    pub(super) edit_mode: bool,
    pub(super) focus: Option<Click>,
    pub(super) attachment: Option<PathBuf>,
    pub(super) own_take: bool,
    pub(super) other_own_take: bool,
    pub(super) other_attachment: Option<PathBuf>,
    pub(super) editor: editor::Editor,
    pub(super) other_editor: editor::Editor,
    pub(super) history: history::History,
    pub(super) other_history: history::History,
    /// This session's messages, newest last; `true` marks what the user sent (a file name,
    /// a recording), `false` a transcript.
    pub(super) plain_log: Vec<(bool, String)>,
    /// Sent recordings and files, by their place in `plain_log`: shown as voice notes.
    pub(super) voices: std::collections::HashMap<usize, Voice>,
    /// Chatting (true) or writing down what is said (false). The messages, voice notes and
    /// draft of the one not showing wait in `other_*`.
    pub(super) chat: bool,
    pub(super) other_log: Vec<(bool, String)>,
    pub(super) other_voices: std::collections::HashMap<usize, Voice>,
    pub(super) other_input: String,
    /// The voice note being listened to.
    pub(super) voice_play: Option<VoicePlay>,
    /// Microphone loudness over the current recording, one value per screen refresh.
    pub(super) levels: Vec<f32>,
    pub(super) rec_started: Option<std::time::Instant>,
    /// Space to talk: the last Space seen, whether a hold (a run of repeats) is under way, and
    /// a lone Space that is either a tap to stop or the start of that run.
    pub(super) space_last: Option<std::time::Instant>,
    pub(super) space_hold: bool,
    pub(super) space_tap: Option<std::time::Instant>,
    /// Demo mode's pretend recording.
    pub(super) demo_rec: Option<std::time::Instant>,
    /// The response just copied by a click, for a moment of feedback.
    pub(super) copied: Option<(usize, std::time::Instant)>,
    /// The notice on screen and when it appeared, so it can clear by itself.
    pub(super) notice_since: Option<(String, std::time::Instant)>,
    /// Kept alive so copied text stays on the clipboard (Linux drops it with the owner).
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub(super) clipboard: Option<Clip>,
    pub(super) input: String,
    pub(super) status: Option<Value>,
    /// The engine (true: GPU) a click asked for, shown at once while the service switches.
    pub(super) compute_switch: Option<bool>,
    /// Demo mode's pretend engine, for a service that does not report one.
    pub(super) demo_gpu: Option<bool>,
    /// Updates found at startup (app version, model label) and whether one is running.
    pub(super) app_update: Option<String>,
    pub(super) model_update: Option<String>,
    /// The active model's name, when there is more than one to pick and a click can switch.
    pub(super) model_switch: Option<String>,
    /// The models that can be picked: published, or on disk.
    pub(super) catalog: Vec<crate::model::Listing>,
    /// The question to download the model at this place in `catalog`.
    pub(super) model_card: Option<usize>,
    /// A download under way: what it is, bytes done and bytes in all.
    pub(super) progress: Option<(String, u64, u64)>,
    /// How much chat takes to download here (None: not known, or chat does not run here).
    pub(super) chat_size: Option<u64>,
    /// The question to download chat.
    pub(super) chat_card: bool,
    /// Termux with the phone's own font: offer the font in which Yiddish letters read well.
    pub(super) font_offer: bool,
    pub(super) upgrading: bool,
    /// A new version was just put in place: the refresh button is for starting it.
    pub(super) restart_due: bool,
    /// The playground is switched on here (`3yiddish playground on`): Pair phone shows.
    pub(super) playground: bool,
    /// The phone pairing as the service last told it.
    pub(super) pair: Option<Value>,
    /// The pairing view (QR code, address) is open in place of the chat.
    pub(super) pair_view: bool,
    /// A Pair or Unpair click is on its way to the service.
    pub(super) pair_busy: bool,
    /// A key press asked for by a click, handled like the key itself.
    pub(super) pending_key: Option<KeyCode>,
    pub(super) busy: bool,
    pub(super) notice: String,
    pub(super) playback: Option<crate::audio::Playback>,
    pub(super) recording: Option<crate::audio::Recorder>,
    pub(super) dictating: bool,
    pub(super) live_host: Option<hub::LiveHost>,
    pub(super) recording_path: Option<PathBuf>,
    /// Active continuous Live transcription session, if turned on.
    pub(super) live: Option<live::LiveSession>,
    /// Monotonically increases each time Live starts or stops so stale replies are dropped.
    pub(super) live_generation: u64,
    /// The playground's screens (where it is switched on).
    pub(super) play: playground::Play,
    /// Sharing is on here: the heart in the top bar is full, and Contribute can stop it.
    pub(super) sharing: bool,
    /// The sharing card is showing: the first-run question, or the chip's card.
    pub(super) share_card: Option<ShareCard>,
}
/// What Refresh carries over to the new program: the chat and what is being typed. Every
/// field is optional, and unknown ones are ignored, so a file written by an older version
/// (which had more to carry) still opens.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Resume {
    #[serde(default)]
    pub(super) session: sessions::Session,
    #[serde(default)]
    pub(super) tracks: transcript::Tracks,
    #[serde(default)]
    pub(super) other_tracks: transcript::Tracks,
    #[serde(default)]
    pub(super) other_voices: Vec<(usize, PathBuf, f32, Vec<u8>)>,
    #[serde(default)]
    pub(super) attachment: Option<PathBuf>,
    #[serde(default)]
    pub(super) other_attachment: Option<PathBuf>,
    #[serde(default)]
    pub(super) input: String,
    /// The chat: (sent by the user, text) for each message.
    #[serde(default)]
    pub(super) plain_log: Vec<(bool, String)>,
    /// Its voice notes: (message number, file, seconds, wave).
    #[serde(default)]
    pub(super) voices: Vec<(usize, PathBuf, f32, Vec<u8>)>,
    /// The pairing view was open.
    #[serde(default)]
    pub(super) pair_view: bool,
    /// The playground was showing (true) or the chat (false); none from a version without
    /// it, or where the playground is off: the playground then opens first.
    #[serde(default)]
    pub(super) playground_view: Option<bool>,
    /// Chat was showing, and the messages and draft of the side that was not.
    #[serde(default)]
    pub(super) chat: bool,
    #[serde(default)]
    pub(super) other_log: Vec<(bool, String)>,
    #[serde(default)]
    pub(super) other_input: String,
}
impl Resume {
    pub(super) fn capture(s: &Screen) -> Self {
        let mut snapshot = Self {
            session: s.session.clone(),
            tracks: s.tracks.clone(),
            other_tracks: s.other_tracks.clone(),
            attachment: s.attachment.clone(),
            other_attachment: s.other_attachment.clone(),
            other_voices: s
                .other_voices
                .iter()
                .filter(|(index, _)| **index < s.other_log.len())
                .map(|(i, v)| (*i, v.path.clone(), v.seconds, v.peaks.clone()))
                .collect(),
            pair_view: s.pair_view,
            playground_view: s.playground.then_some(s.play.view),
            input: s.input.clone(),
            plain_log: s.plain_log.clone(),
            chat: s.chat,
            other_log: s.other_log.clone(),
            other_input: s.other_input.clone(),
            // The chat's voice notes only (a playground take is fetched again).
            voices: s
                .voices
                .iter()
                .filter(|(index, _)| **index < s.plain_log.len())
                .map(|(index, v)| (*index, v.path.clone(), v.seconds, v.peaks.clone()))
                .collect(),
        };
        if s.hub.enabled && s.hub.is_private() {
            snapshot.attachment = None;
        }
        for (hidden, log, tracks, voices) in [
            (
                &s.private_rows,
                &mut snapshot.plain_log,
                &mut snapshot.tracks,
                &mut snapshot.voices,
            ),
            (
                &s.other_private_rows,
                &mut snapshot.other_log,
                &mut snapshot.other_tracks,
                &mut snapshot.other_voices,
            ),
        ] {
            if hidden.is_empty() {
                continue;
            }
            let mut map = std::collections::BTreeMap::new();
            for i in 0..log.len() {
                if !hidden.contains(&i) {
                    map.insert(i, map.len());
                }
            }
            *log = std::mem::take(log)
                .into_iter()
                .enumerate()
                .filter_map(|(i, row)| map.contains_key(&i).then_some(row))
                .collect();
            *tracks = std::mem::take(tracks)
                .into_iter()
                .filter_map(|(i, t)| Some((*map.get(&i)?, t)))
                .collect();
            voices.retain_mut(|v| {
                if let Some(&i) = map.get(&v.0) {
                    v.0 = i;
                    true
                } else {
                    false
                }
            });
        }
        snapshot
    }
    pub(super) fn apply(self, s: &mut Screen) {
        s.private_rows.clear();
        s.other_private_rows.clear();
        s.session = self.session;
        s.tracks = self.tracks;
        s.other_tracks = self.other_tracks;
        s.attachment = self.attachment;
        s.other_attachment = self.other_attachment;
        s.other_voices = self
            .other_voices
            .into_iter()
            .map(|(i, path, seconds, peaks)| {
                (
                    i,
                    Voice {
                        path,
                        seconds,
                        peaks,
                    },
                )
            })
            .collect();
        s.pair_view = self.pair_view;
        s.input = self.input;
        s.plain_log = self.plain_log;
        s.chat = self.chat;
        s.other_log = self.other_log;
        s.other_input = self.other_input;
        s.voices = self
            .voices
            .into_iter()
            .map(|(index, path, seconds, peaks)| {
                (
                    index,
                    Voice {
                        path,
                        seconds,
                        peaks,
                    },
                )
            })
            .collect();
    }
    pub(super) fn save(&self) -> Result<PathBuf> {
        use std::io::Write;
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > 8 * 1024 * 1024 {
            bail!("Workspace is too large to refresh safely");
        }
        let path =
            std::env::temp_dir().join(format!("3yiddish-refresh-{}.json", uuid::Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        if let Err(error) = file.write_all(&bytes) {
            let _ = std::fs::remove_file(&path);
            return Err(error.into());
        }
        Ok(path)
    }
}
