//! In-process 3Yiddish Frontier (Wav2Vec2Llama 7B GGUF) engine over ggml.

use anyhow::{Context, Result, bail};
use std::{
    ffi::{CString, c_char, c_float, c_int},
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::asr::{Compute, gpu_usable, pick_gpu_index, report_gpu_failure, threads};

#[repr(C)]
struct FrontierCtx {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn frontier_load(
        gguf_path: *const c_char,
        use_gpu: c_int,
        gpu_device: c_int,
        n_threads: c_int,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut FrontierCtx;
    fn frontier_free(ctx: *mut FrontierCtx);
    fn frontier_is_gpu(ctx: *const FrontierCtx) -> c_int;
    fn frontier_transcribe(
        ctx: *mut FrontierCtx,
        pcm_16khz: *const c_float,
        n_samples: c_int,
        out_utf8: *mut c_char,
        out_cap: usize,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;
    fn frontier_transcribe_ex(
        ctx: *mut FrontierCtx,
        pcm_16khz: *const c_float,
        n_samples: c_int,
        task_mode: c_int,
        out_mean_lp: *mut c_float,
        out_utf8: *mut c_char,
        out_cap: usize,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;
    fn frontier_translate(
        ctx: *mut FrontierCtx,
        direction: *const c_char,
        text_utf8: *const c_char,
        out_utf8: *mut c_char,
        out_cap: usize,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;
    fn frontier_inspect_gguf(
        gguf_path: *const c_char,
        out_json: *mut c_char,
        out_cap: usize,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;
    fn frontier_quantize_gguf(
        in_gguf_path: *const c_char,
        out_gguf_path: *const c_char,
        preset: *const c_char,
        imatrix_path: *const c_char,
        n_threads: c_int,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;
}

#[cfg(test)]
unsafe extern "C" {
    fn frontier_lex_selftest(
        ylx_path: *const c_char,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;
    fn frontier_bpe_selftest(
        tokens: *const *const c_char,
        n_tokens: c_int,
        merges: *const *const c_char,
        n_merges: c_int,
        sample_utf8: *const c_char,
        out_utf8: *mut c_char,
        out_cap: usize,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;
}

/// Proportional pause-chunk word timing `(word, start_sec, end_sec, confidence)`.
pub type TimedWord = (String, f64, f64, f64);

struct Handle(NonNull<FrontierCtx>);

// SAFETY: `FrontierCtx` guards all mutable graph/KV state with an internal `std::mutex`,
// and weights are immutable after `frontier_load`.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `frontier_load` and is freed exactly once on drop.
        unsafe { frontier_free(self.0.as_ptr()) };
    }
}

struct Loaded {
    handle: Handle,
    unproven_gpu: bool,
}

/// Loaded Frontier 7B GGUF model with transparent GPU-to-CPU fallback.
pub struct Engine {
    model: PathBuf,
    loaded: Mutex<Loaded>,
    gpu: AtomicBool,
}

fn c_err(buf: &[u8]) -> String {
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..nul]).trim().to_owned()
}

fn load_handle(model: &Path, gpu: bool) -> Result<Handle> {
    whisper_rs::install_logging_hooks();
    let path_str = model.to_str().context("Model path is not valid UTF-8")?;
    let c_path = CString::new(path_str).context("Model path contains interior NUL byte")?;
    let mut err_buf = [0u8; 1024];
    let gpu_device = if gpu {
        pick_gpu_index().unwrap_or(0)
    } else {
        0
    };
    let ptr = unsafe {
        frontier_load(
            c_path.as_ptr(),
            c_int::from(gpu),
            gpu_device,
            threads(),
            err_buf.as_mut_ptr().cast::<c_char>(),
            err_buf.len(),
        )
    };
    let Some(nn) = NonNull::new(ptr) else {
        let detail = c_err(&err_buf);
        if detail.is_empty() {
            bail!("Cannot load the Frontier model {}", model.display());
        }
        bail!("Cannot load {}: {detail}", model.display());
    };
    if gpu && unsafe { frontier_is_gpu(nn.as_ptr()) } == 0 {
        drop(Handle(nn));
        bail!("No usable ggml GPU backend for Frontier");
    }
    Ok(Handle(nn))
}

const SAMPLE_RATE: usize = 16_000;
const SINGLE_PASS_MAX_SAMPLES: usize = 35 * SAMPLE_RATE;
const CHUNK_TARGET_MAX_SAMPLES: usize = 30 * SAMPLE_RATE;
const CHUNK_TAIL_MAX_SAMPLES: usize = 32 * SAMPLE_RATE;
const CHUNK_MIN_SEARCH_SAMPLES: usize = 18 * SAMPLE_RATE;
const PAUSE_FRAME_SAMPLES: usize = 320; // 20 ms
const PAUSE_WINDOW_FRAMES: usize = 6; // 120 ms

/// Split long 16 kHz audio (>35s) into chunks <=32s at local minimum-RMS pause windows.
/// Clips <=35s stay untouched as one range so normal utterances suffer zero boundary artifacts.
pub(crate) fn split_long_audio(pcm: &[f32]) -> Vec<(usize, usize)> {
    if pcm.is_empty() {
        return Vec::new();
    }
    if pcm.len() <= SINGLE_PASS_MAX_SAMPLES {
        return vec![(0, pcm.len())];
    }

    let mut out = Vec::new();
    let mut start = 0usize;
    while start < pcm.len() {
        let remaining = pcm.len() - start;
        if remaining <= CHUNK_TAIL_MAX_SAMPLES {
            out.push((start, pcm.len()));
            break;
        }
        let search_lo = (start + CHUNK_MIN_SEARCH_SAMPLES).min(pcm.len());
        let search_hi = (start + CHUNK_TARGET_MAX_SAMPLES).min(pcm.len());
        let cut = find_quietest_pause(pcm, search_lo, search_hi).unwrap_or(search_hi);
        let safe_cut = if cut > start + SAMPLE_RATE {
            cut
        } else {
            (start + 25 * SAMPLE_RATE).min(pcm.len())
        };
        out.push((start, safe_cut));
        start = safe_cut;
    }
    out
}

fn find_quietest_pause(pcm: &[f32], lo: usize, hi: usize) -> Option<usize> {
    let win_len = PAUSE_FRAME_SAMPLES * PAUSE_WINDOW_FRAMES;
    if hi <= lo + win_len {
        return None;
    }
    let frame_count = (hi - lo) / PAUSE_FRAME_SAMPLES;
    if frame_count < PAUSE_WINDOW_FRAMES {
        return None;
    }
    let mut frame_sq = Vec::with_capacity(frame_count);
    for f in 0..frame_count {
        let s = lo + f * PAUSE_FRAME_SAMPLES;
        let energy: f64 = pcm[s..s + PAUSE_FRAME_SAMPLES]
            .iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum();
        frame_sq.push(energy);
    }
    let mut rolling: f64 = frame_sq[..PAUSE_WINDOW_FRAMES].iter().sum();
    let mut best_energy = rolling;
    let mut best_frame = 0usize;
    for f in 1..=(frame_count - PAUSE_WINDOW_FRAMES) {
        rolling += frame_sq[f + PAUSE_WINDOW_FRAMES - 1] - frame_sq[f - 1];
        if rolling < best_energy {
            best_energy = rolling;
            best_frame = f;
        }
    }
    Some(lo + best_frame * PAUSE_FRAME_SAMPLES + win_len / 2)
}

/// Inspect a Frontier GGUF file's metadata, tensor dtype breakdown, and size without loading weights.
pub fn inspect(path: &Path) -> Result<serde_json::Value> {
    let path_str = path.to_str().context("GGUF path is not valid UTF-8")?;
    let c_path = CString::new(path_str).context("GGUF path contains interior NUL byte")?;
    let mut out_buf = vec![0u8; 65_536];
    let mut err_buf = [0u8; 1024];
    let rc = unsafe {
        frontier_inspect_gguf(
            c_path.as_ptr(),
            out_buf.as_mut_ptr().cast::<c_char>(),
            out_buf.len(),
            err_buf.as_mut_ptr().cast::<c_char>(),
            err_buf.len(),
        )
    };
    if rc != 0 {
        let detail = c_err(&err_buf);
        bail!(
            "{}",
            if detail.is_empty() {
                format!("Failed inspecting {}", path.display())
            } else {
                detail
            }
        );
    }
    let json_str = c_err(&out_buf);
    serde_json::from_str(&json_str).context("Invalid JSON from frontier_inspect_gguf")
}

/// Quantize a Frontier F16/F32 GGUF to a compact quantized GGUF with optional `3YIM` imatrix.
pub fn quantize(input: &Path, output: &Path, preset: &str, imatrix: Option<&Path>) -> Result<()> {
    let in_str = input
        .to_str()
        .context("Input GGUF path is not valid UTF-8")?;
    let out_str = output
        .to_str()
        .context("Output GGUF path is not valid UTF-8")?;
    let c_in = CString::new(in_str).context("Input path contains interior NUL byte")?;
    let c_out = CString::new(out_str).context("Output path contains interior NUL byte")?;
    let c_preset = CString::new(preset).context("Preset contains interior NUL byte")?;
    let c_imat = match imatrix {
        Some(p) => {
            let s = p.to_str().context("Imatrix path is not valid UTF-8")?;
            Some(CString::new(s).context("Imatrix path contains interior NUL byte")?)
        }
        None => None,
    };
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut err_buf = [0u8; 1024];
    let n_threads = std::thread::available_parallelism()
        .map(|n| c_int::try_from(n.get()).unwrap_or(16))
        .unwrap_or(8);
    let rc = unsafe {
        frontier_quantize_gguf(
            c_in.as_ptr(),
            c_out.as_ptr(),
            c_preset.as_ptr(),
            c_imat.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            n_threads,
            err_buf.as_mut_ptr().cast::<c_char>(),
            err_buf.len(),
        )
    };
    if rc != 0 {
        let detail = c_err(&err_buf);
        bail!(
            "{}",
            if detail.is_empty() {
                "Frontier quantization failed".to_owned()
            } else {
                detail
            }
        );
    }
    Ok(())
}

impl Engine {
    /// Load a `yiddish-frontier-*.gguf` model on `compute`, falling back cleanly to CPU if GPU fails.
    pub fn load(model: &Path, compute: Compute) -> Result<Self> {
        let want_gpu = compute == Compute::Gpu && gpu_usable();
        let (handle, gpu) = match load_handle(model, want_gpu) {
            Err(e) if want_gpu => {
                let cpu = load_handle(model, false)?;
                report_gpu_failure(&e);
                (cpu, false)
            }
            res => (res?, want_gpu),
        };
        Ok(Self {
            model: model.to_owned(),
            loaded: Mutex::new(Loaded {
                handle,
                unproven_gpu: gpu,
            }),
            gpu: AtomicBool::new(gpu),
        })
    }

    pub fn compute(&self) -> Compute {
        if self.gpu.load(Ordering::Relaxed) {
            Compute::Gpu
        } else {
            Compute::Cpu
        }
    }

    fn run_on_ex(handle: &Handle, pcm: &[f32], task_mode: c_int) -> Result<(String, f32)> {
        let n_samples = c_int::try_from(pcm.len()).context("Audio recording too long")?;
        let mut out_buf = vec![0u8; 65_536];
        let mut err_buf = [0u8; 1024];
        let mut mean_lp: c_float = 0.0;
        let rc = unsafe {
            frontier_transcribe_ex(
                handle.0.as_ptr(),
                pcm.as_ptr(),
                n_samples,
                task_mode,
                &mut mean_lp,
                out_buf.as_mut_ptr().cast::<c_char>(),
                out_buf.len(),
                err_buf.as_mut_ptr().cast::<c_char>(),
                err_buf.len(),
            )
        };
        if rc != 0 {
            let detail = c_err(&err_buf);
            bail!(
                "{}",
                if detail.is_empty() {
                    "Frontier transcription failed".to_owned()
                } else {
                    detail
                }
            );
        }
        let nul = out_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(out_buf.len());
        Ok((
            String::from_utf8_lossy(&out_buf[..nul]).trim().to_owned(),
            mean_lp,
        ))
    }

    fn run_on(handle: &Handle, pcm: &[f32]) -> Result<String> {
        let n_samples = c_int::try_from(pcm.len()).context("Audio recording too long")?;
        let mut out_buf = vec![0u8; 65_536];
        let mut err_buf = [0u8; 1024];
        let rc = unsafe {
            frontier_transcribe(
                handle.0.as_ptr(),
                pcm.as_ptr(),
                n_samples,
                out_buf.as_mut_ptr().cast::<c_char>(),
                out_buf.len(),
                err_buf.as_mut_ptr().cast::<c_char>(),
                err_buf.len(),
            )
        };
        if rc != 0 {
            let detail = c_err(&err_buf);
            bail!(
                "{}",
                if detail.is_empty() {
                    "Frontier transcription failed".to_owned()
                } else {
                    detail
                }
            );
        }
        let nul = out_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(out_buf.len());
        Ok(String::from_utf8_lossy(&out_buf[..nul]).trim().to_owned())
    }

    /// Transcribe 16 kHz mono float32 audio into UTF-8 Yiddish text, chunking audio >35s at pauses.
    pub fn transcribe(&self, pcm: &[f32]) -> Result<String> {
        self.transcribe_progress(pcm, |_| {})
    }

    /// Transcribe with explicit `speech_en` mode toggle and pause-chunk-aligned proportional
    /// word timings `(word, start_sec, end_sec, confidence)`.
    pub fn transcribe_ex(&self, pcm: &[f32], speech_en: bool) -> Result<(String, Vec<TimedWord>)> {
        let ranges = split_long_audio(pcm);
        if ranges.is_empty() {
            return Ok((String::new(), Vec::new()));
        }
        let task_mode: c_int = i32::from(speech_en);
        let mut loaded = self
            .loaded
            .lock()
            .map_err(|_| anyhow::anyhow!("Frontier engine poisoned"))?;
        let multi = ranges.len() > 1;
        let mut parts = Vec::with_capacity(ranges.len());
        let mut words = Vec::new();
        for (start, end) in ranges {
            let mut slice_start = start;
            let mut slice = &pcm[start..end];
            if multi {
                if !crate::asr::loud_enough(slice) {
                    continue;
                }
                let first_voice = slice.iter().position(|s| s.abs() >= 0.002).unwrap_or(0);
                let last_voice = slice
                    .iter()
                    .rposition(|s| s.abs() >= 0.002)
                    .unwrap_or(slice.len().saturating_sub(1));
                let trim_lo = first_voice.saturating_sub(1_600);
                let trim_hi = (last_voice + 1 + 1_600).min(slice.len());
                slice_start = start + trim_lo;
                slice = &slice[trim_lo..trim_hi];
            }
            let slice_end = slice_start + slice.len();
            let (text, mean_lp) = match Self::run_on_ex(&loaded.handle, slice, task_mode) {
                Err(e) if loaded.unproven_gpu => {
                    let cpu = load_handle(&self.model, false)?;
                    let res = Self::run_on_ex(&cpu, slice, task_mode)?;
                    report_gpu_failure(&e);
                    loaded.handle = cpu;
                    loaded.unproven_gpu = false;
                    self.gpu.store(false, Ordering::Relaxed);
                    res
                }
                res => {
                    loaded.unproven_gpu = false;
                    res?
                }
            };
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let conf = if mean_lp.is_finite() {
                    f64::from(mean_lp).exp().clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let timing_src = if speech_en {
                    trimmed.split("\nEnglish:\n").next().unwrap_or(trimmed)
                } else {
                    trimmed
                };
                let t0 = slice_start as f64 / SAMPLE_RATE as f64;
                let t1 = slice_end as f64 / SAMPLE_RATE as f64;
                words.extend(distribute_chunk_words(timing_src, t0, t1, conf));
                parts.push(trimmed.to_owned());
            }
        }
        Ok((parts.join(" "), words))
    }

    /// Translate UTF-8 text (`"yi-en"` or `"en-yi"`) using the loaded Frontier v3 GGUF LLM.
    pub fn translate(&self, direction: &str, text: &str) -> Result<String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }
        let c_dir = CString::new(direction).context("direction contains NUL")?;
        let c_txt = CString::new(trimmed).context("text contains NUL")?;
        let mut loaded = self
            .loaded
            .lock()
            .map_err(|_| anyhow::anyhow!("Frontier engine poisoned"))?;
        let run_tr = |handle: &Handle| -> Result<String> {
            let mut out_buf = vec![0u8; 65_536];
            let mut err_buf = [0u8; 1024];
            let rc = unsafe {
                frontier_translate(
                    handle.0.as_ptr(),
                    c_dir.as_ptr(),
                    c_txt.as_ptr(),
                    out_buf.as_mut_ptr().cast::<c_char>(),
                    out_buf.len(),
                    err_buf.as_mut_ptr().cast::<c_char>(),
                    err_buf.len(),
                )
            };
            if rc != 0 {
                let detail = c_err(&err_buf);
                bail!(
                    "{}",
                    if detail.is_empty() {
                        "Frontier translation failed".to_owned()
                    } else {
                        detail
                    }
                );
            }
            let nul = out_buf
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(out_buf.len());
            Ok(String::from_utf8_lossy(&out_buf[..nul]).trim().to_owned())
        };
        match run_tr(&loaded.handle) {
            Err(e) if loaded.unproven_gpu => {
                let cpu = load_handle(&self.model, false)?;
                let out = run_tr(&cpu)?;
                report_gpu_failure(&e);
                loaded.handle = cpu;
                loaded.unproven_gpu = false;
                self.gpu.store(false, Ordering::Relaxed);
                Ok(out)
            }
            res => {
                loaded.unproven_gpu = false;
                res
            }
        }
    }
    pub(crate) fn transcribe_progress(
        &self,
        pcm: &[f32],
        preview: impl Fn(&str),
    ) -> Result<String> {
        let ranges = split_long_audio(pcm);
        if ranges.is_empty() {
            return Ok(String::new());
        }
        let mut loaded = self
            .loaded
            .lock()
            .map_err(|_| anyhow::anyhow!("Frontier engine poisoned"))?;
        let multi = ranges.len() > 1;
        let mut parts = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            let mut slice = &pcm[start..end];
            if multi {
                if !crate::asr::loud_enough(slice) {
                    continue;
                }
                let first_voice = slice.iter().position(|s| s.abs() >= 0.002).unwrap_or(0);
                let last_voice = slice
                    .iter()
                    .rposition(|s| s.abs() >= 0.002)
                    .unwrap_or(slice.len().saturating_sub(1));
                let trim_lo = first_voice.saturating_sub(1_600);
                let trim_hi = (last_voice + 1 + 1_600).min(slice.len());
                slice = &slice[trim_lo..trim_hi];
            }
            let text = match Self::run_on(&loaded.handle, slice) {
                Err(e) if loaded.unproven_gpu => {
                    let cpu = load_handle(&self.model, false)?;
                    let text = Self::run_on(&cpu, slice)?;
                    report_gpu_failure(&e);
                    loaded.handle = cpu;
                    loaded.unproven_gpu = false;
                    self.gpu.store(false, Ordering::Relaxed);
                    text
                }
                res => {
                    loaded.unproven_gpu = false;
                    res?
                }
            };
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_owned());
                if multi {
                    preview(&parts.join(" "));
                }
            }
        }
        Ok(parts.join(" "))
    }
}

