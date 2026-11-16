//! USB mass storage through bulk-only transport. A single block client receives
//! a read/write DMA window. INFO=0, READ=1, WRITE=2, FLUSH=3, GENERATION=4; read/write requests
//! carry a u64 LBA and u32 count. Replies start with a negative errno or zero.
//! FLUSH uses SYNCHRONIZE CACHE with IMMED clear, and must succeed before fsync
//! may report durability, unless the disk rejects it and reports no write cache,
//! leaving nothing to flush. See user/fsd/README.md for the full block contract.

use super::*;
use dross_abi::rights;

/// The DMA buffer reads land in, shared with the client.
pub const WINDOW: usize = 1 << 20;
const CBW_SIGNATURE: u32 = 0x4342_5355;
const CSW_SIGNATURE: u32 = 0x5342_5355;
const EIO: i64 = -5;
const EINVAL: i64 = -22;
pub(crate) const ESTALE: i64 = -116;
/// The most one command carries below USB 3, Linux's limit for USB storage. Old sticks write far more slowly above it.
const USB2_TRANSFER: usize = 120 << 10;
/// How long one command may take, all its phases together, before it is reset and sent again: Linux sd's
/// SD_TIMEOUT, and twice that for SYNCHRONIZE CACHE (SD_FLUSH_TIMEOUT_MULTIPLIER). Slow is not stuck: QEMU's
/// stick answers a flush when the host's fdatasync returns, which on a loaded host took 7.02 s and then
/// succeeded, after the 5 s this used to allow per phase (results/usb-disk-flush-20261109/logs/diagb-diag-1).
const COMMAND_MS: u64 = 30_000;
const FLUSH_MS: u64 = 60_000;
/// A command slower than this is logged, so a disk near its limit shows in the log before it is lost.
const SLOW_MS: u64 = 5_000;
/// How long a disk being brought up has to report ready.
const READY_MS: u64 = 5_000;

pub struct Storage {
    slot: u8,
    out: Ring,
    out_dci: u8,
    inp: Ring,
    in_dci: u8,
    window: DmaBuffer,
    /// Command and status wrappers.
    small: DmaBuffer,
    tag: u32,
    /// A timed-out/short transport may still own the rings and window.
    poisoned: bool,
    pub block_size: u32,
    pub blocks: u64,
    identity: Option<Identity>,
    /// The disk rejected SYNCHRONIZE CACHE and has no write cache.
    no_flush: bool,
    /// The most one command carries.
    max_transfer: usize,
    /// The bulk endpoints' max packet size.
    max_packet: u32,
    /// The interface number, for the bulk-only reset request.
    iface: u8,
}

/// Why a bulk transfer ended without completing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ended {
    /// Its command's time ran out with the TD still queued: the disk may be slow, or stuck.
    TimedOut,
    /// An error completion, a removal, or a transfer that can't be described.
    Failed,
}

/// A bulk-only mass storage interface's endpoints, from the configuration descriptor: (OUT, IN), each as
/// (endpoint number, max packet size, max burst).
pub type Bulk = ((u8, u16, u8), (u8, u16, u8));

/// Tells one disk from another when one comes back, because a client may have it mounted.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    block_size: u32,
    blocks: u64,
    vendor_product: [u8; 4],
    /// The serial number string, if the device has one and gave it.
    serial: Option<Vec<u8>>,
}

impl Identity {
    /// For a restarted driver, which must refuse a different disk just as a replug does (`DiskHandover`).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.block_size.to_le_bytes());
        out.extend_from_slice(&self.blocks.to_le_bytes());
        out.extend_from_slice(&self.vendor_product);
        if let Some(serial) = &self.serial { out.extend_from_slice(serial); }
        out.insert(0, self.serial.is_some() as u8);
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Identity> {
        let (&has, rest) = bytes.split_first()?;
        if rest.len() < 16 || has > 1 { return None; }
        Some(Identity {
            block_size: u32::from_le_bytes(rest[..4].try_into().ok()?),
            blocks: u64::from_le_bytes(rest[4..12].try_into().ok()?),
            vendor_product: rest[12..16].try_into().ok()?,
            serial: (has == 1).then(|| rest[16..].to_vec()),
        })
    }
    /// A failed serial read isn't a different disk: it matters only when both reads worked.
    fn same_disk(&self, other: &Identity) -> bool {
        (self.block_size, self.blocks, self.vendor_product) == (other.block_size, other.blocks, other.vendor_product)
            && (self.serial.is_none() || other.serial.is_none() || self.serial == other.serial)
    }
}

