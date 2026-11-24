//! ufsd on the phones: the one owner of the UFS controller, and everything that uses it, in turn.
//!
//! One controller and one transfer slot serve several users, each fenced as before by the probe it attaches:
//!
//! - `block/userdata`, LUN 0's `userdata` partition whole, read-write, for fsd (`UserdataDisk`).
//! - `block/modem`, the active slot's `modem_<slot>` on LUN 4, read-only, for phone-modemd, which reads the modem's
//!   firmware files from it and seals them (`ModemFirmware`).
//! - The boot slot's successful bit (`SlotUpdate`), the GPT survey (`GptSurvey`) and the modem's NV snapshot
//!   (native only: phone.rs), each lent the controller for as long as it runs.
//!
//! Only one probe is attached at a time. Switching users stops the one attached first: the disk is flushed (SYNCHRONIZE
//! CACHE) and its transfer list stopped, and it opens again on its next request. A user whose stop fails, or that
//! leaves the controller's state unknown, makes the owner `broken`: nothing is sent to the controller again, every
//! request gets EIO, and its memory stays as it is.
//!
//! `quiesce` is the service's stop: whatever is attached is stopped the same way, so no command is in flight, the
//! transfer and task lists are stopped and both doorbells are zero (interrupts are never enabled). The kernel checks
//! exactly that before it lets the next run take the Apps/UFS domain (DRIVER-RESTART.md).
//!
//! The block protocol is user/fsd/README.md's, plus GENERATION (op 4): the run's generation
//! (`dross_rt::service::Service::generation`), so fsd tells a restarted ufsd from the last one and maps its window again.
//! A request after `quiesce` gets ESTALE.
use crate::{
    Error,
    block::{BlockDevice, REQUEST_BYTES, Server},
    hci::{Hardware, Hci},
    probe::{
        GptSurvey, ModemFirmware, Probe,
        scratch::ScratchWindow,
        slot_update::{Marked, SlotUpdate, UpdateError},
        userdata_disk::{Android, UserdataDisk},
    },
    phone_block::Window,
    safety::View,
};
use alloc::string::String;
use dma_memory::DmaMemory;

/// The block protocol's GENERATION request: status 0, then the provider's generation, as u64s.
pub const GENERATION: u8 = 4;
/// `block/modem` only: the modem's NV snapshot as four images, the handles with the reply (phone.rs).
pub const NV_IMAGES: u8 = 5;
pub const ESTALE: i64 = -116;
const EIO: i64 = -5;
const EINVAL: i64 = -22;

/// What ufsd runs on: the controller's registers and the DMA memory every user shares.
pub trait Platform {
    type H: Hardware;
    /// The control area of the one transfer list, used by each user in turn.
    type C: DmaMemory;
    /// The disk's data buffer.
    type D: DmaMemory;
    /// A client's CPU window, which the device never sees.
    type W: ScratchWindow + Clone;
    /// The registers, mapped for a new user.
    fn hci(&mut self) -> crate::Result<Hci<Self::H>>;
    fn control(&mut self) -> Self::C;
    fn data(&mut self) -> Self::D;
}

