//! Live transcription mode: rolling-window previews while speaking, pause finalization, and
//! real-time lag tracking.
//!
//! Always runs the exact same full-accuracy transcription model and decoding settings as
//! normal recordings — never downgrading quality. Words stream onto the screen mid-sentence via
//! rolling previews and lock in cleanly on pauses. If a slow PC falls behind real time or has to
//! skip stale queued audio, it discloses that clearly.

use std::{collections::VecDeque, time::Instant};

const RATE: usize = 16_000;
const FRAME: usize = 320; // 20 ms at 16 kHz
const PRE_ROLL_SAMPLES: usize = RATE / 5; // 0.2 s before speech onset
const PAUSE_SILENCE_SAMPLES: usize = RATE * 55 / 100; // 0.55 s pause ends an utterance
const TRAILING_SILENCE_KEEP: usize = RATE / 10; // keep 0.10 s tail when committing (avoid silence hallucinations)
const MIN_UTT_SAMPLES: usize = RATE / 2; // 0.5 s minimum speech chunk
const MIN_ACTIVE_SPEECH_SAMPLES: usize = RATE / 5; // 0.2 s minimum active speech (ignore taps/breaths)
const MIN_PREVIEW_SAMPLES: usize = RATE * 45 / 100; // first word pops up around 0.45 s speech
const MIN_PREVIEW_STRIDE: usize = RATE * 35 / 100; // word-by-word refresh cadence (0.35 s)
const MAX_PREVIEW_STRIDE: usize = RATE * 25 / 10; // slowest rolling refresh interval (2.5 s)
const MAX_UTT_SAMPLES: usize = RATE * 8; // 8.0 s max before forced clean split
const SPLIT_SEARCH_WINDOW: usize = RATE * 2; // look for quietest cut in last 2.0 s
const SPLIT_ENERGY_WINDOW: usize = RATE / 10; // 100 ms energy window for finding quiet split
const SPLIT_KEEP_OVERLAP: usize = RATE / 4; // keep last 0.25 s as context if cut cleanly
const FINAL_MATCH_TOLERANCE: usize = RATE * 15 / 100; // 0.15 s: preview already covers pause
const MAX_READY_BACKLOG: usize = RATE * 15; // cap queued un-transcribed finals at 15.0 s
const KEEP_READY_FRESH: usize = RATE * 8; // retain freshest 8.0 s when skipping stale backlog

const FRAME_PEAK: f32 = 0.025;
const FRAME_RMS: f32 = 0.008;
const MAX_NOISE_RMS: f32 = 0.02;
const ONSET_STREAK: u8 = 4; // 80 ms sustained speech to open an utterance
const RESUME_STREAK: u8 = 2; // 40 ms speech to cancel an active pause (blocks single-frame clicks)

/// Whether a live chunk is an in-progress rolling preview or a finalized utterance segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveChunkKind {
    Preview { utt_id: u64, samples: usize },
    Final { utt_id: u64 },
}

/// How well this PC is keeping up in Live mode (model quality is always identical).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LivePace {
    /// Keeping up in real time (no warnings).
    KeepingUp,
    /// Real-time lag: same full accuracy, just delayed behind speech.
    Lagging,
    /// PC too slow to keep up; stale queued audio had to be skipped (still full accuracy).
    Skipping,
}

pub(super) struct LiveSession {
    pub(super) reader: Option<super::reader::Reader>,
    pub(super) generation: u64,
    pub(super) started: Instant,
    pub(super) demo: bool,
    pub(super) demo_next: Instant,
    pub(super) demo_step: usize,
    pub(super) recorder: Option<crate::audio::Recorder>,
    pub(super) log_index: Option<usize>,

    // Segmenter buffers (16 kHz mono).
    remainder: Vec<f32>,
    pre_roll: VecDeque<f32>,
    utterance: Vec<f32>,
    speech_streak: u8,
    resume_streak: u8,
    speaking: bool,
    active_samples: usize,
    silence_samples: usize,
    noise_rms: f32,
    utt_id: u64,
    ready_finals: VecDeque<(u64, Vec<f32>)>,
    pub(super) in_flight: bool,

