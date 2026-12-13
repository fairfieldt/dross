//! Disks on the OHCI engine, served to one client on the block protocol as the xHCI engine serves them
//! (`crate::driver`'s storage.rs: the same window, timeouts, identity check, generations and flush rules), over
//! bulk-only transport or, for the VAIO's Memory Stick reader, UFI commands over control/bulk. The bytes of each
//! command are `crate::msc`'s.
use super::*;
use crate::msc::{self, Status, Transport};
use crate::usb_config::EndpointDescriptor;

/// The DMA buffer reads land in, shared with the client, who moves at most this much in one READ or WRITE
/// (block::Server::answer_dma; fsd and filedisk size their requests from it). Pinned physical memory for the life of
/// the run, even with no medium in the drive (the VAIO's floppy), so no bigger than full speed needs: 128 KiB is about
/// 110 ms of the bus, one USB2_TRANSFER command and a few blocks more, and fsd's two cache chunks. 1 MiB here cost the
/// VAIO 1.75 MiB (its USB floppy and a stick, one on each controller) for no speed.
pub const WINDOW: usize = 128 << 10;
const EIO: i64 = -5;
const EINVAL: i64 = -22;
const ENODEV: i64 = -19;
/// The most one command carries below USB 3: Linux's limit for USB storage, as the xHCI engine uses.
const USB2_TRANSFER: usize = 120 << 10;
const _: () = assert!(WINDOW >= USB2_TRANSFER);
/// Linux sd's SD_TIMEOUT, twice that for SYNCHRONIZE CACHE; slower than SLOW_MS is logged (see the xHCI engine).
const COMMAND_MS: u64 = 30_000;
const FLUSH_MS: u64 = 60_000;
const SLOW_MS: u64 = 5_000;
const READY_MS: u64 = 5_000;
/// Where the status wrapper and sense data land in the small buffer.
const STATUS_AT: usize = 512;
/// OUT data goes in pieces of this many packets, each its own transfer. QEMU's OHCI model (hw/usb/hcd-ohci.c,
/// ED_LINK_LIMIT) stops with an unrecoverable error when one endpoint is serviced more than 33 times in a frame, and it
/// services an OUT TD once per packet, so a 4 KiB write queued whole killed it (target/logs/ohci-devices-kvm-1). A real
/// full-speed controller moves at most about 19 such packets a frame, so pieces of 32 cost a completion every
/// 2 KiB (some 600 a second at full speed) and no bandwidth.
const OUT_PACKETS: usize = 32;

pub struct Storage {
    address: u8,
    transport: Transport,
    iface: u8,
    out: EdId,
    inp: EdId,
    out_endpoint: u8,
    in_endpoint: u8,
    out_packet: u16,
    window: DmaBuffer,
    /// Command and status wrappers, and UFI's sense.
    small: DmaBuffer,
    tag: u32,
    /// The transport failed in a way that leaves the disk's state unknown.
    poisoned: bool,
    pub block_size: u32,
    pub blocks: u64,
    identity: Option<Identity>,
    no_flush: bool,
}

/// Why a transfer ended without completing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ended {
    TimedOut,
    /// The device stalled the endpoint: the command failed (bulk-only: clear the halt and read the status).
    Stalled,
    /// Another error, or the device left.
    Failed,
}

/// Tells one disk from another when one comes back, because a client may have it mounted.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    block_size: u32,
    blocks: u64,
    vendor_product: [u8; 4],
    serial: Option<Vec<u8>>,
}

impl Identity {
    fn same_disk(&self, other: &Identity) -> bool {
        (self.block_size, self.blocks, self.vendor_product) == (other.block_size, other.blocks, other.vendor_product)
            && (self.serial.is_none() || other.serial.is_none() || self.serial == other.serial)
    }
}

impl Storage {
    pub(super) fn address(&self) -> u8 {
        self.address
    }
    pub(super) fn endpoints(&self) -> (EdId, EdId) {
        (self.out, self.inp)
    }
    pub(super) fn keep(self) -> (DmaBuffer, Option<Identity>) {
        (self.window, self.identity)
    }
}

