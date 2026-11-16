//! A client of ufsd's broker services (phone.rs): a block view read through its window, and the GPT survey.
//!
//! The client connects through a broker view whose rules name the service. When ufsd restarts, the client's channel
//! closes: a read then connects again through the same view (at most CONNECT_MS), maps the new run's window and asks
//! again, so a reader such as phone-modemd's firmware load carries on across a restart. Only reads are retried: they
//! change nothing.
use crate::modem_fat::{Bytes, FatError};
use dross_abi::vm;
use dross_rt::{
    Error, FOREVER, Handle,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{directory, schema},
    sys,
};

/// How long a connection, or a connection again after a restart, is tried for.
const CONNECT_MS: u64 = 10_000;
/// The block protocol's requests (user/fsd/README.md) and ufsd's own.
const INFO: u8 = 0;
const READ: u8 = 1;
pub const NV_IMAGES: u8 = crate::service::NV_IMAGES;

fn connect(view: Handle, name: &str, protocol: u32) -> Result<Handle, Error> {
    let give_up = sys::after_ms(CONNECT_MS);
    loop {
        // SAFETY: the view is this client's; the directory client is forgotten below, so it stays open.
        let mut directory = directory::Client::resumed(unsafe { OwnedHandle::from_raw(view) });
        let result = directory.connect(name, protocol, directory::ENDPOINT_RIGHTS, Deadline::from_now(Duration::from_secs(3)));
        core::mem::forget(directory);
        match result {
            Ok(connection) => return Ok(connection.endpoint.into_raw()),
            Err(e) if sys::clock() >= give_up => {
                println!("ufsd client: {name}: {e:?}");
                return Err(Error::NotFound);
            }
            Err(_) => dross_rt::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// A block view, read-only from here.
pub struct BlockClient {
    view: Handle,
    name: &'static str,
    channel: Handle,
    window: (u64, u64),
    block_size: u64,
    blocks: u64,
    /// Which blocks the window holds.
    cached: Option<(u64, u64)>,
}

impl BlockClient {
    /// Connects to `name` through `view` and maps its window.
    pub fn connect(view: Handle, name: &'static str) -> Result<Self, Error> {
        let mut client = Self { view, name, channel: Handle(0), window: (0, 0), block_size: 0, blocks: 0, cached: None };
        client.open()?;
        Ok(client)
    }
    fn open(&mut self) -> Result<(), Error> {
        self.close();
        self.channel = connect(self.view, self.name, schema::PROTOCOL_BLOCK)?;
        sys::channel_write(self.channel, &[INFO], &[])?;
        let mut reply = [0u8; 20];
        let mut handles = [Handle(0); 1];
        let (n, nh) = sys::channel_read(self.channel, &mut reply, &mut handles, FOREVER)?;
        if n != 20 || nh != 1 || i64::from_le_bytes(reply[..8].try_into().unwrap()) != 0 {
            return Err(Error::InvalidArgs);
        }
        let (block_size, blocks) =
            (u32::from_le_bytes(reply[8..12].try_into().unwrap()) as u64, u64::from_le_bytes(reply[12..20].try_into().unwrap()));
        if self.blocks != 0 && (block_size, blocks) != (self.block_size, self.blocks) {
            let _ = sys::close(handles[0]);
            println!("ufsd client: {}: a different view after reconnecting; refused", self.name);
            return Err(Error::InvalidArgs);
        }
        let size = sys::mem_size(handles[0])?;
        let at = sys::vm_map(handles[0], 0, size, 0, vm::READ)?;
        let _ = sys::close(handles[0]);
        (self.window, self.block_size, self.blocks) = ((at, size), block_size, blocks);
        Ok(())
    }
    fn close(&mut self) {
        if self.window.1 != 0 {
            let _ = sys::vm_unmap(self.window.0, self.window.1);
            self.window = (0, 0);
        }
        if self.channel != Handle(0) {
            let _ = sys::close(self.channel);
            self.channel = Handle(0);
        }
        self.cached = None;
    }
    pub fn len(&self) -> u64 {
        self.blocks * self.block_size
    }
    /// One READ request into the window: Ok(status), or Err if the channel failed.
    fn request(&mut self, lba: u64, count: u64) -> Result<i64, Error> {
        let mut q = [0u8; 13];
        q[0] = READ;
        q[1..9].copy_from_slice(&lba.to_le_bytes());
        q[9..13].copy_from_slice(&(count as u32).to_le_bytes());
        sys::channel_write(self.channel, &q, &[])?;
        let mut reply = [0u8; 8];
        let (n, _) = sys::channel_read(self.channel, &mut reply, &mut [], FOREVER)?;
        if n != 8 {
            return Err(Error::InvalidArgs);
        }
        Ok(i64::from_le_bytes(reply))
    }
    /// Blocks `lba..lba + count` into the window, connecting again once if ufsd has restarted (a closed channel, or
    /// ESTALE from a run that is stopping).
    fn fill(&mut self, lba: u64, count: u64) -> Result<(), i64> {
        for attempt in 0..2 {
            match self.request(lba, count) {
                Ok(0) => {
                    self.cached = Some((lba, count));
                    return Ok(());
                }
                Ok(status) if status != crate::service::ESTALE => return Err(status),
                _ if attempt == 0 => {
                    println!("ufsd client: {}: ufsd restarted; connecting again", self.name);
                    if self.open().is_err() {
                        return Err(-5);
                    }
                }
                _ => {}
            }
        }
        Err(-5)
    }
    /// The modem's NV snapshot as four images (modemst1, modemst2, fsg, fsc; phone.rs): the handles, or ufsd's status.
    pub fn nv_images(&mut self) -> Result<[Handle; 4], i64> {
        sys::channel_write(self.channel, &[NV_IMAGES], &[]).map_err(|_| -5i64)?;
        let mut reply = [0u8; 8];
        let mut handles = [Handle(0); 4];
        let (n, nh) = sys::channel_read(self.channel, &mut reply, &mut handles, FOREVER).map_err(|_| -5i64)?;
        let status = if n == 8 { i64::from_le_bytes(reply) } else { -5 };
        match (status, nh) {
            (0, 4) => Ok(handles),
            (status, _) => {
                for &h in &handles[..nh] {
                    let _ = sys::close(h);
                }
                Err(if status == 0 { -5 } else { status })
            }
        }
    }
}

impl Drop for BlockClient {
    fn drop(&mut self) {
        self.close();
    }
}

impl Bytes for BlockClient {
    fn read(&mut self, offset: u64, out: &mut [u8]) -> crate::modem_fat::Result<()> {
        let end = offset.checked_add(out.len() as u64).ok_or(FatError::Range)?;
        if end > self.len() {
            return Err(FatError::Range);
        }
        let per_window = self.window.1 / self.block_size;
        let mut done = 0usize;
        while done < out.len() {
            let at = offset + done as u64;
            let block = at / self.block_size;
            if self.cached.is_none_or(|(first, count)| block < first || block >= first + count) {
                let count = per_window.min(self.blocks - block);
                self.fill(block, count).map_err(|_| FatError::Read)?;
            }
            let (first, count) = self.cached.unwrap();
            let from = (at - first * self.block_size) as usize;
            let n = ((count * self.block_size) as usize - from).min(out.len() - done);
            // SAFETY: the window mapping is `self.window.1` bytes and `from + n` lies inside the blocks just read.
            let window = unsafe { core::slice::from_raw_parts(self.window.0 as *const u8, self.window.1 as usize) };
            out[done..done + n].copy_from_slice(&window[from..from + n]);
            done += n;
        }
        Ok(())
    }
}

/// ufsd's GPT survey through `view`: each chunk of the report to `out`, then ufsd's status (0 complete, 1 partial,
/// -5 UFS unusable).
pub fn survey(view: Handle, out: &mut dyn FnMut(&[u8])) -> Result<i64, Error> {
    let channel = connect(view, "storage/survey", schema::PROTOCOL_STORAGE_SURVEY)?;
    let result = (|| {
        sys::channel_write(channel, &[0], &[])?;
        let mut message = alloc::vec![0u8; dross_abi::MSG_BYTES];
        loop {
            let (n, _) = sys::channel_read(channel, &mut message, &mut [], FOREVER)?;
            match message[..n].split_first() {
                Some((b'T', text)) => out(text),
                Some((b'E', status)) if status.len() == 8 => return Ok(i64::from_le_bytes(status.try_into().unwrap())),
                _ => return Err(Error::InvalidArgs),
            }
        }
    })();
    let _ = sys::close(channel);
    result
}
