//! Microphone and speaker. Computers: rodio/cpal directly, no ffmpeg or ffplay needed.
//! Android (Termux): through the Termux:API add-on, since a terminal app cannot open the
//! phone's audio devices itself.

/// The longest single recording, matching the phone's limit.
pub const MAX_SECONDS: u32 = 120;

#[cfg(not(target_os = "android"))]
pub use native::*;
#[cfg(target_os = "android")]
pub use termux::*;

#[cfg(not(target_os = "android"))]
mod native {
    use anyhow::{Context, Result, bail};
    use std::{
        path::Path,
        sync::{Arc, Mutex, OnceLock},
        time::{Duration, Instant},
    };

    use super::MAX_SECONDS;
    /// The longest to wait after Stop for audio still on its way from the system.
    const MAX_WAIT_MS: u64 = 2500;
    /// How much sound from just before a take began is kept as its start.
    const LEAD_MS: usize = 200;

    /// The microphone's loudness is known while recording (for the live wave).
    pub const LIVE_LEVEL: bool = true;
    /// Live continuous PCM draining is supported directly from the microphone stream.
    pub const LIVE_CAPTURE: bool = true;
    /// Playback can pause where it is and jump to another moment.
    pub const SEEKS: bool = true;

    /// The microphone, opened once and kept open while the app runs, so a take starts the
    /// instant it is asked for (opening a device takes from a blink to more than a second,
    /// and whatever is said meanwhile would be lost). What it hears outside a take is thrown
    /// away at once, but for the last moment, which becomes the start of the next take.
    struct Mic {
        tape: Mutex<Tape>,
        /// Set once the device is open: its sample rate and channels.
        format: OnceLock<(u32, u16)>,
        /// Why it could not be opened, or that it stopped working.
        failure: Mutex<Option<String>>,
    }

    #[derive(Default)]
    struct Tape {
        data: Vec<f32>,
        /// Peak amplitude of the most recent microphone callback, kept across live drains.
        recent_peak: f32,
        /// A take is being recorded: keep everything.
        keeping: bool,
        /// When sound last arrived, and the longest wait between two arrivals lately.
        last: Option<Instant>,
        gap: Duration,
    }

    static MIC: Mutex<Option<Arc<Mic>>> = Mutex::new(None);

    /// Open the microphone now, in the background, so the first take starts at once too.
    /// Does nothing when it is already open (or opening).
    pub fn warm() {
        mic();
    }

    /// Close the microphone; the next take opens it again. Only between takes.
    pub fn rest() {
        let mut slot = MIC.lock().expect("microphone mutex poisoned");
        if let Some(mic) = slot.take()
            && let Ok(mut failure) = mic.failure.lock()
        {
            // The stream's thread ends when it sees this, and the stream closes with it.
            failure.get_or_insert("The microphone was closed while idle".into());
        }
    }

