//! Pure-Rust OpenAmika speech gateway, Web UI host, VAD/ASR, TTS/Brain
//! Socket.IO clients, avatar/stage cache, and `/ws/dialog` orchestrator.

#![forbid(unsafe_code)]

pub mod cache;
pub mod dialog;
pub mod guard;
pub mod parser;
pub mod server;
pub mod timeline;
pub mod vad_asr;
pub mod voice;
