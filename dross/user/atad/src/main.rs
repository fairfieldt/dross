//! atad: the disks of one parallel ATA (IDE) channel in compatibility mode, on the block protocol fsd reads
//! (user/fsd/README.md, "Block channel"), in programmed I/O driven by the channel's interrupt, and by bus-master DMA
//! where the line asks for it.
//!
//! The primary channel of a PC (ports 0x1f0-0x1f7 and 0x3f6, ISA line 14) takes these init.conf lines, with fsd
//! holding the other end of `disk`:
//!
//! ```text
//! ioport ata-command 0x1f0 8
//! ioport ata-control 0x3f6 1
//! gsi ata-irq 14 1
//! channel disk
//! service atad @ata-command=command %command=0x1f0 @ata-control=control %control=0x3f6 @ata-irq=irq %irq=14 @disk=block %writable=1 %stop-ms=15000 %end-stop=1
//! ```
//!
//! `command` and `control` are the command block's eight ports and the control block's Device Control and Alternate
//! Status port, each at the base its value names; `irq` is the channel's interrupt line. `block` is the block channel
//! of the master's disk and `block/slave` the slave's; a line names either or both. Without `%writable=1` every write
//! is refused (EROFS) before the disk sees it. The secondary channel is a second line with `%service=NAME`, ports
//! 0x170 and 0x376 and line 15.
//!
//! Each run resets the channel, finds what is on it and serves until init asks it to stop: it finishes the command in
//! flight, has each writable disk write out its cache, spins every disk down and takes both devices off the
//! interrupt line (nIEN) before it exits and its grants go. `%stop-ms=15000` gives a disk time to do that: a flush
//! can take seconds, and init ends a run that takes longer than its stop time. A run that started after one ended
//! any other way trusts nothing that run left; its clients are told so (the block protocol's ESTALE) and ask again.
//!
//! DMA is asked for with `%dma` and needs pcid in the bundle (init gives every line its `pci` connection) and the
//! physical-DMA grant, so the primary channel's line becomes:
//!
//! ```text
//! service atad @ata-command=command %command=0x1f0 @ata-control=control %control=0x3f6 @ata-irq=irq %irq=14 @disk=block %writable=1 %stop-ms=15000 %end-stop=1 %dma=udma @resource/dma-physical=resource/dma-physical
//! ```
//!
//! The run then takes the PCI function of the IDE controller that has the channel in compatibility mode, turns on its
//! I/O decoding and bus mastering, and moves each transfer through a buffer of its own. On ALi's M5229 at revision C4
//! (the C1MSX's) it sets the controller up as Linux's pata_ali does (ali.rs) and each disk to the fastest Ultra DMA
//! mode both have; on any other controller it keeps the firmware's timing and drives a disk by DMA only in the Ultra
//! DMA mode the disk says it is set to. Before any request goes by DMA, each disk's first `%dma-proof=N` sectors (1:
//! sector 0) are read in programmed I/O and by DMA and must match byte for byte (channel.rs). Without `%dma`, or with
//! `%dma=0`, the run never touches PCI. A run whose DMA can't be set up says why and serves in programmed I/O, as does
//! a run after a proof differs or a DMA command fails or doesn't end in its time. Before it exits the run stops the
//! engine, turns bus mastering off and only then gives the buffers back. A run that ended any other way leaves its
//! buffers pinned, and the engine for the next run to stop.
//!
//! `%dma` takes the VAIO's DMA a stage at a time (vaio/HARDWARE.md, "IDE DMA"; vaio/ide-dma-*.conf):
//!
//! - `survey`: reads the controller's configuration and its engine's registers and says what the setup would write
//!   and in which mode each disk would go; writes nothing to either (pcid, when the run ends, turns bus mastering off
//!   in the command register as it does for every driver's function) and serves in programmed I/O. No grant needed.
//! - `once`: the setup and the proof, and then programmed I/O for the rest of the run.
//! - `reads`: reads by DMA after the proof; writes in programmed I/O.
//! - `udma`: reads and writes by DMA after the proof. With `%dma-write-proof=N` each disk's first N sectors written
//!   by DMA are read back in programmed I/O before each request is answered and must be what was asked; sectors that
//!   aren't end DMA for the run and are written again in programmed I/O (channel.rs).
//!
//! On the C1MSX, `%cms-dump=1 @cms=CHANNEL` makes one guarded capture of the 16 MiB at physical 0x07000000 before
//! serving. It parses the MBR and extended-partition chain, uses a short range after every partition and a 16-sector
//! guard as scratch, and hands the captured memory read-only over `cms`. `cms-save` writes it to the data image. The
//! scratch sectors are saved first and restored and read back in PIO before any capture result is handed over.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use atad::{ali, cms, scratch};
use atad::channel::{BSY, Channel, DRQ, Drive, Hw, NAMES, Position, Reach, Wait};
use atad::dma::{self, BusMaster, Modes};
use atad::identify::SECTOR;
use atad::service::View;
use atad::task;
use core::fmt;
use core::sync::atomic::{Ordering, fence};
use dross_rt::{
    Error, FOREVER, Handle,
    bootstrap::Bootstrap,
    deadline::Duration,
    pci::{self, DmaBuffer, DmaSpace, IrqEvent, Pci},
    port::Ports,
    println,
    protocol::block::{Server, WINDOW, Window},
    service::Service,
    sys, thread,
};
use filedisk::{Disk as PartitionDisk, Refusal};
// Its main thread reached at most 3.2 KiB of stack on the VAIO (the memory census, 2026-12-12): 32 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 32 << 10);

