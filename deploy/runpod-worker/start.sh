#!/usr/bin/env bash
set -euo pipefail
if [ ! -f /tmp/pydeps/.ready ]; then
  mkdir -p /tmp/pydeps
  tar -xzf /runpod-volume/worker/pydeps.tar.gz -C /tmp
  touch /tmp/pydeps/.ready
fi
export LD_LIBRARY_PATH="/runpod-volume/lib:/usr/local/cuda/lib64:${LD_LIBRARY_PATH:-}"
export PYTHONPATH="/tmp/pydeps:${PYTHONPATH:-}"
export THREE_YIDDISH_BIN="/runpod-volume/bin/3yiddish"
export THREE_YIDDISH_HOME="/tmp/3yiddish-home"
export MODEL_PATH="/runpod-volume/models/yiddish-frontier-v4-q4_k_m.gguf"
export COMPUTE_MODE="gpu"
export FRONTIER_BEAM_SIZE="4"
export PYTHONUNBUFFERED="1"
mkdir -p "$THREE_YIDDISH_HOME"
exec python3 -u /runpod-volume/worker/handler.py
