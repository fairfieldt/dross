//! The phone's UFS, owned here: the UFS lease and the Apps/UFS domain are taken when the process starts (the USB
//! console's bank goes beside that domain), and one controller is shared by the two things that use it.
//!
//! - Dross's own disk: LUN 0's `userdata` partition, whole (ufsd::probe::userdata_disk: READ(10), WRITE(10) and
//!   SYNCHRONIZE CACHE inside its extent only), served on `disk` with the block protocol that fsd speaks, on a thread
//!   of its own. The first time it opens, Android's file system on it is replaced (its first blocks zeroed), so that
//!   fsd formats it; Dross's own file system is left as it is.
//! - The modem's start-up (modem.rs), which reads the modem partition and the NV snapshot with probes of its own. It
//!   borrows the controller: the disk is flushed and its transfer list stopped first, and the disk opens again on
//!   the next request after the start-up has finished with UFS. fsd waits for that request meanwhile.
//!
//! Only one probe is ever attached, under `Ufs`'s lock.
use alloc::sync::Arc;
use core::mem::ManuallyDrop;
use dross_rt::{Handle, bootstrap::Bootstrap, owned::OwnedHandle, pci::DmaSpace, println, sync::Mutex, sys};
use ufsd::{
    block::{BlockDevice, Channel, REQUEST_BYTES, Server},
    hci::Hci,
    native::{BlockChannel, Buffer, CpuWindow, Registers},
    phone_block::WINDOW_BYTES,
    probe::{CONTROL_BYTES, Probe, scratch::ScratchWindow, slot_update::{SlotUpdate, UpdateError}, userdata_disk::UserdataDisk},
    slot_mark,
};

/// The window fsd maps, the same memory for the life of the process, whichever disk value is open on it.
#[derive(Clone)]
pub struct Window(Arc<CpuWindow>);
// SAFETY: the window is a mapping of this process's own memory, valid while any clone of the Arc lives (the Arc
// keeps the mapping). Its bytes are read and written only by the disk thread (the block requests and the disk that
// serves them); another thread at most drops a clone, inside a stopped disk, under `Owner`'s lock.
unsafe impl Send for Window {}
unsafe impl Sync for Window {}
impl ufsd::phone_block::Window for Window {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn write(&self, offset: usize, bytes: &[u8]) {
        self.0.write(offset, bytes)
    }
}
impl ScratchWindow for Window {
    fn read(&self, offset: usize, bytes: &mut [u8]) {
        self.0.read(offset, bytes)
    }
}

type Disk = UserdataDisk<Registers, Buffer, Window, Buffer>;

pub struct Ufs {
    /// Never dropped: a dropped Apps/UFS domain stays failed until restart, and the USB console's bank is beside it.
    space: ManuallyDrop<DmaSpace>,
    power: Handle,
    regs: Handle,
    disk: Option<Disk>,
    /// The controller's state is unknown (a probe failed mid-request, or did not stop): nothing attaches again.
    broken: bool,
    /// The disk has been looked at for Android's file system, which happens once per boot.
    checked: bool,
    /// `%disk-fresh=1`: clear the disk's head on its first open whatever it holds (test images only).
    fresh: bool,
}
// SAFETY: a `Ufs` is only ever reached through `Owner`'s mutex, so one thread at a time uses the controller mapping,
// the domain and the probe; nothing in it is tied to the thread that made it.
unsafe impl Send for Ufs {}

pub type Owner = Arc<Mutex<Ufs>>;

/// How long the UFS lease is asked for again while the power coordinator is at another holder's turn.
const ACQUIRE_MS: u64 = 3000;

