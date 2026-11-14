//! The taskbar's status icons and the panels they open. `icons` draws them, `model` decides what each shows from what
//! the services say, `panel` is the windows, and `settings` is what the desktop remembers, such as the clock's time zone. The program is `bin/oscar-tray.rs`; everything here runs on the host.
#![no_std]
extern crate alloc;

pub mod icons;
pub mod model;
pub mod panel;
pub mod microphone;
pub mod settings;
pub mod health;
pub mod volume;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));
