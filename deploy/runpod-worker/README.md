# 3Yiddish Frontier v4 Runpod Worker (`deploy/runpod-worker/`)

Runpod Serverless Queue adapter and Always-Warm Hot GPU Pod server wrapping a single persistent `3yiddish worker-stdio` subprocess around **`yiddish-frontier-v4-q4_k_m.gguf`** (`8.05 GiB`, zero sidecars).

## 1. Frozen Broker Contract (`broker/worker.mjs`)

- **Synchronous Translation (`/runsync`):**
  - Request `input`:
    ```json
    {"mode": "translate", "direction": "yi-en" | "en-yi", "text": "..."}
    ```
  - Response `output`:
    ```json
    {"text": "..."}
    ```
  - Skips the 6.5B acoustic encoder and runs MameLoshnLM prefill + greedy decode directly in `cpp/frontier_ggml.cpp` (`frontier_translate`).
- **Asynchronous Audio (`/run`):**
  - Request `input`:
    ```json
    {
      "mode": "stt" | "speech_en",
      "r2_key": "ephemeral/...",
      "audio_url": "<optional http(s) URL>",
      "filename": "recording.wav",
      "audio_bytes_len": 12345
    }
    ```
  - Response `output`:
    ```json
    {
      "text": "...",
      "audio_ms": 60000,
      "words": [{"word": "אידיש", "start": 0.0, "end": 0.5, "confidence": 0.99}]
    }
    ```
  - **Word timings note:** `3yiddish` produces pause-chunk-aligned proportional word spans (across the Yiddish transcript portion when `mode == "speech_en"`) weighted by character count and scalar mean sequence probability `exp(mean_lp)` (synthetic-equivalent coarse spans, not acoustic forced alignment).
- **Zero-Retention & Failure Contract:**
  - Ephemeral audio files are isolated inside `tempfile.mkdtemp(prefix="3y_job_")` and unlinked in `finally:` immediately after inference (both success and failure).
  - Never logs transcripts, user text, audio bytes, signed URLs, or credentials.
  - Validation or inference errors return `{"error": "..."}` so Runpod marks the job `FAILED` and `broker/worker.mjs` issues an automatic full credit refund.

## 2. Hardware Sizing & Runpod Endpoint Settings

- **GGUF Artifact:** `yiddish-frontier-v4-q4_k_m.gguf` (`8.05 GiB`, single package — no loose `.3ylx` sidecars).
- **Measured VRAM:**
  - `8,774 MiB` (`8.57 GiB` live resident on `beam=1`, FlashAttention FP16 KV cache, fits comfortably on **12 GB+ Ampere/Ada GPUs**).
  - `~9.6 GiB` peak on `beam=4` (`2048`-token KV cache, fits **16 GB+ GPUs**).
- **Recommended Runpod Serverless GPU Tiers (live catalog, USD/hr serverless active):**
  - **16–20 GB Tier (`$0.58/hr`):** `NVIDIA RTX 4000 Ada Generation` (`20 GB`, `ADA_24/AMPERE_16`) or `NVIDIA RTX A4000` (`16 GB`).
  - **24 GB High-Headroom Tier (`$0.75/hr`):** `NVIDIA L4` (`24 GB`, directly CUDA-verified).
- **Required Endpoint Settings:**
  - `minCudaVersion`: `"12.8"` *(or `"12.4"` compatible host; pin `"12.8"` per Runpod provisioning rule)*
  - `scalerType`: `"QUEUE_DELAY"` / `executionTimeout`: `600000` ms (10 min; non-zero required in v2 API)
  - `maxConcurrency` per worker: `1` (single GPU-locked GGUF context per container)
  - `containerDiskInGb`: `15` GB (if GGUF on Network Volume at `/runpod-volume/models/...`) or `25` GB (if baked into image `/models/...`).

## 3. Environment Variables & Secrets

| Name | Required | Default / Example | Purpose |
| --- | --- | --- | --- |
| `MODEL_PATH` | Yes | `/runpod-volume/models/yiddish-frontier-v4-q4_k_m.gguf` | Path to single Frontier v4 GGUF inside container |
| `R2_EPHEMERAL_BUCKET` | If `r2_key` used | `3yiddish-ephemeral` | R2 bucket holding ephemeral `ephemeral/...` audio |
| `R2_ACCOUNT_ID` or `R2_ENDPOINT_URL` | If `r2_key` used | `<cf_account_id>` | Cloudflare R2 S3 endpoint |
| `R2_ACCESS_KEY_ID` | If `r2_key` used *(Secret)* | Runpod Secret | Scoped R2 read credential |
| `R2_SECRET_ACCESS_KEY` | If `r2_key` used *(Secret)* | Runpod Secret | Scoped R2 read credential |
| `FRONTIER_BEAM_SIZE` | No | `4` | Beam width (`1..8`) |
| `COMPUTE_MODE` | No | `gpu` | `gpu` or `cpu` |
| `THREE_YIDDISH_BIN` | No | `/usr/local/bin/3yiddish` | Binary path |

## 4. Verification Matrix (`$0` Local Scope)

| Check | Status | Notes |
| --- | --- | --- |
| `handler.py` & `test_handler.py` syntax + unit/smoke suite | **Passed (local)** | `python3 -m unittest discover -s deploy/runpod-worker -v` (synthetic WAV over local HTTP server, mock R2 S3 `r2_key`, `speech_en`/`translate` contracts, temp-dir unlink on failure, mock `worker-stdio` restart) |
| Rust/C++ `frontier` BPE round-trip + word timings | **Passed (local)** | `cargo test --no-default-features --lib frontier` (`8 passed; 0 failed`) |
| `3yiddish worker-stdio --help` CLI wiring | **Passed (local)** | Binary builds cleanly with `--no-default-features --bin 3yiddish` |
| Docker image build (`--features cuda`) | **Multi-stage CUDA recipe** | Multi-stage CUDA 12.4 recipe (build on CUDA host or Runpod container with `CMAKE_CUDA_ARCHITECTURES="80;86;89;90"`) |
## 5. Always-Warm Hot GPU Pod (`pod_server.py` + `pod_start.sh`)

For zero-cold-start live captions, speech-to-English, short recordings, and translations, the hot GPU Pod serves `/health` and authenticated `POST /v1/infer` directly via `pod_server.py` wrapped by the `flock`-guarded supervisor `pod_start.sh` (`FRONTIER_BEAM_SIZE="1"`):

- **Priority GPU gate:** live finals (`X-3Y-Final: 1`), recordings, and translations jump ahead of lower-priority rolling previews (`X-3Y-Final: 0`).
- **Stale preview drop:** queued rolling previews waiting `> 1.2s` exit immediately with HTTP `409 {"error": "stale_preview"}` so `broker/worker.mjs` returns `200 {skipped: true}` without aborting Live Mode.
- **Dead-silence short-circuit:** pure-silence live 16-bit mono PCM WAV chunks skip the GPU in `<1ms`.
- **Zero-retention RAM scratch:** temp audio is written directly to `/dev/shm` (`0600`) and unlinked in `finally:`.
- **Serverless batch entrypoint:** `start.sh` unpacks `/runpod-volume/worker/pydeps.tar.gz` to local NVMe `/tmp/pydeps` and launches `handler.py` for scale-to-zero fallback and large recordings (`> 6 MiB` / `> 2 min`).
