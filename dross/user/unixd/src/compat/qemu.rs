use core::sync::atomic::{AtomicU32, Ordering};
static NATIVE_SHUTDOWN: AtomicU32 = AtomicU32::new(0);
/// The private init owner closes applications, restores scanout and checks DMA
/// before a Unix reboot may release this native graphics epoch.
pub fn initialize_shutdown(channel: dross_rt::Handle) {
    assert_eq!(NATIVE_SHUTDOWN.swap(channel.0, Ordering::AcqRel), 0);
}
pub fn reset(reason: &str, _: bool, _: u64) -> ! {
    let channel = NATIVE_SHUTDOWN.load(Ordering::Acquire);
    if channel != 0 {
        let channel = dross_rt::Handle(channel);
        let mut reply = [0u8; 8];
        let drained = dross_rt::sys::channel_write(channel, b"stop", &[]).is_ok()
            && dross_rt::sys::channel_read(channel, &mut reply, &mut [], dross_rt::sys::after_ms(180_000)) == Ok((8, 0))
            && i64::from_le_bytes(reply) == 0;
        if !drained {
            crate::println!("native graphics did not drain for {reason}; custody retained");
            let word = core::sync::atomic::AtomicU32::new(0);
            loop { let _ = dross_rt::sys::park(&word, 0, dross_rt::FOREVER); }
        }
    }
    crate::linux::unix::vfs::unmount_all();
    if let Some(h) = crate::mem::system_handle() {
        let _ = dross_rt::sys::raw(94, [h.0 as u64, 0, 0, 0, 0, 0]);
    }
    dross_rt::sys::exit(-1)
}
