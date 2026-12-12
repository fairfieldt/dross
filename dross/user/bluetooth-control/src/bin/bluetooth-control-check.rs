//! Exercises a `bluetooth/control` service through a broker view. Bootstrap:
//! `view`, a broker view with a `bluetooth/control:bluetooth` rule.
//! `%mode=read` (for real hardware) describes, reads status, runs one
//! discovery and lists paired devices: it pairs with and connects to nothing.
//! `%mode=counts` (for hardware whose radio may only receive) runs
//! `counts::run`: power on, one discovery, power off, and the refusals of a
//! backend that cannot pair or connect. It prints counts and signal strength
//! only, never an address or a name, in lines without this program's name
//! (the console's prefix names it), then `PASS` or `FAIL at STEP`.
//! `%cycles=N` runs it N times (each a power on and off), `%power-ms`,
//! `%ready-ms` and `%discovery-ms` replace its bounds (`counts::Bounds`).
//! Given `initctl` (init's control channel), it asks for the kernel's memory
//! census in the first cycle, after the discovery, while the radio is on, and
//! after the cycle, with it off: the owner's resident size both ways. Once is
//! enough: a census is a line for every process, and a camera reads the log.
//! The default mode also pairs, connects and forgets, against `bluetooth-fake`.
//! Exit 0 if every step behaves.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, initctl, owned::OwnedHandle, println, protocol::{directory, schema}, sys};
use oscar_bluetooth_control::{
    Device, DiscoverRequest, DiscoveryState, PairingState, Power, Result as BtResult, Transport,
    client::{Client, SERVICE},
    counts::{self, Session},
    flag,
    wire::{Reply, Request},
};
dross_rt::main!(main);

fn d() -> Deadline {
    Deadline::from_now(Duration::from_secs(20))
}

fn discover(c: &mut Client) -> Result<alloc::vec::Vec<Device>, &'static str> {
    let first = c.discover(DiscoverRequest { generation: 0, cursor: 0 }, d()).map_err(|_| "discover")?;
    let generation = first.generation;
    let started = sys::clock();
    loop {
        let mut devices = alloc::vec::Vec::new();
        let mut cursor = 0;
        let state = loop {
            let page = c.discover(DiscoverRequest { generation, cursor }, d()).map_err(|_| "discovery page")?;
            devices.extend_from_slice(&page.entries);
            match page.next_cursor {
                Some(next) => cursor = next,
                None => break page.state,
            }
        };
        match state {
            DiscoveryState::Complete => return Ok(devices),
            DiscoveryState::Running if sys::clock() - started < 40_000_000_000 => {
                dross_rt::thread::sleep(Duration::from_millis(500))
            }
            _ => return Err("discovery did not complete"),
        }
    }
}

/// Asks init for the kernel's memory census (into the log) and waits for its answer.
fn census(control: Handle, when: &str) {
    println!("memory census: {when}");
    let Ok((client, server)) = sys::channel_create() else { return };
    let mut connect = [0; 8];
    connect[..4].copy_from_slice(initctl::CONNECT);
    connect[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    let mut request = [0; initctl::REQUEST_BYTES];
    request[..4].copy_from_slice(initctl::REQUEST);
    request[4..8].copy_from_slice(&(initctl::Op::Memory as u32).to_le_bytes());
    let mut reply = [0; initctl::REPLY_BYTES];
    let answered = sys::channel_write(control, &connect, &[server]).is_ok()
        && sys::channel_write(client, &request, &[]).is_ok()
        && sys::channel_read(client, &mut reply, &mut [], sys::after_ms(30_000)).is_ok();
    if !answered {
        println!("memory census: no answer");
    }
    let _ = sys::close(client);
}

/// `counts::Session` over a broker connection.
struct Live(Client, Option<Handle>);
impl Session for Live {
    fn call(&mut self, request: Request) -> BtResult<Reply> {
        self.0.request(request, Deadline::from_now(Duration::from_secs(5)))
    }
    fn discovered(&mut self) {
        if let Some(control) = self.1 {
            census(control, "radio on, after a discovery");
        }
    }
    fn now_ms(&mut self) -> u64 {
        sys::clock() / 1_000_000
    }
    fn pause(&mut self, ms: u64) {
        dross_rt::thread::sleep(Duration::from_millis(ms))
    }
}

/// A connection to the service, trying `tries` times 200 ms apart while it is not registered.
fn connect(b: &Bootstrap, tries: u32) -> Result<Client, &'static str> {
    let view = b.handle("view").ok_or("no view")?;
    // SAFETY: the bootstrap's handle, used only here.
    let mut broker = directory::Client::new(unsafe { OwnedHandle::from_raw(view) });
    let connection = (0..tries)
        .find_map(|_| match broker.connect(SERVICE, schema::PROTOCOL_BLUETOOTH_CONTROL, directory::ENDPOINT_RIGHTS, d()) {
            Ok(c) => Some(c),
            Err(_) => {
                dross_rt::thread::sleep(Duration::from_millis(200));
                None
            }
        })
        .ok_or("connect")?;
    Ok(Client::new(connection.endpoint))
}