/// The data register, at offset 0 of the command block.
const DATA: u16 = 0;
const IRQ_BIT: u64 = 1;
/// The bits each client's channel and the stop request signal on the run's wake notification.
const CLIENT_BITS: [u64; 2] = [1, 2];
const STOP_BIT: u64 = 4;
/// How long a wait for the interrupt lasts before Status is looked at anyway: a lost interrupt costs this, not
/// the command.
const LOST_MS: u64 = 10;
/// How long a polled wait yields the processor before it sleeps: a device usually answers sooner.
const SPIN_NS: u64 = 2_000_000;
/// How long a run waits for its interrupt line while the last run's binding retires.
const BIND_MS: u64 = 2_000;

/// The channel's ports, its interrupt line, and its bus-master engine for a run with DMA.
struct Pc {
    command: Ports,
    control: Ports,
    irq: IrqEvent,
    engine: Option<Engine>,
}

impl Hw for Pc {
    fn read(&mut self, register: u8) -> u8 {
        self.command.read8(register as u16)
    }
    fn write(&mut self, register: u8, value: u8) {
        self.command.write8(register as u16, value);
    }
    fn alternate_status(&mut self) -> u8 {
        self.control.read8(0)
    }
    fn control(&mut self, value: u8) {
        self.control.write8(0, value);
    }
    fn read_data(&mut self, data: &mut [u8]) {
        // SAFETY: every bit pattern is a u16, and align_to_mut hands out only whole, aligned words.
        match unsafe { data.align_to_mut::<u16>() } {
            ([], words, []) => self.command.read16s(DATA, words),
            _ => data.chunks_exact_mut(2).for_each(|pair| pair.copy_from_slice(&self.command.read16(DATA).to_le_bytes())),
        }
    }
    fn write_data(&mut self, data: &[u8]) {
        // SAFETY: as in `read_data`.
        match unsafe { data.align_to::<u16>() } {
            ([], words, []) => self.command.write16s(DATA, words),
            _ => data.chunks_exact(2).for_each(|pair| self.command.write16(DATA, u16::from_le_bytes([pair[0], pair[1]]))),
        }
    }
    fn now_ns(&self) -> u64 {
        sys::clock()
    }
    fn pause(&mut self, wait: Wait, waited_ns: u64) -> bool {
        match wait {
            // Answers the line's last interrupt first: the channel has read Status since, which ends the device's
            // request.
            Wait::Interrupt => self.irq.wait(sys::after_ms(LOST_MS)).is_ok_and(|bits| bits & IRQ_BIT != 0),
            Wait::Poll if waited_ns < SPIN_NS => {
                sys::yield_now();
                false
            }
            Wait::Poll => {
                thread::sleep(Duration::from_millis(1));
                false
            }
        }
    }
    fn log(&mut self, line: fmt::Arguments<'_>) {
        println!("{line}");
    }
    fn logged(&mut self) {
        sys::log_written();
    }
    type BusMaster = Engine;
    fn bus_master(&mut self) -> Option<&mut Engine> {
        self.engine.as_mut()
    }
}

/// The PCI configuration space's command register: bit 0 turns on I/O decoding, bit 2 bus mastering.
const PCI_COMMAND: u16 = 4;
const PCI_STATUS: u16 = 6;
const IO_DECODING: u32 = 1;
const BUS_MASTER: u32 = 4;
const PCI_REVISION: u16 = 8;
const TRANSMETA_VENDOR: u16 = 0x1279;
const TRANSMETA_HOST: u16 = 0x0395;
const TRANSMETA_TOP_OF_MEMORY: u16 = 0x4a;
const TRANSMETA_SM_RAM_CONTROL: u16 = 0x72;
const TRANSMETA_EXTENDED_SM_RAM_CONTROL: u16 = 0x73;
/// The latency timer, which Linux's `pci_set_master` raises to 64 when it is below 16 (`pcibios_set_master`).
const PCI_LATENCY: u16 = 0x0d;
const LATENCY_LEAST: u8 = 16;
const LATENCY: u8 = 64;
/// The BAR of an IDE controller's bus-master ports: eight for each channel, the primary's first.
const BUS_MASTER_BAR: usize = 4;
/// The ports of one channel's engine, by offset from its first.
const ENGINE_COMMAND: u16 = 0;
const ENGINE_STATUS: u16 = 2;
const ENGINE_TABLE: u16 = 4;
/// Where the PRD table is in the engine's memory, after the most a command moves (`task::MOST` sectors), and its room:
/// a page, of which a table uses an entry for every 64 KiB.
const TABLE_AT: usize = task::MOST * SECTOR;
const TABLE_BYTES: usize = 4096;

/// Which controller the engine is on, for what the driver sets in it.
enum Controller {
    /// ALi's M5229 at revision C4: the driver sets its timing (ali.rs).
    Ali,
    /// Any other: as the firmware left it.
    AsLeft,
}

/// One channel's bus-master engine: its ports, the PCI function it is part of, and the memory it moves data through.
struct Engine {
    function: pci::Device,
    /// The TM5800 host bridge, when present, kept only to read the CMS boundary and memory-decode state around an
    /// explicit capture. Ordinary disk I/O does not depend on it.
    host: Option<pci::Device>,
    /// The function's bus-master ports, both channels'.
    ports: Ports,
    /// 0 for the primary channel, 1 for the secondary.
    port: usize,
    controller: Controller,
    modes: Modes,
    space: DmaSpace,
    /// From `DmaSpace::trusted_physical`, whose memory goes back all together; otherwise unmapped from the function's
    /// domain.
    physical: bool,
    /// The buffer a command's data goes through, from the start, and the PRD table at `TABLE_AT`.
    memory: DmaBuffer,
    /// The bytes of the buffer one command moves at most.
    bytes: usize,
}