impl Usb {
    pub(super) fn storage_start(&mut self, address: u8, transport: Transport, iface: u8, bulk_in: EndpointDescriptor,
        bulk_out: EndpointDescriptor) -> Option<Storage> {
        let low_speed = self.device(address)?.low_speed;
        let open = |e: &mut Engine, d: EndpointDescriptor| e.open(Endpoint { address, number: d.number(), kind: Kind::Bulk,
            input: d.input(), low_speed, max_packet: d.max_packet, interval: 0 });
        let out = open(&mut self.e, bulk_out).ok()?;
        let Ok(inp) = open(&mut self.e, bulk_in) else {
            self.e.close(out);
            return None;
        };
        // The window outlives this device (a client keeps mapping it), so it isn't in the device's group.
        let (window, known) = match self.storage_kept.take() {
            Some(kept) => kept,
            None => {
                let group = self.e.space.set_group(0);
                let window = self.e.space.alloc(WINDOW);
                self.e.space.set_group(group);
                match window {
                    Ok(w) => (w, None),
                    Err(e) => {
                        println!("disk: no window: {e:?}");
                        self.e.close(out);
                        self.e.close(inp);
                        return None;
                    }
                }
            }
        };
        let group = self.e.space.set_group(GROUP + address as u32);
        let small = self.e.space.alloc(4096);
        self.e.space.set_group(group);
        let view = window.view();
        let started = small.ok().and_then(|small| {
            let s = Storage { address, transport, iface, out, inp, out_endpoint: bulk_out.number(),
                out_packet: bulk_out.max_packet.max(8), in_endpoint: bulk_in.number() | 0x80, window, small, tag: 0, poisoned: false, block_size: 0, blocks: 0,
                identity: None, no_flush: transport == Transport::ControlBulkUfi };
            self.storage_bring_up(s, known.as_ref())
        });
        if started.is_none() {
            self.e.close(out);
            self.e.close(inp);
            self.storage_kept = Some((view, known));
        }
        started
    }

    fn storage_bring_up(&mut self, mut s: Storage, known: Option<&Identity>) -> Option<Storage> {
        let end = sys::after_ms(READY_MS);
        while self.scsi_transfer(&mut s, &[0x00, 0, 0, 0, 0, 0], 0, 0, true, Some(end)).is_none() {
            if s.poisoned {
                return None;
            }
            if sys::clock() > end {
                println!("disk: not ready");
                return None;
            }
            if self.scsi_transfer(&mut s, &[0x03, 0, 0, 0, 18, 0], 0, 18, true, Some(end)).is_some()
                && crate::storage_sense::no_medium(&s.window.slice()[..18]) {
                println!("disk: no medium; skipping empty reader");
                return None;
            }
            self.delay_ms(100);
        }
        self.scsi_transfer(&mut s, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 8, true, None)?;
        let (blocks, size) = match msc::capacity10(&s.window.slice()[..8]) {
            Some(c) => c,
            None if s.transport == Transport::BulkOnly => {
                self.scsi_transfer(&mut s, &[0x9e, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0], 0, 32, true, None)?;
                msc::capacity16(&s.window.slice()[..32])?
            }
            None => return None,
        };
        (s.blocks, s.block_size) = (blocks, size);
        if s.block_size == 0 || s.block_size as usize > WINDOW || s.block_size as usize > USB2_TRANSFER {
            println!("disk: block size {}", s.block_size);
            return None;
        }
        println!("disk: {} blocks of {} bytes ({} MiB)", s.blocks, s.block_size, s.blocks * s.block_size as u64 >> 20);
        let identity = self.storage_identity(&s);
        if known.is_some_and(|known| !known.same_disk(&identity)) {
            println!("disk: not the disk that was here before");
            return None;
        }
        s.identity = Some(identity);
        self.storage_generation += 1;
        Some(s)
    }