    // Rolling-preview state.
    last_preview_utt: u64,
    last_preview_samples: usize,
    last_preview_active_samples: usize,
    preview_stride_samples: usize,
    committed: String,
    draft: String,
    draft_utt: u64,
    draft_samples: usize,

    // Real-time pace tracking (never alters decoding settings).
    pub(super) pace: LivePace,
    pub(super) gpu_fell_back: bool,
    pub(super) dropped_chunks: u32,
    smoothed_rtf: Option<f32>,
    fast_streak: u8,
    pub(super) chunks_done: u32,
    pub(super) last_rtf: Option<f32>,
}

impl LiveSession {
    pub(super) fn new(
        generation: u64,
        demo: bool,
        recorder: Option<crate::audio::Recorder>,
    ) -> Self {
        let now = Instant::now();
        Self {
            reader: None,
            generation,
            started: now,
            demo,
            demo_next: now + std::time::Duration::from_millis(550),
            demo_step: 0,
            recorder,
            log_index: None,
            remainder: Vec::new(),
            pre_roll: VecDeque::with_capacity(PRE_ROLL_SAMPLES + FRAME),
            utterance: Vec::new(),
            speech_streak: 0,
            resume_streak: 0,
            speaking: false,
            active_samples: 0,
            silence_samples: 0,
            noise_rms: FRAME_RMS,
            utt_id: 1,
            ready_finals: VecDeque::new(),
            in_flight: false,
            last_preview_utt: 0,
            last_preview_samples: 0,
            last_preview_active_samples: 0,
            preview_stride_samples: MIN_PREVIEW_STRIDE,
            committed: String::new(),
            draft: String::new(),
            draft_utt: 0,
            draft_samples: 0,
            pace: LivePace::KeepingUp,
            gpu_fell_back: false,
            dropped_chunks: 0,
            smoothed_rtf: None,
            fast_streak: 0,
            chunks_done: 0,
            last_rtf: None,
        }
    }

