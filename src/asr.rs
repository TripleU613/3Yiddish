//! In-process Transcribe: whisper.cpp (via whisper-rs) with Silero VAD, plus audio decoding.
//! Replaces the Python speech worker; settings match the app's benchmarked ones
//! (language yi, beam 5, VAD on, no conditioning on previous text).
use anyhow::{Context, Result, bail};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const RATE: u32 = 16_000;

/// Where the speech model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compute {
    Gpu,
    Cpu,
}

impl Compute {
    /// The word used in `state/compute`, `$THREE_YIDDISH_COMPUTE` and the service's JSON.
    pub fn name(self) -> &'static str {
        match self {
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        match word.trim() {
            "gpu" => Some(Self::Gpu),
            "cpu" => Some(Self::Cpu),
            _ => None,
        }
    }

    /// Plain words for people (`3yiddish model status`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Gpu if cfg!(target_os = "macos") => "GPU (Metal)",
            Self::Gpu if cfg!(feature = "cuda") => "GPU (CUDA)",
            Self::Gpu if cfg!(feature = "hipblas") => "GPU (ROCm)",
            Self::Gpu => "GPU (Vulkan)",
            Self::Cpu => "CPU",
        }
    }
}

/// Whether this binary can use a GPU at all: Vulkan, CUDA, ROCm builds, and every macOS build (Metal).
pub fn gpu_built() -> bool {
    cfg!(feature = "vulkan")
        || cfg!(feature = "cuda")
        || cfg!(feature = "hipblas")
        || cfg!(target_os = "macos")
}

// The device list of ggml, the library under whisper.cpp (linked in with it).
unsafe extern "C" {
    fn ggml_backend_dev_count() -> usize;
    fn ggml_backend_dev_get(index: usize) -> *mut std::ffi::c_void;
    fn ggml_backend_dev_type(device: *mut std::ffi::c_void) -> std::ffi::c_int;
    fn ggml_backend_dev_description(device: *mut std::ffi::c_void) -> *const std::ffi::c_char;
    fn ggml_backend_dev_memory(device: *mut std::ffi::c_void, free: *mut usize, total: *mut usize);
}

/// The GPUs ggml can run on, in whisper.cpp's own numbering: (separate card, name, free
/// memory in bytes).
fn gpu_list() -> Vec<(bool, String, usize)> {
    whisper_rs::install_logging_hooks(); // keep the driver's start-up lines off the screen
    // SAFETY: plain queries of ggml's own device list; every index is below its count, and
    // the description is a string ggml owns for the whole run.
    unsafe {
        (0..ggml_backend_dev_count())
            .map(|i| ggml_backend_dev_get(i))
            .filter(|&dev| matches!(ggml_backend_dev_type(dev), 1 | 2))
            .map(|dev| {
                let name = ggml_backend_dev_description(dev);
                let name = if name.is_null() {
                    String::new()
                } else {
                    std::ffi::CStr::from_ptr(name)
                        .to_string_lossy()
                        .into_owned()
                };
                let (mut free, mut total) = (0usize, 0usize);
                ggml_backend_dev_memory(dev, &mut free, &mut total);
                (ggml_backend_dev_type(dev) == 1, name, free)
            })
            .collect()
    }
}

/// Which GPU to run on, as whisper.cpp numbers them: a separate card before one built into
/// the processor (a laptop often has both, and the built-in one comes first and can be too
/// small for the model), and among equals the one with the most free memory.
fn pick_gpu(list: &[(bool, String, usize)]) -> Option<usize> {
    (0..list.len()).max_by_key(|&i| (separate_card(&list[i]), list[i].2, std::cmp::Reverse(i)))
}

/// A card of its own. Some drivers do not say, so the name decides for the known built-in
/// families.
fn separate_card(gpu: &(bool, String, usize)) -> bool {
    let name = gpu.1.to_lowercase();
    let built_in =
        name.contains("intel") && !name.contains("arc(tm) a") && !name.contains("arc(tm) b")
            || name.contains("llvmpipe");
    gpu.0 && !built_in
}

/// Which GPU index to pick among `ggml`'s discovered GPU devices.
pub(crate) fn pick_gpu_index() -> Option<i32> {
    pick_gpu(&gpu_list()).and_then(|i| i32::try_from(i).ok())
}

/// The GPU the app would use, by name (for `3yiddish model status`).
pub fn gpu_name() -> Option<String> {
    let list = gpu_list();
    pick_gpu(&list).map(|i| list[i].1.clone())
}

/// How many GPUs (separate or built into the processor) ggml can run on.
fn gpu_devices() -> usize {
    gpu_list().len()
}

/// Whether the GPU can really be used: this binary has GPU support and the computer has a
/// GPU it can reach. whisper.cpp quietly runs on the CPU when asked for a GPU that is not
/// there, so the app looks first (once per run).
pub fn gpu_usable() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| gpu_built() && gpu_devices() > 0)
}

/// The choice order: the environment (one run), then the saved choice, then automatic (GPU
/// when there is one). Unknown words are skipped, and GPU is never picked without one.
fn resolve(env: Option<&str>, file: Option<&str>, gpu: bool) -> Compute {
    match env
        .and_then(Compute::parse)
        .or_else(|| file.and_then(Compute::parse))
    {
        Some(Compute::Cpu) => Compute::Cpu,
        _ if gpu => Compute::Gpu,
        _ => Compute::Cpu,
    }
}

/// What to run on: `$THREE_YIDDISH_COMPUTE`, else the choice saved in `state/compute`, else
/// the GPU when it can be used. Call it from the app's home folder.
pub fn preferred() -> Compute {
    preferred_at(&crate::paths::compute())
}

/// `preferred` for a choice file somewhere else (commands that do not enter the home folder).
pub fn preferred_at(file: &Path) -> Compute {
    resolve(
        std::env::var("THREE_YIDDISH_COMPUTE").ok().as_deref(),
        std::fs::read_to_string(file).ok().as_deref(),
        gpu_usable(),
    )
}

/// Save the user's choice for later runs.
pub fn remember(compute: Compute) -> Result<()> {
    remember_at(&crate::paths::compute(), compute)
}

/// `remember` for a choice file somewhere else. The file is swapped in whole, so a reader
/// never sees half a word.
pub fn remember_at(file: &Path, compute: Compute) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = file.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = options.open(&tmp)?;
    out.write_all(compute.name().as_bytes())?;
    out.sync_all()?;
    std::fs::rename(tmp, file)?;
    Ok(())
}

/// How one model wants to be run (from its `model.json`; see `model::settings`).
#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// Write plain text, without time marks (for a model trained that way).
    pub plain_text: bool,
    /// How hard the word check pushes; 0 is off.
    pub word_weight: f32,
    /// The word list for the word check.
    pub words: Option<PathBuf>,
    /// Stop a phrase from being written a third time in a row.
    pub loop_guard: bool,
    /// The model is an Omnilingual one (ONNX) rather than a Whisper one; `letters` is its
    /// letter table.
    pub omnilingual: bool,
    pub letters: Option<PathBuf>,
    /// The model is a Frontier 7B Wav2Vec2-Llama GGUF checkpoint.
    pub frontier: bool,
}

impl Settings {
    /// The model's own settings, with the environment on top (for checks):
    /// `THREE_YIDDISH_TIMESTAMPS=0|1`, `THREE_YIDDISH_WORDS=<file>`,
    /// `THREE_YIDDISH_WORD_WEIGHT=<number>`, `THREE_YIDDISH_LOOP_GUARD=0|1`.
    fn with_env(mut self) -> Self {
        let var = |name: &str| std::env::var(name).ok();
        if let Some(v) = var("THREE_YIDDISH_TIMESTAMPS") {
            self.plain_text = v == "0";
        }
        if let Some(v) = var("THREE_YIDDISH_WORDS") {
            self.words = Some(PathBuf::from(v));
        }
        if let Some(v) = var("THREE_YIDDISH_WORD_WEIGHT").and_then(|v| v.parse().ok()) {
            self.word_weight = v;
        }
        if let Some(v) = var("THREE_YIDDISH_LOOP_GUARD") {
            self.loop_guard = v != "0";
        }
        self
    }
}