impl Storage {
    pub(crate) fn slot(&self) -> u8 {
        self.slot
    }
    /// What a removal or reset must keep: the window, and whose it was, for its client.
    pub(crate) fn keep(self) -> (DmaBuffer, Option<Identity>) {
        (self.window, self.identity)
    }
}

impl Xhci {
    /// Bulk endpoint contexts for the input context of a Configure Endpoint command; the rings to keep.
    pub(crate) fn storage_endpoints(&mut self, input: &DmaBuffer, bulk: Bulk) -> ((Ring, u8), (Ring, u8)) {
        let mut ring = |(ep, mps, burst): (u8, u16, u8), dir_in: bool| {
            let dci = ep * 2 + dir_in as u8;
            let ring = Ring::new(&mut self.space);
            let c = dci as usize + 1;
            // Error count 3, type bulk OUT (2) or IN (6), max burst, max packet size; average TRB length.
            let ty: u32 = if dir_in { 6 } else { 2 };
            self.ctx_w(input, c, 1, 3 << 1 | ty << 3 | (burst as u32) << 8 | (mps as u32) << 16);
            self.ctx_w(input, c, 2, ring.buf.iova as u32 | 1);
            self.ctx_w(input, c, 3, (ring.buf.iova >> 32) as u32);
            self.ctx_w(input, c, 4, 3072);
            (ring, dci)
        };
        let out = ring(bulk.0, false);
        let inp = ring(bulk.1, true);
        (out, inp)
    }

    /// Brings the disk up: waits until it is ready and reads its capacity.
    pub(crate) fn storage_start(&mut self, slot: u8, speed: u32, max_packet: u32, iface: u8, (out, out_dci): (Ring, u8), (inp, in_dci): (Ring, u8)) -> Option<Storage> {
        // After a removal or controller reset the client still maps the old window, so reads and writes must use it.
        // results/deck-20261105-power/usb-s3-a: written, read and fsck'd across real S3 on the Deck.
        let (window, known) = match self.storage_kept.take() {
            Some(kept) => kept,
            None => {
                // It outlives this device, so it doesn't join the slot's memory.
                let group = self.space.set_group(0);
                let window = self.space.alloc(WINDOW);
                self.space.set_group(group);
                (window.ok()?, None)
            }
        };
        let view = window.view();
        let small = self.space.alloc(4096).ok();
        let started = small.and_then(|small| {
            let s = Storage { slot, out, out_dci, inp, in_dci, window, small, tag: 0, poisoned: false, block_size: 0, blocks: 0, identity: None, no_flush: false, max_transfer: if speed >= 4 { WINDOW } else { USB2_TRANSFER }, max_packet, iface };
            self.storage_bring_up(s, known.as_ref())
        });
        if started.is_none() {self.storage_kept = Some((view, known));}
        started
    }