fn distribute_chunk_words(
    text: &str,
    start_s: f64,
    end_s: f64,
    conf: f64,
) -> Vec<(String, f64, f64, f64)> {
    let toks: Vec<&str> = text.split_whitespace().collect();
    if toks.is_empty() || end_s <= start_s {
        return Vec::new();
    }
    let weights: Vec<usize> = toks.iter().map(|w| w.chars().count().max(1)).collect();
    let total_w: usize = weights.iter().sum();
    let dur = end_s - start_s;
    let round3 = |v: f64| (v * 1000.0).round() / 1000.0;
    let conf_r = round3(conf.clamp(0.0, 1.0));
    let mut cur = start_s;
    let mut out = Vec::with_capacity(toks.len());
    for (w, wt) in toks.into_iter().zip(weights) {
        let span = dur * (wt as f64 / total_w as f64);
        let next = (cur + span).min(end_s);
        out.push((w.to_owned(), round3(cur), round3(next), conf_r));
        cur = next;
    }
    out
}

// Keep unit tests focused on error handling.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_gguf_returns_clean_error() {
        let bogus = Path::new("/nonexistent/frontier-missing.gguf");
        let err = match Engine::load(bogus, Compute::Cpu) {
            Ok(_) => panic!("expected error for missing GGUF"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("Cannot load"));
    }

    #[test]
    fn corrupt_gguf_returns_clean_error() {
        let dir = std::env::temp_dir().join(format!("3y-badgguf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("bad.gguf");
        std::fs::write(&file, b"NOT_A_GGUF_FILE").unwrap();
        let err = match Engine::load(&file, Compute::Cpu) {
            Ok(_) => panic!("expected error for corrupt GGUF"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("Cannot open GGUF") || err.to_string().contains("Cannot load")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn split_long_audio_keeps_short_and_splits_at_pauses() {
        assert!(split_long_audio(&[]).is_empty());

        let short = vec![0.1f32; 32 * SAMPLE_RATE];
        assert_eq!(split_long_audio(&short), vec![(0, short.len())]);

        let mut speech = vec![0.2f32; 75 * SAMPLE_RATE];
        // Silent pause centered around 24.5s and 49.5s.
        speech[24 * SAMPLE_RATE..25 * SAMPLE_RATE].fill(0.0);
        speech[49 * SAMPLE_RATE..50 * SAMPLE_RATE].fill(0.0);
        let chunks = split_long_audio(&speech);
        assert_eq!(chunks.len(), 3);
        assert!(chunks[0].1 >= 24 * SAMPLE_RATE && chunks[0].1 <= 25 * SAMPLE_RATE);
        assert!(chunks[1].1 >= 49 * SAMPLE_RATE && chunks[1].1 <= 50 * SAMPLE_RATE);
        assert_eq!(chunks.last().unwrap().1, speech.len());

        let continuous = vec![0.2f32; 75 * SAMPLE_RATE];
        let c_chunks = split_long_audio(&continuous);
        assert!(c_chunks.len() >= 3);
        for (a, b) in c_chunks {
            assert!(b - a <= CHUNK_TAIL_MAX_SAMPLES);
        }
    }

    #[test]
    fn inspect_and_quantize_reject_invalid_inputs() {
        let missing = Path::new("/nonexistent/frontier-missing.gguf");
        assert!(inspect(missing).is_err());

        let err = quantize(missing, Path::new("/tmp/out.gguf"), "bad_preset", None).unwrap_err();
        assert!(err.to_string().contains("Unknown preset"));
    }

    #[test]
    fn lexicon_3ylx_llama3_bpe_and_lk_bigram_selftest() {
        let path = std::env::temp_dir().join(format!("3y-lex-{}.3ylx", uuid::Uuid::new_v4()));
        // Build tiny sorted 3YLX v1 binary:
        // 0: "איך" (cls=1 YIDDISH)
        // 1: "באשטעל" (cls=1 YIDDISH — tests prefix+suffix stem: געבאשטעלט)
        // 2: "הש\"ס" (cls=2 LK_ARAMAIC)
        // 3: "סיום" (cls=2 LK_ARAMAIC), bigram (3 -> 2, bonus=3.5)
        let words: &[(&str, u8, f32)] = &[
            ("איך", 1, 9.0),
            ("באשטעל", 1, 5.0),
            ("הש\"ס", 2, 7.0),
            ("סיום", 2, 7.5),
        ];
        let mut sorted: Vec<(&[u8], u8, f32)> = words
            .iter()
            .map(|(s, c, l)| (s.as_bytes(), *c, *l))
            .collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));

        let id_of = |w: &str| -> u32 {
            u32::try_from(sorted.iter().position(|x| x.0 == w.as_bytes()).unwrap()).unwrap()
        };

        let mut buf = Vec::new();
        buf.extend_from_slice(b"3YLX");
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&u32::try_from(sorted.len()).unwrap().to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes()); // 1 LK bigram
        for (wb, cls, lf) in &sorted {
            buf.push(*cls);
            buf.extend_from_slice(&lf.to_le_bytes());
            buf.extend_from_slice(&u16::try_from(wb.len()).unwrap().to_le_bytes());
            buf.extend_from_slice(wb);
        }
        buf.extend_from_slice(&id_of("סיום").to_le_bytes());
        buf.extend_from_slice(&id_of("הש\"ס").to_le_bytes());
        buf.extend_from_slice(&3.5f32.to_le_bytes());
        std::fs::write(&path, &buf).unwrap();

        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let mut err_buf = [0u8; 512];
        let rc = unsafe {
            frontier_lex_selftest(c_path.as_ptr(), err_buf.as_mut_ptr().cast(), err_buf.len())
        };
        std::fs::remove_file(&path).ok();
        assert_eq!(rc, 0, "selftest failed: {}", c_err(&err_buf));
    }

    #[test]
    fn bpe_encode_decode_roundtrip_selftest() {
        fn gpt2_b2u(bytes: &[u8]) -> String {
            let mut bs: Vec<u16> = (33..=126).chain(161..=172).chain(174..=255).collect();
            let mut cs = bs.clone();
            let mut extra = 0u16;
            for b in 0..=255u16 {
                if !bs.contains(&b) {
                    bs.push(b);
                    cs.push(256 + extra);
                    extra += 1;
                }
            }
            let mut out = String::new();
            for &b in bytes {
                let idx = bs.iter().position(|&x| x == u16::from(b)).unwrap();
                out.push(char::from_u32(u32::from(cs[idx])).unwrap());
            }
            out
        }

        let mut tok_strings: Vec<String> = (0u8..=255u8).map(|b| gpt2_b2u(&[b])).collect();
        let hell = gpt2_b2u(b"Hell");
        let hello = gpt2_b2u(b"Hello");
        let shalom = gpt2_b2u("שלום".as_bytes());
        let world = gpt2_b2u(b" world");
        tok_strings.push(hell.clone());
        tok_strings.push(hello);
        tok_strings.push(shalom.clone());
        tok_strings.push(world);

        let merge_strings = [
            format!("{} {}", gpt2_b2u(b"He"), gpt2_b2u(b"ll")),
            format!("{hell} {}", gpt2_b2u(b"o")),
            format!(
                "{} {}",
                gpt2_b2u("של".as_bytes()),
                gpt2_b2u("ום".as_bytes())
            ),
            format!("{} {}", gpt2_b2u(b" w"), gpt2_b2u(b"orld")),
        ];

        let c_toks: Vec<CString> = tok_strings
            .iter()
            .map(|s| CString::new(s.as_str()).unwrap())
            .collect();
        let tok_ptrs: Vec<*const c_char> = c_toks.iter().map(|c| c.as_ptr()).collect();
        let c_merges: Vec<CString> = merge_strings
            .iter()
            .map(|s| CString::new(s.as_str()).unwrap())
            .collect();
        let merge_ptrs: Vec<*const c_char> = c_merges.iter().map(|c| c.as_ptr()).collect();

        let sample = "שלום עליכם! Hello, world! I'm testing 1234.";
        let c_sample = CString::new(sample).unwrap();
        let mut out_buf = [0u8; 512];
        let mut err_buf = [0u8; 512];
        let rc = unsafe {
            frontier_bpe_selftest(
                tok_ptrs.as_ptr(),
                c_int::try_from(tok_ptrs.len()).unwrap(),
                merge_ptrs.as_ptr(),
                c_int::try_from(merge_ptrs.len()).unwrap(),
                c_sample.as_ptr(),
                out_buf.as_mut_ptr().cast(),
                out_buf.len(),
                err_buf.as_mut_ptr().cast(),
                err_buf.len(),
            )
        };
        assert_eq!(rc, 0, "bpe selftest failed: {}", c_err(&err_buf));
        assert_eq!(c_err(&out_buf), sample);
    }

    #[test]
    fn proportional_word_timings_handle_empty_and_spans() {
        assert!(distribute_chunk_words("", 0.0, 5.0, 0.99).is_empty());
        assert!(distribute_chunk_words("שלום", 2.0, 2.0, 0.99).is_empty());
        let w = distribute_chunk_words("אידיש וועלט", 1.0, 4.0, 0.9876);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].0, "אידיש");
        assert_eq!(w[1].0, "וועלט");
        assert!((w[0].1 - 1.0).abs() < 1e-6);
        assert!(w[0].2 > w[0].1 && (w[0].2 - w[1].1).abs() < 1e-6);
        assert!((w[1].2 - 4.0).abs() < 1e-6);
        assert!((w[0].3 - 0.988).abs() < 1e-6);
    }
}
