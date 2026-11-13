//! Read-only RAM assets over the existing Device/BlockService/fsd contracts.
//! The private supervisor must end its game/server and close their asset
//! endpoints before calling stop. This component proves only fsd0 + worker join.
use crate::block::{self, BLOCK_SIZE};

fn range(length: u64, lba: u64, bytes: usize) -> Result<core::ops::Range<u64>, block::Error> {
    let start = lba
        .checked_mul(BLOCK_SIZE as u64)
        .ok_or(block::Error::Bounds)?;
    let end = start
        .checked_add(bytes as u64)
        .ok_or(block::Error::Bounds)?;
    if end > length {
        return Err(block::Error::Bounds);
    }
    Ok(start..end)
}

#[cfg(not(test))]
mod runtime {
    extern crate alloc;
    use super::*;
    use crate::{block::Device, native::BlockService};
    use alloc::{format, sync::Arc};
    use core::sync::atomic::{AtomicU8, Ordering};
    use dross_abi::{rights, vm};
    use dross_rt::{
        Error, Handle,
        deadline::{Deadline, Duration},
        launch,
        owned::{BorrowedHandle, Channel, MemoryObject, Message, OwnedHandle, Process},
        println, sys, thread,
    };

    const PEER_CLOSED: u8 = 1;
    const RELEASE: u8 = 2;
    const FAULT: u8 = 4;
    const FINISHED: u8 = 8;

    struct Image {
        at: u64,
        length: u64,
    }
    impl Device for Image {
        fn blocks(&self) -> u64 {
            self.length / BLOCK_SIZE as u64
        }
        fn read(&mut self, lba: u64, out: &mut [u8]) -> Result<(), block::Error> {
            let span = range(self.length, lba, out.len())?;
            // SAFETY: admission checked immutable resident RAM, mapped READ
            // until this worker is joined. Only this worker owns the mapping.
            out.copy_from_slice(unsafe {
                core::slice::from_raw_parts((self.at + span.start) as *const u8, out.len())
            });
            Ok(())
        }
        fn write(&mut self, _: u64, _: &[u8]) -> Result<(), block::Error> {
            Err(block::Error::ReadOnly)
        }
        fn flush(&mut self) -> Result<(), block::Error> {
            Ok(())
        }
    }
    impl Drop for Image {
        fn drop(&mut self) {
            let _ = sys::vm_unmap(self.at, self.length);
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum StopError {
        Native(Error),
        FsdExit(i64),
        WorkerFault,
    }
    impl From<Error> for StopError {
        fn from(e: Error) -> Self {
            Self::Native(e)
        }
    }

    pub struct StartFailure {
        pub error: Error,
        /// A published worker/process must be stopped explicitly or retained.
        pub custody: Option<Assets>,
    }
    impl core::fmt::Debug for StartFailure {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("StartFailure")
                .field("error", &self.error)
                .field("custody", &self.custody.is_some())
                .finish()
        }
    }
    pub struct Assets {
        process: Option<Process>,
        control: Option<Channel>,
        worker: Option<thread::JoinHandle>,
        state: Arc<AtomicU8>,
        stopped: bool,
    }
    impl Drop for Assets {
        fn drop(&mut self) {
            if !self.stopped {
                // Drop is not a stop request or join proof. Preserve every
                // outstanding authority; the worker keeps the RAM mapping.
                if let Some(process) = self.process.take() {
                    core::mem::forget(process);
                }
                if let Some(control) = self.control.take() {
                    core::mem::forget(control);
                }
                if let Some(worker) = self.worker.take() {
                    core::mem::forget(worker);
                }
            }
        }
    }
    fn info(handle: Handle) -> Result<[u64; 6], Error> {
        let mut words = [0; 6];
        sys::raw(
            dross_abi::sys::OBJECT_INFO,
            [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0],
        )?;
        Ok(words)
    }
    fn prepare(image: Handle) -> Result<Image, Error> {
        let words = info(image)?;
        let required = u64::from(rights::READ | rights::MAP);
        if words[0] != 1
            || words[1] & required != required
            || words[1] & u64::from(rights::WRITE) != 0
            || words[3] & (4 | 8) != 4 | 8
            || words[3] & 2 != 0
            || words[2] == 0
            || !words[2].is_multiple_of(BLOCK_SIZE as u64)
        {
            return Err(Error::AccessDenied);
        }
        Ok(Image {
            at: sys::vm_map(image, 0, words[2], 0, vm::READ)?,
            length: words[2],
        })
    }
    /// What the image is served as: a program's read-only `assets`, or the user's `files`, read-only, for an image
    /// with no disk (the Mac Pro benchmark's Quake folder).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Serve {
        Assets,
        Files,
    }
    impl Assets {
        /// image/fsd are borrowed boot Memories; admin is consumed. No writable
        /// mount flag, physical device or ambient path is accepted.
        pub fn start(
            image: Handle,
            fsd: Handle,
            admin: OwnedHandle,
            epoch: &str,
        ) -> Result<Self, StartFailure> {
            Self::serve(image, fsd, admin, epoch, Serve::Assets)
        }