/// A power lease, asked for again while another program's acquisition is in flight (Busy, ShouldWait), as dwc3d,
/// qcom-touchd and btd ask for theirs: the coordinator takes one at a time, and the console's own is often in flight
/// as this starts. Giving up at the first Busy left the phone without its disk on 4 of 6 boots of the shell with
/// Bluetooth (results/oneplus-6t/bt-console-20261113).
fn acquire(power: Handle) -> Result<Handle, dross_rt::Error> {
    let give_up = sys::after_ms(ACQUIRE_MS);
    loop {
        match sys::platform_power_acquire(power) {
            Err(dross_rt::Error::Busy | dross_rt::Error::ShouldWait) if sys::clock() < give_up => {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

/// The UFS lease, kept for the life of the process, and the owner of the domain and controller.
pub fn take(boot: &Bootstrap) -> Option<(Handle, Owner)> {
    let power = boot.handle("resource/qcom-ufs-power")?;
    let regs = boot.handle("resource/qcom-ufs-regs")?;
    let lease = acquire(power).inspect_err(|e| println!("modemd: UFS power {e:?}")).ok()?;
    let space = ufsd::native::sdm845_dma(boot).inspect_err(|e| println!("modemd: Apps/UFS domain {e:?}")).ok()?;
    let ufs = Ufs { space: ManuallyDrop::new(space), power, regs, disk: None, broken: false, checked: false, fresh: boot.value("disk-fresh") == Some("1") };
    Some((lease, Arc::new(Mutex::new(ufs))))
}

impl Ufs {
    /// The domain, for the modem's start-up, with the disk flushed and stopped first. None if the controller can't
    /// be handed over safely.
    pub fn lend(&mut self) -> Option<&mut DmaSpace> {
        if self.broken {
            return None;
        }
        if let Some(disk) = self.disk.take() {
            let uncertain = disk.uncertain();
            if let Err(e) = disk.stop() {
                println!("modemd: disk did not stop for the modem ({e:?}); the controller is kept as it is");
                self.broken = true;
                return None;
            }
            if uncertain {
                self.broken = true;
                return None;
            }
            println!("modemd: disk flushed and stopped while the modem starts");
        }
        Some(&mut self.space)
    }

    /// The disk, opened if it isn't: LUN 0 identified and the `userdata` extent read from its GPT.
    fn disk(&mut self, window: &Window) -> Option<&mut Disk> {
        if self.broken {
            return None;
        }
        if self.disk.is_none() {
            let registers = Registers::sdm845_from(self.power, self.regs)
                .inspect_err(|e| println!("modemd: disk: UFS registers {e:?}"))
                .ok()?;
            let control = Buffer::new(&mut self.space, CONTROL_BYTES)
                .inspect_err(|e| println!("modemd: disk: control memory {e:?}"))
                .ok()?;
            // A request's blocks, moved by one command; the client's window is copied to and from it.
            let data = Buffer::new(&mut self.space, WINDOW_BYTES)
                .inspect_err(|e| println!("modemd: disk: data memory {e:?}"))
                .ok()?;
            let mut probe = match Probe::attach(Hci::new(registers), control) {
                Ok(p) => p,
                Err(e) => {
                    println!("modemd: disk: controller refused {e:?}");
                    self.broken = true;
                    return None;
                }
            };
            let opened = match probe.identify_lun0() {
                Ok(_) => UserdataDisk::open(probe, window.clone(), data),
                Err(e) => Err((probe, e)),
            };
            match opened {
                Ok(mut disk) => {
                    let v = *disk.view();
                    println!(
                        "modemd: disk: userdata, LUN 0 blocks {}..={} ({} MiB)",
                        v.first,
                        v.first + v.blocks - 1,
                        (v.blocks * 4096) >> 20
                    );
                    if !self.checked && self.fresh {
                        // A test image's request (`%disk-fresh=1`): whatever is there goes, once per boot.
                        match disk.clear_head() {
                            Ok(()) => println!("modemd: disk: cleared on request (%disk-fresh); fsd formats a new disk"),
                            Err(e) => {
                                println!("modemd: disk: not cleared ({e:?}); not served");
                                self.broken = disk.uncertain() || disk.stop().is_err();
                                return None;
                            }
                        }
                        self.checked = true;
                    }
                    if !self.checked {
                        match disk.replace_android() {
                            Ok(Some(old)) => println!("modemd: disk: Android's {old:?} cleared; fsd formats a new disk"),
                            Ok(None) => {}
                            Err(e) => {
                                println!("modemd: disk: Android's file system not cleared ({e:?}); not served");
                                self.broken = disk.uncertain() || disk.stop().is_err();
                                return None;
                            }
                        }
                        self.checked = true;
                    }
                    self.disk = Some(disk);
                }
                Err((mut probe, e)) => {
                    println!("modemd: disk: no userdata partition to serve ({e:?})");
                    self.broken |= probe.finish().is_err() || probe.uncertain();
                    return None;
                }
            }
        }
        let disk = self.disk.as_mut()?;
        if disk.uncertain() {
            // A request failed in a way that leaves the controller's state unknown: stop using it.
            self.broken = true;
            return None;
        }
        Some(disk)
    }
}

impl Ufs {
    /// Marks the A/B slot this boot came from (`slot`, as the bootloader put it on the command line) successful in
    /// LUN 4's GPT, as Android's boot control HAL does once a boot is up, so the bootloader stops counting the slot's
    /// retries down (ufsd::probe::slot_update: the one bit in both copies, backup first, read back; nothing written
    /// when it is already set). The disk is flushed and stopped first, and opens again on fsd's next request.
    fn mark_slot(&mut self, slot: char) {
        let power = self.power;
        let regs = self.regs;
        let Some(space) = self.lend() else {
            println!("modemd: slot {slot}: UFS can't be used; not marked");
            return;
        };
        let registers = match Registers::sdm845_from(power, regs) {
            Ok(r) => r,
            Err(e) => return println!("modemd: slot {slot}: UFS registers {e:?}; not marked"),
        };
        let control = match Buffer::new(space, CONTROL_BYTES) {
            Ok(c) => c,
            Err(e) => return println!("modemd: slot {slot}: control memory {e:?}; not marked"),
        };
        let mut update = match SlotUpdate::attach(Hci::new(registers), control) {
            Ok(u) => u,
            Err(e) => {
                // attach stops the controller's list itself after a refusal; only a failure to attach at all, or a
                // stop that failed, leaves it unknown.
                println!("modemd: slot {slot}: LUN 4 refused ({e:?}); not marked");
                self.broken |= matches!(e, UpdateError::Probe(ufsd::Error::Poisoned | ufsd::Error::Timeout | ufsd::Error::NotRunning));
                return;
            }
        };
        let result = update.run(slot);
        let uncertain = update.uncertain();
        let stopped = update.finish();
        match &result {
            Ok(m) if m.written == 0 => println!(
                "modemd: slot {slot} already marked successful (boot_{slot} attributes {:#018x}, retries left {})",
                m.after, slot_mark::retries(m.after)
            ),
            Ok(m) => println!(
                "modemd: slot {slot} marked successful: boot_{slot} attributes {:#018x} -> {:#018x}, retries left {}, {} blocks written and read back",
                m.before, m.after, slot_mark::retries(m.after), m.written
            ),
            Err(e) => println!("modemd: slot {slot} not marked: {e:?}"),
        }
        if uncertain || stopped.is_err() {
            println!("modemd: slot {slot}: the controller's state is unknown ({stopped:?}); UFS is not used again");
            self.broken = true;
        }
    }
}

/// Waits on `channel` (init's `send ... good`, sent once the shell is up and the disk has been checked) and then
/// marks `slot` successful, once, on a thread of its own.
pub fn mark_when_good(owner: Owner, channel: Handle, slot: char) -> bool {
    spawn("slot", move || {
        let mut word = [0u8; 16];
        match dross_rt::sys::channel_read(channel, &mut word, &mut [], u64::MAX) {
            Ok((n, _)) if &word[..n] == b"good" => owner.lock().mark_slot(slot),
            other => println!("modemd: slot {slot}: no word that the boot is good ({other:?}); not marked"),
        }
    })
}

/// The disk's name on the service broker, and the protocol a client asks for.
pub const SERVICE: &str = "block/userdata";

/// Serves one client (fsd) on `channel` until it goes away, then flushes what it wrote, so that a client that died
/// without FLUSH leaves nothing in the device's cache. A new client gets the window again.
fn serve_client(owner: &Owner, window: &Window, channel: Handle) {
    let mut link = BlockChannel::new(channel, window.0.handle());
    let mut server = Server::new();
    let mut request = [0u8; REQUEST_BYTES];
    while let Some(length) = link.receive(&mut request) {
        let mut ufs = owner.lock();
        let sent = match ufs.disk(window) {
            Some(disk) => {
                let reply = server.serve(disk, &request, length);
                link.send(reply.as_bytes(), reply.window())
            }
            // EIO: nothing reached the disk.
            None => link.send(&(-5i64).to_le_bytes(), false),
        };
        drop(ufs);
        if !sent {
            break;
        }
    }
    let mut ufs = owner.lock();
    if let Some(disk) = ufs.disk.as_mut().filter(|d| d.dirty()) {
        let flushed = disk.flush();
        println!("modemd: disk: client gone; what it wrote flushed: {flushed:?}");
    }
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> bool {
    match dross_rt::thread::spawn_with(dross_rt::thread::Options { stack_bytes: 1 << 20, ..Default::default() }, run) {
        Ok(handle) => {
            let _ = handle.detach();
            true
        }
        Err(e) => {
            println!("modemd: disk: no {name} thread {e:?}");
            false
        }
    }
}

fn window() -> Option<Window> {
    CpuWindow::new().map(|w| Window(Arc::new(w))).inspect_err(|e| println!("modemd: disk: no window {e:?}")).ok()
}

/// Serves `channel` (fsd's `block`, an init channel) from LUN 0's `userdata` partition on a thread of its own, until
/// fsd goes away. A restarted fsd can't reach it again: use `provide` for that.
pub fn serve(owner: Owner, channel: Handle) -> bool {
    let Some(window) = window() else { return false };
    spawn("disk", move || {
        serve_client(&owner, &window, channel);
        println!("modemd: disk: fsd has gone; this channel serves no one else");
    })
}

/// Registers the disk as `block/userdata` on the broker admin connection `admin` and serves each client the broker
/// hands over, one at a time, on a thread of its own: a restarted fsd connects again and finds the disk as the last
/// one left it. While a client is served, a new one waits (the broker gives it two seconds), so only a client whose
/// predecessor has gone is taken.
pub fn provide(owner: Owner, admin: OwnedHandle) -> bool {
    use dross_rt::{
        deadline::{Deadline, Duration},
        owned::{self, Channel},
        protocol::{directory, schema},
    };
    let Some(window) = window() else { return false };
    let mut directory = directory::Client::new(admin);
    let Ok((ours, theirs)) = Channel::pair() else { return false };
    let registered = directory.register(
        SERVICE,
        schema::PROTOCOL_BLOCK,
        directory::ENDPOINT_RIGHTS,
        theirs.into_untyped(),
        Deadline::from_now(Duration::from_secs(10)),
    );
    if let Err(e) = registered {
        println!("modemd: disk: {SERVICE} not registered: {e:?}");
        return false;
    }
    // The admin connection stays open for as long as the service exists.
    core::mem::forget(directory);
    // Raw across the spawn (owned handles stay on their thread), owned again inside it.
    let provider = ours.into_untyped().into_raw();
    spawn("disk", move || {
        // SAFETY: this thread is the provider end's only holder from here on.
        let provider = unsafe { OwnedHandle::from_raw(provider) };
        let mut clients = 0u32;
        loop {
            let Ok(message) = owned::receive(provider.as_handle(), Deadline::FOREVER) else {
                println!("modemd: disk: the broker has gone; {SERVICE} serves no one else");
                return;
            };
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let Ok(reply) = directory::offer_reply(offer.id, 0) else { continue };
            if owned::try_send(provider.as_handle(), reply).is_err() {
                continue;
            }
            clients += 1;
            println!("modemd: disk: client {clients} connected to {SERVICE}");
            serve_client(&owner, &window, offer.endpoint.as_handle().as_raw());
            drop(offer.endpoint);
        }
    })
}
