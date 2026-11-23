//! Oscar's private one-window decoder. No stdin, PCM file, selectable input,
//! shell, arbitrary app name, or capture authority. A lost owner never launches.
#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
mod phone {
    use audiod::wake_pcm::{Converter, Route};
    use dross_rt::{Handle, abi, bootstrap::Bootstrap, sys};
    use std::{
        ffi::c_void,
        fs::File,
        ptr::NonNull,
        sync::atomic::{Ordering, fence},
    };
    type R<T> = Result<T, &'static str>;
    unsafe extern "C" {
        fn oscar_begin(browser: i32) -> *mut c_void;
        fn oscar_period(d: *mut c_void, s: *const i16, n: usize) -> i32;
        fn oscar_end(d: *mut c_void) -> i32;
        fn oscar_destroy(d: *mut c_void);
    }
    struct Decoder(NonNull<c_void>);
    impl Drop for Decoder {
        fn drop(&mut self) {
            unsafe { oscar_destroy(self.0.as_ptr()) }
        }
    }
    struct Map(u64);
    impl Drop for Map {
        fn drop(&mut self) {
            let _ = sys::vm_unmap(self.0, 4096);
        }
    }
    struct Block([u8; 1920], [i16; 320]);
    impl Drop for Block {
        fn drop(&mut self) {
            for x in &mut self.0 {
                unsafe { std::ptr::write_volatile(x, 0) }
            }
            for x in &mut self.1 {
                unsafe { std::ptr::write_volatile(x, 0) }
            }
        }
    }
    fn rec(tag: &[u8; 4], n: u32) -> [u8; 8] {
        let mut m = [0; 8];
        m[..4].copy_from_slice(tag);
        m[4..].copy_from_slice(&n.to_le_bytes());
        m
    }
    fn expect(ch: Handle, tag: &[u8; 4], n: u32, end: u64, hs: &mut [Handle]) -> R<()> {
        let mut b = [0; 8];
        let (bytes, count) =
            sys::channel_read(ch, &mut b, hs, end).map_err(|_| "owner closed or timed out")?;
        if bytes != 8 || count != hs.len() || b != rec(tag, n) || sys::clock() >= end {
            return Err("unexpected owner record");
        }
        Ok(())
    }
    pub fn run() -> R<()> {
        if std::env::args_os().len() != 1 || std::env::var("DROSS_BOOTSTRAP").as_deref() != Ok("1")
        {
            return Err("private bootstrap required");
        }
        let boot = Bootstrap::read(Handle(1)).map_err(|_| "bootstrap")?;
        sys::close(Handle(1)).map_err(|_| "bootstrap close")?;
        let ch = boot.handle("bottom-source").ok_or("no built-in source")?;
        if boot.handles.len() != 1 {
            return Err("unexpected extra authority");
        }
        std::env::set_current_dir("/voice-model").map_err(|_| "model directory")?;
        let d = Decoder(NonNull::new(unsafe { oscar_begin(1) }).ok_or("model initialization")?);
        let send = |b: &[u8]| sys::channel_write(ch, b, &[]).map_err(|_| "owner send");
        send(b"MODEL_OK")?;
        // Immutable bootstrap selects the attended whole command, never stdin or another input.
        let n = match boot.value("profile") {
            None => 60,
            Some("command") => 165,
            _ => return Err("unknown capture profile"),
        };
        let mut hs = [Handle(0)];
        expect(ch, b"W48K", n, sys::after_ms(6000), &mut hs)?;
        let mut info = [0u64; 6];
        sys::raw(
            abi::sys::OBJECT_INFO,
            [hs[0].0.into(), info.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
        .map_err(|_| "shadow page rights")?;
        if info[0] != 1
            || info[1] != u64::from(abi::rights::READ | abi::rights::MAP)
            || sys::mem_size(hs[0]) != Ok(4096)
        {
            return Err("not a read-only period page");
        }
        let map = Map(sys::vm_map(hs[0], 0, 4096, 0, abi::vm::READ).map_err(|_| "shadow mapping")?);
        sys::close(hs[0]).map_err(|_| "mapping handle")?;
        let mut conv = Converter::new(Route::BuiltIn48k);
        let mut level = audiod::wake_pcm::CommandLevel::default();
        send(&rec(b"RDY!", n))?;
        let end = sys::after_ms(if n == 165 { 6500 } else { 4000 });
        for seq in 1..=n {
            expect(ch, b"DATA", seq, end, &mut [])?;
            fence(Ordering::Acquire);
            let mut block = Block([0; 1920], [0; 320]);
            for (i, x) in block.0.iter_mut().enumerate() {
                *x = unsafe { (map.0 as *const u8).add(i).read_volatile() }
            }
            let mut used = 0;
            conv.feed(Route::BuiltIn48k, &block.0, |s| {
                block.1[used] = s;
                used += 1
            })
            .map_err(|_| "sample conversion")?;
            level.apply(&mut block.1[..used]);
            if used != 320 || unsafe { oscar_period(d.0.as_ptr(), block.1.as_ptr(), used) } != 0 {
                return Err("period decoder");
            };
            drop(block);
            send(&rec(b"USED", seq))?
        }
        expect(ch, b"OFF!", n, end, &mut [])?;
        fence(Ordering::Acquire);
        if (0..4096).any(|i| unsafe { (map.0 as *const u8).add(i).read_volatile() } != 0) {
            return Err("owner did not erase the shadow page");
        }
        sys::vm_unmap(map.0, 4096).map_err(|_| "shadow unmap")?;
        std::mem::forget(map);
        drop(conv);
        let matched = unsafe { oscar_end(d.0.as_ptr()) };
        drop(d);
        match matched {
            0 => {
                println!("wake-peer: built-in command rejected after verified shutdown");
                Ok(())
            }
            1 => {
                File::open("/dev/open/browser")
                    .map_err(|_| "recognized but browser unavailable")?;
                println!("wake-peer: built-in browser launch acknowledged");
                Ok(())
            }
            _ => Err("final decoder error"),
        }
    }
}
#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
fn main() {
    if let Err(e) = phone::run() {
        eprintln!("wake-peer: {e}");
        std::process::exit(1)
    }
}
#[cfg(not(all(target_arch = "aarch64", target_os = "linux")))]
fn main() {
    eprintln!("wake-peer requires an Oscar A6003 bootstrap");
    std::process::exit(1)
}
