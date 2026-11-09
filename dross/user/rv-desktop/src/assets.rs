//! Read-only Quake assets through the existing fsd and RAM block contract.
use dross_abi::{vm};
use dross_rt::{bootstrap::{self, Bootstrap, Builder}, sys, thread, Error, Handle};
use rv_storage::{block::{self, Device, BLOCK_SIZE}, native::BlockService};

struct Image { at: u64, length: u64 }
impl Device for Image {
    fn blocks(&self) -> u64 { self.length / BLOCK_SIZE as u64 }
    fn read(&mut self, lba: u64, out: &mut [u8]) -> Result<(), block::Error> {
        let at = lba.checked_mul(BLOCK_SIZE as u64).ok_or(block::Error::Bounds)?;
        if at.checked_add(out.len() as u64).is_none_or(|end| end > self.length) { return Err(block::Error::Bounds); }
        // The boot module is mapped read-only until the block thread exits.
        out.copy_from_slice(unsafe { core::slice::from_raw_parts((self.at + at) as *const u8, out.len()) });
        Ok(())
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), block::Error> { Err(block::Error::ReadOnly) }
    fn flush(&mut self) -> Result<(), block::Error> { Ok(()) }
}
impl Drop for Image {
    fn drop(&mut self) { let _ = sys::vm_unmap(self.at, self.length); }
}

pub struct Assets { pub process: Handle, control: Handle, worker: thread::JoinHandle }
impl Assets {
    pub fn start(b: &Bootstrap, admin: Handle) -> Self {
        let module = b.handle("module/quake-assets").expect("Quake asset image");
        let length = sys::mem_size(module).expect("Quake asset size");
        assert!(length > 0 && length.is_multiple_of(BLOCK_SIZE as u64));
        let at = sys::vm_map(module, 0, length, 0, vm::READ).expect("read-only Quake assets");
        let (ours, block) = sys::channel_create().unwrap();
        let (control, service) = sys::channel_create().unwrap();
        let (ready, report) = sys::channel_create().unwrap();
        let notify = sys::notify_create().unwrap();
        sys::channel_bind(ours, notify, 1).unwrap();
        let mut blocks = BlockService::new(Image { at, length }, ours, None).unwrap();
        let worker = thread::spawn_joinable(thread::ANY_CPU, move || {
            loop {
                match blocks.poll() {
                    Ok(true) => {},
                    Ok(false) => { let _ = sys::notify_wait(notify, sys::after_ms(100)); },
                    Err(Error::PeerClosed) => break,
                    Err(error) => { dross_rt::println!("rv-desktop: asset block service {error:?}"); break; },
                }
            }
            let _ = sys::close(ours);
            let _ = sys::close(notify);
        }).expect("asset block thread");
        let process = bootstrap::spawn(b.handle("module/fsd").expect("asset fsd"), "quake-assets-fsd",
            Builder::default().handle("block", block).handle("service", service)
                .handle("services", admin).handle("ready", report)
                .value("assets-root", "/").value("assets-only", "1")
                .value("epoch", b.value("boot-epoch").unwrap_or("0")), u64::MAX).expect("asset fsd spawn");
        let assets = Self { process, control, worker };
        let mut packet = [0; 16];
        let response = sys::channel_read(ready, &mut packet, &mut [], sys::after_ms(30_000));
        sys::close(ready).unwrap();
        if response != Ok((5, 0)) || &packet[..5] != b"ready" {
            assert!(assets.stop(), "asset fsd startup cleanup");
            panic!("asset fsd did not become ready: {response:?}");
        }
        dross_rt::println!("rv-desktop: read-only RAM Quake assets ready");
        assets
    }
    pub fn stop(mut self) -> bool {
        // Closing the mount service asks fsd to release all Directory/File objects.
        let _ = sys::close(self.control);
        let status = sys::process_wait(self.process, sys::after_ms(5000));
        if status != Ok(0) { return false; }
        let _ = sys::close(self.process);
        let joined = self.worker.wait_until(sys::after_ms(5000));
        dross_rt::println!("rv-desktop: asset fsd stopped {status:?}, block worker {joined:?}");
        joined.is_ok()
    }
}