    fn storage_identity(&mut self, s: &Storage) -> Identity {
        let device = self.device(s.address).map(|d| d.descriptor).unwrap_or([0; 18]);
        let serial = device[16];
        let mut read = || {
            if serial == 0 {
                return None;
            }
            let languages = self.get_descriptor(s.address, 3, 0, 4).filter(|l| l.len() >= 4)?;
            let [lo, hi] = [languages[2], languages[3]];
            let got = self.control(s.address, [0x80, 6, serial, 3, lo, hi, 255, 0], CONTROL_MS).ok()?;
            Some(self.data(s.address, got))
        };
        let serial = read();
        Identity { block_size: s.block_size, blocks: s.blocks, vendor_product: device[8..12].try_into().unwrap(), serial }
    }

    /// A command whose data is `len` bytes at `at` in the window, given until `by` if sooner than its own limit. One
    /// that times out is sent once more after a reset, as Linux's SCSI error handling does (not during bring-up).
    fn scsi_transfer(&mut self, s: &mut Storage, cdb: &[u8], at: usize, len: usize, input: bool, by: Option<u64>) -> Option<()> {
        match self.scsi_once(s, cdb, at, len, input, by) {
            Err(Ended::TimedOut) if by.is_none() && self.storage_recover(s) => {
                println!("disk: reset; sending command {:02x} again", cdb[0]);
                self.scsi_once(s, cdb, at, len, input, None).ok().flatten()
            }
            result => result.ok().flatten(),
        }
    }

    /// One try of a command: Ok(None) if the disk failed it, Err if the transport did, which poisons the disk.
    fn scsi_once(&mut self, s: &mut Storage, cdb: &[u8], at: usize, len: usize, input: bool, by: Option<u64>)
        -> Result<Option<()>, Ended> {
        if s.poisoned || cdb.is_empty() || cdb.len() > 16 || at.checked_add(len).is_none_or(|end| end > WINDOW) {
            return Err(Ended::Failed);
        }
        let start = sys::clock();
        let end = sys::after_ms(if cdb[0] == 0x35 { FLUSH_MS } else { COMMAND_MS }).min(by.unwrap_or(u64::MAX));
        let result = match s.transport {
            Transport::BulkOnly => self.bulk_only(s, cdb, at, len, input, end),
            Transport::ControlBulkUfi => self.control_bulk(s, cdb, at, len, input, end),
        };
        let took = (sys::clock() - start) / 1_000_000;
        match result {
            Err((phase, ended)) => {
                println!("disk: command {:02x} of {len} bytes {} in its {phase} phase after {took} ms", cdb[0],
                    if ended == Ended::TimedOut { "timed out" } else { "failed" });
                s.poisoned = true;
                Err(ended)
            }
            Ok(ok) => {
                if took >= SLOW_MS {
                    println!("disk: command {:02x} of {len} bytes took {took} ms", cdb[0]);
                }
                if !ok {
                    println!("disk: command {:02x} of {len} bytes failed", cdb[0]);
                }
                Ok(ok.then_some(()))
            }
        }
    }

    /// Bulk-only transport (BOT 1.0 5.3, 6.7): a stalled data phase is cleared and the status read; a stalled status
    /// phase is cleared and read once more, as Linux's usb_stor_Bulk_transport.
    fn bulk_only(&mut self, s: &mut Storage, cdb: &[u8], at: usize, len: usize, input: bool, end: u64)
        -> Result<bool, (&'static str, Ended)> {
        s.tag = s.tag.wrapping_add(1);
        let wrapper = msc::cbw(s.tag, len as u32, input, cdb).ok_or(("command", Ended::Failed))?;
        s.small.slice()[..msc::CBW_LEN].copy_from_slice(&wrapper);
        let small = s.small.iova as u32;
        self.bulk(s, false, small, msc::CBW_LEN, end).map_err(|e| ("command", e))?;
        if len > 0 {
            let window = s.window.iova as u32 + at as u32;
            match self.bulk(s, input, window, len, end) {
                Ok(_) => {}
                Err(Ended::Stalled) => self.clear_halt(s, input).map_err(|e| ("data", e))?,
                Err(e) => return Err(("data", e)),
            }
        }
        let status_at = small + STATUS_AT as u32;
        let got = match self.bulk(s, true, status_at, msc::CSW_LEN, end) {
            Err(Ended::Stalled) => {
                self.clear_halt(s, true).map_err(|e| ("status", e))?;
                self.bulk(s, true, status_at, msc::CSW_LEN, end)
            }
            other => other,
        };
        let got = got.map_err(|e| ("status", e))?;
        dma_acquire();
        match msc::csw(&s.small.slice()[STATUS_AT..STATUS_AT + got.min(msc::CSW_LEN)], s.tag, len as u32) {
            Status::Passed(0) => Ok(true),
            Status::Passed(residue) => {
                println!("disk: command {:02x}: {residue} of {len} bytes not moved", cdb[0]);
                Ok(false)
            }
            Status::Failed(_) => Ok(false),
            // A phase error or a wrapper that isn't this command's: the disk needs reset recovery.
            Status::Invalid => Err(("status", Ended::Failed)),
        }
    }