impl Engine {
    /// The function of the IDE controller with channel `port` in compatibility mode, readied for DMA: an ALi M5229 at
    /// revision C4 set up as pata_ali sets it up, the engine's memory allocated, and only then the function's I/O
    /// decoding and bus mastering turned on. Says what it did.
    fn claim(boot: &Bootstrap, port: usize) -> Result<Self, String> {
        let pci = Pci::new(boot.handle("pci").ok_or("no `pci` connection: pcid is not in the bundle")?);
        let functions = pci.list().map_err(|error| format!("pcid's list: {error:?}"))?;
        // Programming interface bit 0 (primary) or 2 (secondary) set would put the channel at ports of its own.
        let info = functions
            .iter()
            .find(|function| function.class >> 8 == 0x0101 && function.class >> (2 * port) & 1 == 0)
            .ok_or("no IDE controller with this channel in compatibility mode")?;
        let name = pci::bdf_string(info.bdf);
        let function = pci.open(info.bdf).map_err(|error| format!("opening {name}: {error:?}"))?;
        let host = functions
            .iter()
            .find(|function| (function.vendor, function.device) == (TRANSMETA_VENDOR, TRANSMETA_HOST))
            .and_then(|function| pci.open(function.bdf).ok());
        let read = |offset: u16, size: u8| function.config_read(offset, size).map_err(|error| format!("{name} register {offset:#x}: {error:?}"));
        let write = |offset: u16, size: u8, value: u32| function.config_write(offset, size, value).map_err(|error| format!("{name} register {offset:#x}: {error:?}"));
        let revision = read(PCI_REVISION, 1)? as u8;
        let ports = function.io_bar(BUS_MASTER_BAR).map_err(|error| format!("{name}'s bus-master ports: {error:?}"))?;
        if ports.count() < 8 * (port as u16 + 1) {
            return Err(format!("{name} has {} bus-master ports", ports.count()));
        }
        // An engine a run that was ended left running stops before anything is set.
        ports.write8(8 * port as u16 + ENGINE_COMMAND, 0);
        let mut line = format!("DMA on {name} ({:04x}:{:04x} revision {revision:#04x}), bus-master ports {:#x}: ", info.vendor, info.device, ports.base() + 8 * port as u16);
        let (controller, modes, sectors) = if (info.vendor, info.device, revision) == (ali::VENDOR, ali::DEVICE, ali::C4) {
            let mut was = [0; 3];
            for (at, register) in ali::CHIPSET.into_iter().enumerate() {
                was[at] = read(register, 1)? as u8;
            }
            let now = ali::chipset(was);
            // On the screen before the first write that could stop the machine.
            println!("DMA setup of {name} next: {} to {}", listed(&ali::CHIPSET, &was), listed(&ali::CHIPSET, &now));
            sys::log_written();
            for (register, value) in ali::CHIPSET.into_iter().zip(now) {
                write(register, 1, value as u32)?;
            }
            // pata_ali's ata_pci_bmdma_clear_simplex: the primary's status, whichever channel this is.
            ports.write8(ENGINE_STATUS, ali::without_simplex(ports.read8(ENGINE_STATUS)));
            let forty = ali::forty_wires(read(ali::CHIPSET[0], 1)? as u8, port);
            let most = ali::most(forty);
            line += &format!("ALi M5229 set up as pata_ali does, {} set to {}; ", listed(&ali::CHIPSET, &was), listed(&ali::CHIPSET, &now));
            line += &format!("{} cable, Ultra DMA up to {most}; ", if forty { "a 40-wire" } else { "an 80-wire" });
            (Controller::Ali, Modes::Set(most), ali::SECTORS)
        } else {
            line += "the controller's timing as the firmware left it, each disk in the Ultra DMA mode it is set to; ";
            (Controller::AsLeft, Modes::AsLeft, task::MOST)
        };
        let (mut space, physical) = dma_space(boot, &function)?;
        let memory = space.alloc(TABLE_AT + TABLE_BYTES).map_err(|error| format!("DMA memory: {error:?}"))?;
        let engine = Engine { function, host, ports, port, controller, modes, space, physical, memory, bytes: sectors * SECTOR };
        if dma::describe(engine.memory.iova, engine.bytes, &mut [0; TABLE_BYTES]).is_none() || engine.table_address() + TABLE_BYTES as u64 > 1 << 32 {
            let why = format!("DMA memory at {:#x}, which the engine can't reach", engine.memory.iova);
            engine.release();
            return Err(why);
        }
        if let Ok(latency) = engine.function.config_read(PCI_LATENCY, 1).map(|value| value as u8)
            && latency < LATENCY_LEAST
            && engine.function.config_write(PCI_LATENCY, 1, LATENCY as u32).is_ok()
        {
            line += &format!("latency timer {latency} set to {LATENCY}, as Linux's pci_set_master sets it; ");
        }
        if !engine.bus_mastering_on() {
            engine.release();
            return Err(format!("{name} didn't take I/O decoding and bus mastering"));
        }
        println!("{line}{} sectors to a command through {:#x}, PRD table at {:#x}", sectors, engine.memory.iova, engine.table_address());
        Ok(engine)
    }

    fn table_address(&self) -> u64 {
        self.memory.iova + TABLE_AT as u64
    }

