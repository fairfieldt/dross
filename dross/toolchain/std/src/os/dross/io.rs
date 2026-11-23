//! Borrow native handles for integration with Oscar event queues and job accounts.
use crate::process::{Child, ChildStderr, ChildStdout};
use crate::sys::AsInner;

/// Borrow the kernel handle underlying this object. The owner keeps it open
/// for the borrow; duplicate it before retaining it beyond the owner's life.
/// The caller must never close or transfer the borrowed handle.
#[stable(feature = "dross_os", since = "1.99.1")]
pub trait AsRawHandle {
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn as_raw_handle(&self) -> u32;
}

#[stable(feature = "dross_os", since = "1.99.1")]
impl AsRawHandle for Child {
    fn as_raw_handle(&self) -> u32 {
        self.as_inner().raw_handle()
    }
}

unsafe extern "C" {
    fn dross_host_pipe_handle(pipe: usize) -> u32;
}

#[stable(feature = "dross_os", since = "1.99.1")]
impl AsRawHandle for ChildStdout {
    fn as_raw_handle(&self) -> u32 {
        unsafe { dross_host_pipe_handle(self.as_inner().0) }
    }
}

#[stable(feature = "dross_os", since = "1.99.1")]
impl AsRawHandle for ChildStderr {
    fn as_raw_handle(&self) -> u32 {
        unsafe { dross_host_pipe_handle(self.as_inner().0) }
    }
}