    /// UFI over control/bulk (Linux usb_stor_CB_transport and the auto-sense of usb_stor_invoke_transport): the
    /// command through ADSC, the data on bulk, and since CB has no status phase, REQUEST SENSE after anything that
    /// didn't read data or that failed.
    fn control_bulk(&mut self, s: &mut Storage, cdb: &[u8], at: usize, len: usize, input: bool, end: u64)
        -> Result<bool, (&'static str, Ended)> {
        let command = msc::ufi(cdb).ok_or(("command", Ended::Failed))?;
        let len = msc::ufi_length(&command, len);
        let mut failed = match self.adsc(s, &command) {
            Ok(()) => false,
            Err(Ended::Stalled) => true,
            Err(e) => return Err(("command", e)),
        };
        if !failed && len > 0 {
            match self.bulk(s, input, s.window.iova as u32 + at as u32, len, end) {
                Ok(_) => {}
                Err(Ended::Stalled) => {
                    failed = true;
                    self.clear_halt(s, input).map_err(|e| ("data", e))?;
                }
                Err(e) => return Err(("data", e)),
            }
        }
        if !msc::cb_needs_sense(input, len, failed) {
            return Ok(true);
        }
        let sense = msc::ufi(&[0x03, 0, 0, 0, 18, 0]).unwrap();
        match self.adsc(s, &sense) {
            Ok(()) => {}
            Err(e) => return Err(("sense", e)),
        }
        let at = s.small.iova as u32 + STATUS_AT as u32;
        let got = self.bulk(s, true, at, 18, end).map_err(|e| ("sense", e))?;
        dma_acquire();
        let sense = &s.small.slice()[STATUS_AT..STATUS_AT + got];
        let passed = msc::sense_passed(sense);
        if !passed {
            println!("disk: UFI command {:02x}: sense {:02x?}", command[0], &sense[..got.min(14)]);
        }
        Ok(passed && !failed)
    }

    /// A UFI command on the control pipe (CBI's Accept Device-Specific Command).
    fn adsc(&mut self, s: &Storage, command: &[u8; 12]) -> Result<(), Ended> {
        let Some(d) = self.device(s.address) else { return Err(Ended::Failed) };
        d.page.slice()[DATA..DATA + 12].copy_from_slice(command);
        match self.control(s.address, msc::adsc(s.iface, 12), CONTROL_MS) {
            Ok(_) => Ok(()),
            Err(cc::STALL) => Err(Ended::Stalled),
            Err(cc::NOT_ACCESSED) => Err(Ended::TimedOut),
            Err(_) => Err(Ended::Failed),
        }
    }

    /// CLEAR_FEATURE(ENDPOINT_HALT) on one bulk endpoint, and its toggle back to DATA0 here too.
    fn clear_halt(&mut self, s: &Storage, input: bool) -> Result<(), Ended> {
        let endpoint = if input { s.in_endpoint } else { s.out_endpoint };
        match self.control(s.address, [0x02, 1, 0, 0, endpoint, 0, 0, 0], CONTROL_MS) {
            Ok(_) => {
                self.e.reset_toggle(if input { s.inp } else { s.out });
                Ok(())
            }
            Err(code) => {
                println!("disk: clearing endpoint {endpoint:#x}'s halt failed: {}", crate::ohci_hw::cc_name(code));
                Err(Ended::Failed)
            }
        }
    }

