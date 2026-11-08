//! Portable Quake input data; Oscar supplies windows and the event loop.
#[macro_use]
extern crate bitflags;
#[cfg(feature = "serde")]
#[macro_use]
extern crate serde;
pub mod dpi;
pub mod event;
pub mod window {
    #[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct WindowId(u64);
    impl WindowId {
        /// A stable identity for the synthetic event adapter, with no OS authority.
        pub unsafe fn dummy() -> Self { Self(0) }
    }
    #[derive(Debug, Copy, Clone, PartialEq, Eq)]
    pub enum Theme { Light, Dark }
}
mod platform_impl {
    #[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct DeviceId(u64);
    impl DeviceId { pub unsafe fn dummy() -> Self { Self(0) } }
}
