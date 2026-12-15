# Contributing

- **Build:** `cargo build --release` (needs a C/C++17 toolchain, CMake and clang; on Linux
  also `libasound2-dev`). Both the native Frontier 7B `ggml` engine (`cpp/frontier_ggml.cpp`)
  and `whisper.cpp` (via `whisper-rs`) compile into the single binary.
- **Check:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`.
- **Models** are trained elsewhere; Frontier 7B GGUF weights live on Hugging Face
  (`TripleU613/3Yiddish-Frontier-7B`) and are referenced by `models/latest.json`
  (`model-latest` on GitHub). Older Whisper candidates used the *Promote model* workflow.
- **Releases** require a unified version bump and manual dispatch on the matching
  `vX.Y.Z` tag. `release.yml` publishes CLI+TUI binaries and desktop GUI packages
  together; `android-release.yml` signs the single Android APK on the same tag for
  review and attachment. See [client CI](docs/client-ci.md).

By contributing code you agree to license it under [PolyForm Noncommercial 1.0.0](LICENSE), unless the component specifies a separate license.
