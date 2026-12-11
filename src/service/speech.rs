use super::{App, Error, LoadedEngine, MAX_AUDIO, Result, SpeechRequest, validate_text};
use crate::asr::Compute;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

impl App {
    pub(super) async fn speak(&self, input: SpeechRequest) -> Result<Response> {
        validate_text(&input.input)?;
        if input.input.chars().count() > 2000 {
            return Err(Error::bad("Speak input is limited to 2000 characters"));
        }
        let endpoint = self.config.speak.as_ref().ok_or_else(|| {
            Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Speak is not configured".into(),
            )
        })?;
        if endpoint.placeholder() {
            return Err(Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Speak model is a placeholder".into(),
            ));
        }
        if input.model.as_ref().is_some_and(|m| m != &endpoint.model) {
            return Err(Error::bad("Unknown Speak model"));
        }
        if input.voice.as_deref().unwrap_or("default") != "default"
            || input.response_format.as_deref().unwrap_or("wav") != "wav"
        {
            return Err(Error::bad(
                "This Speak model supports voice=default and response_format=wav",
            ));
        }
        let mut request=self.client.post(&endpoint.url).json(&json!({"model":endpoint.model,"input":input.input,"voice":"default","response_format":"wav"}));
        if let Some(key) = endpoint.key().map_err(|_| {
            Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Speak credential missing".into(),
            )
        })? {
            request = request.bearer_auth(key);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| Error::upstream("Speak endpoint could not be reached or timed out"))?;
        if !response.status().is_success() {
            if matches!(
                response.status(),
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            ) {
                let detail: Value = response.json().await.unwrap_or(Value::Null);
                let message = detail["detail"]
                    .as_str()
                    .unwrap_or("Speak rejected this text; check the input");
                return Err(Error::bad(&message.chars().take(240).collect::<String>()));
            }
            return Err(Error::upstream(&format!(
                "Speak endpoint returned HTTP {}",
                response.status().as_u16()
            )));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::upstream("Could not read Speak audio"))?
        {
            if bytes.len() + chunk.len() > MAX_AUDIO {
                return Err(Error::upstream("Speak audio exceeds 25 MiB"));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() < 44 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(Error::upstream("Speak returned invalid WAV audio"));
        }
        normalize_speech_volume(&mut bytes);
        Ok((
            [
                ("content-type", "audio/wav"),
                ("content-disposition", "attachment; filename=3yiddish.wav"),
            ],
            bytes,
        )
            .into_response())
    }

    /// What transcription runs on: the user's choice, or the CPU when the GPU is not usable.
    fn compute(&self) -> Compute {
        if self.gpu_chosen.load(Ordering::Relaxed) && self.gpu_ok.load(Ordering::Relaxed) {
            Compute::Gpu
        } else {
            Compute::Cpu
        }
    }

    pub(super) fn compute_status(&self) -> Value {
        json!({"mode": self.compute().name(), "gpu_available": self.gpu_ok.load(Ordering::Relaxed)})
    }

    /// Switch between GPU and CPU and remember it. The loaded engine is only dropped here; the
    /// next transcription loads the new one, and one already running finishes on its own.
    pub(super) fn set_compute(&self, mode: &str) -> Result<Value> {
        let compute =
            Compute::parse(mode).ok_or_else(|| Error::bad("mode must be \"gpu\" or \"cpu\""))?;
        if compute == Compute::Gpu && !self.gpu_ok.load(Ordering::Relaxed) {
            return Err(Error(
                StatusCode::CONFLICT,
                "No usable GPU on this computer; Transcribe stays on the CPU".into(),
            ));
        }
        crate::asr::remember_at(&self.compute_file, compute).map_err(|e| {
            Error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Cannot save the GPU/CPU choice: {e}"),
            )
        })?;
        self.gpu_chosen
            .store(compute == Compute::Gpu, Ordering::Relaxed);
        // Never wait for a model that is loading: `local_engine` also reloads on a mismatch.
        if let Ok(mut slot) = self.asr.try_lock()
            && slot.as_ref().is_some_and(|(_, e)| e.compute() != compute)
        {
            *slot = None;
        }
        Ok(self.compute_status())
    }

    /// The engine for the installed model, loading or reloading it when the version or the
    /// GPU/CPU choice changed.
    fn local_engine(
        &self,
    ) -> std::result::Result<Option<(String, Arc<crate::asr::Engine>)>, String> {
        let Some((version, model, vad)) = crate::model::current(&crate::paths::models()) else {
            return Ok(None);
        };
        let mut slot = self
            .asr
            .lock()
            .map_err(|_| "Transcribe engine poisoned".to_owned())?;
        let compute = self.compute();
        if slot
            .as_ref()
            .is_none_or(|(v, e)| *v != version || e.compute() != compute)
        {
            let engine = crate::asr::Engine::load(&model, vad.as_deref(), compute)
                .map_err(|e| e.to_string())?;
            if engine.compute() != compute {
                // The engine fell back to the CPU: stop offering the GPU for this run.
                self.gpu_ok.store(false, Ordering::Relaxed);
            }
            *slot = Some((version, Arc::new(engine)));
        }
        Ok(slot.clone())
    }

    /// Run the installed model on a recording: the answer, and the engine that ran it (read
    /// afterwards: a graphics card that fails moves the work to the CPU midway).
    async fn transcribe_on(
        &self,
        (version, engine): LoadedEngine,
        bytes: Vec<u8>,
    ) -> Result<(Value, &'static str)> {
        let gpu_ok = self.gpu_ok.clone();
        let (text, compute, audio_ms, took_ms, gpu_fallback) =
            tokio::task::spawn_blocking(move || {
                let pcm = crate::asr::decode(bytes)?;
                let audio_ms = u64::try_from(pcm.len())
                    .unwrap_or(u64::MAX)
                    .saturating_mul(1000)
                    / 16_000;
                let before = engine.compute();
                let started = std::time::Instant::now();
                let text = engine.transcribe(&pcm);
                let took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let gpu_fallback = before == Compute::Gpu && engine.compute() != before;
                if gpu_fallback {
                    // First use failed on the GPU and the engine moved to the CPU.
                    gpu_ok.store(false, Ordering::Relaxed);
                }
                text.map(|text| (text, engine.compute(), audio_ms, took_ms, gpu_fallback))
            })
            .await
            .map_err(|_| Error::upstream("Transcribe engine crashed"))?
            .map_err(|e| Error::bad(&e.to_string()))?;
        Ok((
            json!({
                "text": text,
                "language": "yi",
                "model": format!("3Yiddish-Transcribe {version}"),
                "engine": compute.name(),
                "gpu_fallback": gpu_fallback,
                "audio_ms": audio_ms,
                "took_ms": took_ms,
            }),
            compute.name(),
        ))
    }

    /// The playground's draft: always our own installed model, even where a transcription
    /// endpoint is configured (that one answers only when no model is installed). Returns the
    /// text and what wrote it: `{"name": ..., "engine": "gpu" | "cpu" | "endpoint"}`.
    pub(crate) async fn draft(&self, bytes: Vec<u8>) -> Result<(String, Value)> {
        let (answer, engine) = match self
            .local_engine()
            .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e))?
        {
            Some(loaded) => self.transcribe_on(loaded, bytes).await?,
            None => (self.transcribe(bytes).await?, "endpoint"),
        };
        Ok((
            answer["text"].as_str().unwrap_or_default().to_owned(),
            json!({"name": answer["model"], "engine": engine}),
        ))
    }

    pub(crate) async fn transcribe(&self, bytes: Vec<u8>) -> Result<Value> {
        if bytes.is_empty() || bytes.len() > MAX_AUDIO {
            return Err(Error::bad("Audio must contain 1 byte..25 MiB"));
        }
        // A configured transcription endpoint wins; otherwise the installed model runs in-process.
        if self.config.transcribe.is_none()
            && let Some(loaded) = self
                .local_engine()
                .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e))?
        {
            return Ok(self.transcribe_on(loaded, bytes).await?.0);
        }
        let endpoint = self.config.transcribe.as_ref().ok_or_else(|| {
            Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "No Transcribe model yet: click the arrow at the top of the app, or run `3yiddish model pull`"
                    .into(),
            )
        })?;
        if endpoint.placeholder() {
            return Err(Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Transcribe model is a placeholder".into(),
            ));
        }
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name("recording.wav")
            .mime_str("application/octet-stream")
            .map_err(|_| Error::bad("Invalid audio"))?;
        let form = reqwest::multipart::Form::new()
            .part("file", part)
            .text("model", endpoint.model.clone())
            .text("language", "yi");
        let mut request = self.client.post(&endpoint.url).multipart(form);
        if let Some(key) = endpoint.key().map_err(|_| {
            Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "ASR credential missing".into(),
            )
        })? {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|_| Error::upstream("ASR endpoint could not be reached or timed out"))?;
        if !response.status().is_success() {
            return Err(Error::upstream(&format!(
                "ASR endpoint returned HTTP {}",
                response.status().as_u16()
            )));
        }
        // The provider response is bounded before deserialization.
        let mut response = response;
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::upstream("Could not read ASR response"))?
        {
            if body.len() + chunk.len() > 1024 * 1024 {
                return Err(Error::upstream("ASR response exceeds limit"));
            }
            body.extend_from_slice(&chunk);
        }
        let result: Value = serde_json::from_slice(&body)
            .map_err(|_| Error::upstream("ASR returned invalid JSON"))?;
        let text = result
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::upstream("ASR returned no transcript"))?;
        Ok(json!({"text":text,"language":"yi","model":endpoint.model}))
    }
}

