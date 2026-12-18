//! Pure-Rust OpenAmika vision service (`vision/vlm_service.py`):
//! `/ws/vlm_feed` subscriber, 64x48 grayscale frame-diff gate, multimodal HTTP
//! backends (Ollama / OpenAI-compatible), and `/api/latest` + `/api/health`.

#![forbid(unsafe_code)]

pub mod backend;
pub mod frame;
pub mod service;