/// What the owner has to say, for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    DiskOpened(View),
    DiskRefused(Error),
    AndroidCleared(Android),
    Cleared,
    ModemOpened(char, View),
    ModemRefused(Error),
    /// A user stopped so another could attach: true if it had writes to flush.
    Stopped(&'static str, bool),
    /// The controller's state is unknown: nothing is sent to it again.
    Broken(&'static str),
}

pub type Disk<P> = UserdataDisk<<P as Platform>::H, <P as Platform>::C, <P as Platform>::W, <P as Platform>::D>;
pub type Modem<P> = ModemFirmware<<P as Platform>::H, <P as Platform>::C>;

enum Attached<P: Platform> {
    Idle,
    Disk(Disk<P>),
    Modem(Modem<P>),
}

/// What may happen to an existing filesystem before fsd sees it. A RAM probe
/// with ExistingOnly never claims or clears userdata and cannot mark a slot.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DiskMode { Install, Fresh, ExistingOnly }

pub struct Owner<P: Platform> {
    platform: P,
    /// The window fsd maps: the same memory for the life of the process, whichever disk value is open on it.
    window: P::W,
    attached: Attached<P>,
    broken: bool,
    /// The service has stopped: requests get ESTALE.
    stopped: bool,
    /// The disk has been looked at for Android's file system, which happens once per run.
    checked: bool,
    /// Immutable across the lifetime of this owner.
    disk_mode: DiskMode,
    generation: u64,
    log: fn(&Event),
}

impl<P: Platform> Owner<P> {
    pub fn new(platform: P, window: P::W, generation: u64, disk_mode: DiskMode, log: fn(&Event)) -> Self {
        Self { platform, window, attached: Attached::Idle, broken: false, stopped: false, checked: false, disk_mode, generation, log }
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn window(&self) -> &P::W {
        &self.window
    }
    pub fn platform(&mut self) -> &mut P {
        &mut self.platform
    }
    /// Nothing more goes to the controller: a user's stop failed or left its state unknown.
    pub fn broken(&self) -> bool {
        self.broken
    }
    fn usable(&self) -> bool {
        !self.broken && !self.stopped
    }
    fn fail(&mut self, why: &'static str) {
        if !self.broken {
            (self.log)(&Event::Broken(why));
        }
        self.broken = true;
    }

    /// Stops whatever is attached: the disk flushed first, then its transfer list stopped. True if the controller is
    /// idle and its state known.
    fn release(&mut self) -> bool {
        match core::mem::replace(&mut self.attached, Attached::Idle) {
            Attached::Idle => {}
            Attached::Disk(disk) => {
                let (uncertain, dirty) = (disk.uncertain(), disk.dirty());
                if disk.stop().is_err() || uncertain {
                    self.fail("the disk did not stop");
                } else {
                    (self.log)(&Event::Stopped("disk", dirty));
                }
            }
            Attached::Modem(modem) => {
                let uncertain = modem.uncertain();
                if modem.finish().is_err() || uncertain {
                    self.fail("the modem's partition did not stop");
                } else {
                    (self.log)(&Event::Stopped("modem", false));
                }
            }
        }
        !self.broken
    }

    /// After a request: a user whose last command left the controller's state unknown is kept as it is (never
    /// stopped or reused, its memory untouched) and the owner is broken. True if the controller is still usable.
    pub fn settle(&mut self) -> bool {
        let uncertain = match &self.attached {
            Attached::Disk(d) => d.uncertain(),
            Attached::Modem(m) => m.uncertain(),
            Attached::Idle => false,
        };
        if uncertain {
            core::mem::forget(core::mem::replace(&mut self.attached, Attached::Idle));
            self.fail("a request left the controller's state unknown");
        }
        !self.broken
    }

    /// The disk, opened if it isn't: LUN 0 identified and the `userdata` extent read from its GPT.
    pub fn disk(&mut self) -> Option<&mut Disk<P>> {
        if !self.usable() {
            return None;
        }
        if !matches!(self.attached, Attached::Disk(_)) {
            if !self.release() {
                return None;
            }
            let disk = self.open_disk()?;
            self.attached = Attached::Disk(disk);
        }
        if !self.settle() {
            return None;
        }
        match &mut self.attached {
            Attached::Disk(disk) => Some(disk),
            _ => None,
        }
    }

    fn open_disk(&mut self) -> Option<Disk<P>> {
        let hci = self.platform.hci().ok()?;
        let control = self.platform.control();
        let data = self.platform.data();
        let mut probe = match Probe::attach(hci, control) {
            Ok(p) => p,
            Err(e) => {
                (self.log)(&Event::DiskRefused(e));
                self.fail("the controller refused the disk");
                return None;
            }
        };
        let opened = match probe.identify_lun0() {
            Ok(_) => UserdataDisk::open(probe, self.window.clone(), data),
            Err(e) => Err((probe, e)),
        };
        let mut disk = match opened {
            Ok(disk) => disk,
            Err((mut probe, e)) => {
                (self.log)(&Event::DiskRefused(e));
                if probe.finish().is_err() || probe.uncertain() {
                    self.fail("the disk's probe did not stop");
                }
                return None;
            }
        };
        if self.disk_mode == DiskMode::ExistingOnly { disk.make_read_only(); }
        (self.log)(&Event::DiskOpened(*disk.view()));
        if !self.checked {
            let cleared = match self.disk_mode {
                DiskMode::ExistingOnly => Ok(None),
                DiskMode::Fresh => disk.clear_head().map(|()| Some(Event::Cleared)),
                DiskMode::Install => disk.replace_android().map(|old| old.map(Event::AndroidCleared)),
            };
            match cleared {
                Ok(event) => {
                    if let Some(event) = event {
                        (self.log)(&event);
                    }
                }
                Err(e) => {
                    (self.log)(&Event::DiskRefused(e));
                    if disk.uncertain() || disk.stop().is_err() {
                        self.fail("the disk's head was not cleared");
                    }
                    return None;
                }
            }
            self.checked = true;
        }
        Some(disk)
    }

    /// The active slot's modem partition on LUN 4, opened if it isn't.
    pub fn modem(&mut self) -> Option<&mut Modem<P>> {
        if !self.usable() {
            return None;
        }
        if !matches!(self.attached, Attached::Modem(_)) {
            if !self.release() {
                return None;
            }
            let hci = self.platform.hci().ok()?;
            let control = self.platform.control();
            match ModemFirmware::open(hci, control) {
                Ok(modem) => {
                    (self.log)(&Event::ModemOpened(modem.slot(), modem.view()));
                    self.attached = Attached::Modem(modem);
                }
                // `open` finishes its own probe on a refusal; a probe it couldn't stop it keeps.
                Err(e) => {
                    let unknown = matches!(e, Error::Poisoned | Error::Timeout | Error::NotRunning);
                    (self.log)(&Event::ModemRefused(e));
                    if unknown {
                        self.fail("the modem's partition did not open cleanly");
                    }
                    return None;
                }
            }
        }
        if !self.settle() {
            return None;
        }
        match &mut self.attached {
            Attached::Modem(modem) => Some(modem),
            _ => None,
        }
    }

    /// The controller lent to `run` with nothing else attached: the registers and the control area. `run` returns
    /// its result and whether it left the controller idle and known. None if the controller can't be lent.
    pub fn lend<R>(&mut self, run: impl FnOnce(Hci<P::H>, P::C) -> (R, bool)) -> Option<R> {
        if !self.usable() || !self.release() {
            return None;
        }
        let hci = self.platform.hci().ok()?;
        let control = self.platform.control();
        let (result, idle) = run(hci, control);
        if !idle {
            self.fail("a lent user left the controller's state unknown");
        }
        Some(result)
    }

    /// Marks `slot` successful on LUN 4 (crate::slot_mark). None if UFS can't be used.
    pub fn mark_slot(&mut self, slot: char) -> Option<Result<Marked, UpdateError>> {
        if self.disk_mode == DiskMode::ExistingOnly { return None; }
        self.lend(|hci, control| {
            let mut update = match SlotUpdate::attach(hci, control) {
                Ok(u) => u,
                // attach stops the list itself after a refusal; only a failure to attach at all leaves it unknown.
                Err(e) => {
                    let unknown = matches!(e, UpdateError::Probe(Error::Poisoned | Error::Timeout | Error::NotRunning));
                    return (Err(e), !unknown);
                }
            };
            let result = update.run(slot);
            let uncertain = update.uncertain();
            let stopped = update.finish();
            (result, !uncertain && stopped.is_ok())
        })
    }

    /// The GPT survey of every LUN (crate::gpt_survey), as text. None if UFS can't be used.
    pub fn survey(&mut self) -> Option<(String, bool)> {
        self.lend(|hci, control| {
            let mut text = String::new();
            let mut probe = match GptSurvey::attach(hci, control) {
                Ok(p) => p,
                Err(e) => {
                    let unknown = matches!(e, Error::Poisoned | Error::Timeout | Error::NotRunning);
                    let _ = core::fmt::Write::write_fmt(&mut text, format_args!("not attached: {e:?}\n"));
                    return ((text, false), !unknown);
                }
            };
            let complete = crate::gpt_survey::report(&mut probe, &mut text);
            let stopped = probe.finish();
            let _ = core::fmt::Write::write_fmt(&mut text, format_args!("lists stopped: {}; nothing written\n", stopped.is_ok()));
            ((text, complete), stopped.is_ok() && !probe.uncertain())
        })
    }

    /// The service's stop: whatever is attached is stopped (the disk flushed), and every later request gets ESTALE.
    /// True if the controller was left idle with its state known.
    pub fn quiesce(&mut self) -> bool {
        let idle = self.release();
        self.stopped = true;
        idle && !self.broken
    }
    pub fn quiesced(&self) -> bool {
        self.stopped
    }
}

/// Which view a connection is to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    Userdata,
    Modem,
}

/// One reply: status, any INFO or GENERATION fields, and whether the client's window goes with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    bytes: [u8; 20],
    length: usize,
    window: bool,
}
impl Reply {
    pub fn status(status: i64) -> Reply {
        let mut bytes = [0; 20];
        bytes[..8].copy_from_slice(&status.to_le_bytes());
        Reply { bytes, length: 8, window: false }
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
    pub fn window(&self) -> bool {
        self.window
    }
    pub fn code(&self) -> i64 {
        i64::from_le_bytes(self.bytes[..8].try_into().unwrap())
    }
}

/// The modem's read-only view over `ModemFirmware`: READ copies blocks to the client's window, WRITE is EROFS, FLUSH
/// has nothing to do.
struct ModemView<'a, P: Platform> {
    modem: &'a mut Modem<P>,
    window: &'a P::W,
    view: View,
}
impl<P: Platform> BlockDevice for ModemView<'_, P> {
    fn view(&self) -> &View {
        &self.view
    }
    fn read(&mut self, lba: u64, count: u32) -> crate::Result<()> {
        let size = self.view.block_size as usize;
        if count == 0 || count as usize * size > self.window.len() || lba.checked_add(count as u64).is_none_or(|e| e > self.view.blocks) {
            return Err(Error::OutOfRange);
        }
        for i in 0..count as u64 {
            let block = self.modem.read_block(lba + i)?;
            self.window.write(i as usize * size, &block);
        }
        Ok(())
    }
    fn write(&mut self, _: u64, _: u32) -> crate::Result<()> {
        Err(Error::ReadOnly)
    }
    fn flush(&mut self) -> crate::Result<()> {
        Ok(())
    }
}