    /// Turns the function's I/O decoding and bus mastering on; true once its command register shows them on.
    fn bus_mastering_on(&self) -> bool {
        let Ok(command) = self.function.config_read(PCI_COMMAND, 2) else { return false };
        let on = IO_DECODING | BUS_MASTER;
        self.function.config_write(PCI_COMMAND, 2, command | on).is_ok() && self.function.config_read(PCI_COMMAND, 2).is_ok_and(|command| command & on == on)
    }

    /// Turns the function's bus mastering off; true once its command register shows it off.
    fn bus_mastering_off(&self) -> bool {
        let Ok(command) = self.function.config_read(PCI_COMMAND, 2) else { return false };
        self.function.config_write(PCI_COMMAND, 2, command & !BUS_MASTER).is_ok()
            && self.function.config_read(PCI_COMMAND, 2).is_ok_and(|command| command != 0xffff && command & BUS_MASTER == 0)
    }

    /// Stops the engine and turns bus mastering off, and then gives the DMA memory back; false, with the memory kept,
    /// where bus mastering isn't shown off.
    fn release(mut self) -> bool {
        self.ports.write8(self.at(ENGINE_COMMAND), 0);
        if !self.bus_mastering_off() {
            return false;
        }
        // SAFETY: the engine is stopped and can no longer master the bus, and the memory goes with `self`.
        unsafe { give_back(&mut self.space, self.physical, &self.memory) }
    }

    /// The port of this channel's engine register at `offset`.
    fn at(&self, offset: u16) -> u16 {
        8 * self.port as u16 + offset
    }

    fn cms_snapshot(&self) -> Option<CmsSnapshot> {
        let host = self.host.as_ref()?;
        Some(CmsSnapshot {
            host_command: host.config_read(PCI_COMMAND, 2).ok()? as u16,
            host_status: host.config_read(PCI_STATUS, 2).ok()? as u16,
            top_of_memory: host.config_read(TRANSMETA_TOP_OF_MEMORY, 2).ok()? as u16,
            host_revision: host.config_read(PCI_REVISION, 1).ok()? as u8,
            sm_ram_control: host.config_read(TRANSMETA_SM_RAM_CONTROL, 1).ok()? as u8,
            extended_sm_ram_control: host.config_read(TRANSMETA_EXTENDED_SM_RAM_CONTROL, 1).ok()? as u8,
            ide_status: self.function.config_read(PCI_STATUS, 2).ok()? as u16,
            bus_master_status: self.ports.read8(self.at(ENGINE_STATUS)),
        })
    }
}

#[derive(Clone, Copy)]
struct CmsSnapshot {
    host_command: u16,
    host_status: u16,
    top_of_memory: u16,
    host_revision: u8,
    sm_ram_control: u8,
    extended_sm_ram_control: u8,
    ide_status: u16,
    bus_master_status: u8,
}

/// `registers` with their `values`, for the log.
fn listed(registers: &[u16], values: &[u8]) -> String {
    let mut line = String::new();
    for (register, value) in registers.iter().zip(values) {
        line += &format!("{}{register:#x}={value:#04x}", if line.is_empty() { "" } else { " " });
    }
    line
}

impl BusMaster for Engine {
    fn command(&mut self, value: u8) {
        // What a write puts in the buffer is in memory before the engine starts, and what a read finds there is read
        // only after it stops.
        fence(Ordering::SeqCst);
        self.ports.write8(self.at(ENGINE_COMMAND), value);
        fence(Ordering::SeqCst);
    }
    fn status(&mut self) -> u8 {
        self.ports.read8(self.at(ENGINE_STATUS))
    }
    fn set_status(&mut self, value: u8) {
        self.ports.write8(self.at(ENGINE_STATUS), value);
    }
    fn buffer(&mut self) -> &mut [u8] {
        &mut self.memory.slice()[..self.bytes]
    }
    fn describe(&mut self, bytes: usize) {
        let table = &mut self.memory.slice()[TABLE_AT..TABLE_AT + TABLE_BYTES];
        dma::describe(self.memory.iova, bytes, table).expect("the whole buffer was described when it was allocated");
        fence(Ordering::SeqCst);
        self.ports.write32(self.at(ENGINE_TABLE), self.table_address() as u32);
    }
    fn describe_physical_source(&mut self, address: u64, bytes: usize) -> bool {
        let table = &mut self.memory.slice()[TABLE_AT..TABLE_AT + TABLE_BYTES];
        if dma::describe(address, bytes, table).is_none() {
            return false;
        }
        fence(Ordering::SeqCst);
        self.ports.write32(self.at(ENGINE_TABLE), self.table_address() as u32);
        true
    }
    fn modes(&self) -> Modes {
        self.modes
    }
    fn ext(&self) -> bool {
        match self.controller {
            Controller::Ali => ali::EXT_BY_DMA,
            Controller::AsLeft => true,
        }
    }
    fn set_mode(&mut self, device: usize, mode: Option<u8>) {
        // A controller as the firmware left it keeps its timing; the channel asks only an ALi.
        let Controller::Ali = self.controller else { return };
        let registers = ali::timing_registers(self.port);
        let read = |register: u16| self.function.config_read(register, 1).map(|value| value as u8);
        let set = (|| {
            let was = [read(registers[0])?, read(registers[1])?];
            let now = ali::timing(was, device, mode);
            // The FIFO first for DMA and last for programmed I/O, as pata_ali writes them.
            for at in if mode.is_some() { [0, 1] } else { [1, 0] } {
                self.function.config_write(registers[at], 1, now[at] as u32)?;
            }
            Ok::<_, Error>((was, now))
        })();
        let to = mode.map_or(String::from("programmed I/O"), |mode| format!("Ultra DMA {mode}"));
        match set {
            Ok((was, now)) => println!("{}: controller timing for {to}: {} set to {}", NAMES[device], listed(&registers, &was), listed(&registers, &now)),
            Err(error) => println!("{}: controller timing for {to}: {error:?}", NAMES[device]),
        }
    }
}

