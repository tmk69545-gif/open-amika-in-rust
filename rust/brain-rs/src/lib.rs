//! Pure-Rust OpenAmika Brain (`brain/`) and on-demand Embedder (`brain/embed_server.py`).

#![forbid(unsafe_code)]

pub mod advise;
pub mod controls;
pub mod embed;
pub mod engine;
pub mod extract;
pub mod local;
pub mod memory;
pub mod origin;
pub mod persona;
pub mod providers;
pub mod tools;
pub mod usage;

pub use engine::{BrainConfig, BrainServer, build_router, serve};