    /// Top-bar indicator for live mode.
    pub(super) fn status_label(&self) -> &'static str {
        match self.pace {
            LivePace::KeepingUp => "● Live",
            LivePace::Lagging => "● Live · delayed",
            LivePace::Skipping => "● Live · audio skipped",
        }
    }

    /// Feed newly captured 16 kHz mono PCM into the speech/pause segmenter.
    pub(super) fn push_pcm(&mut self, pcm: &[f32]) {
        if pcm.is_empty() {
            return;
        }
        self.remainder.extend_from_slice(pcm);
        let full_frames = (self.remainder.len() / FRAME) * FRAME;
        if full_frames == 0 {
            return;
        }
        let frames: Vec<f32> = self.remainder.drain(..full_frames).collect();
        for frame in frames.as_chunks::<FRAME>().0 {
            self.push_frame(frame);
        }
    }

    fn is_speech(&self, (peak, rms): (f32, f32)) -> bool {
        peak >= FRAME_PEAK.max(self.noise_rms * 4.5) && rms >= FRAME_RMS.max(self.noise_rms * 2.5)
    }

    fn trimmed_utterance_len(&self) -> usize {
        let trim = self.silence_samples.saturating_sub(TRAILING_SILENCE_KEEP);
        self.utterance.len().saturating_sub(trim)
    }

    fn push_frame(&mut self, frame: &[f32]) {
        let stats = frame_stats(frame);
        let active = self.is_speech(stats);
        if !self.speaking {
            // Adapt noise floor slowly on non-zero ambient frames (ignore synthetic zero padding).
            let rms = stats.1;
            if rms >= 1e-6 {
                let alpha = if rms < self.noise_rms { 0.08 } else { 0.02 };
                self.noise_rms = (self.noise_rms * (1.0 - alpha) + rms * alpha)
                    .clamp(FRAME_RMS * 0.5, MAX_NOISE_RMS);
            }
            let cap = PRE_ROLL_SAMPLES + FRAME * usize::from(ONSET_STREAK);
            for &sample in frame {
                if self.pre_roll.len() >= cap {
                    self.pre_roll.pop_front();
                }
                self.pre_roll.push_back(sample);
            }
            if active {
                self.speech_streak = self.speech_streak.saturating_add(1);
                if self.speech_streak >= ONSET_STREAK {
                    self.speech_streak = 0;
                    self.resume_streak = 0;
                    self.speaking = true;
                    self.active_samples = FRAME * usize::from(ONSET_STREAK);
                    self.silence_samples = 0;
                    self.utterance.extend(self.pre_roll.drain(..));
                }
            } else {
                self.speech_streak = 0;
            }
            return;
        }

        self.utterance.extend_from_slice(frame);
        if active {
            if self.silence_samples >= FRAME * 5 {
                self.resume_streak = self.resume_streak.saturating_add(1);
                if self.resume_streak >= RESUME_STREAK {
                    self.active_samples += FRAME * usize::from(RESUME_STREAK);
                    self.silence_samples = 0;
                    self.resume_streak = 0;
                } else {
                    self.silence_samples += frame.len();
                }
            } else {
                self.active_samples += frame.len();
                self.silence_samples = 0;
                self.resume_streak = 0;
            }
        } else {
            self.resume_streak = 0;
            self.silence_samples += frame.len();
        }

        if self.silence_samples >= PAUSE_SILENCE_SAMPLES {
            let keep_len = self.trimmed_utterance_len();
            if keep_len >= MIN_UTT_SAMPLES && self.active_samples >= MIN_ACTIVE_SPEECH_SAMPLES {
                let utt_id = self.utt_id;
                let preview_covers_utterance = self.draft_utt == utt_id
                    && !self.draft.is_empty()
                    && keep_len.saturating_sub(self.draft_samples) <= FINAL_MATCH_TOLERANCE;
                if preview_covers_utterance {
                    let text = std::mem::take(&mut self.draft);
                    append_words(&mut self.committed, &text);
                } else {
                    let segment: Vec<f32> = self.utterance.drain(..keep_len).collect();
                    self.enqueue_final(utt_id, segment);
                }
                self.utt_id = self.utt_id.saturating_add(1);
            }
            self.utterance.clear();
            self.speaking = false;
            self.active_samples = 0;
            self.silence_samples = 0;
            self.resume_streak = 0;
            return;
        }

        if self.utterance.len() >= MAX_UTT_SAMPLES {
            let cut = quietest_split_index(&self.utterance);
            let tail_start = cut.saturating_sub(SPLIT_KEEP_OVERLAP);
            let overlap_tail = self.utterance[tail_start..].to_vec();
            let prefix = self.utterance[..cut].to_vec();
            let utt_id = self.utt_id;
            self.utt_id = self.utt_id.saturating_add(1);
            if prefix.len() >= MIN_UTT_SAMPLES && self.active_samples >= MIN_ACTIVE_SPEECH_SAMPLES {
                self.enqueue_final(utt_id, prefix);
            }
            self.active_samples = overlap_tail
                .as_chunks::<FRAME>()
                .0
                .iter()
                .filter(|f| self.is_speech(frame_stats(f.as_slice())))
                .count()
                * FRAME;
            self.utterance = overlap_tail;
            self.silence_samples = 0;
            self.resume_streak = 0;
        }
    }

    fn enqueue_final(&mut self, utt_id: u64, segment: Vec<f32>) {
        self.ready_finals.push_back((utt_id, segment));
        let mut total: usize = self.ready_finals.iter().map(|(_, s)| s.len()).sum();
        if total <= MAX_READY_BACKLOG {
            return;
        }
        while total > KEEP_READY_FRESH && self.ready_finals.len() > 1 {
            if let Some((_, dropped)) = self.ready_finals.pop_front() {
                total = total.saturating_sub(dropped.len());
                self.dropped_chunks = self.dropped_chunks.saturating_add(1);
                self.pace = LivePace::Skipping;
                self.fast_streak = 0;
            }
        }
        if total > KEEP_READY_FRESH
            && let Some((_, front)) = self.ready_finals.front_mut()
            && front.len() > KEEP_READY_FRESH
        {
            let trim = front.len() - KEEP_READY_FRESH;
            front.drain(..trim);
            self.dropped_chunks = self.dropped_chunks.saturating_add(1);
            self.pace = LivePace::Skipping;
            self.fast_streak = 0;
        }
    }

    /// Next audio slice to transcribe (`Final` chunks strictly outrank rolling `Preview`s).
    pub(super) fn take_next_chunk(&mut self) -> Option<(Vec<f32>, LiveChunkKind)> {
        if self.in_flight {
            return None;
        }
        if let Some((utt_id, pcm)) = self.ready_finals.pop_front() {
            self.in_flight = true;
            return Some((pcm, LiveChunkKind::Final { utt_id }));
        }
        if self.speaking && self.active_samples >= MIN_ACTIVE_SPEECH_SAMPLES {
            let samples = self.trimmed_utterance_len();
            if samples >= MIN_PREVIEW_SAMPLES {
                let is_new = self.last_preview_utt != self.utt_id;
                let has_new_speech = self.active_samples > self.last_preview_active_samples;
                let due = is_new
                    || (has_new_speech
                        && samples >= self.last_preview_samples + self.preview_stride_samples);
                if due {
                    self.in_flight = true;
                    self.last_preview_utt = self.utt_id;
                    self.last_preview_samples = samples;
                    self.last_preview_active_samples = self.active_samples;
                    return Some((
                        self.utterance[..samples].to_vec(),
                        LiveChunkKind::Preview {
                            utt_id: self.utt_id,
                            samples,
                        },
                    ));
                }
            }
        }
        None
    }

    /// Apply a completed transcription piece and update adaptive preview stride / pace status.
    pub(super) fn record_result(
        &mut self,
        kind: LiveChunkKind,
        text: &str,
        audio_ms: u64,
        took_ms: u64,
        gpu_fallback: bool,
    ) {
        self.in_flight = false;
        self.chunks_done = self.chunks_done.saturating_add(1);
        if gpu_fallback {
            self.gpu_fell_back = true;
        }
        let clean = text.trim();

        match kind {
            LiveChunkKind::Preview { utt_id, samples } => {
                let target_ms = took_ms.saturating_mul(115) / 100;
                let next_stride = usize::try_from(target_ms.saturating_mul(16))
                    .unwrap_or(MAX_PREVIEW_STRIDE)
                    .clamp(MIN_PREVIEW_STRIDE, MAX_PREVIEW_STRIDE);
                self.preview_stride_samples = next_stride;
                if utt_id == self.utt_id && !clean.is_empty() {
                    self.draft = clean.to_owned();
                    self.draft_utt = utt_id;
                    self.draft_samples = samples;
                }
            }
            LiveChunkKind::Final { utt_id } => {
                if !clean.is_empty() {
                    append_words(&mut self.committed, clean);
                }
                if self.draft_utt <= utt_id {
                    self.draft.clear();
                }

                let rtf = took_ms as f32 / audio_ms.max(250) as f32;
                self.last_rtf = Some(rtf);
                self.smoothed_rtf = Some(match self.smoothed_rtf {
                    Some(prev) => prev * 0.6 + rtf * 0.4,
                    None => rtf,
                });
                let backlog = !self.ready_finals.is_empty();

                if self.dropped_chunks > 0 {
                    self.pace = LivePace::Skipping;
                    self.fast_streak = 0;
                } else if (rtf > 1.05 && (backlog || self.pace != LivePace::KeepingUp))
                    || rtf > 1.25
                {
                    self.pace = LivePace::Lagging;
                    self.fast_streak = 0;
                } else if self.pace == LivePace::Lagging && rtf < 0.75 && !backlog {
                    self.fast_streak = self.fast_streak.saturating_add(1);
                    if self.fast_streak >= 2 {
                        self.pace = LivePace::KeepingUp;
                        self.fast_streak = 0;
                    }
                } else if self.pace == LivePace::KeepingUp {
                    self.fast_streak = 0;
                }
            }
        }
    }

    /// Push a simulated word/phrase directly into `committed` (used only by `THREE_YIDDISH_DEMO`).
    pub(super) fn push_demo_text(&mut self, text: &str) {
        append_words(&mut self.committed, text);
    }

    /// Full text currently visible in the Live transcript bubble (`committed + draft`).
    pub(super) fn display_text(&self) -> String {
        let mut out = self.committed.clone();
        if !self.draft.is_empty() {
            append_words(&mut out, &self.draft);
        }
        out
    }

    /// Commit any visible draft before closing the session so no shown words are lost.
    pub(super) fn finalize_on_stop(&mut self) {
        let draft = std::mem::take(&mut self.draft);
        append_words(&mut self.committed, &draft);
    }

    /// Honest one-time notice shown after stopping Live mode, ONLY if queued audio had to be skipped.
    pub(super) fn stop_notice(&self) -> Option<&'static str> {
        if self.dropped_chunks > 0 {
            Some(
                "Live stopped (this PC couldn't keep up; some audio was skipped — use Space/mic so nothing gets missed).",
            )
        } else {
            None
        }
    }
}

