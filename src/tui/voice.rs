use super::{
    Click, Hit, Screen, Update, bar_ends, clamp_u8, outline, pixel_cell, playground, round_theme,
    started, theme_rgb,
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::Span,
    widgets::{Block, Paragraph},
};
use std::path::PathBuf;
use tokio::sync::mpsc;

/// A sent recording or audio file that can be played back.
#[derive(Clone)]
pub(super) struct Voice {
    /// Empty in demo mode (nothing to play; the slider still moves).
    pub(super) path: PathBuf,
    /// 0 until known.
    pub(super) seconds: f32,
    /// The wave, 0 to 7 per bar; empty for attached files.
    pub(super) peaks: Vec<u8>,
}

pub(super) struct VoicePlay {
    pub(super) index: usize,
    pub(super) started: std::time::Instant,
    /// Where playback stood when it last started or paused.
    pub(super) offset: f32,
    pub(super) paused: bool,
}

impl VoicePlay {
    pub(super) fn position(&self) -> f32 {
        if self.paused {
            self.offset
        } else {
            self.offset + self.started.elapsed().as_secs_f32()
        }
    }
}

/// Columns the wave takes in a voice note, and how many loudness values are kept for it.
pub(super) const PEAKS: usize = 24;
pub(super) const PEAK_VALUES: usize = 48;

/// Squeeze a recording's loudness history into the bars of a voice note.
pub(super) fn peaks(levels: &[f32]) -> Vec<u8> {
    if levels.is_empty() {
        return Vec::new();
    }
    // Relative to the loudest moment, so a loud voice and a quiet one both show their shape.
    let loudest = levels.iter().fold(0.0f32, |p, v| p.max(*v)).max(0.02);
    (0..PEAK_VALUES)
        .map(|i| {
            let (a, b) = (
                i * levels.len() / PEAK_VALUES,
                ((i + 1) * levels.len() / PEAK_VALUES).max(1),
            );
            let peak = levels
                [a.min(levels.len() - 1)..b.min(levels.len()).max(a.min(levels.len() - 1) + 1)]
                .iter()
                .fold(0.0f32, |p, v| p.max(*v));
            clamp_u8((peak / loudest).clamp(0.0, 1.0).powf(0.8) * 255.0)
        })
        .collect()
}

/// Loudness (0 to 1) as a bar height 0 to 7; quiet speech still shows.
pub(super) fn bar(level: f32) -> u8 {
    clamp_u8(((level.clamp(0.0, 1.0) * 4.0).sqrt().min(1.0) * 7.0).round())
}

pub(super) fn clock(seconds: f32) -> String {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped elapsed seconds fit u32"
    )]
    let s = seconds.clamp(0.0, u32::MAX as f32) as u32;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Start (or restart) listening to a voice note from `offset` seconds.
pub(super) fn voice_start(state: &mut Screen, index: usize, offset: f32) {
    state.playback = None;
    state.voice_play = None;
    let Some(voice) = state.voices.get(&index).cloned() else {
        return;
    };
    if voice.path.is_file() {
        match crate::audio::Playback::start(&voice.path) {
            Ok(player) => {
                if let (Some(seconds), Some(v)) = (player.seconds(), state.voices.get_mut(&index)) {
                    v.seconds = seconds;
                }
                if offset > 0.0 {
                    player.seek(offset);
                }
                state.playback = Some(player);
            }
            Err(error) => {
                state.notice = format!("Cannot play it: {error}");
                return;
            }
        }
    } else if !voice.path.as_os_str().is_empty() {
        state.notice = "That recording is gone.".into();
        return;
    }
    state.voice_play = Some(VoicePlay {
        index,
        started: std::time::Instant::now(),
        offset,
        paused: false,
    });
}

pub(super) fn voice_toggle(state: &mut Screen, index: usize) {
    if let Some(play) = state.voice_play.as_mut().filter(|p| p.index == index) {
        if play.paused {
            play.started = std::time::Instant::now();
            play.paused = false;
            if !crate::audio::SEEKS {
                // A phone's player starts the file over.
                play.offset = 0.0;
            }
        } else {
            play.offset = play.position();
            play.paused = true;
        }
        if let Some(player) = &state.playback {
            player.set_paused(play.paused);
        }
        return;
    }
    voice_start(state, index, 0.0);
}

