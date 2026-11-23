//! Dross-specific extensions. These APIs use native capabilities, never Unix descriptors.
#![stable(feature = "dross_os", since = "1.99.1")]
#[stable(feature = "dross_os", since = "1.99.1")]
pub mod ffi;
#[stable(feature = "dross_os", since = "1.99.1")]
pub mod fs;
#[stable(feature = "dross_os", since = "1.99.1")]
pub mod net;
#[stable(feature = "dross_os", since = "1.99.1")]
pub mod io;

#[stable(feature = "dross_os", since = "1.99.1")]
pub mod process;
