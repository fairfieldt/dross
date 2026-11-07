//! Read-only fsd acceptance using separate native processes. The caller keeps
//! serving the block channel while launch, probe and shutdown are in progress.
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use dross_abi::vm;
use dross_rt::{owned::OwnedHandle, sys, Error, Handle};

pub const MARKER_PATH: &str = "storage-probe.txt";
pub const MARKER_CONTENT: &[u8] = b"Dross native storage\n";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State { Waiting, Passed }
/// The parent owns all endpoints/process handles until explicit shutdown.
/// request_stop is nonblocking; poll_stopped must run alongside block service.
pub struct FileProbe {
    block: Option<OwnedHandle>,
    report: OwnedHandle,
    control: Option<OwnedHandle>,
    server: OwnedHandle,
    client: OwnedHandle,
    passed: bool,
    server_exit: Option<i64>,
    client_exit: Option<i64>,
}
pub fn pair() -> Result<(OwnedHandle, OwnedHandle), Error> {
    let (a, b) = sys::channel_create()?;
    // Each newly created slot has exactly one owner until a successful transfer.
    Ok(unsafe { (OwnedHandle::from_raw(a), OwnedHandle::from_raw(b)) })
}
pub fn raw(handle: &OwnedHandle) -> Handle { handle.as_handle().as_raw() }
pub fn spawn_image(account: Handle, image: &[u8], name: &str,
    handles: Vec<(&str, OwnedHandle)>, values: &[(&str, &str)]) -> Result<OwnedHandle, Error> {
    if image.len() < 64 || &image[..6] != b"\x7fELF\x02\x01" || u16::from_le_bytes([image[18], image[19]]) != 243 {
        return Err(Error::BadElf);
    }
    let len = (image.len() as u64 + 4095) & !4095;
    let memory = unsafe { OwnedHandle::from_raw(sys::mem_create(len, 0)?) };
    let at = sys::vm_map(raw(&memory), 0, len, 0, vm::READ | vm::WRITE)?;
    unsafe { core::ptr::copy_nonoverlapping(image.as_ptr(), at as *mut u8, image.len()); }
    sys::vm_unmap(at, len)?;
    let mut text = String::new();
    for (key, _) in &handles { text.push_str(&format!("@{key}\n")); }
    for (key, value) in values { text.push_str(&format!("{key} {value}\n")); }
    let (parent, child) = pair()?;
    let attachments: Vec<_> = handles.iter().map(|(_, h)| raw(h)).collect();
    sys::channel_write(raw(&parent), text.as_bytes(), &attachments)?;
    // channel_write transfers on success. Forget only the moved numeric slots.
    for (_, h) in handles { let _ = h.into_raw(); }
    let process = sys::spawn_in(account, raw(&memory), name, Some(raw(&child)), u64::MAX)?;
    let _ = child.into_raw();
    Ok(unsafe { OwnedHandle::from_raw(process) })
}
impl FileProbe {
    /// Start read-only fsd and its marker-file client under the supplied account.
    /// ELF slices are the release RV64 fsd and rv-file-probe images. A partition
    /// selector is optional; fsd's existing GPT/whole-device rules still apply.
    pub fn launch(account: Handle, fsd_elf: &[u8], probe_elf: &[u8], partition: Option<u64>) -> Result<Self, Error> {
        Self::start(account, fsd_elf, probe_elf, partition, None, &[])
    }
    /// The same with a writable mount, whose file times start from `epoch`. fsd
    /// flushes on exit, so only an exit of 0 means what it wrote has reached the device.
    pub fn launch_writable(account: Handle, fsd_elf: &[u8], client_elf: &[u8], epoch: u64, client_values: &[(&str, &str)]) -> Result<Self, Error> {
        Self::start(account, fsd_elf, client_elf, None, Some(epoch), client_values)
    }
    fn start(account: Handle, fsd_elf: &[u8], probe_elf: &[u8], partition: Option<u64>, writable: Option<u64>, client_values: &[(&str, &str)]) -> Result<Self, Error> {
        let (block, disk) = pair()?;
        let (files, directory) = pair()?;
        let (control, service) = pair()?;
        let (report, client_report) = pair()?;
        let selector = partition.map(|p| format!("{p}"));
        let epoch = writable.map(|e| format!("{e}"));
        let mut values = selector.as_ref().map(|v| vec![("partition", v.as_str())]).unwrap_or_default();
        if let Some(e) = &epoch { values.extend([("writable", "1"), ("epoch", e.as_str())]); }
        let server = spawn_image(account, fsd_elf, "fsd", vec![("block", disk), ("files", directory), ("service", service)], &values)?;
        // If client creation fails, control drops and fsd exits through its
        // normal service-channel closure path; it holds no device authority.
        let client = spawn_image(account, probe_elf, "rv-file-probe", vec![("files", files), ("report", client_report)], client_values)?;
        Ok(Self { block:Some(block), report, control: Some(control), server, client, passed: false, server_exit: None, client_exit: None })
    }
    pub fn block(&self) -> Handle { raw(self.block.as_ref().expect("block service already aborted")) }
    /// Failure cleanup: wake fsd even if it is blocked inside a block RPC.
    /// Do not call block() or serve the closed endpoint after this point.
    pub fn abort_io(&mut self) { self.control.take(); self.block.take(); }
    pub fn exited(&self) -> bool { self.server_exit.is_some() && self.client_exit.is_some() }
    /// Nonblocking. A failed mount/client is surfaced even if it never reports.
    pub fn poll(&mut self) -> Result<State, Error> {
        if self.passed { return Ok(State::Passed); }
        let mut bytes = [0; 16];
        match sys::channel_read(raw(&self.report), &mut bytes, &mut [], 0) {
            Ok((4, 0)) if &bytes[..4] == b"PASS" => { self.passed = true; Ok(State::Passed) },
            Ok(_) => Err(Error::InvalidArgs),
            Err(Error::ShouldWait | Error::TimedOut) => {
                if let Ok(status) = sys::process_wait(raw(&self.server), 0) { self.server_exit = Some(status); return Err(Error::PeerClosed); }
                if let Ok(status) = sys::process_wait(raw(&self.client), 0) { self.client_exit = Some(status); return Err(Error::PeerClosed); }
                Ok(State::Waiting)
            },
            Err(e) => Err(e),
        }
    }
    /// Close fsd's control channel. Keep serving block until poll_stopped is true.
    pub fn request_stop(&mut self) { self.control.take(); }
    pub fn poll_stopped(&mut self) -> Result<bool, Error> {
        if self.control.is_some() { return Err(Error::Busy); }
        for (handle, status) in [(&self.server, &mut self.server_exit), (&self.client, &mut self.client_exit)] {
            if status.is_none() {
                match sys::process_wait(raw(handle), 0) {
                    Ok(v) => *status = Some(v),
                    Err(Error::ShouldWait | Error::TimedOut) => {},
                    Err(e) => return Err(e),
                }
            }
        }
        match (self.server_exit, self.client_exit) {
            (Some(0), Some(0)) => Ok(true),
            (Some(_), Some(_)) => Err(Error::NoResources),
            _ => Ok(false),
        }
    }
    /// Drop all process/channel handles only after both processes have exited.
    pub fn finish_nonblocking(mut self) -> Result<(), Self> {
        if self.poll_stopped() == Ok(true) { Ok(()) } else { Err(self) }
    }
}
impl Drop for FileProbe { fn drop(&mut self) { self.control.take(); } }