// Raise quiet PCM16 speech without clipping, changing timing, or amplifying silence.
pub(super) fn normalize_speech_volume(bytes: &mut [u8]) {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return;
    }
    let mut offset = 12usize;
    let mut pcm16 = false;
    let mut data = None;
    while offset + 8 <= bytes.len() {
        let Ok(raw_size) = <[u8; 4]>::try_from(&bytes[offset + 4..offset + 8]) else {
            return;
        };
        let size = u32::from_le_bytes(raw_size) as usize;
        let start = offset + 8;
        let Some(end) = start.checked_add(size).filter(|end| *end <= bytes.len()) else {
            return;
        };
        match &bytes[offset..offset + 4] {
            b"fmt " if size >= 16 => {
                pcm16 = bytes[start..start + 2] == 1u16.to_le_bytes()
                    && bytes[start + 14..start + 16] == 16u16.to_le_bytes();
            }
            b"data" => data = Some(start..end),
            _ => {}
        }
        let Some(next) = end.checked_add(size & 1) else {
            return;
        };
        offset = next;
    }
    if !pcm16 {
        return;
    }
    let Some(range) = data else {
        return;
    };
    let samples = &mut bytes[range];
    let peak = samples
        .as_chunks::<2>()
        .0
        .iter()
        .map(|s| i32::from(i16::from_le_bytes([s[0], s[1]])).abs())
        .max()
        .unwrap_or(0);
    if peak == 0 || peak >= 22936 {
        return;
    }
    let gain = (22936.0 / f64::from(peak)).min(32.0);
    for sample in samples.as_chunks_mut::<2>().0 {
        let value = f64::from(i16::from_le_bytes([sample[0], sample[1]]));
        #[expect(
            clippy::cast_possible_truncation,
            reason = "scaled sample is clamped to i16::MIN..=i16::MAX"
        )]
        let adjusted = (value * gain).round().clamp(-32768.0, 32767.0) as i16;
        sample.copy_from_slice(&adjusted.to_le_bytes());
    }
}
