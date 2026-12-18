//! Pure-Rust desktop pet window launcher, geometry state, AppArmor helper,
//! and Unix-socket single-instance IPC (compatible with `pet.py` and `speech/pet_window.py`).

#![forbid(unsafe_code)]

pub mod apparmor;
pub mod geometry;
pub mod ipc;
#[cfg(feature = "pet-webview")]
pub mod webview;
pub mod window;

pub use geometry::{DEFAULT_SIZE, Geometry, GeometrySaver, MARGIN, MIN_SIZE};
pub use ipc::HandoverState;
