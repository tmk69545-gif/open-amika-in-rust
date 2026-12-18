//! Low-memory pure-Rust OpenAmika voice synthesizer & Socket.IO gateway (`vendor/tts-engine/`).

#![forbid(unsafe_code)]

pub mod audio;
pub mod engine;
pub mod server;
pub mod speaker;
pub mod text;