pub(super) fn voice_seek(state: &mut Screen, index: usize, permille: u16) {
    let seconds = state.voices.get(&index).map_or(0.0, |v| v.seconds);
    let target = seconds * permille as f32 / 1000.0;
    if !crate::audio::SEEKS {
        // A phone's player cannot jump: a tap on the wave plays from the start.
        voice_start(state, index, 0.0);
        return;
    }
    if let Some(play) = state.voice_play.as_mut().filter(|p| p.index == index) {
        play.offset = target;
        play.started = std::time::Instant::now();
        if let Some(player) = &state.playback {
            player.seek(target);
        }
        return;
    }
    voice_start(state, index, target);
}

/// Stop the PC microphone. Nothing here waits: the screen shows the voice note at once, and
/// a helper thread finishes the take (its last moments, the WAV file) and reports back with
/// `Update::Recorded`, which sends it to be transcribed.
pub(super) fn finish_recording(state: &mut Screen, tx: &mpsc::UnboundedSender<Update>) {
    // A playground take goes to the free bench, not into the chat.
    if state.play.recording {
        return playground::finish(state, tx);
    }
    let Some(recorder) = state.recording.take() else {
        return;
    };
    let Some(path) = state.recording_path.take() else {
        return;
    };
    // A voice note the user can listen back to; its exact length arrives with the file.
    state.voices.insert(
        state.plain_log.len(),
        Voice {
            path: path.clone(),
            seconds: state
                .rec_started
                .map_or(0.0, |at| at.elapsed().as_secs_f32()),
            peaks: peaks(&state.levels),
        },
    );
    state.plain_log.push((true, String::new()));
    state.busy = true;
    save_take(recorder, path, tx);
}

/// Finish a recording in a helper thread: its last moments, then a private WAV file at
/// `path`; reported with `Update::Recorded`.
pub(super) fn save_take(
    recorder: crate::audio::Recorder,
    path: PathBuf,
    tx: &mpsc::UnboundedSender<Update>,
) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let saved = recorder.stop().and_then(|pcm| {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).truncate(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            std::io::Write::write_all(&mut options.open(&path)?, &crate::asr::wav(&pcm)?)?;
            // Loudness twenty times a second, like the live level while recording.
            let levels = pcm
                .chunks(800)
                .map(|c| c.iter().fold(0.0f32, |p, v| p.max(v.abs())))
                .collect();
            Ok((pcm.len() as f32 / 16_000.0, levels))
        });
        let _ = tx.send(Update::Recorded(path, saved.map_err(|e| e.to_string())));
    });
}

/// Thinking: a little sound wave, rolling, with a bright crest sweeping through it.
pub(super) fn thinking() -> Vec<Span<'static>> {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let t = started().elapsed().as_secs_f32();
    let (accent, _) = theme_rgb();
    (0..14)
        .map(|i| {
            let x = i as f32;
            let wave = (t * 5.0 + x * 0.9).sin() * 0.5 + (t * 3.1 - x * 0.5).sin() * 0.5;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped to 0.0..=7.0 before indexing LEVELS"
            )]
            let level = (((wave + 1.0) / 2.0) * 7.0).round().clamp(0.0, 7.0) as usize;
            let crest = ((t * 9.0) % 20.0 - x).abs();
            let glow = (1.0f32 - crest / 4.0).clamp(0.35, 1.0);
            let c = |v: u8| clamp_u8(f32::from(v) * glow);
            Span::styled(
                if outline() {
                    // The phone look: dots like the voice note's wave (blocks leave gaps there).
                    ['⠂', '⠆', '⠇', '⡇'][level.min(7) / 2].to_string()
                } else {
                    LEVELS[level.min(7)].to_string()
                },
                Style::default().fg(Color::Rgb(c(accent[0]), c(accent[1]), c(accent[2]))),
            )
        })
        .collect()
}