/// Cached Silero VAD detector shared across all transcription engines.
struct Vad(Mutex<whisper_rs::WhisperVadContext>);

impl Vad {
    fn load(path: &Path) -> Option<Self> {
        let vad_str = path.to_str()?;
        let mut params = whisper_rs::WhisperVadContextParams::new();
        params.set_n_threads(threads());
        params.set_use_gpu(false);
        whisper_rs::WhisperVadContext::new(vad_str, params)
            .ok()
            .map(|ctx| Self(Mutex::new(ctx)))
    }

    fn has_speech(&self, pcm: &[f32]) -> bool {
        let Ok(mut detector) = self.0.lock() else {
            return true;
        };
        let mut params = whisper_rs::WhisperVadParams::new();
        params.set_threshold(0.5);
        params.set_min_speech_duration(200);
        params.set_min_silence_duration(100);
        match detector.segments_from_samples(params, pcm) {
            Ok(segments) => segments.num_segments() > 0,
            Err(_) => true,
        }
    }
}

/// The loaded Transcribe model, whichever kind it is, paired with optional Silero VAD.
pub struct Engine {
    kind: Kind,
    vad: Option<Vad>,
}

enum Kind {
    Whisper(Whisper),
    #[cfg(feature = "omni")]
    Omni(crate::omni::Engine),
    Frontier(crate::frontier::Engine),
}

impl Engine {
    /// Load the model for `compute`, run the way its `model.json` says. A GPU that cannot be
    /// used falls back to the CPU (here or on the first transcription) so the request still
    /// succeeds; `compute()` tells which one the engine ended up on.
    pub fn load(model: &Path, vad: Option<&Path>, compute: Compute) -> Result<Self> {
        let settings = crate::model::settings(model).with_env();
        let words = match &settings.words {
            Some(file) if settings.word_weight > 0.0 => Some(
                std::fs::read_to_string(file)
                    .with_context(|| format!("Cannot read the word list {}", file.display()))?,
            ),
            _ => None,
        };
        let vad_ctx = vad.and_then(Vad::load);
        let kind = if settings.frontier {
            Kind::Frontier(crate::frontier::Engine::load(model, compute)?)
        } else if settings.omnilingual {
            #[cfg(feature = "omni")]
            {
                let letters = settings
                    .letters
                    .as_deref()
                    .context("This model came without its letter table")?;
                Kind::Omni(crate::omni::Engine::load(
                    model,
                    letters,
                    words.as_deref(),
                    settings.word_weight,
                )?)
            }
            #[cfg(not(feature = "omni"))]
            bail!("This build of 3Yiddish cannot run this kind of model");
        } else {
            Kind::Whisper(Whisper::load(model, vad, compute, &settings, words)?)
        };
        Ok(Self { kind, vad: vad_ctx })
    }

    /// What the engine runs on now (CPU after a GPU fallback).
    pub fn compute(&self) -> Compute {
        match &self.kind {
            Kind::Whisper(w) => w.compute(),
            #[cfg(feature = "omni")]
            Kind::Omni(_) => Compute::Cpu,
            Kind::Frontier(f) => f.compute(),
        }
    }

    /// 16 kHz mono samples in, Yiddish text out.
    pub fn transcribe(&self, pcm: &[f32]) -> Result<String> {
        self.transcribe_progress(pcm, |_| {})
    }
    pub(crate) fn transcribe_progress(
        &self,
        pcm: &[f32],
        preview: impl Fn(&str),
    ) -> Result<String> {
        // A silent room: either model would write a made-up sentence for it.
        if !loud_enough(pcm) {
            return Ok(String::new());
        }
        let guard_on = std::env::var("THREE_YIDDISH_NO_SPEECH_GUARD").as_deref() != Ok("1");
        if guard_on {
            if !has_speech_acoustics(pcm) {
                return Ok(String::new());
            }
            if let Some(vad) = &self.vad
                && !vad.has_speech(pcm)
            {
                return Ok(String::new());
            }
        }
        let text = match &self.kind {
            Kind::Whisper(w) => w.transcribe(pcm, &preview),
            #[cfg(feature = "omni")]
            Kind::Omni(o) => o.transcribe(pcm),
            Kind::Frontier(f) => f.transcribe_progress(pcm, &preview),
        }?;
        // A lone mark (".") on noise is nothing heard.
        Ok(if text.chars().any(char::is_alphanumeric) {
            text
        } else {
            String::new()
        })
    }
}

struct Whisper {
    model: PathBuf,
    vad: Option<String>,
    plain_text: bool,
    /// The word check and loop guard, when the model asks for either.
    check: Option<crate::wordcheck::Check>,
    // whisper.cpp states are heavy; one transcription at a time per engine. The lock also
    // lets a GPU context that fails on first use be swapped for a CPU one.
    loaded: Mutex<Loaded>,
    /// Running on the GPU right now; readable without waiting for a transcription.
    gpu: AtomicBool,
}

struct Loaded {
    ctx: WhisperContext,
    /// On the GPU and no transcription has succeeded yet: a failure now means the GPU or its
    /// driver does not work, so the CPU takes over.
    unproven_gpu: bool,
}

fn context(model: &Path, gpu: bool) -> Result<WhisperContext> {
    let params = WhisperContextParameters {
        use_gpu: gpu,
        gpu_device: std::ffi::c_int::try_from(pick_gpu(&gpu_list()).unwrap_or(0)).unwrap_or(0),
        // Faster encoder, same benchmark score on CPU and GPU. THREE_YIDDISH_FLASH=0 turns it
        // off (for checks).
        flash_attn: std::env::var("THREE_YIDDISH_FLASH").map_or(true, |v| v != "0"),
        ..Default::default()
    };
    WhisperContext::new_with_params(model, params)
        .with_context(|| format!("Cannot load the Transcribe model {}", model.display()))
}

/// The one line a GPU failure leaves on stderr before the CPU takes over.
pub(crate) fn report_gpu_failure(error: &anyhow::Error) {
    eprintln!("3Yiddish: the GPU could not be used ({error:#}); using the CPU instead.");
}

impl Whisper {
    fn load(
        model: &Path,
        vad: Option<&Path>,
        compute: Compute,
        settings: &Settings,
        words: Option<String>,
    ) -> Result<Self> {
        whisper_rs::install_logging_hooks(); // route whisper.cpp's console spam to (silent) log
        let gpu = compute == Compute::Gpu && gpu_usable();
        let (ctx, gpu) = match context(model, gpu) {
            Err(e) if gpu => {
                // A model that cannot load at all fails here too, before anything is logged.
                let ctx = context(model, false)?;
                report_gpu_failure(&e);
                (ctx, false)
            }
            loaded => (loaded?, gpu),
        };
        let check = (words.is_some() || settings.loop_guard).then(|| {
            // Control marks (the end of the text and everything after it) get no bytes.
            let pieces = (0..ctx.n_vocab())
                .map(|id| match ctx.token_to_bytes(id) {
                    Ok(bytes) if id < ctx.token_eot() => bytes.to_vec(),
                    _ => Vec::new(),
                })
                .collect();
            crate::wordcheck::Check::new(
                words.as_deref().unwrap_or_default(),
                pieces,
                if words.is_some() {
                    settings.word_weight
                } else {
                    0.0
                },
                settings.loop_guard,
            )
        });
        Ok(Self {
            model: model.to_owned(),
            vad: vad.map(|p| p.to_string_lossy().into_owned()),
            plain_text: settings.plain_text,
            check,
            loaded: Mutex::new(Loaded {
                ctx,
                unproven_gpu: gpu,
            }),
            gpu: AtomicBool::new(gpu),
        })
    }

    fn compute(&self) -> Compute {
        if self.gpu.load(Ordering::Relaxed) {
            Compute::Gpu
        } else {
            Compute::Cpu
        }
    }