/// The memory the function's engine may reach: physical memory, given the grant, on a 32-bit PC (which has no IOMMU);
/// otherwise the function's IOMMU domain.
fn dma_space(boot: &Bootstrap, function: &pci::Device) -> Result<(DmaSpace, bool), String> {
    #[cfg(target_arch = "x86")]
    if let Some(authority) = boot.handle("resource/dma-physical") {
        // SAFETY: only this run drives the function's bus mastering, and it gives the memory back only once the
        // engine is stopped and bus mastering is off (`Engine::release`).
        return Ok((unsafe { DmaSpace::trusted_physical(authority) }, true));
    }
    let _ = boot;
    function.dma_space().map(|space| (space, false)).map_err(|error| format!("no DMA memory (no physical-DMA grant, and the function's domain: {error:?})"))
}

/// Gives back `memory`, the space's only buffer. True if it went back.
///
/// # Safety
/// The engine can't reach the memory: it is stopped with bus mastering off, and was never given it since.
unsafe fn give_back(space: &mut DmaSpace, physical: bool, memory: &DmaBuffer) -> bool {
    #[cfg(target_arch = "x86")]
    if physical {
        // SAFETY: as this function requires.
        return unsafe { space.reclaim_physical_quiescent() }.is_ok();
    }
    let _ = physical;
    let unmapped = sys::dma_unmap(space.domain(), memory.iova, memory.len as u64).is_ok();
    unmapped & sys::vm_unmap(memory.ptr, memory.len as u64).is_ok() & sys::close(memory.mem).is_ok()
}

/// What `%dma` asks of the run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Plan {
    Pio,
    Survey,
    Dma(Reach),
}

fn plan(boot: &Bootstrap) -> Plan {
    match boot.value("dma") {
        None | Some("0") => Plan::Pio,
        Some("survey") => Plan::Survey,
        Some("once") => Plan::Dma(Reach::Proof),
        Some("reads") => Plan::Dma(Reach::Reads),
        Some("udma") => Plan::Dma(Reach::All),
        Some(other) => {
            println!("%dma={other} is none of survey, once, reads, udma and 0: programmed I/O");
            Plan::Pio
        }
    }
}

/// The channel's number on a controller in compatibility mode, by its command block's ports: 0 primary, 1 secondary.
fn compatibility_port(command: &Ports) -> Result<usize, String> {
    match command.base() {
        0x1f0 => Ok(0),
        0x170 => Ok(1),
        base => Err(format!("a channel at {base:#x} is not in compatibility mode")),
    }
}

/// The run's bus-master engine, for a plan with DMA: None for programmed I/O.
fn engine(boot: &Bootstrap, plan: Plan, command: &Ports) -> Option<Engine> {
    let Plan::Dma(_) = plan else { return None };
    compatibility_port(command).and_then(|port| Engine::claim(boot, port)).inspect_err(|why| println!("no DMA, programmed I/O: {why}")).ok()
}

/// What `%dma=survey` read: the controller's configuration up to 0x5f, for what the setup would write to each disk's
/// timing once the channel has found its disks.
struct Survey {
    port: usize,
    ali: bool,
    config: [u8; 0x60],
}

