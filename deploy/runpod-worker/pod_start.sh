#!/usr/bin/env bash
set -euo pipefail
exec 9>/tmp/pod_start.lock
flock -n 9 || { echo "[pod_start] already running" >&2; exit 0; }
export LD_LIBRARY_PATH="/runpod-volume/lib:/usr/local/cuda/lib64:${LD_LIBRARY_PATH:-}"
export PYTHONPATH="/runpod-volume/worker:${PYTHONPATH:-}"
export THREE_YIDDISH_BIN="/runpod-volume/bin/3yiddish"
export THREE_YIDDISH_HOME="/tmp/3yiddish-home"
export MODEL_PATH="/runpod-volume/models/yiddish-frontier-v4-q4_k_m.gguf"
export COMPUTE_MODE="gpu"
export FRONTIER_BEAM_SIZE="1"
export POD_TOKEN_FILE="/runpod-volume/worker/.pod_token"
export PORT="8000"
export PYTHONUNBUFFERED="1"
mkdir -p "$THREE_YIDDISH_HOME"
while true; do
  python3 -u /runpod-volume/worker/pod_server.py || true
  sleep 2
done
