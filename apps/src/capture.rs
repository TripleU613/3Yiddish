//! Feed the terminal's live segmenter continuous mono audio across device callbacks.
use super::live::{LiveChunkKind, LiveSession};
use std::time::Instant;

const RATE: u32 = 16000;
pub(super) struct Capture {
    pub live: LiveSession,
    pub hosted: Option<(std::sync::Arc<three_yiddish_client::Hosted>, bool)>,
    filter: Resampler,
    // Each capture owns its responses. Dropping it discards even a final
    // response that raced cancellation and was already queued.
    pub pending: Option<Pending>,
    pub request: Option<(LiveChunkKind, u64, Instant)>,
}

pub(super) struct Pending {
    pub task: tokio::task::JoinHandle<()>,
    pub reply: tokio::sync::oneshot::Receiver<anyhow::Result<serde_json::Value>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Capture {
    pub fn poll(&mut self) -> Option<anyhow::Result<serde_json::Value>> {
        use tokio::sync::oneshot::error::TryRecvError;
        let result = match self.pending.as_mut()?.reply.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Closed) => Err(anyhow::anyhow!("Live transcription interrupted")),
            Ok(result) => result,
        };
        self.pending = None;
        Some(result)
    }

    pub fn new(rate: u32) -> Self {
        let mut live = LiveSession::new(1, false, None);
        // Allow speech at the very first sample to have the usual pre-roll.
        live.push_pcm(&[0.; 3200]);
        Self {
            live,
            hosted: None,
            filter: Resampler::new(rate),
            pending: None,
            request: None,
        }
    }
    pub fn demo() -> Self {
        let mut capture = Self::new(RATE);
        capture.live.demo = true;
        capture
    }

    pub fn demo_tick(&mut self, now: Instant) -> Option<String> {
        const WORDS: [&str; 12] = [
            "שלום",
            "עליכם,",
            "יעצט",
            "רעדן",
            "מיר",
            "לעבעדיג",
            "אריין",
            "אין",
            "מיקראפאן,",
            "ווארט",
            "ביי",
            "ווארט.",
        ];
        if !self.live.demo || now < self.live.demo_next {
            return None;
        }
        self.live
            .push_demo_text(WORDS[self.live.demo_step % WORDS.len()]);
        self.live.demo_step = self.live.demo_step.wrapping_add(1);
        self.live.demo_next = now + std::time::Duration::from_millis(550);
        Some(self.live.display_text())
    }

    pub fn push(&mut self, samples: &[i16]) {
        self.live.push_pcm(&self.filter.push(samples));
    }
    pub fn finish(&mut self) {
        // Flush filter delay, partial frames and the terminal's pause detector.
        self.push(&[0; 64]);
        self.live.push_pcm(&[0.; 9600]);
    }
    pub fn next(&mut self) -> Option<Vec<f32>> {
        let (samples, kind) = self.live.take_next_chunk()?;
        self.request = Some((kind, samples.len() as u64 / 16, Instant::now()));
        Some(samples)
    }
    pub fn complete(&mut self, text: &str) -> String {
        if let Some((kind, ms, started)) = self.request.take() {
            self.live
                .record_result(kind, text, ms, started.elapsed().as_millis() as u64, false);
        }
        self.live.display_text()
    }
}

// The CLI uses a 63-tap Blackman-windowed sinc before downsampling. Keep
// the filter history and fractional phase between ticks so callbacks never
// introduce gaps or accumulate drift, including on 44.1 kHz devices.
struct Resampler {
    rate: u32,
    phase: u64,
    samples: Vec<f32>,
    kernel: Vec<f32>,
}
impl Resampler {
    fn new(rate: u32) -> Self {
        let mut kernel = vec![1.];
        if rate > RATE {
            let cutoff = 0.95 * RATE as f32 / rate as f32;
            kernel = (-31..=31)
                .map(|n| {
                    let x = n as f32 * std::f32::consts::PI;
                    let sinc = if n == 0 {
                        cutoff
                    } else {
                        (cutoff * x).sin() / x
                    };
                    sinc * (0.42 + 0.5 * (x / 31.).cos() + 0.08 * (2. * x / 31.).cos())
                })
                .collect();
        }
        Self {
            rate,
            phase: 0,
            samples: vec![0.; kernel.len() / 2],
            kernel,
        }
    }
    fn push(&mut self, input: &[i16]) -> Vec<f32> {
        let rate = u64::from(RATE);
        self.samples
            .extend(input.iter().map(|&v| f32::from(v) / 32768.));
        let mut out = Vec::with_capacity(input.len() * RATE as usize / self.rate as usize + 1);
        let width = self.kernel.len();
        loop {
            let i = (self.phase / rate) as usize;
            let frac = (self.phase % rate) as f32 / RATE as f32;
            if i + width + usize::from(frac > 0.) > self.samples.len() {
                break;
            }
            let sample = |at: usize| {
                self.samples[at..]
                    .iter()
                    .zip(&self.kernel)
                    .map(|(s, c)| s * c)
                    .sum::<f32>()
            };
            let a = sample(i);
            out.push(if frac == 0. {
                a
            } else {
                a + (sample(i + 1) - a) * frac
            });
            self.phase += u64::from(self.rate);
        }
        let used = ((self.phase / rate) as usize).min(self.samples.len());
        self.samples.drain(..used);
        self.phase -= used as u64 * rate;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_callback_boundaries_do_not_change_pcm() {
        for rate in [8000, 16000, 44100, 48000] {
            let signal: Vec<_> = (0..rate)
                .map(|i| ((i as f32 * 0.08).sin() * 6000.) as i16)
                .collect();
            let mut filter = Resampler::new(rate);
            let actual: Vec<_> = signal
                .chunks(173)
                .flat_map(|part| filter.push(part))
                .collect();
            assert_eq!(actual, Resampler::new(rate).push(&signal));
            assert!(actual.len().abs_diff(16000) < 20);
        }
    }

    #[test]
    fn stopping_during_preview_drains_the_last_phrase_once() {
        let mut c = Capture::new(48000);
        let tone: Vec<_> = (0..24000)
            .map(|i| ((i as f32 * 0.08).sin() * 6000.) as i16)
            .collect();
        c.push(&tone);
        assert!(c.next().is_some());
        c.push(&tone);
        c.finish();
        assert!(c.next().is_none());
        c.complete("אַ");
        assert!(c.next().is_some());
        assert_eq!(c.complete("אַ גוטן"), "אַ גוטן");
        assert!(c.next().is_none());
    }
}