/// One client's connection to `block/userdata` or `block/modem`. Each gets the window with its first INFO, so a client
/// that connects again (a restarted fsd) maps it again.
pub struct Connection<P: Platform> {
    view: ViewKind,
    server: Server,
    /// The modem client's own window; the disk's is the owner's.
    window: Option<P::W>,
}
impl<P: Platform> Connection<P> {
    pub fn userdata() -> Self {
        Self { view: ViewKind::Userdata, server: Server::new(), window: None }
    }
    pub fn modem(window: P::W) -> Self {
        Self { view: ViewKind::Modem, server: Server::new(), window: Some(window) }
    }
    pub fn window(&self) -> Option<&P::W> {
        self.window.as_ref()
    }
    /// One request, which may be longer than the array holds.
    pub fn serve(&mut self, owner: &mut Owner<P>, request: &[u8; REQUEST_BYTES], length: usize) -> Reply {
        if owner.quiesced() {
            return Reply::status(ESTALE);
        }
        // GENERATION is the owner's, for every view; the server answers it, and only to a client that holds its window.
        self.server.set_generation(owner.generation());
        if request[0] == NV_IMAGES {
            return Reply::status(EINVAL);
        }
        let served = match self.view {
            ViewKind::Userdata => owner.disk().map(|disk| self.server.serve(disk, request, length)),
            ViewKind::Modem => {
                let window = self.window.as_ref().expect("a modem connection has its window");
                owner.modem().map(|modem| {
                    let view = modem.view();
                    let mut device = ModemView::<P> { modem, window, view };
                    self.server.serve(&mut device, request, length)
                })
            }
        };
        owner.settle();
        match served {
            Some(reply) => {
                let mut out = Reply::status(0);
                out.bytes[..reply.as_bytes().len()].copy_from_slice(reply.as_bytes());
                out.length = reply.as_bytes().len();
                out.window = reply.window();
                out
            }
            // Nothing reached the medium.
            None => Reply::status(if owner.quiesced() { ESTALE } else { EIO }),
        }
    }
    /// The client has gone: what it wrote is flushed, so a client that died without FLUSH leaves nothing in the
    /// device's cache. True if there was nothing to flush or the flush succeeded.
    pub fn closed(&mut self, owner: &mut Owner<P>) -> bool {
        if self.view != ViewKind::Userdata || !owner.usable() {
            return true;
        }
        match &mut owner.attached {
            Attached::Disk(disk) if disk.dirty() => disk.flush().is_ok(),
            _ => true,
        }
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
