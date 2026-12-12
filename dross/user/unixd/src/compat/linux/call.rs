//! A private stopped-caller capability. Every memory/context operation is scoped
//! to this channel; the server never dereferences a guest virtual address.
use crate::compat::lock::Mutex;
use crate::{control::Execution, interrupts::Frame, process::Process};
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use dross_abi::{Error, personality as wire, rights};
use dross_rt::{Handle, sys};

struct Owned(Handle);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = sys::close(self.0);
    }
}
struct Captured {
    frame: Frame,
    tls: u64,
    execution: Arc<Execution>,
    process: Owned,
    thread: Owned,
    account: Owned,
}
struct State {
    captured: Option<Captured>,
    replacement: Option<Owned>,
}
pub struct Call {
    reply: AtomicU32,
    pub request: wire::Request,
    state: Mutex<State>,
    finished: AtomicBool,
    replacement_committed: AtomicBool,
    /// What the 32-bit x86 conversion gives the shared handlers in place of a program's structures
    /// (`linux::i386::shadow`).
    #[cfg(any(target_arch = "x86", test))]
    pub shadow: Mutex<super::i386::shadow::Area>,
}
impl Call {
    pub fn new(reply: Handle, request: wire::Request) -> Self {
        Self {
            reply: AtomicU32::new(reply.0),
            request,
            state: Mutex::new(State {
                captured: None,
                replacement: None,
            }),
            finished: AtomicBool::new(false),
            replacement_committed: AtomicBool::new(false),
            #[cfg(any(target_arch = "x86", test))]
            shadow: Mutex::new(Default::default()),
        }
    }
    fn reply(&self) -> Handle {
        Handle(self.reply.load(Ordering::Relaxed))
    }
    /// Gives up the reply channel, to finish the call in PERSONALITY_NEXT.
    pub fn release(&self) -> Handle {
        self.finished.store(true, Ordering::Release);
        Handle(self.reply.swap(0, Ordering::Relaxed))
    }
    pub fn completed(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
    pub fn replacing(&self) -> bool {
        self.state.lock().replacement.is_some()
    }
    pub fn replaced(&self) -> bool {
        self.replacement_committed.load(Ordering::Acquire)
    }
    fn check_live(&self) -> Result<(), i64> {
        if self.completed() { Err(-5) } else { Ok(()) }
    }
    pub fn read(&self, address: u64, length: u64) -> Result<Vec<u8>, i64> {
        if length > 64 << 20 {
            return Err(-22);
        }
        address.checked_add(length).ok_or(-14)?;
        let state = self.state.lock();
        self.check_live()?;
        let mut output = Vec::new();
        output.try_reserve_exact(length as usize).map_err(|_| -12)?;
        if let Some(process) = &state.replacement {
            output.resize(length as usize, 0);
            for (index, chunk) in output.chunks_mut(wire::MAX_COPY).enumerate() {
                sys::raw(
                    dross_abi::sys::PROCESS_READ,
                    [
                        process.0.0 as u64,
                        address + (index * wire::MAX_COPY) as u64,
                        chunk.as_mut_ptr() as u64,
                        chunk.len() as u64,
                        0,
                        0,
                    ],
                )
                .map_err(|_| -14)?;
            }
            return Ok(output);
        }
        output.resize(length as usize, 0);
        for (index, chunk) in output.chunks_mut(wire::MAX_COPY).enumerate() {
            let at = address + (index * wire::MAX_COPY) as u64;
            match sys::raw(
                dross_abi::sys::PERSONALITY_READ,
                [
                    self.reply().0 as u64,
                    at,
                    chunk.as_mut_ptr() as u64,
                    chunk.len() as u64,
                    0,
                    0,
                ],
            ) {
                Ok(_) => {}
                Err(Error::WrongType) => self.read_through_caller(at, chunk)?,
                Err(error) => return Err(copy_status(error)),
            }
        }
        Ok(output)
    }
    /// What the kernel can't copy from here: the stopped caller faults it in itself.
    fn read_through_caller(&self, address: u64, output: &mut [u8]) -> Result<(), i64> {
        sys::channel_write(
            self.reply(),
            &wire::header(wire::READ, 0, address, output.len() as u64),
            &[],
        )
        .map_err(|_| -5)?;
        let mut bytes = alloc::vec![0; 8 + output.len()];
        let (n, nh) =
            sys::channel_read(self.reply(), &mut bytes, &mut [], u64::MAX).map_err(|_| -5)?;
        if nh != 0 || n < 8 {
            return Err(-5);
        }
        let status = i64::from_le_bytes(bytes[..8].try_into().unwrap());
        if status != 0 {
            return Err(status);
        }
        if n != 8 + output.len() {
            return Err(-5);
        }
        output.copy_from_slice(&bytes[8..]);
        Ok(())
    }
    pub fn write(&self, address: u64, bytes: &[u8]) -> Result<(), i64> {
        if bytes.len() > 64 << 20 {
            return Err(-22);
        }
        address.checked_add(bytes.len() as u64).ok_or(-14)?;
        let state = self.state.lock();
        self.check_live()?;
        if let Some(process) = &state.replacement {
            for (index, chunk) in bytes.chunks(wire::MAX_COPY).enumerate() {
                sys::raw(
                    dross_abi::sys::PROCESS_WRITE,
                    [
                        process.0.0 as u64,
                        address + (index * wire::MAX_COPY) as u64,
                        chunk.as_ptr() as u64,
                        chunk.len() as u64,
                        0,
                        0,
                    ],
                )
                .map_err(|_| -14)?;
            }
            return Ok(());
        }
        for (index, chunk) in bytes.chunks(wire::MAX_COPY).enumerate() {
            let at = address + (index * wire::MAX_COPY) as u64;
            match sys::raw(
                dross_abi::sys::PERSONALITY_WRITE,
                [
                    self.reply().0 as u64,
                    at,
                    chunk.as_ptr() as u64,
                    chunk.len() as u64,
                    0,
                    0,
                ],
            ) {
                Ok(_) => {}
                Err(Error::WrongType) => self.write_through_caller(at, chunk)?,
                Err(error) => return Err(copy_status(error)),
            }
        }
        Ok(())
    }
    fn write_through_caller(&self, address: u64, chunk: &[u8]) -> Result<(), i64> {
        let mut message = wire::header(wire::WRITE, 0, address, chunk.len() as u64).to_vec();
        message.extend_from_slice(chunk);
        sys::channel_write(self.reply(), &message, &[]).map_err(|_| -5)?;
        let mut status = [0; 8];
        let (n, nh) =
            sys::channel_read(self.reply(), &mut status, &mut [], u64::MAX).map_err(|_| -5)?;
        if n != 8 || nh != 0 {
            return Err(-5);
        }
        let status = i64::from_le_bytes(status);
        if status != 0 {
            return Err(status);
        }
        Ok(())
    }
    pub fn capture(&self) -> Result<(Frame, u64, Arc<Execution>), i64> {
        let mut state = self.state.lock();
        self.check_live()?;
        if state.captured.is_none() {
            sys::channel_write(self.reply(), &wire::header(wire::CAPTURE, 0, 0, 0), &[])
                .map_err(|_| -5)?;
            let mut bytes = [0; 8 + dross_abi::task::CONTEXT_BYTES];
            let mut handles = [Handle(0); 4];
            let (n, nh) = sys::channel_read(self.reply(), &mut bytes, &mut handles, u64::MAX)
                .map_err(|_| -5)?;
            let mut owned = handles[..nh].iter().copied().map(Owned).collect::<Vec<_>>();
            if n != bytes.len()
                || nh != 4
                || i64::from_le_bytes(bytes[..8].try_into().unwrap()) != 0
            {
                return Err(-5);
            }
            let mut words = [0; dross_abi::task::CONTEXT_WORDS];
            for (word, bytes) in words.iter_mut().zip(bytes[8..].chunks_exact(8)) {
                *word = u64::from_le_bytes(bytes.try_into().unwrap());
            }
            let frame =
                Frame::from_words(words[..dross_abi::task::REGISTER_WORDS].try_into().unwrap());
            let execution = owned.remove(0);
            let raw = execution.0;
            core::mem::forget(execution);
            state.captured = Some(Captured {
                frame,
                tls: words[dross_abi::task::REGISTER_WORDS],
                execution: Arc::new(Execution::adopt(raw)),
                process: owned.remove(0),
                thread: owned.remove(0),
                account: owned.remove(0),
            });
        }
        let captured = state.captured.as_ref().unwrap();
        Ok((captured.frame, captured.tls, captured.execution.clone()))
    }
    pub fn frame(&self) -> Result<Frame, i64> {
        self.capture().map(|v| v.0)
    }
    pub fn tls(&self) -> Result<u64, i64> {
        self.capture().map(|v| v.1)
    }
    pub fn execution(&self) -> Result<Arc<Execution>, i64> {
        self.capture().map(|v| v.2)
    }
    pub fn identities(&self) -> Result<(Handle, Handle, Handle), i64> {
        self.capture()?;
        let state = self.state.lock();
        let captured = state.captured.as_ref().unwrap();
        Ok((captured.process.0, captured.thread.0, captured.account.0))
    }
    pub fn complete(&self, value: u64) -> Result<(), i64> {
        let _guard = self.state.lock();
        self.check_live()?;
        sys::channel_write(
            self.reply(),
            &wire::header(wire::COMPLETE, value, 0, 0),
            &[],
        )
        .map_err(|_| -5)?;
        self.finished.store(true, Ordering::Release);
        Ok(())
    }
    pub fn exit(&self, code: i64, process: bool) -> Result<(), i64> {
        let _guard = self.state.lock();
        self.check_live()?;
        sys::channel_write(
            self.reply(),
            &wire::header(wire::EXIT, code as u64, process as u64, 0),
            &[],
        )
        .map_err(|_| -5)?;
        self.finished.store(true, Ordering::Release);
        Ok(())
    }
    fn terminal(
        &self,
        operation: u64,
        process: Option<Handle>,
        frame: &Frame,
        tls: u64,
        snapshot: Option<&Execution>,
    ) -> Result<(), i64> {
        let _guard = self.state.lock();
        self.check_live()?;
        let mut message = wire::header(
            operation,
            u64::from(operation == wire::REPLACE),
            0,
            dross_abi::task::CONTEXT_BYTES as u64,
        )
        .to_vec();
        let words = frame.words();
        for word in words {
            message.extend_from_slice(&word.to_le_bytes());
        }
        message.extend_from_slice(&tls.to_le_bytes());
        let mut handles = Vec::new();
        if let Some(process) = process {
            handles.push(
                sys::dup(
                    process,
                    rights::MAP | rights::READ | rights::WRITE | rights::TRANSFER,
                )
                .map_err(|_| -5)?,
            );
        }
        if let Some(snapshot) = snapshot {
            match sys::dup(snapshot.handle(), rights::EXECUTE | rights::TRANSFER) {
                Ok(h) => handles.push(h),
                Err(_) => {
                    for h in handles {
                        let _ = sys::close(h);
                    }
                    return Err(-5);
                }
            }
        }
        if sys::channel_write(self.reply(), &message, &handles).is_err() {
            for h in handles {
                let _ = sys::close(h);
            }
            return Err(-5);
        }
        if operation == wire::REPLACE {
            let mut status = [0; 8];
            let (count, handles) =
                sys::channel_read(self.reply(), &mut status, &mut [], u64::MAX).map_err(|_| -5)?;
            if count != 8 || handles != 0 || i64::from_le_bytes(status) != 0 {
                return Err(-5);
            }
            self.replacement_committed.store(true, Ordering::Release);
        }
        self.finished.store(true, Ordering::Release);
        Ok(())
    }
    pub fn stage_replacement(&self, process: Handle) -> Result<(), i64> {
        let mut state = self.state.lock();
        self.check_live()?;
        state.replacement = Some(Owned(
            sys::dup(
                process,
                rights::READ | rights::MAP | rights::WRITE | rights::TRANSFER | rights::DUPLICATE,
            )
            .map_err(|_| -5)?,
        ));
        Ok(())
    }
    pub fn finalize(&self, frame: &Frame, tls: u64) -> Result<(), i64> {
        if self.completed() {
            return Ok(());
        }
        let replacement = self.state.lock().replacement.take();
        match replacement {
            Some(process) => self.terminal(wire::REPLACE, Some(process.0), frame, tls, None),
            None => self.resume(frame, tls, None),
        }
    }
    pub fn resume(&self, frame: &Frame, tls: u64, snapshot: Option<&Execution>) -> Result<(), i64> {
        self.terminal(wire::RESUME, None, frame, tls, snapshot)
    }
    pub fn replace(
        &self,
        process: &Process,
        frame: &Frame,
        tls: u64,
        snapshot: Option<&Execution>,
    ) -> Result<(), i64> {
        self.terminal(wire::REPLACE, Some(process.handle()), frame, tls, snapshot)
    }
}
impl Drop for Call {
    fn drop(&mut self) {
        let reply = self.reply();
        if reply.0 != 0 {
            let _ = sys::close(reply);
        }
    }
}
fn copy_status(error: Error) -> i64 {
    match error {
        Error::PeerClosed | Error::BadHandle => -5,
        _ => -14,
    }
}