/// A voice note in characters, for terminals without pictures: play/pause (3 columns), the
/// wave (`PEAKS` columns, a slider), and the time.
pub(super) fn voice_spans(state: &Screen, index: usize, voice: &Voice) -> Vec<Span<'static>> {
    let play = state.voice_play.as_ref().filter(|p| p.index == index);
    let position = play.map_or(0.0, |p| p.position());
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "playback fraction clamped to 0..=PEAKS"
    )]
    let done = if voice.seconds > 0.0 {
        ((position / voice.seconds).clamp(0.0, 1.0) * PEAKS as f32) as usize
    } else {
        0
    };
    let accent = theme_rgb().0;
    let rest = Style::default().fg(match round_theme() {
        Some(_) => Color::Rgb(
            clamp_u8(f32::from(accent[0]) * 0.55),
            clamp_u8(f32::from(accent[1]) * 0.55),
            clamp_u8(f32::from(accent[2]) * 0.55),
        ),
        None => Color::DarkGray,
    });
    let mut spans = vec![Span::raw(if play.is_some_and(|p| !p.paused) {
        "▮▮ "
    } else if outline() {
        // Not the usual play triangle: phones may draw that one as a color picture.
        "►  "
    } else {
        "▶  "
    })];
    for i in 0..PEAKS {
        let glyph = match voice.peaks.get(i * voice.peaks.len() / PEAKS) {
            // A thin dotted bar per column (braille), centered, with a gap beside it.
            Some(level) => ['⠂', '⠆', '⠇', '⡇'][(*level / 64) as usize],
            None if i < done => '━',
            None => '─',
        };
        spans.push(if i < done {
            Span::raw(glyph.to_string())
        } else {
            Span::styled(glyph.to_string(), rest)
        });
    }
    let shown = if play.is_some() {
        position
    } else {
        voice.seconds
    };
    spans.push(Span::raw(format!(" {}", clock(shown))));
    spans
}

/// Columns of a voice note: end, button, wave, time, end.
const VOICE_WAVE: u16 = 16;
pub(super) const VOICE_WIDTH: u16 = 1 + 4 + VOICE_WAVE + 6 + 1;

/// A voice note as a fat bubble three rows tall (the middle row plus half a row either
/// side): a play/pause button, the wave as a slider with the played part dark, the time.
pub(super) fn draw_voice(
    frame: &mut Frame,
    hits: &mut Vec<Hit>,
    state: &Screen,
    (index, voice): (usize, &Voice),
    rect: Rect,
    (accent, dark): ([u8; 3], [u8; 3]),
) {
    let fill = Color::Rgb(accent[0], accent[1], accent[2]);
    let ink = Color::Rgb(dark[0], dark[1], dark[2]);
    let (x, y, w) = (rect.x, rect.y + 1, rect.width);
    frame.render_widget(ratatui::widgets::Clear, rect);
    frame.render_widget(
        Block::default().style(Style::default().bg(fill)),
        Rect::new(x, y, w, 1),
    );
    for (row, half, top) in [(y - 1, "▄", true), (y + 1, "▀", false)] {
        frame.render_widget(
            Paragraph::new(half.repeat(w.saturating_sub(2) as usize))
                .style(Style::default().fg(fill)),
            Rect::new(x + 1, row, w.saturating_sub(2), 1),
        );
        let _ = top;
    }
    bar_ends(frame, x, x + w - 1, y, accent);
    let play = state.voice_play.as_ref().filter(|p| p.index == index);
    let done = match play {
        Some(p) if voice.seconds > 0.0 => (p.position() / voice.seconds).min(1.0),
        _ => 0.0,
    };
    let name = if play.is_some_and(|p| !p.paused) {
        "pause"
    } else {
        "play"
    };
    let button = Rect::new(x + 1, rect.y, 4, 3);
    pixel_cell(
        frame,
        button,
        &format!("voice-{name}-{accent:?}"),
        |cw, ch| crate::art::icon_on(cw, ch, name, dark, accent),
    );
    let faded = [0, 1, 2].map(|c| clamp_u8(f32::from(accent[c]) * 0.6 + f32::from(dark[c]) * 0.4));
    let wave = Rect::new(x + 5, rect.y, VOICE_WAVE.min(w.saturating_sub(12)), 3);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped progress in 0.0..=1.0 scaled by 96"
    )]
    let steps = (done.clamp(0.0, 1.0) * 96.0) as u32;
    pixel_cell(
        frame,
        wave,
        &format!("wave-{index}-{steps}-{}", voice.peaks.len()),
        |cw, ch| crate::art::wave(cw, ch, &voice.peaks, done, (dark, faded, accent)),
    );
    let shown = if play.is_some() {
        play.map_or(0.0, |p| p.position())
    } else {
        voice.seconds
    };
    frame.render_widget(
        Paragraph::new(format!(" {}", clock(shown))).style(Style::default().fg(ink).bg(fill)),
        Rect::new(wave.right(), y, 6.min(x + w - wave.right()), 1),
    );
    hits.push(Hit {
        area: button,
        action: Click::VoiceToggle(index),
    });
    for i in 0..wave.width {
        hits.push(Hit {
            area: Rect::new(wave.x + i, rect.y, 1, 3),
            action: Click::VoiceSeek(index, i * 1000 / wave.width.max(1)),
        });
    }
}
