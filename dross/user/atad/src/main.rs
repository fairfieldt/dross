//! atad: the disks of one parallel ATA (IDE) channel in compatibility mode, on the block protocol fsd reads
//! (user/fsd/README.md, "Block channel"), in programmed I/O driven by the channel's interrupt.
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
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use atad::channel::{BSY, Channel, DRQ, Hw, NAMES, Wait};
use atad::service::View;
use core::fmt;
use dross_rt::{
    Error, FOREVER, Handle,
    bootstrap::Bootstrap,
    deadline::Duration,
    pci::IrqEvent,
    port::Ports,
    println,
    protocol::block::{Server, WINDOW, Window},
    service::Service,
    sys, thread,
};
dross_rt::main!(main);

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

/// The channel's ports and its interrupt line.
struct Pc {
    command: Ports,
    control: Ports,
    irq: IrqEvent,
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

fn run(boot: &Bootstrap, run: &Service) -> Result<bool, String> {
    let command = ports(boot, "command", 8)?;
    let control = ports(boot, "control", 1)?;
    let irq = interrupt(boot)?;
    let wake = sys::notify_create().map_err(|error| format!("a notification: {error:?}"))?;
    let mut clients = clients(boot, run, wake)?;
    let mut channel = Channel::new(Pc { command, control, irq });
    channel.start();
    println!("run {}, channel at {:#x} and {:#x}, line {}", run.start(), command.base(), control.base(), boot.value("irq").unwrap_or("?"));
    if channel.status_before & (BSY | DRQ) != 0 {
        println!("the channel was left in the middle of a command (status {:#04x}); reset", channel.status_before);
    }
    for (device, name) in NAMES.iter().enumerate() {
        println!("{name}: {}", channel.position(device));
    }
    let served = serve(&mut channel, &mut clients, run, wake);
    let flush = [0, 1].map(|device| clients.iter().any(|client| client.view.device == device && client.view.writable));
    let stopped = channel.stop(flush);
    let counts = channel.counts;
    println!(
        "run {} stopped{}: flushed={} parked={} quiet={}; {} commands, {} interrupts, {} waits no interrupt ended, {} sent again, {} resets",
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
    );
    served?;
    Ok(stopped.flushed && stopped.quiet)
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
