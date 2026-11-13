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
use dross_rt::{Handle, bootstrap::Bootstrap, pci::DmaSpace, println, sync::Mutex, sys};
use ufsd::{
    block::{BlockDevice, Channel, REQUEST_BYTES, Server},
    hci::Hci,
    native::{BlockChannel, Buffer, CpuWindow, Registers},
    probe::{CONTROL_BYTES, Probe, scratch::ScratchWindow, userdata_disk::UserdataDisk},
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

type Disk = UserdataDisk<Registers, Buffer, Window>;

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
}
// SAFETY: a `Ufs` is only ever reached through `Owner`'s mutex, so one thread at a time uses the controller mapping,
// the domain and the probe; nothing in it is tied to the thread that made it.
unsafe impl Send for Ufs {}

pub type Owner = Arc<Mutex<Ufs>>;

/// The UFS lease, kept for the life of the process, and the owner of the domain and controller.
pub fn take(boot: &Bootstrap) -> Option<(Handle, Owner)> {
    let power = boot.handle("resource/qcom-ufs-power")?;
    let regs = boot.handle("resource/qcom-ufs-regs")?;
    let lease = sys::platform_power_acquire(power).inspect_err(|e| println!("modemd: UFS power {e:?}")).ok()?;
    let space = ufsd::native::sdm845_dma(boot).inspect_err(|e| println!("modemd: Apps/UFS domain {e:?}")).ok()?;
    let ufs = Ufs { space: ManuallyDrop::new(space), power, regs, disk: None, broken: false, checked: false };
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
            let mut probe = match Probe::attach(Hci::new(registers), control) {
                Ok(p) => p,
                Err(e) => {
                    println!("modemd: disk: controller refused {e:?}");
                    self.broken = true;
                    return None;
                }
            };
            let opened = match probe.identify_lun0() {
                Ok(_) => UserdataDisk::open(probe, window.clone()),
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

/// Serves `channel` (fsd's `block`) from LUN 0's `userdata` partition on a thread of its own, until fsd goes away.
pub fn serve(owner: Owner, channel: Handle) -> bool {
    let window = match CpuWindow::new() {
        Ok(w) => Window(Arc::new(w)),
        Err(e) => {
            println!("modemd: disk: no window {e:?}");
            return false;
        }
    };
    let thread = dross_rt::thread::spawn_with(
        dross_rt::thread::Options { stack_bytes: 1 << 20, ..Default::default() },
        move || {
            let mut link = BlockChannel::new(channel, window.0.handle());
            let mut server = Server::new();
            let mut request = [0u8; REQUEST_BYTES];
            while let Some(length) = link.receive(&mut request) {
                let mut ufs = owner.lock();
                let sent = match ufs.disk(&window) {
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
            println!("modemd: disk: fsd has gone; the disk stays open until restart");
        },
    );
    match thread {
        Ok(handle) => {
            let _ = handle.detach();
            true
        }
        Err(e) => {
            println!("modemd: disk: no thread {e:?}");
            false
        }
    }
}