impl Survey {
    /// Reads, and says, what the controller with channel `port` in compatibility mode and its bus-master engine hold,
    /// and what the setup would write to the controller. Writes to neither.
    fn read(boot: &Bootstrap, port: usize) -> Result<Self, String> {
        let pci = Pci::new(boot.handle("pci").ok_or("no `pci` connection: pcid is not in the bundle")?);
        let functions = pci.list().map_err(|error| format!("pcid's list: {error:?}"))?;
        let info = functions
            .iter()
            .find(|function| function.class >> 8 == 0x0101 && function.class >> (2 * port) & 1 == 0)
            .ok_or("no IDE controller with this channel in compatibility mode")?;
        let name = pci::bdf_string(info.bdf);
        let function = pci.open(info.bdf).map_err(|error| format!("opening {name}: {error:?}"))?;
        let mut config = [0u8; 0x60];
        for at in (0..config.len()).step_by(4) {
            let word = function.config_read(at as u16, 4).map_err(|error| format!("{name} register {at:#x}: {error:?}"))?;
            config[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        let half = |at: usize| u16::from_le_bytes([config[at], config[at + 1]]);
        let word = |at: usize| u32::from_le_bytes([config[at], config[at + 1], config[at + 2], config[at + 3]]);
        let (revision, interface, command) = (config[PCI_REVISION as usize], config[9], half(PCI_COMMAND as usize));
        let on = |bit: u16| if command & bit != 0 { "on" } else { "off" };
        println!("DMA survey, read and not written: {name} ({:04x}:{:04x} revision {revision:#04x}, interface {interface:#04x})", info.vendor, info.device);
        println!(
            "command {command:#06x} (I/O {}, bus mastering {}), status {:#06x}, latency {}, BAR4 {:#010x}, line {} pin {}",
            on(IO_DECODING as u16),
            on(BUS_MASTER as u16),
            half(6),
            config[PCI_LATENCY as usize],
            word(0x20),
            config[0x3c],
            config[0x3d]
        );
        for row in [0x40, 0x50] {
            let mut line = format!("{row:#04x}:");
            for byte in &config[row..row + 16] {
                line += &format!(" {byte:02x}");
            }
            println!("{line}");
        }
        match function.io_bar(BUS_MASTER_BAR) {
            Ok(ports) => {
                let mut line = format!("bus master at {:#x}:", ports.base());
                for (channel, label) in ["primary", "secondary"].into_iter().enumerate().filter(|&(channel, _)| ports.count() >= 8 * (channel as u16 + 1)) {
                    let at = 8 * channel as u16;
                    line += &format!(
                        " {label} command {:#04x} status {:#04x} table {:#010x};",
                        ports.read8(at + ENGINE_COMMAND),
                        ports.read8(at + ENGINE_STATUS),
                        ports.read32(at + ENGINE_TABLE)
                    );
                }
                println!("{}", line.trim_end_matches(';'));
            }
            Err(error) => println!("bus-master ports: {error:?}"),
        }
        let ali = (info.vendor, info.device, revision) == (ali::VENDOR, ali::DEVICE, ali::C4);
        if ali {
            let was = ali::CHIPSET.map(|register| config[register as usize]);
            let now = ali::chipset(was);
            println!(
                "%dma=udma would set {} to {}; 0x4a bit {port} reads {} now (pata_ali, after its setup: 1 for a 40-wire cable)",
                listed(&ali::CHIPSET, &was),
                listed(&ali::CHIPSET, &now),
                was[0] >> port & 1
            );
        } else {
            println!("%dma=udma would keep the controller's timing as the firmware left it");
        }
        Ok(Self { port, ali, config })
    }

    /// Says what each disk on the channel reports of its DMA and what the setup would do with it.
    fn disks<H: Hw>(&self, channel: &Channel<H>) {
        for (device, name) in NAMES.iter().enumerate() {
            let Position::Disk(Drive { identity, .. }) = channel.position(device) else { continue };
            let [w49, w53, w63, w88, w93] = identity.dma_words;
            let cable = match w93 {
                word if word & 0xc000 != 0x4000 => "no cable report",
                word if word & 1 << 13 != 0 => "an 80-wire cable",
                _ => "a 40-wire cable",
            };
            println!("{name}: words 49 {w49:#06x} 53 {w53:#06x} 63 {w63:#06x} 88 {w88:#06x} 93 {w93:#06x}: the disk sees {cable}");
            if !self.ali {
                match dma::mode(identity, Modes::AsLeft) {
                    Ok(mode) => println!("{name}: %dma=udma would drive it in Ultra DMA {mode}, as it is set"),
                    Err(why) => println!("{name}: %dma=udma would leave it in programmed I/O: {why}"),
                }
                continue;
            }
            let cable = ali::chipset(ali::CHIPSET.map(|register| self.config[register as usize]))[0];
            match dma::mode(identity, Modes::Set(ali::most(ali::forty_wires(cable, self.port)))) {
                Ok(mode) => {
                    let registers = ali::timing_registers(self.port);
                    let was = registers.map(|register| self.config[register as usize]);
                    let now = ali::timing(was, device, Some(mode));
                    println!("{name}: %dma=udma would set {} to {}, then the disk to Ultra DMA {mode}", listed(&registers, &was), listed(&registers, &now));
                }
                Err(why) => println!("{name}: %dma=udma would leave it in programmed I/O: {why}"),
            }
        }
    }
}

/// The `count` ports of the grant `name`, at the base its value of the same name gives.
fn ports(boot: &Bootstrap, name: &str, count: u16) -> Result<Ports, String> {
    let resource = boot.handle(name).ok_or_else(|| format!("no `{name}` ports"))?;
    let base = boot.value_u64(name).and_then(|base| u16::try_from(base).ok()).ok_or_else(|| format!("no %{name}=BASE"))?;
    Ports::claim(resource, base, count).map_err(|error| format!("the {name} ports at {base:#x}: {error:?}"))
}

/// The channel's interrupt line, `irq`, at the number its value gives.
fn interrupt(boot: &Bootstrap) -> Result<IrqEvent, String> {
    let resource = boot.handle("irq").ok_or("no `irq` line")?;
    let line = boot.value_u64("irq").and_then(|line| u32::try_from(line).ok()).ok_or("no %irq=LINE")?;
    let notification = sys::notify_create().map_err(|error| format!("a notification: {error:?}"))?;
    let deadline = sys::after_ms(BIND_MS);
    loop {
        match IrqEvent::wired(resource, line, notification, IRQ_BIT, 0) {
            Ok(irq) => return Ok(irq),
            // The last run's binding retires after it exits (DRIVER-RESTART.md, "Grants").
            Err(Error::Busy) if sys::clock() < deadline => thread::sleep(Duration::from_millis(10)),
            Err(error) => return Err(format!("binding line {line}: {error:?}")),
        }
    }
}

/// One block channel's client: the disk it reaches and the run's server of the protocol on it.
struct Client {
    channel: Handle,
    server: Server,
    view: View,
    /// Its channel has failed: the client has gone for good (init keeps a service's end, so only another kind of
    /// client leaves).
    gone: bool,
}

/// The clients the line names: `block` for the master's disk, `block/slave` for the slave's. Each gets a window of
/// this run's and, after a run that ended without a stop, the unasked ESTALE that tells it so.
fn clients(boot: &Bootstrap, run: &Service, wake: Handle) -> Result<Vec<Client>, String> {
    let writable = boot.value("writable") == Some("1");
    let mut clients = Vec::new();
    for (device, name) in ["block", "block/slave"].into_iter().enumerate() {
        let Some(channel) = boot.handle(name) else { continue };
        let window = Window::new(WINDOW).map_err(|error| format!("a window for {name}: {error:?}"))?;
        let server = Server::new(window, run);
        server.announce(channel).map_err(|error| format!("{name}: {error:?}"))?;
        sys::channel_bind(channel, wake, CLIENT_BITS[device]).map_err(|error| format!("{name}: {error:?}"))?;
        clients.push(Client { channel, server, view: View { device, writable }, gone: false });
    }
    if clients.is_empty() {
        return Err(String::from("no block channel (`block` or `block/slave`)"));
    }
    Ok(clients)
}

/// Answers the clients until init asks this run to stop. One whose channel fails is left; the others are served on.
fn serve(channel: &mut Channel<Pc>, clients: &mut [Client], run: &Service, wake: Handle) -> Result<(), String> {
    if let Some(stop) = run.stop_channel() {
        sys::channel_bind(stop, wake, STOP_BIT).map_err(|error| format!("the stop channel: {error:?}"))?;
    }
    loop {
        if run.stop_requested() {
            return Ok(());
        }
        let mut answered = false;
        for client in clients.iter_mut().filter(|client| !client.gone) {
            match client.server.answer_next(&mut client.view.on(channel), client.channel) {
                Ok(done) => answered |= done,
                Err(error) => {
                    println!("{}'s client has gone ({error:?})", NAMES[client.view.device]);
                    // Closed, its channel no longer wakes the run.
                    let _ = sys::close(client.channel);
                    client.gone = true;
                }
            }
        }
        if !run.supervised() && clients.iter().all(|client| client.gone) {
            return Err(String::from("every client has gone"));
        }
        if !answered {
            let _ = sys::notify_wait(wake, FOREVER);
        }
    }
}

/// The whole master disk as filedisk's checked MBR/EBR parser reads it.
struct WholeDisk<'a> {
    channel: &'a mut Channel<Pc>,
    sectors: u64,
}

impl PartitionDisk for WholeDisk<'_> {
    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), Refusal> {
        self.channel.read(0, sector, data).map_err(|_| Refusal::Read { sector, status: -5 })
    }
}

