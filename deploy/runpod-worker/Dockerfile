# Multi-stage CUDA 12.4 image for 3Yiddish Frontier v4 Runpod Serverless Queue worker.
# Fits 12 GB+ GPUs (~8.6 GiB VRAM on beam=1; ~9.6 GiB peak VRAM on beam=4).
ARG CUDA_ARCH="80;86;89;90"

FROM nvidia/cuda:12.4.1-devel-ubuntu22.04 AS builder
ARG CUDA_ARCH
ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    ca-certificates \
    clang \
    cmake \
    curl \
    git \
    libasound2-dev \
    libclang-dev \
    libpulse-dev \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain stable --profile minimal

WORKDIR /src
COPY . .

ENV CMAKE_CUDA_ARCHITECTURES=${CUDA_ARCH}
RUN cargo build --release --no-default-features --features cuda --bin 3yiddish \
    && cp /src/target/release/3yiddish /usr/local/bin/3yiddish

FROM nvidia/cuda:12.4.1-runtime-ubuntu22.04
ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libasound2 \
    libgomp1 \
    libpulse0 \
    python3 \
    python3-pip \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY deploy/runpod-worker/requirements.txt /app/requirements.txt
RUN pip3 install --no-cache-dir -r /app/requirements.txt

COPY --from=builder /usr/local/bin/3yiddish /usr/local/bin/3yiddish
COPY deploy/runpod-worker/handler.py /app/handler.py

ENV THREE_YIDDISH_BIN=/usr/local/bin/3yiddish \
    THREE_YIDDISH_HOME=/tmp/3yiddish-home \
    MODEL_PATH=/runpod-volume/models/yiddish-frontier-v4-q4_k_m.gguf \
    COMPUTE_MODE=gpu \
    FRONTIER_BEAM_SIZE=4 \
    R2_EPHEMERAL_BUCKET=3yiddish-ephemeral \
    PYTHONUNBUFFERED=1

CMD ["python3", "-u", "/app/handler.py"]