fn append_words(target: &mut String, piece: &str) {
    let trimmed = piece.trim();
    if trimmed.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push(' ');
    }
    target.push_str(trimmed);
}

fn frame_stats(frame: &[f32]) -> (f32, f32) {
    if frame.is_empty() {
        return (0.0, 0.0);
    }
    let mean = frame.iter().copied().sum::<f32>() / frame.len() as f32;
    let mut peak = 0.0f32;
    let mut energy = 0.0f32;
    for &sample in frame {
        let centered = sample - mean;
        peak = peak.max(centered.abs());
        energy += centered * centered;
    }
    (peak, (energy / frame.len() as f32).sqrt())
}

/// Find the quietest point in the final `SPLIT_SEARCH_WINDOW` of `pcm` so forced splits avoid
/// slicing right through the loudest syllable peak.
fn quietest_split_index(pcm: &[f32]) -> usize {
    if pcm.len() <= SPLIT_ENERGY_WINDOW {
        return pcm.len();
    }
    let start = pcm.len().saturating_sub(SPLIT_SEARCH_WINDOW);
    let mut best_pos = pcm.len();
    let mut best_energy = f32::INFINITY;
    let mut pos = start;
    while pos + SPLIT_ENERGY_WINDOW <= pcm.len() {
        let energy: f32 = pcm[pos..pos + SPLIT_ENERGY_WINDOW]
            .iter()
            .map(|s| s * s)
            .sum();
        if energy < best_energy {
            best_energy = energy;
            best_pos = pos + SPLIT_ENERGY_WINDOW / 2;
        }
        pos += FRAME;
    }
    best_pos.max(MIN_UTT_SAMPLES.min(pcm.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silence(samples: usize) -> Vec<f32> {
        vec![0.0005; samples]
    }

    fn speech(samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|i| (i as f32 * 0.12).sin() * 0.15)
            .collect()
    }

    #[test]
    fn silence_does_not_emit_chunks() {
        let mut live = LiveSession::new(1, false, None);
        live.push_pcm(&silence(RATE * 5));
        // Brief 40 ms click (2 frames) must NOT trigger onset.
        let mut click = vec![0.0f32; FRAME * 2];
        for (i, s) in click.iter_mut().enumerate() {
            *s = (i as f32 * 0.4).sin() * 0.2;
        }
        live.push_pcm(&click);
        live.push_pcm(&silence(RATE));
        assert!(live.take_next_chunk().is_none());
        assert_eq!(live.pace, LivePace::KeepingUp);
        assert_eq!(live.status_label(), "● Live");
    }

    #[test]
    fn rolling_preview_emits_mid_sentence_before_any_pause() {
        let mut live = LiveSession::new(1, false, None);
        live.push_pcm(&vec![0.001; RATE]);
        live.push_pcm(&speech(RATE)); // 1.0 s continuous speech, NO pause yet!
        let (chunk, kind) = live
            .take_next_chunk()
            .expect("preview emitted while speaking");
        assert!(matches!(kind, LiveChunkKind::Preview { utt_id: 1, .. }));
        assert!(
            chunk.len() >= RATE + PRE_ROLL_SAMPLES - FRAME,
            "len={}",
            chunk.len()
        );

        // Simulated fast GPU preview completes -> draft appears right away.
        live.record_result(kind, "שלום", 1200, 200, false);
        assert_eq!(live.display_text(), "שלום");
        assert_eq!(live.preview_stride_samples, MIN_PREVIEW_STRIDE);

        // Before another 0.35s of audio arrives, no redundant preview fires.
        live.push_pcm(&speech(RATE / 5));
        assert!(live.take_next_chunk().is_none());

        // Once enough new speech arrives, next rolling preview fires for the same utterance.
        live.push_pcm(&speech(RATE / 4));
        let (_, kind2) = live.take_next_chunk().expect("second preview emitted");
        assert!(matches!(kind2, LiveChunkKind::Preview { utt_id: 1, .. }));
        live.record_result(kind2, "שלום עליכם", 1950, 220, false);
        assert_eq!(live.display_text(), "שלום עליכם");
    }

    #[test]
    fn preview_updates_draft_in_place_and_final_commits_without_duplication() {
        let mut live = LiveSession::new(1, false, None);
        live.push_pcm(&speech(RATE));
        let (_, prev) = live.take_next_chunk().unwrap();
        live.record_result(prev, "שלום", 1000, 200, false);
        assert_eq!(live.display_text(), "שלום");

        // Speak significantly more audio after preview, then pause -> Final re-transcribes full utterance.
        live.push_pcm(&speech(RATE));
        live.push_pcm(&silence(PAUSE_SILENCE_SAMPLES + FRAME));
        let (_, fin) = live.take_next_chunk().expect("final chunk emitted");
        assert_eq!(fin, LiveChunkKind::Final { utt_id: 1 });
        live.record_result(fin, "שלום עליכם וואס מאכסטו", 2150, 300, false);
        assert_eq!(live.display_text(), "שלום עליכם וואס מאכסטו");
        assert!(live.draft.is_empty());
    }

    #[test]
    fn pause_commits_matching_preview_instantly_without_retranscribing() {
        let mut live = LiveSession::new(1, false, None);
        live.push_pcm(&speech(RATE));
        let (_, prev) = live.take_next_chunk().unwrap();
        live.record_result(prev, "א גוטן טאג", 1000, 200, false);

        // Immediately pause with no new speech after preview -> commits preview as final at zero cost.
        live.push_pcm(&silence(PAUSE_SILENCE_SAMPLES + FRAME));
        assert!(live.take_next_chunk().is_none());
        assert_eq!(live.committed, "א גוטן טאג");
        assert!(live.draft.is_empty());
        assert_eq!(live.display_text(), "א גוטן טאג");
    }

    #[test]
    fn final_chunks_take_priority_over_previews() {
        let mut live = LiveSession::new(1, false, None);
        // Utterance 1 completes while in_flight=true, then utterance 2 starts speaking.
        live.in_flight = true;
        live.push_pcm(&speech(RATE));
        live.push_pcm(&silence(PAUSE_SILENCE_SAMPLES + FRAME));
        live.push_pcm(&speech(RATE));
        live.in_flight = false;

        let (_, first) = live.take_next_chunk().expect("final queued chunk");
        assert_eq!(first, LiveChunkKind::Final { utt_id: 1 });
    }

    #[test]
    fn long_continuous_speech_splits_at_max_window() {
        let mut live = LiveSession::new(1, false, None);
        let mut audio = speech(RATE * 7 + RATE / 2);
        audio.extend(vec![0.001; RATE * 3 / 10]);
        audio.extend(speech(RATE));
        live.push_pcm(&audio);
        let (chunk, kind) = live.take_next_chunk().expect("split chunk emitted");
        assert_eq!(kind, LiveChunkKind::Final { utt_id: 1 });
        assert!(chunk.len() <= MAX_UTT_SAMPLES);
        assert!(chunk.len() >= RATE * 6);
    }

    #[test]
    fn pace_tracker_stays_silent_when_keeping_up() {
        let mut live = LiveSession::new(1, false, None);
        for i in 1..=5u64 {
            live.in_flight = true;
            live.record_result(LiveChunkKind::Final { utt_id: i }, "טעסט", 2000, 400, false);
        }
        assert_eq!(live.pace, LivePace::KeepingUp);
        assert_eq!(live.status_label(), "● Live");
        assert!(live.stop_notice().is_none());
    }

    #[test]
    fn pace_tracker_warns_on_lag_and_recovers_when_caught_up() {
        let mut live = LiveSession::new(1, false, None);
        live.in_flight = true;
        live.record_result(LiveChunkKind::Final { utt_id: 1 }, "א", 2000, 2700, false);
        assert_eq!(live.pace, LivePace::Lagging);
        assert!(live.status_label().contains("delayed"));
        assert!(live.stop_notice().is_none());

        live.in_flight = true;
        live.record_result(LiveChunkKind::Final { utt_id: 2 }, "ב", 2000, 800, false);
        assert_eq!(live.pace, LivePace::Lagging);
        live.in_flight = true;
        live.record_result(LiveChunkKind::Final { utt_id: 3 }, "ג", 2000, 800, false);
        assert_eq!(live.pace, LivePace::KeepingUp);
        assert_eq!(live.status_label(), "● Live");
    }

    #[test]
    fn pace_tracker_escalates_to_skipping_when_backlog_trimmed() {
        let mut live = LiveSession::new(1, false, None);
        live.in_flight = true;
        for _ in 0..3 {
            live.push_pcm(&speech(RATE * 6));
            live.push_pcm(&silence(PAUSE_SILENCE_SAMPLES + FRAME));
        }
        assert_eq!(live.pace, LivePace::Skipping);
        assert!(live.dropped_chunks >= 1);
        assert!(live.status_label().contains("audio skipped"));
        assert!(
            live.stop_notice()
                .is_some_and(|msg| msg.contains("audio was skipped"))
        );
    }

    #[test]
    fn short_tap_or_breath_does_not_emit_chunk() {
        let mut live = LiveSession::new(1, false, None);
        live.push_pcm(&silence(RATE));
        // 100 ms burst (5 frames) passes onset streak (80 ms) but is below MIN_ACTIVE_SPEECH_SAMPLES (200 ms).
        live.push_pcm(&speech(FRAME * 5));
        live.push_pcm(&silence(PAUSE_SILENCE_SAMPLES + FRAME));
        assert!(live.take_next_chunk().is_none());
    }

    #[test]
    fn steady_room_noise_does_not_trigger_speech() {
        let mut live = LiveSession::new(1, false, None);
        // Steady ~0.007 RMS / 0.010 peak hum (and 0.010 DC bias) must stay silent.
        let hum: Vec<f32> = (0..RATE * 2)
            .map(|i| 0.010 + (i as f32 * 0.08).sin() * 0.010)
            .collect();
        live.push_pcm(&hum);
        assert!(live.take_next_chunk().is_none());
        // Real speech over the same noise still triggers.
        live.push_pcm(&speech(RATE));
        assert!(live.take_next_chunk().is_some());
    }

    #[test]
    fn no_preview_fires_on_trailing_silence() {
        let mut live = LiveSession::new(1, false, None);
        live.push_pcm(&speech(RATE));
        let (_, prev) = live.take_next_chunk().unwrap();
        live.record_result(prev, "שלום", 1000, 150, false);
        // 0.40 s of silence exceeds MIN_PREVIEW_STRIDE (0.35 s) without any new speech.
        live.push_pcm(&silence(RATE * 40 / 100));
        live.push_pcm(&speech(FRAME)); // single 20 ms click during pause also stays ignored
        assert!(live.take_next_chunk().is_none());
    }

    #[test]
    fn isolated_click_during_pause_does_not_reopen_utterance() {
        let mut live = LiveSession::new(1, false, None);
        live.push_pcm(&speech(RATE));
        live.push_pcm(&silence(RATE * 40 / 100));
        // Single 20 ms click/tap during pause must not reset pause detection.
        live.push_pcm(&speech(FRAME));
        live.push_pcm(&silence(RATE * 20 / 100));
        let (chunk, kind) = live.take_next_chunk().expect("final flushed despite click");
        assert_eq!(kind, LiveChunkKind::Final { utt_id: 1 });
        assert!(chunk.len() < RATE * 14 / 10, "len={}", chunk.len());
    }

    #[test]
    fn noise_floor_cap_keeps_normal_speech_audible() {
        // Zero-mean periodic voice-like pulse frame (crest factor ~3) scaled to target_rms.
        let speech_at_rms = |samples: usize, target_rms: f32| -> Vec<f32> {
            let mut out = Vec::with_capacity(samples);
            for f in 0..(samples / FRAME) {
                let mut frame = [0.0f32; FRAME];
                for (i, slot) in frame.iter_mut().enumerate() {
                    let phase = ((f * FRAME + i) % 80) as f32 / 80.0;
                    *slot = if phase < 0.05 {
                        1.0
                    } else if phase < 0.10 {
                        -1.0
                    } else {
                        0.0
                    };
                }
                let (_, cur_rms) = frame_stats(&frame);
                let scale = (target_rms / cur_rms) * (1.0 + 1e-4);
                for s in &mut frame {
                    *s *= scale;
                }
                out.extend_from_slice(&frame);
            }
            out
        };

        // 3 s of steady noise at RMS 0.02, then normal speech at RMS 0.05 -> must emit Final.
        let mut live = LiveSession::new(1, false, None);
        let noise_02: Vec<f32> = (0..RATE * 3)
            .map(|i| (i as f32 * 0.1).sin() * (0.02 * std::f32::consts::SQRT_2))
            .collect();
        live.push_pcm(&noise_02);
        assert!(live.take_next_chunk().is_none());
        assert!(live.noise_rms <= MAX_NOISE_RMS);
        let voice = speech_at_rms(RATE, 0.05);
        live.push_pcm(&voice);
        live.push_pcm(&noise_02[..PAUSE_SILENCE_SAMPLES + FRAME]);
        let (_, kind) = live
            .take_next_chunk()
            .expect("final emitted after 0.02 RMS steady noise");
        assert_eq!(kind, LiveChunkKind::Final { utt_id: 1 });

        // Louder ambient noise (RMS 0.03 square wave, peak 0.03) clamps at MAX_NOISE_RMS (0.02).
        let mut loud = LiveSession::new(2, false, None);
        let noise_03: Vec<f32> = (0..RATE * 10)
            .map(|i| if i % 2 == 0 { 0.03 } else { -0.03 })
            .collect();
        loud.push_pcm(&noise_03);
        assert!((loud.noise_rms - MAX_NOISE_RMS).abs() < 1e-6);
        loud.push_pcm(&voice);
        loud.push_pcm(&noise_03[..PAUSE_SILENCE_SAMPLES + FRAME]);
        let (_, kind) = loud
            .take_next_chunk()
            .expect("final emitted with clamped 0.02 noise floor");
        assert_eq!(kind, LiveChunkKind::Final { utt_id: 1 });
    }
}