    fn storage_bring_up(&mut self, mut s: Storage, known: Option<&Identity>) -> Option<Storage> {
        // A disk can take a while to spin up or report ready.
        let end = sys::after_ms(READY_MS);
        // Each probe keeps that limit too, so a disk that never answers is given up on as soon as before (HOTPLUG.md).
        while self.scsi_transfer(&mut s, &[0x00, 0, 0, 0, 0, 0], 0, 0, true, Some(end)).is_none() {
            if s.poisoned { return None; }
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
        self.scsi(&mut s, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8)?;
        let w = s.window.slice();
        let (last, size) = (u32::from_be_bytes(w[0..4].try_into().unwrap()), u32::from_be_bytes(w[4..8].try_into().unwrap()));
        if last == u32::MAX {
            // READ CAPACITY (16) for disks of 2 TiB and more.
            self.scsi(&mut s, &[0x9e, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0], 32)?;
            let w = s.window.slice();
            s.blocks = u64::from_be_bytes(w[0..8].try_into().unwrap()).checked_add(1)?;
            s.block_size = u32::from_be_bytes(w[8..12].try_into().unwrap());
        } else {
            s.blocks = last as u64 + 1;
            s.block_size = size;
        }
        if s.block_size == 0 || s.block_size as usize > WINDOW {
            println!("disk: block size {}", s.block_size);
            return None;
        }
        println!("disk: {} blocks of {} bytes ({} MiB)", s.blocks, s.block_size, s.blocks * s.block_size as u64 >> 20);
        let identity = self.storage_identity(&s);
        // A different disk must not receive writes meant for the one its client mounted.
        if known.is_some_and(|known| !known.same_disk(&identity)) {
            println!("disk: not the disk that was here before");
            return None;
        }
        s.identity = Some(identity);
        self.storage_generation += 1;
        Some(s)
    }

    fn storage_identity(&mut self, s: &Storage) -> Identity {
        let device = self.devices[s.slot as usize].as_ref().map(|d| d.descriptor).unwrap_or([0; 18]);
        let serial = device[16];
        // String requests use the first language the device lists. `small` is free until the next command.
        let mut read = || {
            if serial == 0 || !self.control(s.slot, [0x80, 6, 0, 3, 0, 0, 4, 0], Some(&s.small)) || s.small.slice()[0] < 4 {
                return None;
            }
            let (lo, hi) = (s.small.slice()[2], s.small.slice()[3]);
            if !self.control(s.slot, [0x80, 6, serial, 3, lo, hi, 255, 0], Some(&s.small)) {
                return None;
            }
            let length = (s.small.slice()[0] as usize).min(255);
            Some(s.small.slice()[..length].to_vec())
        };
        let serial = read();
        Identity { block_size: s.block_size, blocks: s.blocks, vendor_product: device[8..12].try_into().unwrap(), serial }
    }

    /// One SCSI command with `len` bytes coming back into the window; None if it failed.
    fn scsi(&mut self, s: &mut Storage, cdb: &[u8], len: usize) -> Option<()> {
        self.scsi_transfer(s, cdb, 0, len, true, None)
    }

    /// A command whose data is `len` bytes at `at` in the window, given until `by` if that is sooner than its own limit.
    /// One that times out is sent once more after a reset, as Linux's SCSI error handling does; bring-up commands
    /// (those with `by`) are not, so a disk that never answers is given up on as soon as before.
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
    fn scsi_once(&mut self, s: &mut Storage, cdb: &[u8], at: usize, len: usize, input: bool, by: Option<u64>) -> Result<Option<()>, Ended> {
        if s.poisoned || cdb.is_empty() || cdb.len()>16 || at.checked_add(len).is_none_or(|end|end>WINDOW) {return Err(Ended::Failed);}
        s.tag = s.tag.wrapping_add(1);
        let mut cbw = [0u8; 31];
        cbw[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
        cbw[4..8].copy_from_slice(&s.tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        cbw[12] = if len > 0 && input { 0x80 } else { 0 };
        cbw[14] = cdb.len() as u8;
        cbw[15..15 + cdb.len()].copy_from_slice(cdb);
        s.small.slice()[..31].copy_from_slice(&cbw);
        let small = s.small.iova;
        let start = sys::clock();
        let end = sys::after_ms(if cdb[0] == 0x35 { FLUSH_MS } else { COMMAND_MS }).min(by.unwrap_or(u64::MAX));
        let lost = |x: &Self, s: &mut Storage, phase: &str, ended: Ended| {
            println!("disk: command {:02x} of {len} bytes {} in its {phase} phase after {} ms; USBSTS {:#x}", cdb[0],
                if ended == Ended::TimedOut { "timed out" } else { "failed" }, (sys::clock() - start) / 1_000_000, x.opr(USBSTS));
            s.poisoned = true;
            Err(ended)
        };
        if let Err(e) = self.bulk(s.slot, &mut s.out, s.out_dci, small, 31, s.max_packet, end) {return lost(self, s, "command", e);}
        if len > 0 {
            let window = s.window.iova + at as u64;
            let result=if input { self.bulk(s.slot, &mut s.inp, s.in_dci, window, len, s.max_packet, end) }
                else { self.bulk(s.slot, &mut s.out, s.out_dci, window, len, s.max_packet, end) };
            if let Err(e) = result {return lost(self, s, "data", e);}
        }
        if let Err(e) = self.bulk(s.slot, &mut s.inp, s.in_dci, small + 512, 13, s.max_packet, end) {return lost(self, s, "status", e);}
        let took = (sys::clock() - start) / 1_000_000;
        if took >= SLOW_MS {
            println!("disk: command {:02x} of {len} bytes took {took} ms", cdb[0]);
        }
        let csw = &s.small.slice()[512..525];
        let residue = u32::from_le_bytes(csw[8..12].try_into().unwrap());
        let framed = u32::from_le_bytes(csw[0..4].try_into().unwrap()) == CSW_SIGNATURE
            && u32::from_le_bytes(csw[4..8].try_into().unwrap()) == s.tag
            && residue as usize <= len && csw[12] <= 1;
        // A command failure (status 1) permits REQUEST SENSE. Bad framing or a
        // phase error requires BOT reset recovery, which this driver cannot yet
        // prove; leave every backing allocation pinned until controller stop.
        if !framed { s.poisoned = true; }
        let ok = framed && residue == 0 && csw[12] == 0;
        if !ok {
            println!("disk: command {:02x} of {len} bytes failed: status {}", cdb[0], csw[12]);
        }
        Ok(ok.then_some(()))
    }

    /// Bulk-only reset recovery after a command timed out, as Linux does it: usb_stor_Bulk_reset tells the disk to
    /// drop the command and clears both endpoints' halts, and xhci_endpoint_reset resets the controller's side of
    /// each, by Stop Endpoint and a Configure Endpoint that drops and adds it. Here that also restarts both rings
    /// past the abandoned TDs. True if the disk can take a command again; otherwise it stays poisoned.
    fn storage_recover(&mut self, s: &mut Storage) -> bool {
        let slot = s.slot;
        let Some(output) = self.contexts.get(slot as usize).and_then(Option::as_ref).map(DmaBuffer::view) else { return false };
        let size = self.ctx_size;
        let state = |dci: u8| output.read32(dci as usize * size) & 7;
        // A running endpoint is stopped, which cancels its TD; a halted or stopped one already is.
        for dci in [s.in_dci, s.out_dci] {
            if state(dci) != 1 { continue; }
            let stop = self.try_command([0, 0, 0, 15 << 10 | (dci as u32) << 16 | (slot as u32) << 24], 5000);
            if stop.is_none_or(|e| code(&e) != 1 && state(dci) == 1) {
                println!("disk: reset: endpoint {dci} did not stop ({:?})", stop.map(|e| code(&e)));
                return false;
            }
        }
        // The disk forgets the command; Linux then gives it 6 s to recover before clearing the halts (usb_stor_reset_common).
        let reset = self.control(slot, [0x21, 0xff, 0, 0, s.iface, 0, 0, 0], None);
        if !reset {
            println!("disk: reset: the disk refused the bulk-only reset");
            return false;
        }
        self.delay_ms(6000);
        for address in [0x80 | s.in_dci / 2, s.out_dci / 2] {
            if !self.control(slot, [0x02, 0x01, 0, 0, address, 0, 0, 0], None) {
                println!("disk: reset: clearing endpoint {address:#x}'s halt failed");
                return false;
            }
        }
        // Drop and add both endpoints, from the controller's own contexts, each starting where its ring is now.
        let Ok(input) = self.space.alloc(4096) else { return false };
        let mut both = 0;
        for (dci, ring) in [(s.in_dci, &s.inp), (s.out_dci, &s.out)] {
            both |= 1u32 << dci;
            for dw in 0..5 {
                self.ctx_w(&input, dci as usize + 1, dw, output.read32(dci as usize * size + dw * 4));
            }
            let dequeue = ring.buf.iova + ring.idx as u64 * 16;
            self.ctx_w(&input, dci as usize + 1, 0, output.read32(dci as usize * size) & !7);
            self.ctx_w(&input, dci as usize + 1, 2, dequeue as u32 | ring.cycle);
            self.ctx_w(&input, dci as usize + 1, 3, (dequeue >> 32) as u32);
        }
        for dw in 0..4 {
            self.ctx_w(&input, 1, dw, output.read32(dw * 4));
        }
        self.ctx_w(&input, 0, 0, both);
        self.ctx_w(&input, 0, 1, both | 1);
        if self.command([input.iova as u32, (input.iova >> 32) as u32, 0, TRB_CONFIGURE_EP << 10 | (slot as u32) << 24]).is_none() {
            println!("disk: reset: the endpoints were not reconfigured");
            return false;
        }
        for (dci, ring) in [(s.in_dci, &s.inp), (s.out_dci, &s.out)] {
            let dequeue = output.read32(dci as usize * size + 8) as u64 | (output.read32(dci as usize * size + 12) as u64) << 32;
            if state(dci) != 1 || dequeue & !15 != ring.buf.iova + ring.idx as u64 * 16 {
                println!("disk: reset: endpoint {dci} came back in state {} at {dequeue:#x}", state(dci));
                return false;
            }
        }
        s.poisoned = false;
        true
    }

    /// The write cache enable bit of the caching mode page (MODE SENSE (6)): the header first, for the length.
    fn write_cache(&mut self, s: &mut Storage) -> Option<bool> {
        self.scsi(s, &[0x1a, 0, 0x08, 0, 4, 0], 4)?;
        let len = s.window.slice()[0] as usize + 1;
        self.scsi(s, &[0x1a, 0, 0x08, 0, len as u8, 0], len)?;
        let w = &s.window.slice()[..len];
        let mut at = 4 + w[3] as usize;
        while at + 2 < len {
            if w[at] & 0x3f == 8 {
                return Some(w[at + 2] & 4 != 0);
            }
            at += 2 + w[at + 1] as usize;
        }
        None
    }

    /// One transfer on a bulk endpoint, split into TRBs that don't cross 64 KiB, done by `end`.
    fn bulk(&mut self, slot: u8, ring: &mut Ring, dci: u8, iova: u64, len: usize, max_packet: u32, end: u64) -> Result<(), Ended> {
        let mut addrs = Vec::new();
        for trb in crate::bulk_td::trbs(iova, len, max_packet).ok_or(Ended::Failed)? {
            addrs.push(ring.push(trb));
        }
        self.doorbell(slot, dci);
        // A removal ends no TD by itself (QEMU's xhci_detach_slot posts nothing; Linux kills the URBs), so watch the
        // root port the disk hangs from: pulled, the command fails now rather than at its limit. Behind a hub, the
        // limit still applies.
        let root = self.devices.get(slot as usize).and_then(Option::as_ref).map(|d| d.path.root as usize);
        let want = |e: &Trb| trb_type(e) == EV_TRANSFER && addrs.contains(&(e[0] as u64 | (e[1] as u64) << 32));
        let ev = loop {
            if let Some(ev) = self.try_wait_event(sys::after_ms(100).min(end), want) {
                break ev;
            }
            if sys::clock() > end {
                return Err(Ended::TimedOut);
            }
            if root.is_some_and(|port| self.portsc(port) & PORT_CONNECTED == 0) {
                println!("disk: removed during a transfer");
                return Err(Ended::Failed);
            }
        };
        let ok = matches!(code(&ev), 1 | 13) && ev[2]&0xff_ffff==0;
        if !ok {
            println!("disk: endpoint {dci}: transfer of {len} bytes ended with code {}", code(&ev));
        }
        if ok { Ok(()) } else { Err(Ended::Failed) }
    }

    fn storage_rw(&mut self,s:&mut Storage,lba:u64,count:u32,input:bool)->i64 {
        if s.poisoned {return EIO;}
        let len=count as u64*s.block_size as u64;
        if count==0 || len>WINDOW as u64 || lba.checked_add(count as u64).is_none_or(|e|e>s.blocks) {return EINVAL;}
        let per_command=(s.max_transfer/s.block_size as usize).max(1) as u32;
        let mut done=0;
        while done<count {
            let (at,n)=(lba+done as u64,(count-done).min(per_command));
            let cdb=if at+n as u64<=u32::MAX as u64 && n<=u16::MAX as u32 {
                let(l,c)=((at as u32).to_be_bytes(),(n as u16).to_be_bytes());
                alloc::vec![if input{0x28}else{0x2a},0,l[0],l[1],l[2],l[3],0,c[0],c[1],0]
            }else{
                let mut v=alloc::vec![if input{0x88}else{0x8a},0];
                v.extend_from_slice(&at.to_be_bytes());v.extend_from_slice(&n.to_be_bytes());v.extend_from_slice(&[0,0]);v
            };
            let bytes=s.block_size as usize;
            if self.scsi_transfer(s,&cdb,done as usize*bytes,n as usize*bytes,input,None).is_none(){return EIO;}
            done+=n;
        }
        0
    }
    fn storage_sync(&mut self,s:&mut Storage)->i64 {
        if s.poisoned {return EIO;}
        if s.no_flush || self.scsi(s, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0).is_some() {
                    0i64
                } else if s.poisoned {
                    // The transport failed, and scsi_transfer said where: the disk rejected nothing.
                    EIO
                } else {
                    // Illegal request, and no cache for it to flush. Asked only now, so disks that flush never see it.
                    let sense = self.scsi(s, &[0x03, 0, 0, 0, 18, 0], 18).map(|()| s.window.slice()[2] & 0xf);
                    let cache = if sense == Some(5) { self.write_cache(s) } else { None };
                    s.no_flush = cache == Some(false);
                    println!("disk: flush rejected, sense key {sense:?}, write cache {cache:?}");
                    if s.no_flush { 0 } else { EIO }
                }
    }
    #[cfg(target_arch="riscv64")]
    pub(super) fn storage_transfer(&mut self,lba:u64,out:&mut[u8])->Result<(),StorageError> {
        let mut s=self.storage.take().ok_or(StorageError::NoDevice)?;
        let status=if out.is_empty() || out.len()%s.block_size as usize!=0 || out.len()>WINDOW {-22}
            else {let count=(out.len()/s.block_size as usize)as u32; self.storage_rw(&mut s,lba,count,true)};
        if status==0 {dma_acquire();out.copy_from_slice(&s.window.slice()[..out.len()]);}
        self.storage=Some(s);Self::storage_result(status)
    }
    #[cfg(target_arch="riscv64")]
    pub(super) fn storage_write(&mut self,lba:u64,data:&[u8])->Result<(),StorageError> {
        let mut s=self.storage.take().ok_or(StorageError::NoDevice)?;
        let status=if s.poisoned {EIO}
            else if data.is_empty() || data.len()%s.block_size as usize!=0 || data.len()>WINDOW {EINVAL}
            else {
                s.window.slice()[..data.len()].copy_from_slice(data);
                let count=(data.len()/s.block_size as usize)as u32; self.storage_rw(&mut s,lba,count,false)
            };
        self.storage=Some(s);Self::storage_result(status)
    }
    #[cfg(target_arch="riscv64")]
    pub(super) fn storage_flush(&mut self)->Result<(),StorageError> {
        let mut s=self.storage.take().ok_or(StorageError::NoDevice)?;
        let status=self.storage_sync(&mut s);self.storage=Some(s);Self::storage_result(status)
    }
    #[cfg(target_arch="riscv64")]
    fn storage_result(status:i64)->Result<(),StorageError> {
        match status {0=>Ok(()),EINVAL=>Err(StorageError::InvalidRange),_=>Err(StorageError::Transport)}
    }

    /// Serves the block protocol: one request from the client, if there is one.
    pub(crate) fn storage_serve(&mut self, ch: Handle, shared: &mut bool, view: Option<(u64,u64)>) -> Result<(), dross_rt::Error> {
        let mut req = [0u8; 16];
        let (n, _) = match sys::channel_read(ch, &mut req, &mut [], 0) {
            Ok(r) => r,
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => return Ok(()),
            Err(e) => return Err(e),
        };
        // A new run of the client (fsd after a crash): what was queued before this has been answered in order, so
        // answer RESET, and send the window again with its next INFO.
        if let Some(nonce) = dross_rt::protocol::block::reset_nonce(&req[..n]) {
            *shared = false;
            println!("disk: the client started again (RESET); its next INFO gets the window");
            return sys::channel_write(ch, &dross_rt::protocol::block::reset_reply(nonce), &[]);
        }
        let Some(mut s) = self.storage.take() else {
            return sys::channel_write(ch, &(-19i64).to_le_bytes(), &[]);
        };
        let (base,blocks)=view.unwrap_or((0,s.blocks));
        if blocks==0 || base.checked_add(blocks).is_none_or(|end|end>s.blocks){
            self.storage=Some(s);return sys::channel_write(ch,&EINVAL.to_le_bytes(),&[]);
        }
        let r = match (n, req[0]) {
            (13, 1 | 2) | (1, 3) if self.storage_stale || !*shared => sys::channel_write(ch, &ESTALE.to_le_bytes(), &[]),
            (1, 0) => {
                let mut reply = alloc::vec::Vec::from(0i64.to_le_bytes());
                reply.extend_from_slice(&s.block_size.to_le_bytes());
                reply.extend_from_slice(&blocks.to_le_bytes());
                if *shared {sys::channel_write(ch,&reply,&[])}else{
                    match sys::dup(s.window.mem,rights::READ|rights::WRITE|rights::MAP|rights::TRANSFER){
                        Ok(window)=>{let result=sys::channel_write(ch,&reply,&[window]);if result.is_ok(){*shared=true;self.storage_stale=false}else{let _=sys::close(window);}result}
                        Err(_)=>sys::channel_write(ch,&(-12i64).to_le_bytes(),&[]),
                    }
                }
            }
            (13, op @ (1 | 2)) => {
                let lba = u64::from_le_bytes(req[1..9].try_into().unwrap());
                let count = u32::from_le_bytes(req[9..13].try_into().unwrap());
                let len = count as u64 * s.block_size as u64;
                let status = if count == 0 || len > WINDOW as u64 || lba.checked_add(count as u64).is_none_or(|e| e > blocks) {
                    EINVAL
                } else {
                    let started = sys::clock();
                    let status = self.storage_rw(&mut s,base+lba,count,op==1);
                    let took = sys::clock().saturating_sub(started);
                    // The network is served only between disk requests.
                    if took > 250_000_000 {
                        println!("disk: {} of {count} blocks took {} ms", if op==1 {"read"} else {"write"}, took/1_000_000);
                    }
                    status
                };
                sys::channel_write(ch, &status.to_le_bytes(), &[])
            }
            // GENERATION's number means the window the client holds (as block::Server): none before its INFO.
            (1, 4) if self.storage_stale || !*shared => sys::channel_write(ch, &ESTALE.to_le_bytes(), &[]),
            (1, 4) => {
                let mut reply = alloc::vec::Vec::from(0i64.to_le_bytes());
                reply.extend_from_slice(&(self.run_generation | (self.storage_generation & 0xffff_ffff)).to_le_bytes());
                sys::channel_write(ch, &reply, &[])
            }
            (1, 3) => {
                let status=self.storage_sync(&mut s);
                sys::channel_write(ch, &status.to_le_bytes(), &[])
            }
            _ => sys::channel_write(ch, &EINVAL.to_le_bytes(), &[]),
        };
        self.storage = Some(s);
        r
    }
}
