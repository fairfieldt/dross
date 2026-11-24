//! ufsd as the phones' storage service (service.rs on the SDM845 controller): an init `service` line that owns the
//! UFS lease, the Apps/UFS domain and the controller, and serves through the broker
//!
//! - `block/userdata` (read-write) for fsd,
//! - `block/modem` (read-only, the active slot's modem partition) for phone-modemd, with its NV_IMAGES request:
//!   LUN 5's NV snapshot, captured on the controller lent for it, as the four images modemd's RMTFS serves,
//! - `storage/survey`, every LUN's GPT as text, for the `ufs-survey` tool,
//! - `storage/boot-slot`, the one write outside `userdata`: boot_<slot>'s successful bit on LUN 4
//!   (probe::slot_update), for the slot the bootloader booted (`%boot-slot`) and no other. The boot-slots service
//!   asks for it once init says the boot is good.
//!
//! ```text
//! service ufsd @storage-admin=ADMIN %boot-slot=$qcom-slot
//!   @resource/qcom-ufs-power=... @resource/qcom-ufs-regs=... @resource/qcom-ufs-dma=... %qcom-ufs-dma-group=...
//!   %qcom-ufs-dma-granule=4096
//! ```
//!
//! The lease and the domain come first, before anything that can wait or fail: the USB console's SMMU bank goes beside
//! that domain, and dwc3d waits for it. On init's stop, the controller is quiesced (Owner::quiesce: the disk flushed,
//! every list stopped, both doorbells clear) and the process exits with no handoff. The next run takes the lease and
//! the domain again: both follow their grant once this run has gone, and the kernel gives the domain to the next run
//! only after it has read the controller idle, with every mapping of this run removed (DRIVER-RESTART.md). Clients see
//! their channel close and connect again through the broker; fsd maps the new run's window and remounts.
use crate::{
    block::REQUEST_BYTES,
    hci::Hci,
    native::{BlockChannel, Buffer, CpuWindow, Registers, sdm845_dma},
    phone_block::WINDOW_BYTES,
    probe::{CONTROL_BYTES, NvInventory, NvSnapshot, NvStaging, PAYLOAD_BLOCKS, scratch::ScratchWindow},
    service::{Connection, DiskMode, Event, NV_IMAGES, Owner, Platform, Reply},
};
use alloc::sync::Arc;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    pci::DmaSpace,
    println,
    protocol::{directory, schema},
    service::Service,
    sync::Mutex,
    sys,
};

pub const USERDATA: &str = "block/userdata";
pub const MODEM: &str = "block/modem";
pub const SURVEY: &str = "storage/survey";
pub const BOOT_SLOT: &str = "storage/boot-slot";
/// `storage/survey` replies: a chunk of the report, then the end with its status (0 complete, 1 partial, -5 UFS
/// unusable).
pub const SURVEY_TEXT: u8 = b'T';
pub const SURVEY_END: u8 = b'E';
const SURVEY_CHUNK: usize = 4000;
/// How long a run asks for the Apps/UFS domain while the kernel still holds it for the last run.
const DOMAIN_BACK_NS: u64 = 10_000_000_000;