/// If asked, captures the C1MSX CMS range and transfers a read-only memory handle to `cms-save`.
fn capture_cms(boot: &Bootstrap, channel: &mut Channel<Pc>) -> Result<(), String> {
    let asked = boot.value("cms-dump");
    if asked.is_none() && boot.handle("cms").is_none() {
        return Ok(());
    }
    if asked != Some("1") {
        return Err(String::from("%cms-dump must be 1, with @cms, or both must be absent"));
    }
    let out = boot.handle("cms").ok_or("%cms-dump=1 needs a `cms` channel")?;
    if boot.value("writable") != Some("1") {
        return Err(String::from("%cms-dump=1 needs %writable=1"));
    }
    let engine = channel.hw.engine.as_ref().ok_or("%cms-dump=1 needs a working %dma=udma engine")?;
    if !engine.physical {
        return Err(String::from("%cms-dump=1 needs the physical-DMA grant"));
    }
    let Position::Disk(Drive { identity, udma: Some(_), .. }) = channel.position(0) else {
        return Err(String::from("%cms-dump=1 needs a qualified master disk"));
    };
    let disk_sectors = identity.sectors;
    let scratch_sectors = (engine.bytes / SECTOR).min(cms::BYTES / SECTOR) as u64;
    let partitions = {
        let mut disk = WholeDisk { channel, sectors: disk_sectors };
        filedisk::mbr::partitions(&mut disk).map_err(|refusal| format!("CMS dump refused: {}", refusal.reason()))?
    };
    let scratch_lba = scratch::tail(&partitions, disk_sectors, scratch_sectors).map_err(|why| format!("CMS dump refused: {why}"))?;
    let used_end = partitions.iter().map(|partition| partition.first + partition.sectors).max().unwrap_or(0);
    println!(
        "CMS dump: disk has {disk_sectors} sectors; every partition ends by {used_end:#x}; using {scratch_sectors} sectors at {scratch_lba:#x} after a {}-sector guard",
        scratch::GUARD_SECTORS
    );

    use dross_rt::abi::{rights, vm};
    let bytes = cms::BYTES as u64;
    let memory = sys::mem_create(bytes, 0).map_err(|error| format!("CMS dump memory: {error:?}"))?;
    let mapped = match sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE) {
        Ok(mapped) => mapped,
        Err(error) => {
            let _ = sys::close(memory);
            return Err(format!("mapping CMS dump memory: {error:?}"));
        }
    };
    // SAFETY: this run's new read/write mapping covers exactly `bytes` and stays mapped through the capture.
    let output = unsafe { core::slice::from_raw_parts_mut(mapped as *mut u8, cms::BYTES) };
    let before = channel.hw.engine.as_ref().and_then(Engine::cms_snapshot);
    let captured = channel.dump_physical(0, cms::SOURCE, scratch_lba, output);
    let after = channel.hw.engine.as_ref().and_then(Engine::cms_snapshot);
    let (zero, ff, checksum) = output.iter().fold((0usize, 0usize, 0x811c_9dc5u32), |(zero, ff, hash), byte| {
        (zero + usize::from(*byte == 0), ff + usize::from(*byte == 0xff), (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193))
    });
    let _ = sys::vm_unmap(mapped, bytes);

    let evidence = match (before, after) {
        (Some(before), Some(after)) => cms::Evidence {
            valid: true,
            host_command: after.host_command,
            host_status: after.host_status,
            top_of_memory: after.top_of_memory,
            ide_status_before: before.ide_status,
            ide_status_after: after.ide_status,
            host_revision: after.host_revision,
            sm_ram_control: after.sm_ram_control,
            extended_sm_ram_control: after.extended_sm_ram_control,
            bus_master_before: before.bus_master_status,
            bus_master_after: after.bus_master_status,
        },
        _ => cms::Evidence::default(),
    };
    let message = cms::Message {
        status: i32::from(captured.is_err()) * -5,
        bytes: captured.map_or(0, |_| cms::BYTES as u32),
        source: cms::SOURCE,
        scratch_lba,
        zero: zero as u32,
        ff: ff as u32,
        fnv1a: checksum,
        chunks: captured.map_or(0, |stats| stats.chunks as u32),
        evidence,
    };
    let shared = if captured.is_ok() {
        match sys::dup(memory, rights::READ | rights::MAP | rights::TRANSFER) {
            Ok(shared) => Some(shared),
            Err(error) => {
                let _ = sys::close(memory);
                return Err(format!("restricting CMS dump memory: {error:?}"));
            }
        }
    } else {
        None
    };
    let _ = sys::close(memory);
    if let Err(error) = sys::channel_write(out, &message.encode(), shared.as_slice()) {
        if let Some(shared) = shared {
            let _ = sys::close(shared);
        }
        return Err(format!("handing over CMS dump: {error:?}"));
    }
    match captured {
        Ok(stats) => {
            if evidence.valid {
                println!(
                    "CMS PCI: host rev {:#04x} command {:#06x} status {:#06x} TOM {:#06x} SMRAM {:#04x}/{:#04x}; IDE status {:#06x}->{:#06x}, bus master {:#04x}->{:#04x}",
                    evidence.host_revision,
                    evidence.host_command,
                    evidence.host_status,
                    evidence.top_of_memory,
                    evidence.sm_ram_control,
                    evidence.extended_sm_ram_control,
                    evidence.ide_status_before,
                    evidence.ide_status_after,
                    evidence.bus_master_before,
                    evidence.bus_master_after
                );
            } else {
                println!("CMS PCI: host-bridge evidence unavailable");
            }
            println!(
                "CMS dump: captured {} bytes in {} chunks; zero={zero} ff={ff} fnv1a={checksum:08x}; scratch restored",
                stats.bytes, stats.chunks
            );
            Ok(())
        }
        Err(error) => Err(format!("CMS dump: {error}")),
    }
}

