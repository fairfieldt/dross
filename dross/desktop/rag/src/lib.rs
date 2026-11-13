//! Rag: a newsreader for qoi. Reddit read the way a Usenet reader read news —
//! groups on the left, posts above, the article and its replies below.
//!
//! `api` and `request` are the server's shapes and the asking; `net` is the thread that
//! carries them; `model` is everything that isn't a control; `window` is the window.
//! The whole behaviour is written out in `SPEC.md`.
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod age;
pub mod api;
pub mod external;
// The toolbar's pictures (1.3).
pub mod icons;
pub mod model;
// Threads and sockets: the host's for tests, dross's for the program.
#[cfg(any(feature = "std", feature = "app"))]
pub mod net;
pub mod read;
pub mod reddit;
pub mod request;
pub mod rows;
pub mod store;
pub mod thread_doc;
pub mod window;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub use window::{App, HEIGHT, MIN_HEIGHT, MIN_WIDTH, WIDTH};