    fn transcribe(&self, pcm: &[f32], preview: &impl Fn(&str)) -> Result<String> {
        let mut loaded = self
            .loaded
            .lock()
            .map_err(|_| anyhow::anyhow!("Transcribe engine poisoned"))?;
        let result = self.run(&loaded.ctx, pcm, preview);
        match result {
            Err(e) if loaded.unproven_gpu => {
                // Blame the GPU only when the CPU manages the same audio; otherwise the
                // audio or the model is the problem and the GPU engine stays.
                let cpu = context(&self.model, false)?;
                let text = self.run(&cpu, pcm, preview)?;
                report_gpu_failure(&e);
                loaded.ctx = cpu;
                loaded.unproven_gpu = false;
                self.gpu.store(false, Ordering::Relaxed);
                Ok(text)
            }
            result => {
                loaded.unproven_gpu = false;
                result
            }
        }
    }

    fn run(&self, ctx: &WhisperContext, pcm: &[f32], preview: &impl Fn(&str)) -> Result<String> {
        let mut state = ctx.create_state()?;
        let beam = std::env::var("THREE_YIDDISH_BEAM")
            .ok()
            .and_then(|b| b.parse().ok())
            .unwrap_or(5);
        let mut p = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: beam,
            patience: -1.0,
        });
        p.set_language(Some("yi"));
        p.set_no_context(true);
        // A model trained to write text without time marks writes junk where the first mark
        // would go, so it is asked for plain text.
        p.set_no_timestamps(self.plain_text);
        if let Some(check) = &self.check {
            // SAFETY: `check` lives in `self`, which outlives `state.full` below, the only
            // place the callback runs; it is only read there, so the decoder's threads may
            // share it.
            unsafe {
                p.set_filter_logits_callback(Some(filter_logits));
                p.set_filter_logits_callback_user_data(
                    check as *const crate::wordcheck::Check as *mut std::ffi::c_void,
                );
            }
        }
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        p.set_n_threads(threads());
        if let Some(vad) = &self.vad {
            p.set_vad_model_path(Some(vad)); // must come before enable_vad
            p.enable_vad(true);
        }
        state.full(p, pcm)?;
        let mut text = Vec::new();
        for i in 0..state.full_n_segments() {
            if let Some(s) = state.get_segment(i) {
                let t = s.to_str_lossy()?.trim().to_owned();
                if !t.is_empty() {
                    text.push(t);
                    if i + 1 < state.full_n_segments() {
                        preview(&text.join(" "));
                    }
                }
            }
        }
        Ok(text.join(" "))
    }
}

/// Below this peak (about -50 dB of full scale) a recording is a silent room, not a voice.
const QUIET: f32 = 0.003;

/// Does the recording rise above a silent room anywhere?
pub(crate) fn loud_enough(pcm: &[f32]) -> bool {
    pcm.iter().any(|s| s.abs() >= QUIET)
}

/// Fast pure-Rust speech vs humming/click/tone acoustic gate on 16 kHz mono audio.
/// Rejects clicks (< 120 ms active) and closed-lip humming/pure-tones that lack consonant/formant
/// high-frequency energy.
pub(crate) fn has_speech_acoustics(pcm: &[f32]) -> bool {
    const FRAME_LEN: usize = 320; // 20 ms at 16 kHz
    const MIN_ACTIVE_FRAMES: usize = 6; // >= 120 ms active energy
    if !loud_enough(pcm) || pcm.len() < FRAME_LEN * MIN_ACTIVE_FRAMES {
        return false;
    }

    let n_frames = pcm.len() / FRAME_LEN;
    let mut frame_rms = Vec::with_capacity(n_frames);
    let mut max_rms = 0.0f32;
    for idx in 0..n_frames {
        let fr = &pcm[idx * FRAME_LEN..(idx + 1) * FRAME_LEN];
        let sum_sq: f32 = fr.iter().map(|&s| s * s).sum();
        let rms = (sum_sq / FRAME_LEN as f32).sqrt();
        if rms > max_rms {
            max_rms = rms;
        }
        frame_rms.push(rms);
    }

    let active_thr = (0.15 * max_rms).max(0.006);
    let mut hp_ratios = Vec::new();
    let mut zcrs = Vec::new();
    for (idx, &rms) in frame_rms.iter().enumerate() {
        if rms < active_thr {
            continue;
        }
        let fr = &pcm[idx * FRAME_LEN..(idx + 1) * FRAME_LEN];
        let mut hp_sq = 0.0f32;
        let mut crossings = 0usize;
        for k in 1..FRAME_LEN {
            let d = fr[k] - 0.95 * fr[k - 1];
            hp_sq += d * d;
            if (fr[k] < 0.0) != (fr[k - 1] < 0.0) {
                crossings += 1;
            }
        }
        let hp_rms = (hp_sq / (FRAME_LEN - 1) as f32).sqrt();
        hp_ratios.push(hp_rms / (rms + 1e-8));
        zcrs.push(crossings as f32 / (FRAME_LEN - 1) as f32);
    }

    if hp_ratios.len() < MIN_ACTIVE_FRAMES {
        return false;
    }

    hp_ratios.sort_by(f32::total_cmp);
    zcrs.sort_by(f32::total_cmp);
    let mid = hp_ratios.len() / 2;
    let p90_idx = (hp_ratios.len() * 9 / 10).min(hp_ratios.len() - 1);
    let hp_med = hp_ratios[mid];
    let hp_p90 = hp_ratios[p90_idx];
    let zcr_med = zcrs[mid];
    let zcr_p90 = zcrs[p90_idx];

    let flat_hum = (hp_p90 < 0.245 && zcr_p90 < 0.082)
        || (hp_med < 0.175 && zcr_med < 0.048 && hp_p90 < 0.260);
    !flat_hum
}

/// whisper.cpp calls this before it picks each next piece of text.
unsafe extern "C" fn filter_logits(
    ctx: *mut whisper_rs::WhisperSysContext,
    _state: *mut whisper_rs::WhisperSysState,
    tokens: *const whisper_rs::WhisperTokenData,
    n_tokens: std::ffi::c_int,
    logits: *mut f32,
    user_data: *mut std::ffi::c_void,
) {
    if ctx.is_null()
        || (tokens.is_null() && n_tokens > 0)
        || logits.is_null()
        || user_data.is_null()
    {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: callers checked non-null pointers; whisper.cpp hands over `n_tokens`
        // tokens and one score per piece of its vocabulary; `user_data` is the `Check`
        // set in `Engine::run` and remains valid for the duration of the run.
        unsafe {
            let n_vocab = whisper_n_vocab(ctx);
            let Ok(vocab_len) = usize::try_from(n_vocab) else {
                return;
            };
            if vocab_len == 0 {
                return;
            }
            let token_len = usize::try_from(n_tokens).unwrap_or(0);
            let check = &*(user_data as *const crate::wordcheck::Check);
            let written: Vec<i32> = (0..token_len).map(|i| (*tokens.add(i)).id).collect();
            check.filter(&written, std::slice::from_raw_parts_mut(logits, vocab_len));
        }
    }));
}

unsafe extern "C" {
    fn whisper_n_vocab(ctx: *mut whisper_rs::WhisperSysContext) -> std::ffi::c_int;
}

/// Threads for whisper.cpp: `$THREE_YIDDISH_THREADS`, else most of the cores (leave two free).
pub(crate) fn threads() -> i32 {
    std::env::var("THREE_YIDDISH_THREADS")
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or_else(|| {
            std::thread::available_parallelism().map_or(4, |n| {
                i32::try_from(n.get().saturating_sub(2).clamp(1, 16)).unwrap_or(4)
            })
        })
}

