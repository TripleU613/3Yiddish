//! Internal library modules backing the 3Yiddish CLI binaries and integration tests.

pub(crate) mod art;
pub mod asr;
pub(crate) mod audio;
pub mod chat;
pub mod config;
pub mod dictate;
pub mod eval;
pub mod font;
pub mod freebench;
pub mod frontier;
pub mod knowledge;
pub mod model;
#[cfg(feature = "omni")]
pub(crate) mod omni;
pub mod paths;
pub mod phone;
pub mod service;
pub mod share;
pub mod tui;
pub mod update;
pub(crate) mod wordcheck;