/// `%mode=counts`: counts and signal strength only.
fn run_counts(b: &Bootstrap) -> Result<(), &'static str> {
    // The owner may register after this program starts: wait up to 10 s.
    let mut session = Live(connect(b, 50)?, b.handle("initctl"));
    let d = counts::Bounds::DEFAULT;
    let bounds = counts::Bounds {
        ready_ms: b.value_u64("ready-ms").unwrap_or(d.ready_ms),
        power_ms: b.value_u64("power-ms").unwrap_or(d.power_ms),
        discovery_ms: b.value_u64("discovery-ms").unwrap_or(d.discovery_ms),
    };
    let cycles = b.value_u64("cycles").unwrap_or(1).clamp(1, 100);
    for cycle in 1..=cycles {
        if cycles > 1 {
            println!("cycle {cycle} of {cycles}");
        }
        let counts = counts::run_with(&mut session, bounds)?;
        for line in counts.lines() {
            println!("{line}");
        }
        if let Some(control) = session.1.take() {
            census(control, "radio off");
        }
    }
    Ok(())
}

fn run(b: &Bootstrap) -> Result<(), &'static str> {
    let mut c = connect(b, 600)?;
    println!("bluetooth-control-check: connected");
    let description = c.describe(d()).map_err(|_| "describe")?;
    println!(
        "bluetooth-control-check: backend {:?} {:?} operations {:#x} transports {:#x}",
        description.backend, description.readiness, description.operations, description.transports
    );
    let status = c.status(d()).map_err(|_| "status")?;
    println!(
        "bluetooth-control-check: power {:?} address {} paired {} connected {}",
        status.power, status.address.is_some(), status.paired, status.connected
    );
    if status.power != Power::On {
        return Err("radio not on");
    }
    let devices = discover(&mut c)?;
    let count = |t: Transport| devices.iter().filter(|d| d.id.transport == t).count();
    println!(
        "bluetooth-control-check: discovery found {} LE and {} BR/EDR devices, {} named, {} input",
        count(Transport::Le), count(Transport::Classic),
        devices.iter().filter(|d| !d.name.is_empty()).count(),
        devices.iter().filter(|d| d.flags & flag::INPUT != 0).count()
    );
    for device in &devices {
        let a = device.id.address;
        println!(
            "bluetooth-control-check: device {} {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} type={} rssi={:?} flags={:#x} appearance={:#x} class={:#x} name={:?}",
            if device.id.transport == Transport::Le { "LE" } else { "BR/EDR" },
            a[5], a[4], a[3], a[2], a[1], a[0], device.id.address_type, device.rssi, device.flags,
            device.appearance, device.class, device.name
        );
    }
    let paired = c.devices(d()).map_err(|_| "list")?;
    println!("bluetooth-control-check: {} paired devices", paired.len());
    if b.value("mode") == Some("read") {
        return Ok(());
    }
    // Against the fake: pair its keyboard by passkey, then its mouse.
    let keyboard = devices.iter().find(|d| d.appearance == 0x03C1).ok_or("no keyboard")?.id;
    let mouse = devices.iter().find(|d| d.appearance == 0x03C2).ok_or("no mouse")?.id;
    let pairing = c.pair(keyboard, d()).map_err(|_| "pair")?;
    if pairing.state != PairingState::DisplayPasskey || pairing.passkey.is_none() {
        return Err("no passkey shown");
    }
    println!("bluetooth-control-check: passkey {:06}", pairing.passkey.unwrap_or(0));
    let started = sys::clock();
    while c.pairing(d()).map_err(|_| "pairing")?.state != PairingState::Paired {
        if sys::clock() - started > 10_000_000_000 {
            return Err("keyboard did not pair");
        }
        dross_rt::thread::sleep(Duration::from_millis(100));
    }
    if c.pair(mouse, d()).map_err(|_| "pair mouse")?.state != PairingState::Paired {
        return Err("mouse did not pair");
    }
    let status = c.disconnect(mouse, d()).map_err(|_| "disconnect")?;
    if (status.paired, status.connected) != (2, 1) {
        return Err("disconnect did not show");
    }
    if c.connect(mouse, d()).map_err(|_| "connect")?.connected != 2 {
        return Err("connect did not show");
    }
    if c.set_power(false, d()).map_err(|_| "power off")?.power != Power::Off {
        return Err("power off did not take");
    }
    if c.set_power(true, d()).map_err(|_| "power on")?.power != Power::On {
        return Err("power on did not take");
    }
    c.forget(keyboard, d()).map_err(|_| "forget")?;
    let left = c.devices(d()).map_err(|_| "list")?;
    if left.len() != 1 || left[0].id != mouse || left[0].flags & flag::PAIRED == 0 {
        return Err("forget did not show");
    }
    Ok(())
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bluetooth-control-check bootstrap");
    let _ = sys::close(boot);
    if b.value("mode") == Some("counts") {
        return match run_counts(&b) {
            Ok(()) => {
                println!("PASS");
                0
            }
            Err(step) => {
                println!("FAIL at {step}");
                1
            }
        };
    }
    match run(&b) {
        Ok(()) => {
            println!("bluetooth-control-check: PASS");
            0
        }
        Err(step) => {
            println!("bluetooth-control-check: FAIL {step}");
            1
        }
    }
}
