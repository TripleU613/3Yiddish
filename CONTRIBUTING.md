# Contributing

- **Build:** `cargo build --release` (needs a C/C++17 toolchain, CMake and clang; on Linux
  also `libasound2-dev`). Both the native Frontier 7B `ggml` engine (`cpp/frontier_ggml.cpp`)
  and `whisper.cpp` (via `whisper-rs`) compile into the single binary.
- **Check:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`.
- **Models** are trained elsewhere; Frontier 7B GGUF weights live on Hugging Face
  (`TripleU613/3Yiddish-Frontier-7B`) and are referenced by `models/latest.json`
  (`model-latest` on GitHub). Older Whisper candidates used the *Promote model* workflow.
- **Releases:** bump `version` in `Cargo.toml`, tag `vX.Y.Z`, push the tag. The *Release*
  workflow builds every platform and publishes the binaries and installers.

By contributing you agree your contribution is licensed under CC BY-NC-SA 4.0.