    /// One transfer on a bulk endpoint, done by `end`, watching for the disk to leave: the bytes moved. OUT data goes
    /// in pieces (`OUT_PACKETS`).
    fn bulk(&mut self, s: &Storage, input: bool, iova: u32, len: usize, end: u64) -> Result<usize, Ended> {
        if input || len == 0 {
            return self.bulk_once(s, input, iova, len, end);
        }
        let piece = OUT_PACKETS * s.out_packet as usize;
        let mut done = 0;
        while done < len {
            let n = (len - done).min(piece);
            done += self.bulk_once(s, false, iova + done as u32, n, end)?;
        }
        Ok(done)
    }

    fn bulk_once(&mut self, s: &Storage, input: bool, iova: u32, len: usize, end: u64) -> Result<usize, Ended> {
        let ed = if input { s.inp } else { s.out };
        dma_release();
        let x = self.e.transfer(ed, iova, len).map_err(|e| {
            println!("disk: transfer of {len} bytes not queued: {e:?}");
            Ended::Failed
        })?;
        match self.wait_for(x, end, Some(s.address)) {
            Ok(d) if d.cc == 0 => Ok(d.actual),
            Ok(d) if d.cc == cc::STALL => Err(Ended::Stalled),
            Ok(d) => {
                println!("disk: {} transfer of {len} bytes ended with {} ({}) after {} bytes", if input { "in" } else { "out" },
                    crate::ohci_hw::cc_name(d.cc), d.cc, d.actual);
                Err(Ended::Failed)
            }
            Err(why) => {
                self.abandon(ed);
                match why {
                    Unfinished::Dead => {
                        println!("disk: the controller failed during a transfer ({})", self.e.dead.unwrap_or("?"));
                        Err(Ended::Failed)
                    }
                    // Failed, not timed out: a disk that left gets no reset.
                    Unfinished::Left => {
                        println!("disk: removed during a transfer");
                        Err(Ended::Failed)
                    }
                    Unfinished::Late => Err(Ended::TimedOut),
                }
            }
        }
    }

    /// Reset recovery after a command timed out (BOT 5.3.4, Linux usb_stor_reset_common): the class reset (bulk-only
    /// reset, or CB's SEND DIAGNOSTIC), 6 s for the disk to recover, then both halts cleared. True if the disk can take
    /// a command again.
    fn storage_recover(&mut self, s: &mut Storage) -> bool {
        let reset = match s.transport {
            Transport::BulkOnly => self.control(s.address, [0x21, 0xff, 0, 0, s.iface, 0, 0, 0], CONTROL_MS).is_ok(),
            Transport::ControlBulkUfi => self.adsc(s, &msc::cb_reset()).is_ok(),
        };
        if !reset {
            println!("disk: reset: the disk refused the class reset");
            return false;
        }
        self.delay_ms(6000);
        if self.clear_halt(s, true).is_err() || self.clear_halt(s, false).is_err() {
            return false;
        }
        s.poisoned = false;
        true
    }

    fn storage_rw(&mut self, s: &mut Storage, lba: u64, count: u32, input: bool) -> i64 {
        if s.poisoned {
            return EIO;
        }
        let len = count as u64 * s.block_size as u64;
        if count == 0 || len > WINDOW as u64 || lba.checked_add(count as u64).is_none_or(|e| e > s.blocks) {
            return EINVAL;
        }
        let per_command = (USB2_TRANSFER / s.block_size as usize).max(1) as u32;
        let mut done = 0;
        while done < count {
            let (at, n) = (lba + done as u64, (count - done).min(per_command));
            let cdb = msc::read_write(input, at, n);
            let bytes = s.block_size as usize;
            if self.scsi_transfer(s, &cdb, done as usize * bytes, n as usize * bytes, input, None).is_none() {
                return EIO;
            }
            done += n;
        }
        0
    }

    fn storage_sync(&mut self, s: &mut Storage) -> i64 {
        if s.poisoned {
            return EIO;
        }
        if s.no_flush || self.scsi_transfer(s, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, false, None).is_some() {
            0
        } else if s.poisoned {
            EIO
        } else {
            // Illegal request, and no cache for it to flush: asked only now, so disks that flush never see it.
            let sense = self.scsi_transfer(s, &[0x03, 0, 0, 0, 18, 0], 0, 18, true, None).map(|()| s.window.slice()[2] & 0xf);
            let cache = if sense == Some(5) { self.write_cache(s) } else { None };
            s.no_flush = cache == Some(false);
            println!("disk: flush rejected, sense key {sense:?}, write cache {cache:?}");
            if s.no_flush { 0 } else { EIO }
        }
    }