/// Any common audio (WAV, MP3, FLAC, OGG/Opus, WebM, M4A/AAC) to 16 kHz mono f32.
pub fn decode(bytes: Vec<u8>) -> Result<Vec<f32>> {
    use symphonia::core::{
        codecs::audio::{AudioDecoderOptions, well_known::CODEC_ID_OPUS},
        formats::{FormatOptions, TrackType, probe::Hint},
        io::MediaSourceStream,
        meta::MetadataOptions,
    };
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .context("Unsupported audio; use WAV, MP3, FLAC, OGG/Opus, WebM or M4A")?;
    let track = format
        .default_track(TrackType::Audio)
        .context("No audio track")?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|c| c.audio())
        .context("No audio parameters")?
        .clone();
    let id = track.id;
    if params.codec == CODEC_ID_OPUS {
        return decode_opus(format, id, &params);
    }
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .context("Unsupported audio codec; use WAV, MP3, FLAC, OGG/Opus, WebM or M4A")?;
    let (mut mono, mut rate, mut buf) = (Vec::new(), 0u32, Vec::<f32>::new());
    while let Some(packet) = next_packet(format.as_mut(), !mono.is_empty())? {
        if packet.track_id != id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(a) => a,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        rate = audio.spec().rate();
        let channels = audio.spec().channels().count().max(1);
        buf.resize(audio.samples_interleaved(), 0.0);
        audio.copy_to_slice_interleaved(&mut buf);
        mono.extend(
            buf.chunks(channels)
                .map(|f| f.iter().sum::<f32>() / channels as f32),
        );
        if mono.len() > 11 * 60 * 48_000 {
            bail!("Audio exceeds ten minutes; split it into shorter recordings");
        }
    }
    if mono.is_empty() || rate == 0 {
        bail!("Audio could not be decoded");
    }
    Ok(resample(&mono, rate))
}

fn decode_opus(
    mut format: Box<dyn symphonia::core::formats::FormatReader>,
    id: u32,
    params: &symphonia::core::codecs::audio::AudioCodecParameters,
) -> Result<Vec<f32>> {
    let channels = params
        .channels
        .as_ref()
        .map(|c| c.count())
        .unwrap_or(1)
        .clamp(1, 2);
    let pre_skip = params
        .extra_data
        .as_deref()
        .filter(|extra| extra.starts_with(b"OpusHead") && extra.len() >= 12)
        .map(|extra| usize::from(u16::from_le_bytes([extra[10], extra[11]])) / 3)
        .unwrap_or(0);
    let mut decoder = opus_decoder::OpusDecoder::new(RATE, channels)
        .context("Failed to initialize Opus decoder")?;
    let mut pcm = vec![0.0f32; decoder.max_frame_size_per_channel() * channels];
    let mut mono = Vec::new();
    while let Some(packet) = next_packet(format.as_mut(), !mono.is_empty())? {
        if packet.track_id != id || packet.data.is_empty() {
            continue;
        }
        let Ok(samples) = decoder.decode_float(&packet.data, &mut pcm, false) else {
            continue;
        };
        if channels == 1 {
            mono.extend_from_slice(&pcm[..samples]);
        } else {
            mono.extend(
                pcm[..samples * channels]
                    .chunks_exact(channels)
                    .map(|frame| (frame[0] + frame[1]) * 0.5),
            );
        }
        if mono.len() > 11 * 60 * RATE as usize {
            bail!("Audio exceeds ten minutes; split it into shorter recordings");
        }
    }
    if pre_skip > 0 && pre_skip < mono.len() {
        mono.drain(..pre_skip);
    }
    if mono.is_empty() {
        bail!("Audio could not be decoded");
    }
    Ok(mono)
}

fn next_packet(
    format: &mut dyn symphonia::core::formats::FormatReader,
    has_pcm: bool,
) -> Result<Option<symphonia::core::packet::Packet>> {
    match format.next_packet() {
        Ok(packet) => Ok(packet),
        Err(symphonia::core::errors::Error::IoError(err))
            if err.kind() == std::io::ErrorKind::UnexpectedEof && has_pcm =>
        {
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

/// Resample to 16 kHz: windowed-sinc low-pass when downsampling, then linear interpolation.
// ponytail: simple FIR + linear interpolation is plenty for speech recognition; swap for a
// polyphase resampler only if a benchmark shows a loss on 44.1/48 kHz input.
pub fn resample(input: &[f32], rate: u32) -> Vec<f32> {
    if rate == RATE {
        return input.to_vec();
    }
    let filtered = if rate > RATE {
        let cutoff = 0.95 * RATE as f32 / 2.0 / rate as f32; // normalized to the input rate
        let taps = 63i32;
        let kernel: Vec<f32> = (-(taps / 2)..=taps / 2)
            .map(|n| {
                let x = n as f32;
                let sinc = if n == 0 {
                    2.0 * cutoff
                } else {
                    (2.0 * std::f32::consts::PI * cutoff * x).sin() / (std::f32::consts::PI * x)
                };
                let w = 0.42
                    + 0.5 * (std::f32::consts::PI * x / (taps / 2) as f32).cos()
                    + 0.08 * (2.0 * std::f32::consts::PI * x / (taps / 2) as f32).cos();
                sinc * w
            })
            .collect();
        let half = usize::try_from(taps / 2).unwrap_or(0);
        (0..input.len())
            .map(|i| {
                kernel
                    .iter()
                    .enumerate()
                    .map(|(k, c)| {
                        c * i
                            .checked_add(k)
                            .and_then(|idx| idx.checked_sub(half))
                            .and_then(|idx| input.get(idx))
                            .copied()
                            .unwrap_or(0.0)
                    })
                    .sum()
            })
            .collect::<Vec<f32>>()
    } else {
        input.to_vec()
    };
    let step = rate as f64 / RATE as f64;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "sample index is finite and non-negative"
    )]
    let n = (filtered.len() as f64 / step) as usize;
    (0..n)
        .map(|i| {
            let x = i as f64 * step;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "x is a valid non-negative sample position"
            )]
            let j = x as usize;
            #[expect(
                clippy::cast_possible_truncation,
                reason = "fractional interpolation weight in 0.0..1.0"
            )]
            let f = (x - j as f64) as f32;
            let a = filtered[j];
            let b = *filtered.get(j + 1).unwrap_or(&a);
            a + (b - a) * f
        })
        .collect()
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped normalized sample fits i16::MIN..=i16::MAX"
)]
fn pcm_sample_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16
}