/// A client's CPU window, shared between the owner (the disk copies into it) and the thread that hands it out.
#[derive(Clone)]
pub struct Window(Arc<CpuWindow>);
// SAFETY: the window is a mapping of this process's own memory, valid while any clone of the Arc lives. Its bytes are
// read and written only under the owner's lock (the requests and the disk that serves them).
unsafe impl Send for Window {}
unsafe impl Sync for Window {}
impl Window {
    fn new() -> Option<Self> {
        CpuWindow::new().map(|w| Self(Arc::new(w))).inspect_err(|e| println!("ufsd: no window {e:?}")).ok()
    }
    fn handle(&self) -> Handle {
        self.0.handle()
    }
}
impl crate::phone_block::Window for Window {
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

/// The controller as the owner reaches it: the grants and the DMA memory the users take turns with.
pub struct Native {
    power: Handle,
    regs: Handle,
    /// The UFS lease and the Apps/UFS domain, kept for the life of the process (the kernel keeps the domain after
    /// that).
    _lease: Handle,
    _space: DmaSpace,
    control: Buffer,
    data: Buffer,
}
impl Platform for Native {
    type H = Registers;
    type C = Buffer;
    type D = Buffer;
    type W = Window;
    fn hci(&mut self) -> crate::Result<Hci<Registers>> {
        Registers::sdm845_from(self.power, self.regs)
            .map(Hci::new)
            .inspect_err(|e| println!("ufsd: registers {e:?}"))
            .map_err(|_| crate::Error::NotRunning)
    }
    fn control(&mut self) -> Buffer {
        self.control.view()
    }
    fn data(&mut self) -> Buffer {
        self.data.view()
    }
}

struct Shared(Owner<Native>);
// SAFETY: the owner is reached only through `Arc<Mutex<Shared>>`, one thread at a time; nothing in it is tied to the
// thread that made it.
unsafe impl Send for Shared {}
type Lock = Arc<Mutex<Shared>>;

fn log(event: &Event) {
    match event {
        Event::DiskOpened(v) => println!(
            "ufsd: disk: userdata, LUN 0 blocks {}..={} ({} MiB)",
            v.first,
            v.first + v.blocks - 1,
            (v.blocks * v.block_size as u64) >> 20
        ),
        Event::AndroidCleared(old) => println!("ufsd: disk: Android's {old:?} cleared; fsd formats a new disk"),
        Event::Cleared => println!("ufsd: disk: cleared on request (%disk-fresh); fsd formats a new disk"),
        Event::ModemOpened(slot, v) => {
            println!("ufsd: modem: modem_{slot}, LUN {} blocks {}..={}, read-only", v.lun, v.first, v.first + v.blocks - 1)
        }
        Event::Stopped(user, dirty) => println!("ufsd: {user} stopped{} for another user", if *dirty { " and flushed" } else { "" }),
        other => println!("ufsd: {other:?}"),
    }
}

/// A power lease, asked for again while another program's acquisition is in flight, as dwc3d and btd ask for theirs:
/// the coordinator takes one at a time (results/oneplus-6t/bt-console-20261113).
fn acquire(power: Handle) -> Result<Handle, dross_rt::Error> {
    let give_up = sys::after_ms(3000);
    loop {
        match sys::platform_power_acquire(power) {
            Err(dross_rt::Error::Busy | dross_rt::Error::ShouldWait) if sys::clock() < give_up => {
                dross_rt::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) {
    let options = dross_rt::thread::Options { stack_bytes: 1 << 20, ..Default::default() };
    match dross_rt::thread::spawn_with(options, run) {
        Ok(handle) => {
            let _ = handle.detach();
        }
        Err(e) => println!("ufsd: no {name} thread {e:?}"),
    }
}

/// Registers `name` on the admin connection; the provider end, raw, for the thread that serves it.
fn register(admin: &mut directory::Client, name: &str, protocol: u32) -> Option<Handle> {
    let (ours, theirs) = Channel::pair().ok()?;
    let registered = admin.register(name, protocol, directory::ENDPOINT_RIGHTS, theirs.into_untyped(), Deadline::from_now(Duration::from_secs(10)));
    if let Err(e) = registered {
        println!("ufsd: {name} not registered: {e:?}");
        return None;
    }
    Some(ours.into_untyped().into_raw())
}

/// Each client the broker hands over on `provider`, one at a time, served by `serve` until it goes away.
fn provide(name: &'static str, provider: Handle, serve: impl Fn(Handle) + Send + 'static) {
    spawn(name, move || {
        // SAFETY: this thread is the provider end's only holder from here on.
        let provider = unsafe { OwnedHandle::from_raw(provider) };
        let mut clients = 0u32;
        loop {
            let Ok(message) = owned::receive(provider.as_handle(), Deadline::FOREVER) else {
                println!("ufsd: the broker has gone; {name} serves no one else");
                return;
            };
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let Ok(reply) = directory::offer_reply(offer.id, 0) else { continue };
            if owned::try_send(provider.as_handle(), reply).is_err() {
                continue;
            }
            clients += 1;
            println!("ufsd: client {clients} connected to {name}");
            serve(offer.endpoint.as_handle().as_raw());
            drop(offer.endpoint);
        }
    })
}

fn serve_userdata(owner: &Lock, window: Handle, channel: Handle) {
    let mut link = BlockChannel::new(channel, window);
    let mut connection = Connection::<Native>::userdata();
    let mut request = [0u8; REQUEST_BYTES];
    while let Some(length) = crate::block::Channel::receive(&mut link, &mut request) {
        let reply = connection.serve(&mut owner.lock().0, &request, length);
        if !crate::block::Channel::send(&mut link, reply.as_bytes(), reply.window()) {
            break;
        }
    }
    let flushed = connection.closed(&mut owner.lock().0);
    println!("ufsd: disk: client gone; what it wrote flushed: {flushed}");
}

fn serve_modem(owner: &Lock, channel: Handle) {
    let Some(window) = Window::new() else { return };
    let mut link = BlockChannel::new(channel, window.handle());
    let mut connection = Connection::<Native>::modem(window);
    let mut request = [0u8; REQUEST_BYTES];
    while let Some(length) = crate::block::Channel::receive(&mut link, &mut request) {
        if (length, request[0]) == (1, NV_IMAGES) {
            let (reply, images) = nv_images(owner);
            let handles = images.as_ref().map_or(&[][..], |i| &i[..]);
            if sys::channel_write(channel, reply.as_bytes(), handles).is_err() {
                println!("ufsd: modem: NV images not sent");
                for &h in handles {
                    let _ = sys::close(h);
                }
                break;
            }
            continue;
        }
        let reply = connection.serve(&mut owner.lock().0, &request, length);
        if !crate::block::Channel::send(&mut link, reply.as_bytes(), reply.window()) {
            break;
        }
    }
    println!("ufsd: modem: client gone");
}

/// LUN 5's NV snapshot on the controller lent for it, as four Memory handles (modemst1, modemst2, fsg, fsc;
/// NvSnapshot::publish) for modemd's RMTFS service. A failure that leaves the controller's state unknown makes UFS
/// unusable until restart, as any lent user's does.
fn nv_images(owner: &Lock) -> (Reply, Option<[Handle; 4]>) {
    // Private CPU memory, before any of the snapshot's DMA.
    let Ok(staging) = NvStaging::allocate_native() else { return (Reply::status(-12), None) };
    let started = sys::clock();
    let result = owner.lock().0.lend(|hci, control| {
        let Ok(inventory) = NvInventory::attach(hci, control) else { return (Err("inventory"), false) };
        let mut snapshot = NvSnapshot::new(inventory, staging);
        if snapshot.capture().is_err() || snapshot.blocks() != PAYLOAD_BLOCKS {
            let stop = snapshot.stop_and_zero();
            println!("ufsd: modem: NV snapshot blocks={} stop={stop:?}", snapshot.blocks());
            return (Err("capture"), stop.is_ok());
        }
        match snapshot.publish() {
            Ok(images) => (Ok(images), true),
            // Busy: the lists didn't stop.
            Err(e) => (Err("publish"), e != dross_rt::Error::Busy),
        }
    });
    match result {
        Some(Ok(images)) => {
            println!("ufsd: modem: NV images in {} ms", (sys::clock() - started) / 1_000_000);
            (Reply::status(0), Some(images))
        }
        Some(Err(why)) => {
            println!("ufsd: modem: no NV images ({why})");
            (Reply::status(-5), None)
        }
        None => (Reply::status(-5), None),
    }
}

fn serve_survey(owner: &Lock, channel: Handle) {
    let mut request = [0u8; 16];
    while let Ok((_, _)) = sys::channel_read(channel, &mut request, &mut [], dross_rt::FOREVER) {
        let survey = owner.lock().0.survey();
        let (text, status) = match survey {
            Some((text, complete)) => (text, if complete { 0i64 } else { 1 }),
            None => (alloc::string::String::from("UFS can't be used\n"), -5),
        };
        let mut message = alloc::vec::Vec::with_capacity(SURVEY_CHUNK + 1);
        for chunk in text.as_bytes().chunks(SURVEY_CHUNK) {
            message.clear();
            message.push(SURVEY_TEXT);
            message.extend_from_slice(chunk);
            if sys::channel_write(channel, &message, &[]).is_err() {
                return;
            }
        }
        message.clear();
        message.push(SURVEY_END);
        message.extend_from_slice(&status.to_le_bytes());
        if sys::channel_write(channel, &message, &[]).is_err() {
            return;
        }
    }
}

/// `storage/boot-slot`: one byte, the slot to mark successful, which must be `slot`, the one the bootloader booted.
/// The reply is the status (0, -1 for another slot, -5 when UFS can't be used, -22 when slot_update refused), then
/// boot_<slot>'s attributes before and after and the blocks written, as u64s. Marking a marked slot writes nothing.
fn serve_boot_slot(owner: &Lock, slot: Option<char>, channel: Handle) {
    let mut request = [0u8; 16];
    while let Ok((n, _)) = sys::channel_read(channel, &mut request, &mut [], dross_rt::FOREVER) {
        let asked = (n == 1).then(|| request[0] as char);
        let mut reply = [0u8; 32];
        let status: i64 = match (asked, slot) {
            (Some(asked), Some(slot)) if asked == slot => match owner.lock().0.mark_slot(slot) {
                None => {
                    println!("ufsd: slot {slot}: UFS can't be used; not marked");
                    -5
                }
                Some(Ok(m)) => {
                    if m.written == 0 {
                        println!("ufsd: slot {slot} already marked successful (boot_{slot} attributes {:#018x}, retries left {})",
                            m.after, crate::slot_mark::retries(m.after));
                    } else {
                        println!("ufsd: slot {slot} marked successful: boot_{slot} attributes {:#018x} -> {:#018x}, retries left {}, {} blocks written and read back",
                            m.before, m.after, crate::slot_mark::retries(m.after), m.written);
                    }
                    reply[8..16].copy_from_slice(&m.before.to_le_bytes());
                    reply[16..24].copy_from_slice(&m.after.to_le_bytes());
                    reply[24..32].copy_from_slice(&(m.written as u64).to_le_bytes());
                    0
                }
                Some(Err(e)) => {
                    println!("ufsd: slot {slot} not marked: {e:?}");
                    -22
                }
            },
            (asked, slot) => {
                println!("ufsd: slot {asked:?} asked to be marked; this boot's is {slot:?}; refused");
                -1
            }
        };
        reply[..8].copy_from_slice(&status.to_le_bytes());
        if sys::channel_write(channel, &reply, &[]).is_err() {
            return;
        }
    }
}

pub fn run(boot: Bootstrap) -> i32 {
    let service = Service::from(&boot);
    let (Some(power), Some(regs), Some(admin)) =
        (boot.handle("resource/qcom-ufs-power"), boot.handle("resource/qcom-ufs-regs"), boot.handle("storage-admin"))
    else {
        println!("ufsd: needs the UFS power, registers and DMA grants and storage-admin");
        return 1;
    };
    // The lease and the domain first: dwc3d's USB bank waits for the domain.
    let lease = match acquire(power) {
        Ok(lease) => lease,
        Err(e) => {
            println!("ufsd: UFS power {e:?}");
            return 1;
        }
    };
    // A restarted run: Busy until the last run has gone and the kernel has read the controller idle.
    let asked = sys::clock();
    let mut space = loop {
        match sdm845_dma(&boot) {
            Ok(space) => break space,
            Err(dross_rt::Error::Busy) if sys::clock() - asked < DOMAIN_BACK_NS => dross_rt::thread::sleep(Duration::from_millis(50)),
            Err(e) => {
                println!("ufsd: Apps/UFS domain {e:?}");
                return 1;
            }
        }
    };
    let (Ok(control), Ok(data)) = (Buffer::new(&mut space, CONTROL_BYTES), Buffer::new(&mut space, WINDOW_BYTES)) else {
        println!("ufsd: no DMA memory");
        return 1;
    };
    let Some(window) = Window::new() else { return 1 };
    let disk_window = window.handle();
    let generation = service.generation(1);
    // A test image's fresh disk is cleared by the boot's first run only: a restarted run must never clear the disk
    // fsd has mounted since.
    let disk_mode = if boot.value("disk-preserve").is_some() {
        if boot.value("disk-preserve") != Some("1") || boot.value("disk-fresh").is_some() { return 1; }
        DiskMode::ExistingOnly
    } else if boot.value("disk-fresh") == Some("1") && service.start() == 1 {
        DiskMode::Fresh
    } else { DiskMode::Install };
    let platform = Native { power, regs, _lease: lease, _space: space, control, data };
    let owner: Lock = Arc::new(Mutex::new(Shared(Owner::new(platform, window, generation, disk_mode, log))));
    println!("ufsd: run {}: the Apps/UFS domain and the UFS lease held; generation {generation:#x}", service.start());

    // SAFETY: the bootstrap handed this process the handle; nothing else owns it. Init keeps the connection across
    // runs, so request IDs carry on from an earlier run's (`resumed`).
    let mut directory = directory::Client::resumed(unsafe { OwnedHandle::from_raw(admin) });
    if let Some(provider) = register(&mut directory, USERDATA, schema::PROTOCOL_BLOCK) {
        let owner = owner.clone();
        provide(USERDATA, provider, move |channel| serve_userdata(&owner, disk_window, channel));
    }
    if let Some(provider) = register(&mut directory, MODEM, schema::PROTOCOL_BLOCK) {
        let owner = owner.clone();
        provide(MODEM, provider, move |channel| serve_modem(&owner, channel));
    }
    if let Some(provider) = register(&mut directory, SURVEY, schema::PROTOCOL_STORAGE_SURVEY) {
        let owner = owner.clone();
        provide(SURVEY, provider, move |channel| serve_survey(&owner, channel));
    }
    let slot = match boot.value("boot-slot") {
        Some("a") => Some('a'),
        Some("b") => Some('b'),
        other => {
            println!("ufsd: boot slot {other:?} unknown; no slot will be marked successful");
            None
        }
    };
    if let Some(provider) = register(&mut directory, BOOT_SLOT, schema::PROTOCOL_BOOT_SLOT) {
        let owner = owner.clone();
        provide(BOOT_SLOT, provider, move |channel| serve_boot_slot(&owner, slot, channel));
    }
    // The admin connection stays open for as long as the services exist.
    core::mem::forget(directory);

    // Until init asks this run to stop. A `native` line is never asked: it serves until the device restarts.
    let mut word = [0u8; 8];
    loop {
        match service.stop_channel().map(|stop| sys::channel_read(stop, &mut word, &mut [], dross_rt::FOREVER)) {
            Some(Ok((4, 0))) => break,
            Some(Ok(_)) => continue,
            _ => dross_rt::thread::sleep(Duration::from_secs(3600)),
        }
    }
    let idle = owner.lock().0.quiesce();
    if idle {
        println!("ufsd: stopped: the disk flushed, the controller idle; the next run takes the lease and domain");
        0
    } else {
        // The controller's state is unknown: the kernel keeps the domain and every page it maps until reset.
        println!("ufsd: stopped with the controller's state unknown; its memory stays mapped");
        1
    }
}
