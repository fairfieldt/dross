//! SDL 3 for native programs. The library is upstream's, built from its pinned source (`fetch.py`, `build.rs`); its
//! video and audio drivers are `platform/SDL_dross*.c`, on the program's one window and its audio view.
//!
//! The program opens its window and gives it to `install` before it calls SDL.
pub mod input;

#[cfg(feature = "native")]
mod audio;
#[cfg(feature = "native")]
mod window;

#[cfg(feature = "native")]
pub use audio::install as install_audio;
#[cfg(feature = "native")]
pub use window::{install, show};
