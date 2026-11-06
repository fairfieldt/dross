//! A webb3 client: tasks, what they say, the inbox, and starting new tasks. `window` is the
//! window's logic, `net` talks to the server on a thread of its own, `route` says where the window
//! can be, and the program in `bin/oscar-webb3.rs` joins them.
#![cfg_attr(not(feature = "std"), no_std)]

#[macro_use]
extern crate alloc;

pub mod api;
pub mod display;
pub mod endpoints;
pub mod files;
pub mod http;
pub mod image;
pub mod markdown;
pub mod net;
pub mod pastes;
pub mod pending;
mod platform;
pub mod route;
pub mod rules;
pub mod servers;
pub mod start;
pub mod store;
pub mod streams;
pub mod tags;
pub mod task_settings;
pub mod text;
pub mod transcript;
pub mod webb_rules;
pub mod window;
pub mod words;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub use net::{Attached, FileProblem, Files, Net, News, Request};
pub use servers::ServerList;
pub use store::{Disk, Store};
pub use window::{App, HEIGHT, MIN_HEIGHT, MIN_WIDTH, WIDTH};
