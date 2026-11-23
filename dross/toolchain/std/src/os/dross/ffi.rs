//! Native byte-string conversions for process arguments and environment values.
#![stable(feature = "dross_os", since = "1.99.1")]

#[path = "../unix/ffi/os_str.rs"]
mod os_str;

#[stable(feature = "dross_os", since = "1.99.1")]
pub use os_str::{OsStrExt, OsStringExt};