fn run(boot: &Bootstrap, run: &Service) -> Result<bool, String> {
    let command = ports(boot, "command", 8)?;
    let control = ports(boot, "control", 1)?;
    let irq = interrupt(boot)?;
    let wake = sys::notify_create().map_err(|error| format!("a notification: {error:?}"))?;
    let mut clients = clients(boot, run, wake)?;
    let plan = plan(boot);
    let survey = match plan {
        Plan::Survey => compatibility_port(&command).and_then(|port| Survey::read(boot, port)).inspect_err(|why| println!("no DMA survey: {why}")).ok(),
        _ => None,
    };
    let engine = engine(boot, plan, &command);
    let mut channel = Channel::new(Pc { command, control, irq, engine });
    if let Plan::Dma(reach) = plan {
        channel.reach = reach;
        channel.proof_sectors = boot.value_u64("dma-proof").unwrap_or(1);
        channel.write_proof_sectors = boot.value_u64("dma-write-proof").unwrap_or(0);
    }
    channel.start();
    println!("run {}, channel at {:#x} and {:#x}, line {}", run.start(), command.base(), control.base(), boot.value("irq").unwrap_or("?"));
    if channel.status_before & (BSY | DRQ) != 0 {
        println!("the channel was left in the middle of a command (status {:#04x}); reset", channel.status_before);
    }
    for (device, name) in NAMES.iter().enumerate() {
        println!("{name}: {}", channel.position(device));
        if matches!(channel.position(device), Position::Disk(_)) && !channel.qualified(device) {
            println!("{name}: not serving this disk: writes were to be proven and its read qualification did not pass");
        }
    }
    if let Some(survey) = &survey {
        survey.disks(&channel);
    }
    let served = capture_cms(boot, &mut channel).and_then(|()| serve(&mut channel, &mut clients, run, wake));
    let flush = [0, 1].map(|device| clients.iter().any(|client| client.view.device == device && client.view.writable));
    let stopped = channel.stop(flush);
    let released = channel.hw.engine.take().map(Engine::release);
    let counts = channel.counts;
    println!(
        "run {} stopped{}: flushed={} parked={} quiet={}; {} commands, {} interrupts, {} waits no interrupt ended, {} sent again, {} resets, {} by DMA{}",
        run.start(),
        if served.is_ok() { " as asked" } else { "" },
        stopped.flushed as u8,
        stopped.parked as u8,
        stopped.quiet as u8,
        counts.commands,
        counts.interrupts,
        counts.unsignalled,
        counts.retries,
        counts.resets,
        counts.dma,
        match released {
            None => "",
            Some(true) => "; bus mastering off, DMA memory given back",
            Some(false) => "; DMA memory kept: bus mastering not shown off",
        },
    );
    served?;
    Ok(stopped.flushed && stopped.quiet && released != Some(false))
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("atad bootstrap");
    let service = Service::from(&boot);
    match run(&boot, &service) {
        Ok(clean) => !clean as i32,
        Err(error) => {
            println!("{error}");
            1
        }
    }
}