    fn write_cache(&mut self, s: &mut Storage) -> Option<bool> {
        self.scsi_transfer(s, &[0x1a, 0, 0x08, 0, 4, 0], 0, 4, true, None)?;
        let len = s.window.slice()[0] as usize + 1;
        self.scsi_transfer(s, &[0x1a, 0, 0x08, 0, len as u8, 0], 0, len, true, None)?;
        msc::write_cache(&s.window.slice()[..len])
    }

    /// Before a stop: what the disk holds in its cache is written.
    pub(super) fn flush_disk_for_stop(&mut self) {
        if let Some(mut s) = self.storage.take() {
            let status = self.storage_sync(&mut s);
            println!("disk: flushed for the stop: {status}");
            self.storage = Some(s);
        }
    }

    /// One request from the block client, if there is one (the xHCI engine's storage_serve, on this engine).
    pub(super) fn storage_serve(&mut self, ch: Handle) -> Result<(), Error> {
        use dross_rt::protocol::block;
        let mut req = [0u8; 16];
        let (n, _) = match sys::channel_read(ch, &mut req, &mut [], 0) {
            Ok(r) => r,
            Err(Error::TimedOut | Error::ShouldWait) => return Ok(()),
            Err(e) => return Err(e),
        };
        let request = &req[..n];
        let mut handshake = self.block;
        let Some(mut s) = self.storage.take() else {
            if block::reset_nonce(request).is_none() {
                return sys::channel_write(ch, &ENODEV.to_le_bytes(), &[]);
            }
            let answer = handshake.answer_dma(&mut NoDisk, request, WINDOW);
            self.block = handshake;
            return sys::channel_write(ch, answer.bytes(), &[]);
        };
        if block::reset_nonce(request).is_some() {
            println!("disk: the client started again (RESET); its next INFO gets the window");
        }
        handshake.set_disk(self.storage_generation);
        let memory = s.window.mem;
        let answer = handshake.answer_dma(&mut Disk { usb: self, s: &mut s }, request, WINDOW);
        self.block = handshake;
        self.storage = Some(s);
        block::send_with(ch, &answer, memory)
    }
}

struct Disk<'a> {
    usb: &'a mut Usb,
    s: &'a mut Storage,
}

impl Disk<'_> {
    fn transfer(&mut self, lba: u64, count: u32, input: bool) -> i64 {
        let started = sys::clock();
        let status = self.usb.storage_rw(self.s, lba, count, input);
        let took = sys::clock().saturating_sub(started);
        if took > 250_000_000 {
            println!("disk: {} of {count} blocks took {} ms", if input { "read" } else { "write" }, took / 1_000_000);
        }
        status
    }
}

impl dross_rt::protocol::block::DmaDevice for Disk<'_> {
    fn geometry(&mut self) -> Result<dross_rt::protocol::block::Geometry, i64> {
        Ok(dross_rt::protocol::block::Geometry { block_size: self.s.block_size, blocks: self.s.blocks })
    }
    fn read(&mut self, lba: u64, count: u32) -> i64 {
        self.transfer(lba, count, true)
    }
    fn write(&mut self, lba: u64, count: u32) -> i64 {
        self.transfer(lba, count, false)
    }
    fn flush(&mut self) -> i64 {
        self.usb.storage_sync(self.s)
    }
}

struct NoDisk;

impl dross_rt::protocol::block::DmaDevice for NoDisk {
    fn geometry(&mut self) -> Result<dross_rt::protocol::block::Geometry, i64> {
        Err(ENODEV)
    }
    fn read(&mut self, _: u64, _: u32) -> i64 {
        ENODEV
    }
    fn write(&mut self, _: u64, _: u32) -> i64 {
        ENODEV
    }
    fn flush(&mut self) -> i64 {
        ENODEV
    }
}
