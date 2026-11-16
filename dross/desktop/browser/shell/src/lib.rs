//! Shell primitives shared by the supported-host embedding and native Oscar adapter.
pub mod chrome;
pub mod page_control;
pub mod pixels;
pub mod wake;

#[cfg(target_os = "dross")]
pub mod window;