/// 16 kHz mono f32 to a 16-bit WAV file's bytes (recordings, phone uploads, playback).
pub fn wav(pcm: &[f32]) -> Result<Vec<u8>> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut out = Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut out, spec)?;
    for s in pcm {
        w.write_sample(pcm_sample_i16(*s))?;
    }
    w.finalize()?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_silent_room_is_not_a_voice() {
        assert!(!super::loud_enough(&[0.0, 0.0004, -0.002]));
        assert!(super::loud_enough(&[0.0, 0.05, -0.002]));
        assert!(!super::loud_enough(&[]));
    }

    use super::*;
    #[test]
    fn compute_choice_is_env_then_file_then_automatic() {
        use Compute::{Cpu, Gpu};
        // Automatic: the GPU when there is one.
        assert_eq!(resolve(None, None, true), Gpu);
        assert_eq!(resolve(None, None, false), Cpu);
        // The saved choice, with the newline an editor leaves.
        assert_eq!(resolve(None, Some("cpu\n"), true), Cpu);
        assert_eq!(resolve(None, Some("gpu"), true), Gpu);
        // The environment wins over the file.
        assert_eq!(resolve(Some("cpu"), Some("gpu"), true), Cpu);
        assert_eq!(resolve(Some("gpu"), Some("cpu"), true), Gpu);
        // GPU is never picked by a binary without one.
        assert_eq!(resolve(Some("gpu"), Some("gpu"), false), Cpu);
        // Unknown words fall through to the next source.
        assert_eq!(resolve(Some("fast"), Some("cpu"), true), Cpu);
        assert_eq!(resolve(None, Some("GPU please"), true), Gpu);
        assert_eq!(resolve(Some(""), Some(""), false), Cpu);
    }

    #[test]
    fn a_separate_card_is_picked_before_a_built_in_one() {
        let gpu = |own, name: &str, free| (own, name.to_owned(), free);
        assert_eq!(pick_gpu(&[]), None);
        let laptop = [
            gpu(true, "Intel(R) Graphics (ARL)", 30 << 30),
            gpu(true, "NVIDIA RTX A1000", 2 << 30),
        ];
        assert_eq!(pick_gpu(&laptop), Some(1));
        let typed = [
            gpu(false, "Radeon 890M", 8 << 30),
            gpu(true, "RX 7600", 6 << 30),
        ];
        assert_eq!(pick_gpu(&typed), Some(1));
        assert_eq!(pick_gpu(&[gpu(false, "Radeon 890M", 8 << 30)]), Some(0));
        let two = [
            gpu(true, "RTX 3060", 4 << 30),
            gpu(true, "RTX 4090", 20 << 30),
        ];
        assert_eq!(pick_gpu(&two), Some(1));
    }

    #[test]
    fn gpu_is_usable_only_when_built_in_and_present() {
        // Asks ggml for its devices (no model is loaded); the answer depends on the computer.
        let found = gpu_devices();
        assert_eq!(gpu_usable(), gpu_built() && found > 0);
    }

    #[test]
    fn compute_choice_is_saved_whole_and_read_back() {
        let dir = std::env::temp_dir().join(format!("3y-compute-{}", uuid::Uuid::new_v4()));
        let file = dir.join("state").join("compute");
        for choice in [Compute::Cpu, Compute::Gpu, Compute::Cpu] {
            remember_at(&file, choice).unwrap();
            let saved = std::fs::read_to_string(&file).unwrap();
            assert_eq!(saved, choice.name());
            assert_eq!(resolve(None, Some(&saved), true), choice);
        }
        assert!(!file.with_extension("tmp").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn decodes_wav_and_resamples_to_16k() {
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut out = Cursor::new(Vec::new());
        let mut w = hound::WavWriter::new(&mut out, spec).unwrap();
        for s in &tone {
            let sample = pcm_sample_i16(s * (30000.0 / f32::from(i16::MAX)));
            w.write_sample(sample).unwrap();
            w.write_sample(sample).unwrap();
        }
        w.finalize().unwrap();
        let pcm = decode(out.into_inner()).unwrap();
        assert!(
            (i64::try_from(pcm.len()).unwrap() - 16_000).abs() < 10,
            "{}",
            pcm.len()
        );
        assert!(pcm.iter().map(|s| s.abs()).fold(0.0, f32::max) > 0.3);
        assert_eq!(decode(wav(&pcm).unwrap()).unwrap().len(), pcm.len());
        let wav_bytes = wav(&pcm).unwrap();
        let truncated_wav = decode(wav_bytes[..wav_bytes.len() - 500].to_vec())
            .expect("truncated WAV with decoded audio should succeed");
        assert!(!truncated_wav.is_empty() && truncated_wav.len() < pcm.len());
        assert!(decode(b"not audio".to_vec()).is_err());
    }

    #[test]
    fn speech_acoustics_rejects_silence_clicks_and_humming_but_keeps_speech() {
        assert!(!has_speech_acoustics(&vec![0.0005; 32_000]));

        // Single 40 ms knock inside 2 s of silence.
        let mut click = vec![0.0f32; 32_000];
        for (i, s) in click[8_000..8_640].iter_mut().enumerate() {
            *s = (i as f32 * 0.45).sin() * 0.25;
        }
        assert!(!has_speech_acoustics(&click));

        // Pure low-frequency closed-lip humming melody (140 Hz + 280 Hz + 420 Hz).
        let hum: Vec<f32> = (0..32_000)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                0.04 * (2.0 * std::f32::consts::PI * 140.0 * t).sin()
                    + 0.02 * (2.0 * std::f32::consts::PI * 280.0 * t).sin()
                    + 0.01 * (2.0 * std::f32::consts::PI * 420.0 * t).sin()
            })
            .collect();
        assert!(!has_speech_acoustics(&hum));

        // Modulated speech-like signal (vowels alternating with higher-frequency consonants/fricatives).
        let speech_like: Vec<f32> = (0..32_000)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                let voiced = 0.05 * (2.0 * std::f32::consts::PI * 160.0 * t).sin()
                    + 0.04 * (2.0 * std::f32::consts::PI * 900.0 * t).sin();
                let burst = if (i / 3_200) % 2 == 1 {
                    0.06 * (2.0 * std::f32::consts::PI * 2_800.0 * t).sin()
                        + 0.03 * (2.0 * std::f32::consts::PI * 4_100.0 * t).sin()
                } else {
                    0.0
                };
                voiced + burst
            })
            .collect();
        assert!(has_speech_acoustics(&speech_like));
    }

    #[test]
    fn decodes_ogg_and_webm_opus_to_16k() {
        #[rustfmt::skip]
        const OGG_OPUS_440HZ: &[u8] = &[
            0x4f, 0x67, 0x67, 0x53, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x31, 0x38,
            0x78, 0xde, 0x00, 0x00, 0x00, 0x00, 0x52, 0x44, 0xb8, 0x8c, 0x01, 0x13, 0x4f, 0x70, 0x75, 0x73,
            0x48, 0x65, 0x61, 0x64, 0x01, 0x01, 0x38, 0x01, 0x80, 0xbb, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4f,
            0x67, 0x67, 0x53, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x31, 0x38, 0x78,
            0xde, 0x01, 0x00, 0x00, 0x00, 0x5d, 0x02, 0x2b, 0xde, 0x01, 0x3e, 0x4f, 0x70, 0x75, 0x73, 0x54,
            0x61, 0x67, 0x73, 0x0d, 0x00, 0x00, 0x00, 0x4c, 0x61, 0x76, 0x66, 0x36, 0x33, 0x2e, 0x31, 0x36,
            0x2e, 0x31, 0x30, 0x30, 0x01, 0x00, 0x00, 0x00, 0x1d, 0x00, 0x00, 0x00, 0x65, 0x6e, 0x63, 0x6f,
            0x64, 0x65, 0x72, 0x3d, 0x4c, 0x61, 0x76, 0x63, 0x36, 0x33, 0x2e, 0x32, 0x34, 0x2e, 0x31, 0x30,
            0x30, 0x20, 0x6c, 0x69, 0x62, 0x6f, 0x70, 0x75, 0x73, 0x4f, 0x67, 0x67, 0x53, 0x00, 0x04, 0x18,
            0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x31, 0x38, 0x78, 0xde, 0x02, 0x00, 0x00, 0x00, 0x2d,
            0xe8, 0x85, 0x02, 0x0d, 0x45, 0x2a, 0x33, 0x3c, 0x39, 0x37, 0x34, 0x37, 0x34, 0x29, 0x2e, 0x2e,
            0x2d, 0x78, 0x82, 0x01, 0xb7, 0x6c, 0x7e, 0x40, 0xe6, 0x00, 0x00, 0x0a, 0xbe, 0x9a, 0xa7, 0xbe,
            0xff, 0xb6, 0x85, 0xd7, 0x0a, 0x71, 0xe0, 0xdd, 0x6b, 0xa0, 0xe3, 0xc6, 0xc5, 0xc3, 0x32, 0xc6,
            0x64, 0x1e, 0x6e, 0x63, 0x52, 0x3a, 0x45, 0x0c, 0x8a, 0x53, 0x8f, 0x44, 0x18, 0xb0, 0x8c, 0x64,
            0xab, 0xec, 0x98, 0x96, 0x79, 0x6c, 0x54, 0x53, 0x30, 0x55, 0x4e, 0x82, 0xe4, 0x16, 0xca, 0x59,
            0x49, 0xd8, 0xc7, 0x09, 0x5d, 0x59, 0x78, 0xa3, 0x3f, 0xf7, 0xac, 0x98, 0x85, 0x03, 0x57, 0x4c,
            0x02, 0xb2, 0x73, 0x01, 0x63, 0x72, 0xee, 0xe8, 0xfa, 0x86, 0x13, 0x9a, 0xc3, 0x6c, 0x2d, 0x0e,
            0x89, 0xdf, 0x4d, 0x9f, 0xfc, 0xf6, 0xbd, 0x81, 0xcf, 0x82, 0x73, 0xfd, 0x11, 0x56, 0xa3, 0x47,
            0x78, 0x9b, 0xa3, 0x12, 0x51, 0x45, 0x00, 0xac, 0xd2, 0x53, 0x69, 0xa4, 0xc2, 0xea, 0x1e, 0x56,
            0xcb, 0xd3, 0x42, 0x08, 0x4f, 0xd6, 0x97, 0x6d, 0xe3, 0x29, 0x42, 0x4f, 0x46, 0xa3, 0x13, 0x9d,
            0x56, 0xa5, 0xae, 0x44, 0x0a, 0xa1, 0x19, 0x44, 0x02, 0x43, 0x82, 0x11, 0x57, 0xfd, 0x9c, 0x19,
            0xb5, 0x08, 0x87, 0x78, 0x9b, 0xa3, 0x11, 0xb4, 0x1c, 0xbf, 0xa8, 0x9b, 0x1b, 0xc9, 0x43, 0xd2,
            0x1b, 0x2f, 0xaf, 0xe2, 0x21, 0xfd, 0xd4, 0xbb, 0x31, 0xc7, 0x73, 0xfa, 0x55, 0x83, 0xe4, 0x02,
            0xa7, 0xac, 0x4e, 0x0c, 0xe0, 0x96, 0xc9, 0xb8, 0x84, 0x76, 0x61, 0x18, 0xe2, 0x14, 0x32, 0x40,
            0x13, 0xce, 0x4e, 0x33, 0x61, 0x9f, 0x7c, 0x8a, 0x4f, 0x90, 0xc8, 0x80, 0xa1, 0x5f, 0x96, 0x78,
            0x9b, 0xa3, 0x5f, 0x75, 0x9c, 0xfc, 0x45, 0x9e, 0x5a, 0x6e, 0x5e, 0xb3, 0xdf, 0x8a, 0x74, 0x5f,
            0x0c, 0x6b, 0xda, 0x35, 0xc5, 0x78, 0xde, 0x53, 0x7b, 0xc6, 0x83, 0xc8, 0x38, 0x41, 0xf6, 0x21,
            0x39, 0xb0, 0xce, 0x7f, 0x74, 0x44, 0x0a, 0xf0, 0xdf, 0x0f, 0x44, 0xbc, 0x90, 0xaf, 0x44, 0x81,
            0x10, 0xcb, 0x67, 0xe3, 0xb2, 0x06, 0xe2, 0xfa, 0x78, 0x9b, 0xa3, 0x17, 0x51, 0x5f, 0x1b, 0x1c,
            0x3b, 0x96, 0xcb, 0xc3, 0xc8, 0x7a, 0x72, 0x10, 0xee, 0x36, 0x64, 0x22, 0xd9, 0xb2, 0x2c, 0xa8,
            0x26, 0x90, 0x0e, 0xfa, 0x2d, 0xbb, 0xe2, 0xdc, 0xd8, 0x2e, 0xad, 0x97, 0x4c, 0xb8, 0xc1, 0xec,
            0x9f, 0x5f, 0x0a, 0xe5, 0xfa, 0xab, 0x2f, 0x40, 0x08, 0x5b, 0x38, 0x2f, 0x42, 0x85, 0x63, 0x78,
            0x9b, 0xa3, 0x5f, 0x75, 0x9c, 0xfc, 0x49, 0x32, 0xab, 0x7c, 0x1c, 0xf4, 0x5f, 0x5b, 0xbf, 0x42,
            0x4a, 0x43, 0xcd, 0x16, 0x33, 0x6b, 0x90, 0xd2, 0x6c, 0xdc, 0x87, 0x81, 0xf1, 0xd8, 0xd9, 0xe1,
            0x87, 0x0d, 0x4f, 0x5e, 0x59, 0xb1, 0x87, 0xba, 0xd2, 0xa3, 0xf2, 0x52, 0xd9, 0xeb, 0x72, 0xea,
            0xca, 0xbe, 0x86, 0x78, 0x9b, 0xa3, 0x12, 0x53, 0xaa, 0x48, 0x7d, 0xe1, 0x03, 0xf4, 0xd0, 0x28,
            0xf0, 0x9c, 0x1b, 0xd8, 0xa1, 0xd4, 0x2e, 0xe3, 0xe8, 0x12, 0x60, 0x93, 0x52, 0x22, 0xa5, 0x7b,
            0xb5, 0x3b, 0xfe, 0x15, 0xf1, 0xe2, 0x56, 0xd4, 0xf3, 0xc9, 0x53, 0x10, 0xf7, 0x45, 0xc3, 0xc8,
            0xc4, 0x4f, 0x64, 0x76, 0x77, 0xbc, 0xb3, 0x8a, 0xfc, 0x06, 0x78, 0x9b, 0xa3, 0x12, 0x56, 0xce,
            0x22, 0x2a, 0x45, 0x04, 0xed, 0x07, 0xf0, 0x81, 0xa2, 0xe3, 0xec, 0xc2, 0x04, 0x91, 0x5f, 0xb7,
            0x04, 0x8d, 0xf8, 0x14, 0x57, 0x62, 0x18, 0xa2, 0x22, 0xaf, 0xac, 0x52, 0x13, 0x49, 0x09, 0x7a,
            0x73, 0xcb, 0x0e, 0x9b, 0x04, 0x8c, 0xb5, 0x38, 0x74, 0x7b, 0x68, 0xa1, 0x5f, 0x96, 0x48, 0x9b,
            0xa3, 0x5f, 0x75, 0x9c, 0xfc, 0x45, 0x9e, 0x72, 0x7f, 0x7e, 0xe9, 0xe2, 0x18, 0x93, 0x4a, 0x33,
            0xa1, 0x81, 0x9f, 0x58, 0x7d, 0x30, 0xa6, 0x1f, 0xdf, 0x3f, 0x99, 0xc3, 0x54, 0xbe, 0xd9, 0x20,
            0x6e, 0x21, 0x72, 0x98, 0xf9, 0xf4, 0xd4, 0x48, 0x9b, 0x2a, 0xd2, 0x51, 0x44, 0xfd, 0xf3, 0xb1,
            0xbe, 0xd9, 0xf0, 0xe3, 0xa4, 0xe3, 0x37, 0x29, 0x21, 0x1c, 0x57, 0x71, 0x54, 0x1d, 0x4f, 0x50,
            0x74, 0x3e, 0xe2, 0xbb, 0x11, 0x81, 0x33, 0xad, 0xb3, 0xc4, 0x5d, 0xd8, 0x21, 0xc0, 0x06, 0xf8,
            0x12, 0x4d, 0x40, 0xaf, 0xdc, 0x48, 0x9b, 0x2b, 0x1f, 0x75, 0x9c, 0xfc, 0x49, 0x4a, 0x22, 0xf1,
            0x17, 0x6b, 0xac, 0x3c, 0x3a, 0x49, 0x12, 0xa5, 0x76, 0xc0, 0x1d, 0x4a, 0x6c, 0x14, 0xc7, 0xcb,
            0x97, 0x8c, 0x70, 0xed, 0x32, 0xdd, 0x18, 0xb7, 0x7c, 0x7c, 0xcf, 0xa0, 0xb2, 0x67, 0x04, 0xb9,
            0xfb, 0xef, 0x80, 0x48, 0x9b, 0xbc, 0x13, 0x25, 0x35, 0x62, 0xab, 0x7b, 0xe6, 0x08, 0xfc, 0xbf,
            0xe1, 0xaf, 0x87, 0x13, 0x26, 0xae, 0xa2, 0x2a, 0x5c, 0xa9, 0x02, 0x02, 0xf4, 0x60, 0xaa, 0x25,
            0xde, 0x86, 0x9f, 0x81, 0x65, 0x18, 0x9b, 0x85, 0x99, 0x35, 0x95, 0x44, 0xcd, 0x73, 0x73, 0x40,
        ];
        #[rustfmt::skip]
        const WEBM_OPUS_440HZ: &[u8] = &[
            0x1a, 0x45, 0xdf, 0xa3, 0x9f, 0x42, 0x86, 0x81, 0x01, 0x42, 0xf7, 0x81, 0x01, 0x42, 0xf2, 0x81,
            0x04, 0x42, 0xf3, 0x81, 0x08, 0x42, 0x82, 0x84, 0x77, 0x65, 0x62, 0x6d, 0x42, 0x87, 0x81, 0x04,
            0x42, 0x85, 0x81, 0x02, 0x18, 0x53, 0x80, 0x67, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0xe7,
            0x11, 0x4d, 0x9b, 0x74, 0xba, 0x4d, 0xbb, 0x8b, 0x53, 0xab, 0x84, 0x15, 0x49, 0xa9, 0x66, 0x53,
            0xac, 0x81, 0xa1, 0x4d, 0xbb, 0x8b, 0x53, 0xab, 0x84, 0x16, 0x54, 0xae, 0x6b, 0x53, 0xac, 0x81,
            0xd8, 0x4d, 0xbb, 0x8c, 0x53, 0xab, 0x84, 0x12, 0x54, 0xc3, 0x67, 0x53, 0xac, 0x82, 0x01, 0x4e,
            0x4d, 0xbb, 0x8c, 0x53, 0xab, 0x84, 0x1c, 0x53, 0xbb, 0x6b, 0x53, 0xac, 0x82, 0x04, 0xd1, 0xec,
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x59, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x15, 0x49, 0xa9, 0x66, 0xb2, 0x2a, 0xd7, 0xb1, 0x83, 0x0f, 0x42, 0x40, 0x4d, 0x80, 0x8d,
            0x4c, 0x61, 0x76, 0x66, 0x36, 0x33, 0x2e, 0x31, 0x36, 0x2e, 0x31, 0x30, 0x30, 0x57, 0x41, 0x8d,
            0x4c, 0x61, 0x76, 0x66, 0x36, 0x33, 0x2e, 0x31, 0x36, 0x2e, 0x31, 0x30, 0x30, 0x44, 0x89, 0x88,
            0x40, 0x70, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x16, 0x54, 0xae, 0x6b, 0xf1, 0xae, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x68, 0xd7, 0x81, 0x01, 0x73, 0xc5, 0x88, 0x3d, 0xf3, 0xeb, 0x82,
            0x8d, 0xb2, 0xa8, 0x3f, 0x9c, 0x81, 0x00, 0x22, 0xb5, 0x9c, 0x83, 0x75, 0x6e, 0x64, 0x88, 0x81,
            0x00, 0x86, 0x86, 0x41, 0x5f, 0x4f, 0x50, 0x55, 0x53, 0x56, 0xaa, 0x83, 0x63, 0x2e, 0xa0, 0x56,
            0xbb, 0x84, 0x04, 0xc4, 0xb4, 0x00, 0x83, 0x81, 0x02, 0x23, 0xe3, 0x83, 0x84, 0x01, 0x31, 0x2d,
            0x00, 0xe1, 0x91, 0x9f, 0x81, 0x01, 0xb5, 0x88, 0x40, 0xe7, 0x70, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x62, 0x64, 0x81, 0x10, 0x55, 0xee, 0x81, 0x00, 0x63, 0xa2, 0x93, 0x4f, 0x70, 0x75, 0x73, 0x48,
            0x65, 0x61, 0x64, 0x01, 0x01, 0x38, 0x01, 0x80, 0xbb, 0x00, 0x00, 0x00, 0x00, 0x00, 0x12, 0x54,
            0xc3, 0x67, 0xfd, 0x73, 0x73, 0xa0, 0x63, 0xc0, 0x80, 0x67, 0xc8, 0x9a, 0x45, 0xa3, 0x87, 0x45,
            0x4e, 0x43, 0x4f, 0x44, 0x45, 0x52, 0x44, 0x87, 0x8d, 0x4c, 0x61, 0x76, 0x66, 0x36, 0x33, 0x2e,
            0x31, 0x36, 0x2e, 0x31, 0x30, 0x30, 0x73, 0x73, 0xd7, 0x63, 0xc0, 0x8b, 0x63, 0xc5, 0x88, 0x3d,
            0xf3, 0xeb, 0x82, 0x8d, 0xb2, 0xa8, 0x3f, 0x67, 0xc8, 0xa2, 0x45, 0xa3, 0x87, 0x45, 0x4e, 0x43,
            0x4f, 0x44, 0x45, 0x52, 0x44, 0x87, 0x95, 0x4c, 0x61, 0x76, 0x63, 0x36, 0x33, 0x2e, 0x32, 0x34,
            0x2e, 0x31, 0x30, 0x30, 0x20, 0x6c, 0x69, 0x62, 0x6f, 0x70, 0x75, 0x73, 0x67, 0xc8, 0xa1, 0x45,
            0xa3, 0x88, 0x44, 0x55, 0x52, 0x41, 0x54, 0x49, 0x4f, 0x4e, 0x44, 0x87, 0x93, 0x30, 0x30, 0x3a,
            0x30, 0x30, 0x3a, 0x30, 0x30, 0x2e, 0x32, 0x35, 0x38, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x00,
            0x1f, 0x43, 0xb6, 0x75, 0x42, 0xfb, 0xe7, 0x81, 0x00, 0xa3, 0xc9, 0x81, 0x00, 0x00, 0x80, 0x78,
            0x82, 0x01, 0xb7, 0x6c, 0x7e, 0x40, 0xe6, 0x00, 0x00, 0x0a, 0xbe, 0x9a, 0xa7, 0xbe, 0xff, 0xb6,
            0x85, 0xd7, 0x0a, 0x71, 0xe0, 0xdd, 0x6b, 0xa0, 0xe3, 0xc6, 0xc5, 0xc3, 0x32, 0xc6, 0x64, 0x1e,
            0x6e, 0x63, 0x52, 0x3a, 0x45, 0x0c, 0x8a, 0x53, 0x8f, 0x44, 0x18, 0xb0, 0x8c, 0x64, 0xab, 0xec,
            0x98, 0x96, 0x79, 0x6c, 0x54, 0x53, 0x30, 0x55, 0x4e, 0x82, 0xe4, 0x16, 0xca, 0x59, 0x49, 0xd8,
            0xc7, 0x09, 0x5d, 0x59, 0xa3, 0xae, 0x81, 0x00, 0x15, 0x80, 0x78, 0xa3, 0x3f, 0xf7, 0xac, 0x98,
            0x85, 0x03, 0x57, 0x4c, 0x02, 0xb2, 0x73, 0x01, 0x63, 0x72, 0xee, 0xe8, 0xfa, 0x86, 0x13, 0x9a,
            0xc3, 0x6c, 0x2d, 0x0e, 0x89, 0xdf, 0x4d, 0x9f, 0xfc, 0xf6, 0xbd, 0x81, 0xcf, 0x82, 0x73, 0xfd,
            0x11, 0x56, 0xa3, 0x47, 0xa3, 0xb7, 0x81, 0x00, 0x29, 0x80, 0x78, 0x9b, 0xa3, 0x12, 0x51, 0x45,
            0x00, 0xac, 0xd2, 0x53, 0x69, 0xa4, 0xc2, 0xea, 0x1e, 0x56, 0xcb, 0xd3, 0x42, 0x08, 0x4f, 0xd6,
            0x97, 0x6d, 0xe3, 0x29, 0x42, 0x4f, 0x46, 0xa3, 0x13, 0x9d, 0x56, 0xa5, 0xae, 0x44, 0x0a, 0xa1,
            0x19, 0x44, 0x02, 0x43, 0x82, 0x11, 0x57, 0xfd, 0x9c, 0x19, 0xb5, 0x08, 0x87, 0xa3, 0xc0, 0x81,
            0x00, 0x3d, 0x80, 0x78, 0x9b, 0xa3, 0x11, 0xb4, 0x1c, 0xbf, 0xa8, 0x9b, 0x1b, 0xc9, 0x43, 0xd2,
            0x1b, 0x2f, 0xaf, 0xe2, 0x21, 0xfd, 0xd4, 0xbb, 0x31, 0xc7, 0x73, 0xfa, 0x55, 0x83, 0xe4, 0x02,
            0xa7, 0xac, 0x4e, 0x0c, 0xe0, 0x96, 0xc9, 0xb8, 0x84, 0x76, 0x61, 0x18, 0xe2, 0x14, 0x32, 0x40,
            0x13, 0xce, 0x4e, 0x33, 0x61, 0x9f, 0x7c, 0x8a, 0x4f, 0x90, 0xc8, 0x80, 0xa1, 0x5f, 0x96, 0xa3,
            0xbd, 0x81, 0x00, 0x51, 0x80, 0x78, 0x9b, 0xa3, 0x5f, 0x75, 0x9c, 0xfc, 0x45, 0x9e, 0x5a, 0x6e,
            0x5e, 0xb3, 0xdf, 0x8a, 0x74, 0x5f, 0x0c, 0x6b, 0xda, 0x35, 0xc5, 0x78, 0xde, 0x53, 0x7b, 0xc6,
            0x83, 0xc8, 0x38, 0x41, 0xf6, 0x21, 0x39, 0xb0, 0xce, 0x7f, 0x74, 0x44, 0x0a, 0xf0, 0xdf, 0x0f,
            0x44, 0xbc, 0x90, 0xaf, 0x44, 0x81, 0x10, 0xcb, 0x67, 0xe3, 0xb2, 0x06, 0xe2, 0xfa, 0xa3, 0xbb,
            0x81, 0x00, 0x65, 0x80, 0x78, 0x9b, 0xa3, 0x17, 0x51, 0x5f, 0x1b, 0x1c, 0x3b, 0x96, 0xcb, 0xc3,
            0xc8, 0x7a, 0x72, 0x10, 0xee, 0x36, 0x64, 0x22, 0xd9, 0xb2, 0x2c, 0xa8, 0x26, 0x90, 0x0e, 0xfa,
            0x2d, 0xbb, 0xe2, 0xdc, 0xd8, 0x2e, 0xad, 0x97, 0x4c, 0xb8, 0xc1, 0xec, 0x9f, 0x5f, 0x0a, 0xe5,
            0xfa, 0xab, 0x2f, 0x40, 0x08, 0x5b, 0x38, 0x2f, 0x42, 0x85, 0x63, 0xa3, 0xb8, 0x81, 0x00, 0x79,
            0x80, 0x78, 0x9b, 0xa3, 0x5f, 0x75, 0x9c, 0xfc, 0x49, 0x32, 0xab, 0x7c, 0x1c, 0xf4, 0x5f, 0x5b,
            0xbf, 0x42, 0x4a, 0x43, 0xcd, 0x16, 0x33, 0x6b, 0x90, 0xd2, 0x6c, 0xdc, 0x87, 0x81, 0xf1, 0xd8,
            0xd9, 0xe1, 0x87, 0x0d, 0x4f, 0x5e, 0x59, 0xb1, 0x87, 0xba, 0xd2, 0xa3, 0xf2, 0x52, 0xd9, 0xeb,
            0x72, 0xea, 0xca, 0xbe, 0x86, 0xa3, 0xbb, 0x81, 0x00, 0x8d, 0x80, 0x78, 0x9b, 0xa3, 0x12, 0x53,
            0xaa, 0x48, 0x7d, 0xe1, 0x03, 0xf4, 0xd0, 0x28, 0xf0, 0x9c, 0x1b, 0xd8, 0xa1, 0xd4, 0x2e, 0xe3,
            0xe8, 0x12, 0x60, 0x93, 0x52, 0x22, 0xa5, 0x7b, 0xb5, 0x3b, 0xfe, 0x15, 0xf1, 0xe2, 0x56, 0xd4,
            0xf3, 0xc9, 0x53, 0x10, 0xf7, 0x45, 0xc3, 0xc8, 0xc4, 0x4f, 0x64, 0x76, 0x77, 0xbc, 0xb3, 0x8a,
            0xfc, 0x06, 0xa3, 0xb8, 0x81, 0x00, 0xa1, 0x80, 0x78, 0x9b, 0xa3, 0x12, 0x56, 0xce, 0x22, 0x2a,
            0x45, 0x04, 0xed, 0x07, 0xf0, 0x81, 0xa2, 0xe3, 0xec, 0xc2, 0x04, 0x91, 0x5f, 0xb7, 0x04, 0x8d,
            0xf8, 0x14, 0x57, 0x62, 0x18, 0xa2, 0x22, 0xaf, 0xac, 0x52, 0x13, 0x49, 0x09, 0x7a, 0x73, 0xcb,
            0x0e, 0x9b, 0x04, 0x8c, 0xb5, 0x38, 0x74, 0x7b, 0x68, 0xa1, 0x5f, 0x96, 0xa3, 0xad, 0x81, 0x00,
            0xb5, 0x80, 0x48, 0x9b, 0xa3, 0x5f, 0x75, 0x9c, 0xfc, 0x45, 0x9e, 0x72, 0x7f, 0x7e, 0xe9, 0xe2,
            0x18, 0x93, 0x4a, 0x33, 0xa1, 0x81, 0x9f, 0x58, 0x7d, 0x30, 0xa6, 0x1f, 0xdf, 0x3f, 0x99, 0xc3,
            0x54, 0xbe, 0xd9, 0x20, 0x6e, 0x21, 0x72, 0x98, 0xf9, 0xf4, 0xd4, 0xa3, 0xb2, 0x81, 0x00, 0xc9,
            0x80, 0x48, 0x9b, 0x2a, 0xd2, 0x51, 0x44, 0xfd, 0xf3, 0xb1, 0xbe, 0xd9, 0xf0, 0xe3, 0xa4, 0xe3,
            0x37, 0x29, 0x21, 0x1c, 0x57, 0x71, 0x54, 0x1d, 0x4f, 0x50, 0x74, 0x3e, 0xe2, 0xbb, 0x11, 0x81,
            0x33, 0xad, 0xb3, 0xc4, 0x5d, 0xd8, 0x21, 0xc0, 0x06, 0xf8, 0x12, 0x4d, 0x40, 0xaf, 0xdc, 0xa3,
            0xb2, 0x81, 0x00, 0xdd, 0x80, 0x48, 0x9b, 0x2b, 0x1f, 0x75, 0x9c, 0xfc, 0x49, 0x4a, 0x22, 0xf1,
            0x17, 0x6b, 0xac, 0x3c, 0x3a, 0x49, 0x12, 0xa5, 0x76, 0xc0, 0x1d, 0x4a, 0x6c, 0x14, 0xc7, 0xcb,
            0x97, 0x8c, 0x70, 0xed, 0x32, 0xdd, 0x18, 0xb7, 0x7c, 0x7c, 0xcf, 0xa0, 0xb2, 0x67, 0x04, 0xb9,
            0xfb, 0xef, 0x80, 0xa0, 0xbc, 0xa1, 0xb1, 0x81, 0x00, 0xf1, 0x00, 0x48, 0x9b, 0xbc, 0x13, 0x25,
            0x35, 0x62, 0xab, 0x7b, 0xe6, 0x08, 0xfc, 0xbf, 0xe1, 0xaf, 0x87, 0x13, 0x26, 0xae, 0xa2, 0x2a,
            0x5c, 0xa9, 0x02, 0x02, 0xf4, 0x60, 0xaa, 0x25, 0xde, 0x86, 0x9f, 0x81, 0x65, 0x18, 0x9b, 0x85,
            0x99, 0x35, 0x95, 0x44, 0xcd, 0x73, 0x73, 0x40, 0x9b, 0x81, 0x11, 0x75, 0xa2, 0x83, 0x35, 0x67,
            0xe0, 0x1c, 0x53, 0xbb, 0x6b, 0x91, 0xbb, 0x8f, 0xb3, 0x81, 0x00, 0xb7, 0x8a, 0xf7, 0x81, 0x01,
            0xf1, 0x82, 0x01, 0xd0, 0xf0, 0x81, 0x03,
        ];
        for (name, data) in [("ogg", OGG_OPUS_440HZ), ("webm", WEBM_OPUS_440HZ)] {
            let pcm = decode(data.to_vec()).unwrap_or_else(|e| panic!("{name} failed: {e:#}"));
            assert!(
                (3_000..=5_000).contains(&pcm.len()),
                "{name} unexpected len {}",
                pcm.len()
            );
            let rms = (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32).sqrt();
            assert!(rms > 0.05, "{name} too quiet: {rms}");
        }
    }
}