        /// As `start`, served as `serve` says.
        pub fn serve(
            image: Handle,
            fsd: Handle,
            admin: OwnedHandle,
            epoch: &str,
            serve: Serve,
        ) -> Result<Self, StartFailure> {
            let mut assets = None;
            let result = (|| {
                let image = prepare(image)?;
                let executable = info(fsd)?;
                let directory = info(admin.as_handle().as_raw())?;
                let rw = u64::from(rights::READ | rights::WRITE | rights::WAIT);
                if executable[0] != 1
                    || executable[1] & u64::from(rights::READ) == 0
                    || executable[3] & 4 == 0
                    || executable[3] & 2 != 0
                    || directory[0] != 2
                    || directory[1] & rw != rw
                    || directory[1] & u64::from(rights::TRANSFER) == 0
                    || epoch.contains(['\n', '\0'])
                {
                    return Err(Error::AccessDenied);
                }
                let (ours, block) = Channel::pair()?;
                let (control, service) = Channel::pair()?;
                let (ready, report) = Channel::pair()?;
                let notify = sys::notify_create()?;
                if let Err(e) = sys::channel_bind(ours.as_handle().as_raw(), notify, 1) {
                    let _ = sys::close(notify);
                    return Err(e);
                }
                let mut blocks = match BlockService::new(image, ours.as_handle().as_raw(), None) {
                    Ok(blocks) => blocks,
                    Err(e) => {
                        let _ = sys::close(notify);
                        return Err(e);
                    }
                };
                let state = Arc::new(AtomicU8::new(0));
                let worker_state = state.clone();
                let worker = match thread::spawn_joinable(thread::ANY_CPU, move || {
                    loop {
                        match blocks.poll() {
                            Ok(true) => {}
                            Ok(false) => {
                                let _ = sys::notify_wait(notify, sys::after_ms(100));
                            }
                            Err(Error::PeerClosed) => {
                                worker_state.fetch_or(PEER_CLOSED, Ordering::Release);
                                while worker_state.load(Ordering::Acquire) & RELEASE == 0 {
                                    core::hint::black_box(&blocks);
                                    thread::sleep(Duration::from_millis(10));
                                }
                                break;
                            }
                            Err(error) => {
                                worker_state.fetch_or(FAULT, Ordering::Release);
                                println!("RAM assets: block service {error:?}; custody retained");
                                loop {
                                    core::hint::black_box(&blocks);
                                    thread::sleep(Duration::from_secs(1));
                                }
                            }
                        }
                    }
                    drop(blocks);
                    drop(ours);
                    let _ = sys::close(notify);
                    worker_state.fetch_or(FINISHED, Ordering::Release);
                }) {
                    Ok(worker) => worker,
                    Err(e) => {
                        let _ = sys::close(notify);
                        return Err(e);
                    }
                };
                assets = Some(Self {
                    process: None,
                    control: Some(control),
                    worker: Some(worker),
                    state,
                    stopped: false,
                });
                let roots = match serve {
                    Serve::Assets => "assets-root /\nassets-only 1\n",
                    // No `writable`: fsd serves it read-only.
                    Serve::Files => "files-root /\n",
                };
                let text = format!("@block\n@service\n@services\n@ready\n{roots}epoch {epoch}\n");
                let mut message = Message::try_from_bytes(text.as_bytes())?;
                for handle in [
                    block.into_untyped(),
                    service.into_untyped(),
                    admin,
                    report.into_untyped(),
                ] {
                    message
                        .try_push_handle(handle)
                        .map_err(|failure| failure.error)?;
                }
                // SAFETY: actual Memory type + READ authority were checked.
                let executable = unsafe { BorrowedHandle::<MemoryObject>::from_raw(fsd) };
                let process =
                    launch::spawn(executable, "quake-assets-fsd", message, Default::default())
                        .map_err(|failure| {
                            // Native SPAWN failure proves no child was published. Drop
                            // its owned unsent/queued bootstrap to close peer endpoints.
                            let error = failure.error;
                            drop(failure);
                            error
                        })?;
                assets.as_mut().unwrap().process = Some(process);
                let reply = ready.receive(Deadline::from_now(Duration::from_secs(30)))?;
                if reply.bytes() != b"ready" || reply.handle_count() != 0 {
                    return Err(Error::InvalidArgs);
                }
                Ok(())
            })();
            match result {
                Ok(()) => Ok(assets.unwrap()),
                Err(error) => {
                    // Roll back only a proven-unpublished fsd through real peer
                    // close + worker join. A live fsd remains in custody.
                    if let Some(owner) = assets.as_mut() {
                        if owner.process.is_none() && owner.stop().is_ok() {
                            assets = None;
                        }
                    }
                    Err(StartFailure {
                        error,
                        custody: assets,
                    })
                }
            }
        }
        pub fn process(&self) -> Option<Handle> {
            self.process.as_ref().map(|p| p.as_handle().as_raw())
        }
        /// Call only after the private supervisor proved game/server exit and
        /// endpoint closure. Fsd exit failure or join timeout keeps this owner.
        pub fn stop(&mut self) -> Result<(), StopError> {
            if self.stopped {
                return Ok(());
            }
            self.control.take();
            if let Some(process) = &self.process {
                let code = process.wait_until(Deadline::from_now(Duration::from_secs(5)))?;
                if code != 0 {
                    return Err(StopError::FsdExit(code));
                }
            }
            if self.state.load(Ordering::Acquire) & FAULT != 0 {
                return Err(StopError::WorkerFault);
            }
            self.state.fetch_or(RELEASE, Ordering::Release);
            if let Some(worker) = &mut self.worker {
                worker.wait_until(sys::after_ms(5000))?;
            }
            if self.state.load(Ordering::Acquire) & (PEER_CLOSED | FINISHED)
                != PEER_CLOSED | FINISHED
            {
                return Err(StopError::WorkerFault);
            }
            self.worker.take();
            self.process.take();
            self.stopped = true;
            Ok(())
        }
    }
}
#[cfg(not(test))]
pub use runtime::{Assets, Serve, StartFailure, StopError};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ram_image_read_ranges_refuse_end_and_arithmetic_overflow() {
        assert_eq!(range(1024, 0, 512), Ok(0..512));
        assert_eq!(range(1024, 1, 512), Ok(512..1024));
        for (lba, bytes) in [(2, 512), (1, 513), (u64::MAX, 512), (u64::MAX / 512, 1024)] {
            assert_eq!(range(1024, lba, bytes), Err(block::Error::Bounds));
        }
    }
}
