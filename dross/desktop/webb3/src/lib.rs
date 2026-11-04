//! A webb3 client: tasks, what they say, the inbox, and starting new tasks. `window` is the
//! window's logic, `net` talks to the server on threads of its own, and the program in
//! `bin/oscar-webb3.rs` joins them.
pub mod api;
pub mod http;
pub mod image;
pub mod markdown;
pub mod net;
pub mod tags;
pub mod text;
pub mod transcript;
pub mod window;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub use net::{Net, News, Request};
pub use window::{App, HEIGHT, MIN_HEIGHT, MIN_WIDTH, WIDTH};