    fn mic() -> Arc<Mic> {
        let mut slot = MIC.lock().expect("microphone mutex poisoned");
        if let Some(mic) = slot.as_ref()
            && mic.failure.lock().is_ok_and(|f| f.is_none())
        {
            return mic.clone();
        }
        let mic = Arc::new(Mic {
            tape: Mutex::new(Tape::default()),
            format: OnceLock::new(),
            failure: Mutex::new(None),
        });
        *slot = Some(mic.clone());
        let own = mic.clone();
        // The stream lives on its own thread for as long as it works.
        std::thread::spawn(move || {
            let fail = |why: String| {
                if let Ok(mut failure) = own.failure.lock() {
                    failure.get_or_insert(why);
                }
            };
            match open_input(own.clone()) {
                Ok((_stream, rate, channels)) => {
                    let _ = own.format.set((rate, channels));
                    while own.failure.lock().is_ok_and(|f| f.is_none()) {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
                Err(e) => fail(e.to_string()),
            }
        });
        mic
    }

    impl Mic {
        fn failed(&self) -> Option<String> {
            self.failure.lock().ok().and_then(|f| f.clone())
        }
        /// Sound from the device: kept for the take, or only its last moment.
        fn hear(&self, data: &mut dyn Iterator<Item = f32>) {
            let Ok(mut tape) = self.tape.lock() else {
                return;
            };
            let start = tape.data.len();
            tape.data.extend(data);
            tape.recent_peak = tape.data[start..]
                .iter()
                .fold(0.0f32, |peak, v| peak.max(v.abs()));
            let now = Instant::now();
            if let Some(last) = tape.last {
                // Forgets slowly, so one late arrival does not rule for long.
                tape.gap = (tape.gap * 9 / 10).max(now - last);
            }
            tape.last = Some(now);
            let (rate, channels) = self.format.get().copied().unwrap_or((48_000, 2));
            let most = if tape.keeping {
                (rate * MAX_SECONDS) as usize * channels as usize
            } else {
                (rate as usize * channels as usize * LEAD_MS / 1000) / channels as usize
                    * channels as usize
            };
            if !tape.keeping && tape.data.len() > most {
                let extra = tape.data.len() - most;
                tape.data.drain(..extra);
            } else if tape.data.len() > most {
                tape.data.truncate(most);
            }
        }
    }

    pub struct Recorder {
        mic: Arc<Mic>,
        /// The microphone was not open yet when this take began (it pops as it switches on).
        cold: bool,
        /// How many initial 16 kHz samples still need to be trimmed to hide a cold-mic pop.
        cold_skip: usize,
        done: bool,
    }

    impl Recorder {
        /// Start recording and wait until the microphone is open. Errors (no mic, no
        /// permission) come back here, not at stop.
        pub fn start() -> Result<Self> {
            let mut recorder = Self::start_now();
            let give_up = Instant::now() + Duration::from_secs(5);
            while recorder.mic.format.get().is_none() {
                if let Some(why) = recorder.failed() {
                    bail!(why);
                }
                if Instant::now() > give_up {
                    bail!("Cannot open the microphone");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(recorder)
        }

        /// Start recording at once, never waiting for the device. With the microphone
        /// already open (see `warm`) the take begins a moment before now, so not even the
        /// first sound is lost. Ask `failed()` later.
        pub fn start_now() -> Self {
            let mic = mic();
            let cold = mic.format.get().is_none();
            if let Ok(mut tape) = mic.tape.lock() {
                tape.keeping = true;
            }
            Self {
                mic,
                cold,
                cold_skip: if cold { 16_000 * 12 / 100 } else { 0 },
                done: false,
            }
        }

        /// Why the microphone could not be opened, once that is known.
        pub fn failed(&mut self) -> Option<String> {
            self.mic.failed()
        }

        /// How loud the microphone is right now, 0 to 1 (the peak of the last moment).
        pub fn level(&self) -> f32 {
            self.mic.tape.lock().map_or(0.0, |t| {
                let tail = t.data[t.data.len().saturating_sub(2400)..]
                    .iter()
                    .fold(0.0f32, |peak, v| peak.max(v.abs()));
                tail.max(t.recent_peak)
            })
        }

        /// Drain newly arrived audio as 16 kHz mono samples while keeping the stream active
        /// (used by Live mode so continuous capture never hits `MAX_SECONDS`).
        pub fn drain_pcm(&mut self) -> Result<Vec<f32>> {
            if let Some(why) = self.mic.failed() {
                bail!(why);
            }
            let Some((rate, channels)) = self.mic.format.get().copied() else {
                return Ok(Vec::new());
            };
            let ch = usize::from(channels.max(1));
            let samples: Vec<f32> = {
                let mut tape = self.mic.tape.lock().expect("audio tape mutex poisoned");
                let usable = (tape.data.len() / ch) * ch;
                if usable == 0 {
                    return Ok(Vec::new());
                }
                tape.data.drain(..usable).collect()
            };
            let mono: Vec<f32> = samples
                .chunks_exact(ch)
                .map(|f| f.iter().sum::<f32>() / ch as f32)
                .collect();
            let mut pcm = crate::asr::resample(&mono, rate);
            if self.cold_skip > 0 {
                let drop_n = self.cold_skip.min(pcm.len());
                pcm.drain(..drop_n);
                self.cold_skip -= drop_n;
            }
            Ok(pcm)
        }

        /// True once the recording hit its time limit by itself.
        pub fn finished(&self) -> bool {
            let Some((rate, channels)) = self.mic.format.get().copied() else {
                return false;
            };
            self.mic
                .tape
                .lock()
                .is_ok_and(|t| t.data.len() >= (rate * MAX_SECONDS) as usize * channels as usize)
        }

        /// Stop and return 16 kHz mono samples. Sound reaches the app a little late, in
        /// portions, so the last words are still on their way at Stop: wait for the portions
        /// that hold them (a blink, normally), never for a fixed time.
        pub fn stop(mut self) -> Result<Vec<f32>> {
            let stopped = Instant::now();
            let arrived = |after: Instant| {
                self.mic
                    .tape
                    .lock()
                    .is_ok_and(|t| t.last.is_some_and(|last| last > after))
            };
            let gap = self.mic.tape.lock().map_or(Duration::ZERO, |t| t.gap);
            let through = stopped + (gap * 2).max(Duration::from_millis(80));
            let give_up = stopped + Duration::from_millis(MAX_WAIT_MS);
            while !arrived(through) && Instant::now() < give_up && self.mic.failed().is_none() {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.done = true;
            let samples = {
                let mut tape = self.mic.tape.lock().expect("audio tape mutex poisoned");
                tape.keeping = false;
                std::mem::take(&mut tape.data)
            };
            let Some((rate, channels)) = self.mic.format.get().copied() else {
                bail!(
                    self.mic
                        .failed()
                        .unwrap_or_else(|| "Cannot open the microphone".into())
                );
            };
            let ch = channels.max(1) as usize;
            let mono: Vec<f32> = samples
                .chunks(ch)
                .map(|f| f.iter().sum::<f32>() / ch as f32)
                .collect();
            Ok(declick(crate::asr::resample(&mono, rate), self.cold))
        }
    }

    /// Ease the take in and out, so there is no click at either end. A microphone that was
    /// only just switched on pops: then that first instant is dropped too.
    fn declick(mut pcm: Vec<f32>, cold: bool) -> Vec<f32> {
        const SKIP: usize = 16_000 * 12 / 100; // the first 0.12 s
        const FADE: usize = 16_000 / 100; // 10 ms
        if cold && pcm.len() > SKIP * 4 {
            pcm.drain(..SKIP);
        }
        let fade = FADE.min(pcm.len() / 2);
        let n = pcm.len();
        for i in 0..fade {
            let gain = i as f32 / fade as f32;
            pcm[i] *= gain;
            pcm[n - 1 - i] *= gain;
        }
        pcm
    }

    impl Drop for Recorder {
        fn drop(&mut self) {
            // Dropped without `stop`: the take is let go.
            if !self.done
                && let Ok(mut tape) = self.mic.tape.lock()
            {
                tape.keeping = false;
                tape.data.clear();
            }
        }
    }

    /// Plays one file on the PC speakers. WAV/MP3/FLAC/OGG/M4A play natively; anything else
    /// (old WebM/Opus phone recordings) falls back to ffplay when it is installed.
    pub enum Playback {
        /// The output, the player and the length in seconds.
        Native(
            #[allow(dead_code)] rodio::MixerDeviceSink,
            rodio::Player,
            f32,
        ),
        External(std::process::Child),
    }

    impl Playback {
        pub fn start(path: &Path) -> Result<Self> {
            match std::fs::read(path)
                .map_err(anyhow::Error::from)
                .and_then(crate::asr::decode)
            {
                Ok(pcm) => {
                    let seconds = pcm.len() as f32 / 16_000.0;
                    let mut sink = rodio::DeviceSinkBuilder::open_default_sink()
                        .context("No speaker available")?;
                    // Stopping is normal here; the library's warning would land on the screen.
                    sink.log_on_drop(false);
                    let player = rodio::Player::connect_new(sink.mixer());
                    player.append(rodio::buffer::SamplesBuffer::new(
                        std::num::NonZero::new(1).unwrap(),
                        std::num::NonZero::new(16_000).unwrap(),
                        pcm,
                    ));
                    Ok(Self::Native(sink, player, seconds))
                }
                Err(_) => Ok(Self::External(
                    std::process::Command::new("ffplay")
                        .args(["-nodisp", "-autoexit", "-loglevel", "error", "-i"])
                        .arg(path)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                        .context("This recording's format needs ffplay to play")?,
                )),
            }
        }

        /// The length in seconds, when known.
        pub fn seconds(&self) -> Option<f32> {
            match self {
                Self::Native(_, _, seconds) => Some(*seconds),
                Self::External(_) => None,
            }
        }

        pub fn set_paused(&self, paused: bool) {
            if let Self::Native(_, player, _) = self {
                if paused {
                    player.pause();
                } else {
                    player.play();
                }
            }
        }

        /// Jump to `seconds` from the start.
        pub fn seek(&self, seconds: f32) {
            if let Self::Native(_, player, _) = self {
                let _ = player.try_seek(std::time::Duration::from_secs_f32(seconds.max(0.0)));
            }
        }

        /// True when playback has ended.
        pub fn done(&mut self) -> bool {
            match self {
                Self::Native(_, player, _) => player.empty(),
                Self::External(child) => child.try_wait().ok().flatten().is_some(),
            }
        }

        pub fn stop(&mut self) {
            match self {
                Self::Native(_, player, _) => player.stop(),
                Self::External(child) => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }

    impl Drop for Playback {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// The microphone: on Linux through PulseAudio/PipeWire (ALSA's "default" capture is often
    /// unavailable there), skipping speaker monitors; elsewhere the system default input.
    fn open_input(mic: Arc<Mic>) -> Result<(rodio::cpal::Stream, u32, u16)> {
        use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let name = |d: &rodio::cpal::Device| {
            d.description()
                .map(|x| x.name().to_string())
                .unwrap_or_default()
        };
        #[cfg(target_os = "linux")]
        let host = rodio::cpal::host_from_id(rodio::cpal::HostId::PulseAudio)
            .unwrap_or_else(|_| rodio::cpal::default_host());
        #[cfg(not(target_os = "linux"))]
        let host = rodio::cpal::default_host();
        let monitor = |d: &rodio::cpal::Device| name(d).starts_with("Monitor of");
        let device = host
            .default_input_device()
            .filter(|d| !monitor(d))
            .or_else(|| host.input_devices().ok()?.find(|d| !monitor(d)))
            .context(
                "No microphone found. Plug one in (or check your sound settings) and try again.",
            )?;
        let config = device
            .default_input_config()
            .context("The microphone has no usable settings")?;
        let (rate, channels) = (config.sample_rate(), config.channels());
        // Sound in small portions (20 ms): the system's own choice can be a second or more
        // each, and then every take would end that much late. Where the device refuses that
        // size, its own choice it is.
        let frames = match config.buffer_size() {
            rodio::cpal::SupportedBufferSize::Range { min, max } => (rate / 50).clamp(*min, *max),
            rodio::cpal::SupportedBufferSize::Unknown => rate / 50,
        };
        let small = rodio::cpal::StreamConfig {
            buffer_size: rodio::cpal::BufferSize::Fixed(frames),
            ..config.config()
        };
        let stream = listen(&device, &config, &small, &mic)
            .or_else(|_| listen(&device, &config, &config.config(), &mic))
            .with_context(|| format!("Cannot open the microphone {}", name(&device)))?;
        stream.play()?;
        Ok((stream, rate, channels))
    }

    /// An input stream that feeds the microphone's tape, whatever the device's sample type.
    fn listen(
        device: &rodio::cpal::Device,
        config: &rodio::cpal::SupportedStreamConfig,
        cfg: &rodio::cpal::StreamConfig,
        mic: &Arc<Mic>,
    ) -> Result<rodio::cpal::Stream> {
        use rodio::cpal::SampleFormat as F;
        let (ears, broken) = (mic.clone(), mic.clone());
        let push = move |data: &mut dyn Iterator<Item = f32>| ears.hear(data);
        // The device went away (unplugged, switched off): the next take opens it afresh.
        let lost = move || {
            if let Ok(mut failure) = broken.failure.lock() {
                failure.get_or_insert("The microphone stopped working. Try again.".into());
            }
        };
        match config.sample_format() {
            F::F32 => build::<f32>(device, cfg, push, lost),
            F::F64 => build::<f64>(device, cfg, push, lost),
            F::I8 => build::<i8>(device, cfg, push, lost),
            F::I16 => build::<i16>(device, cfg, push, lost),
            F::I32 => build::<i32>(device, cfg, push, lost),
            F::I64 => build::<i64>(device, cfg, push, lost),
            F::U8 => build::<u8>(device, cfg, push, lost),
            F::U16 => build::<u16>(device, cfg, push, lost),
            F::U32 => build::<u32>(device, cfg, push, lost),
            F::U64 => build::<u64>(device, cfg, push, lost),
            other => bail!("Unsupported microphone format {other:?}"),
        }
    }

    /// Open an input stream for any sample type, converting every sample to f32.
    fn build<T>(
        device: &rodio::cpal::Device,
        config: &rodio::cpal::StreamConfig,
        push: impl Fn(&mut dyn Iterator<Item = f32>) + Send + 'static,
        lost: impl Fn() + Send + 'static,
    ) -> Result<rodio::cpal::Stream>
    where
        T: rodio::cpal::SizedSample,
        f32: rodio::cpal::FromSample<T>,
    {
        use rodio::cpal::traits::DeviceTrait;
        Ok(device.build_input_stream(
            *config,
            move |d: &[T], _| push(&mut d.iter().map(|s| s.to_sample::<f32>())),
            // A dropped buffer is not worth stopping for; a device that is gone is.
            move |error| {
                if matches!(error.kind(), rodio::cpal::ErrorKind::DeviceNotAvailable) {
                    lost()
                }
            },
            None,
        )?)
    }
}

#[cfg(target_os = "android")]
mod termux {
    use super::MAX_SECONDS;
    use anyhow::{Context, Result, bail};
    use std::{
        path::{Path, PathBuf},
        process::{Child, Command, Stdio},
        sync::{Arc, Mutex},
        thread::JoinHandle,
        time::{Duration, Instant},
    };

    /// The commands are missing: the `termux-api` package is not installed.
    pub const NEEDS_PACKAGE: &str = "Run: pkg install termux-api";
    /// The commands are there but nobody answers them: the Termux:API app is not installed.
    pub const NEEDS_APP: &str = "Install the Termux:API app first.";
    const NEEDS_MICROPHONE: &str = "Allow the microphone, then tap again.";
    /// The phone's recorder says nothing about loudness until the take is finished.
    pub const LIVE_LEVEL: bool = false;
    /// Live continuous PCM draining is not supported via `termux-microphone-record`.
    pub const LIVE_CAPTURE: bool = false;
    /// The phone's player only plays a file from its start.
    pub const SEEKS: bool = false;

    /// Run one Termux:API command and return what it printed. Without the Termux:API app
    /// these commands wait forever, so each gets `seconds` and is then stopped. Never call
    /// this from the thread that draws the screen.
    pub fn termux(
        program: &str,
        args: &[&str],
        input: Option<&str>,
        seconds: u64,
    ) -> Result<String> {
        use std::io::{Read, Write};
        use std::os::unix::process::CommandExt;
        let mut child = Command::new(program)
            .args(args)
            // Its own process group: the command is a script that starts a helper, and the
            // helper is the one left waiting, so giving up has to stop both.
            .process_group(0)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context(NEEDS_PACKAGE)?;
        if let (Some(text), Some(mut pipe)) = (input, child.stdin.take()) {
            let _ = pipe.write_all(text.as_bytes());
        }
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(40));
                }
                _ => {
                    if let Ok(pgid) = libc::pid_t::try_from(child.id())
                        && pgid > 0
                    {
                        // SAFETY: `pgid > 0` signals only the child's own process group created above.
                        unsafe { libc::kill(-pgid, libc::SIGKILL) };
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!(NEEDS_APP);
                }
            }
        }
        let mut said = String::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_string(&mut said);
        }
        Ok(said)
    }

    /// What a Termux:API command's answer means when it is an error.
    fn refusal(said: &str) -> Option<&'static str> {
        let said = said.to_lowercase();
        if said.contains("permission") || said.contains("denied") {
            Some(NEEDS_MICROPHONE)
        } else if said.contains("error") {
            Some("The microphone did not start.")
        } else {
            None
        }
    }

    fn begin(path: &Path) -> Result<()> {
        let limit = MAX_SECONDS.to_string();
        let file = path.to_string_lossy();
        let args = ["-e", "aac", "-l", limit.as_str(), "-f", &*file];
        // A phone that has put the Termux:API app to sleep takes a moment to wake it.
        let started = termux("termux-microphone-record", &args, None, 6);
        if started.is_err() {
            // Should the answer only have been late, nothing is left recording.
            let _ = termux("termux-microphone-record", &["-q"], None, 2);
        }
        let mut said = started?;
        if said.to_lowercase().contains("already") {
            // A take left running by an earlier crash: end it and start over.
            let _ = termux("termux-microphone-record", &["-q"], None, 5);
            said = termux("termux-microphone-record", &args, None, 6)?;
        }
        match refusal(&said) {
            Some(why) => bail!(why),
            None => Ok(()),
        }
    }

    /// Nothing to open ahead of time: the phone's recorder starts when asked.
    pub fn warm() {}

    /// Nothing is held open between takes.
    pub fn rest() {}

    pub struct Recorder {
        path: PathBuf,
        started: Instant,
        failure: Arc<Mutex<Option<String>>>,
        /// Asking the phone to start, on its own thread so the screen never waits for it.
        starting: Option<JoinHandle<()>>,
    }

    impl Recorder {
        /// Start without waiting: the screen flips to recording at once. Ask `failed()` later.
        pub fn start_now() -> Self {
            let failure = Arc::new(Mutex::new(None));
            let path = std::path::absolute(format!("state/.take-{}.m4a", uuid::Uuid::new_v4()))
                .unwrap_or_default();
            let (told, file) = (failure.clone(), path.clone());
            let starting = std::thread::spawn(move || {
                if let Err(error) = begin(&file)
                    && let Ok(mut slot) = told.lock()
                {
                    *slot = Some(error.to_string());
                }
            });
            Self {
                path,
                started: Instant::now(),
                failure,
                starting: Some(starting),
            }
        }

        pub fn failed(&mut self) -> Option<String> {
            self.failure
                .lock()
                .expect("recorder failure mutex poisoned")
                .clone()
        }

        /// Start and wait for the phone's answer.
        pub fn start() -> Result<Self> {
            let mut recorder = Self::start_now();
            if let Some(thread) = recorder.starting.take() {
                let _ = thread.join();
            }
            match recorder.failed() {
                Some(why) => bail!(why),
                None => Ok(recorder),
            }
        }

        /// No live level from the phone's recorder.
        pub fn level(&self) -> f32 {
            0.0
        }

        #[allow(dead_code)]
        pub fn drain_pcm(&mut self) -> Result<Vec<f32>> {
            bail!("Live transcription requires a desktop microphone");
        }

        pub fn finished(&self) -> bool {
            self.started.elapsed().as_secs() >= MAX_SECONDS as u64
        }

        /// End the take and decode it. Waits for the phone, so call it off the screen thread.
        pub fn stop(mut self) -> Result<Vec<f32>> {
            if let Some(thread) = self.starting.take() {
                let _ = thread.join();
            }
            if let Some(why) = self.failed() {
                bail!(why);
            }
            termux("termux-microphone-record", &["-q"], None, 5)?;
            // The recorder closes the file a moment after it is told to stop.
            let mut heard = None;
            for _ in 0..25 {
                std::thread::sleep(Duration::from_millis(120));
                if let Ok(bytes) = std::fs::read(&self.path)
                    && !bytes.is_empty()
                    && let Ok(pcm) = crate::asr::decode(bytes)
                    && !pcm.is_empty()
                {
                    heard = Some(pcm);
                    break;
                }
            }
            let _ = std::fs::remove_file(&self.path);
            // Nothing more to stop when this is dropped.
            self.path = PathBuf::new();
            heard.context("The recording came back empty; try again.")
        }
    }

    impl Drop for Recorder {
        fn drop(&mut self) {
            // Dropped without `stop` (the app is closing, or the start failed): end the take
            // in the background, never on the screen thread.
            let failed = self.failure.lock().is_ok_and(|f| f.is_some());
            if self.path.as_os_str().is_empty() || failed {
                return;
            }
            let (starting, path) = (self.starting.take(), self.path.clone());
            std::thread::spawn(move || {
                if let Some(thread) = starting {
                    let _ = thread.join();
                }
                let _ = termux("termux-microphone-record", &["-q"], None, 5);
                let _ = std::fs::remove_file(path);
            });
        }
    }

    /// Plays through the `play-audio` package (pkg install play-audio). It can only play a
    /// file from its start: pausing stops it, and going on starts it over.
    pub struct Playback {
        path: PathBuf,
        /// None while paused.
        player: Mutex<Option<Child>>,
    }

    fn play(path: &Path) -> Result<Child> {
        Command::new("play-audio")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("To listen back, run: pkg install play-audio")
    }

    impl Playback {
        pub fn start(path: &Path) -> Result<Self> {
            Ok(Self {
                path: path.to_owned(),
                player: Mutex::new(Some(play(path)?)),
            })
        }
        pub fn seconds(&self) -> Option<f32> {
            None
        }
        pub fn set_paused(&self, paused: bool) {
            let mut player = self.player.lock().expect("playback mutex poisoned");
            if paused {
                if let Some(mut child) = player.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            } else if player.is_none() {
                *player = play(&self.path).ok();
            }
        }
        pub fn seek(&self, _seconds: f32) {}
        pub fn done(&mut self) -> bool {
            // Paused is not finished.
            match self
                .player
                .lock()
                .expect("playback mutex poisoned")
                .as_mut()
            {
                Some(child) => child.try_wait().ok().flatten().is_some(),
                None => false,
            }
        }
        pub fn stop(&mut self) {
            let Ok(mut player) = self.player.lock() else {
                return;
            };
            if let Some(mut child) = player.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    impl Drop for Playback {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    /// Run by hand (`cargo test mic_timing -- --ignored --nocapture`): needs a microphone.
    #[test]
    #[ignore]
    fn mic_timing() {
        let at = std::time::Instant::now();
        let cold = super::Recorder::start().unwrap();
        println!("microphone open after {:?}", at.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let at = std::time::Instant::now();
        let pcm = cold.stop().unwrap();
        println!(
            "cold take: stop took {:?}, {:.2} s of sound",
            at.elapsed(),
            pcm.len() as f32 / 16_000.0
        );
        std::thread::sleep(std::time::Duration::from_millis(700));
        for _ in 0..3 {
            let at = std::time::Instant::now();
            let warm = super::Recorder::start_now();
            let began = at.elapsed();
            std::thread::sleep(std::time::Duration::from_millis(1000));
            let at = std::time::Instant::now();
            let pcm = warm.stop().unwrap();
            println!(
                "warm take: start took {began:?}, stop took {:?}, {:.2} s of sound for 1.00 s held",
                at.elapsed(),
                pcm.len() as f32 / 16_000.0
            );
        }
    }
}
