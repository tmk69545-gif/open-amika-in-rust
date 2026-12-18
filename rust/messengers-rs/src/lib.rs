//! Pure-Rust OpenAmika messengers service (`config`, `text`, `listen`, `advisors`,
//! `brain`, `outbox`, `telegram`, `discord`, `service`, `http`).

#![forbid(unsafe_code)]

pub mod advisors;
pub mod brain;
pub mod config;
pub mod discord;
pub mod http;
pub mod listen;
pub mod outbox;
pub mod service;
pub mod telegram;
pub mod text;
