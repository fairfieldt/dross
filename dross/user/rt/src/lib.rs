//! The Rust runtime and native SDK: system call wrappers (`sys`), the entry point, a heap, threads,
//! bootstrap messages, and the client side of pcid with the platform interface drivers use (`pci`).
//!
//! Without the `runtime` feature (entry point, heap, panic handler) it is a plain library, for crates such as
//! gpud-platform's dross backend.
#![no_std]

extern crate alloc;
pub use dross_abi as abi;

pub mod bootstrap;
pub mod boot_state;
pub mod deadline;
pub mod events;
pub mod fault;
pub mod launch;
pub use dross_abi::io;
pub mod owned;
pub mod pci;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub mod port;
pub mod protocol;
pub mod reconnect;
pub mod seat;
pub mod service;
pub mod initctl;
pub mod shell_grant;
pub mod sync;
pub mod sys;
pub mod unix_admin;
pub mod unix_power;
pub mod thread;
pub mod toolkit;

pub use dross_abi::{Error, FOREVER};
pub use sys::Handle;

#[cfg(all(target_arch = "riscv32", feature = "runtime"))]
mod atomic64;

#[cfg(any(feature = "runtime", feature = "hosted"))]
pub mod heap;

#[cfg(feature = "runtime")]
mod runtime {
    use crate::{Handle, heap::ProgramHeap, sys};
    use core::fmt::{self, Write};

    #[global_allocator]
    static HEAP: ProgramHeap = ProgramHeap::new();

    /// The program's start, from the entry point `main!` puts in the program: its heap, then `main`. The entry is
    /// the program's own rather than this crate's so that nothing here refers to the program, which the shared
    /// toolkit (desktop/tools/toolkit.py), linked once for every program, can't.
    #[doc(hidden)]
    pub fn start(bootstrap: u64, main: fn(Handle) -> i32) -> ! {
        // A program without room for its heap is out of its budget, which isn't a bug in the program.
        if !HEAP.add_first_arena() {
            sys::log("out of memory for program heap");
            sys::exit(-1);
        }
        let code = main(Handle(bootstrap as u32));
        sys::exit(code as i64)
    }

    /// Bytes currently allocated from the program heap.
    pub fn heap_used() -> usize {
        HEAP.used()
    }

    /// Text in a fixed buffer, cut off when full.
    struct Message {
        bytes: [u8; 1024],
        length: usize,
    }
    impl Write for Message {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            let room = self.bytes.len() - self.length;
            let fits = text.floor_char_boundary(room);
            self.bytes[self.length..self.length + fits].copy_from_slice(&text.as_bytes()[..fits]);
            self.length += fits;
            Ok(())
        }
    }

    #[panic_handler]
    fn panic(p: &core::panic::PanicInfo) -> ! {
        // Without allocating, which can be why this program is panicking.
        let mut message = Message { bytes: [0; 1024], length: 0 };
        let _ = write!(message, "panic: {p}");
        sys::log(core::str::from_utf8(&message.bytes[..message.length]).unwrap_or("panic"));
        sys::exit(-1)
    }
}

#[cfg(feature = "runtime")]
pub use runtime::{heap_used, start};

/// Names the program's main function: `fn main(bootstrap: Handle) -> i32`.
#[macro_export]
macro_rules! main {
    ($f:path) => {
        // The entry point the kernel starts the first thread at, with the bootstrap handle.
        #[unsafe(no_mangle)]
        extern "C" fn _start(bootstrap: u64) -> ! {
            $crate::start(bootstrap, $f)
        }
    };
    // The program states the most its main thread's stack needs, in bytes: on a 32-bit machine (the VAIO's 112 MB,
    // where every process's pinned 1 MiB adds up) the kernel gives it that much, whole pages and at least 16 KiB, rather
    // than 1 MiB (kernel/src/process.rs). A note in the executable says so (StackNote); elsewhere it has no effect yet.
    ($f:path, stack = $bytes:expr) => {
        $crate::main!($f);
        #[cfg(target_pointer_width = "32")]
        #[used]
        #[unsafe(link_section = ".note.dross")]
        static __DROSS_STACK: $crate::StackNote = $crate::StackNote::new($bytes);
    };
}

/// An ELF note (user/user.ld keeps `.note.dross` in a PT_NOTE) by which a program states the bytes its main thread's
/// stack needs: owner `Dross`, type `STACK_NOTE`, a 32-bit little-endian byte count (dross_abi::layout::STACK_NOTE).
#[repr(C, align(4))]
pub struct StackNote {
    name_bytes: u32,
    description_bytes: u32,
    kind: u32,
    name: [u8; 8],
    bytes: u32,
}
impl StackNote {
    pub const fn new(bytes: usize) -> Self {
        assert!(bytes > 0 && bytes <= u32::MAX as usize);
        Self { name_bytes: 6, description_bytes: 4, kind: dross_abi::layout::STACK_NOTE, name: *b"Dross\0\0\0", bytes: bytes as u32 }
    }
}

#[macro_export]
macro_rules! println {
    ($($t:tt)*) => { $crate::sys::log(&alloc::format!($($t)*)) };
}

/// A lock for short critical sections between threads of one process: spins, yielding the CPU.
pub struct Lock<T> {
    held: core::sync::atomic::AtomicBool,
    value: core::cell::UnsafeCell<T>,
}

// SAFETY: access to `value` is serialized by `held`.
unsafe impl<T: Send> Sync for Lock<T> {}
unsafe impl<T: Send> Send for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(v: T) -> Self {
        Lock { held: core::sync::atomic::AtomicBool::new(false), value: core::cell::UnsafeCell::new(v) }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        use core::sync::atomic::Ordering;
        while self.held.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            sys::yield_now();
        }
        // SAFETY: held exclusively until the store below.
        let r = f(unsafe { &mut *self.value.get() });
        self.held.store(false, Ordering::Release);
        r
    }
}
