//! Synthetic VAIO kit client. Requires the dedicated fixture seat and the simulated keyboard's
//! address and name; never pairs an arbitrary nearby peripheral. Real users pair in Settings.
//! No PIN, address, report contents or key is logged.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    initctl,
    owned::OwnedHandle,
    println,
    protocol::{directory, schema},
    sys,
};
use oscar_bluetooth_control::{
    Device, DeviceId, DiscoverRequest, DiscoveryState, PairingState, Power, Transport,
    client::{Client, SERVICE},
    flag, operation,
};
dross_rt::main!(main);

fn d() -> Deadline {
    Deadline::from_now(Duration::from_secs(10))
}

fn seconds() -> u64 {
    sys::clock() / 1_000_000_000
}

fn pause(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms))
}

/// A connection to the service, trying for 10 s while it is not registered.
fn connect(broker: &mut directory::Client) -> Result<Client, &'static str> {
    for _ in 0..50 {
        if let Ok(c) = broker.connect(
            SERVICE,
            schema::PROTOCOL_BLUETOOTH_CONTROL,
            directory::ENDPOINT_RIGHTS,
            d(),
        ) {
            return Ok(Client::new(c.endpoint));
        }
        pause(200);
    }
    Err("connect")
}

/// Whether a class of device is the kind asked for: major class 5 (peripheral), minor bits 7..6 01 keyboard, 10
/// pointing, 11 both (a keyboard with a pointer counts as a keyboard).
fn wanted(class: u32, keyboard: bool) -> bool {
    let minor = (class >> 6) & 3;
    (class >> 8) & 0x1f == 5 && if keyboard { minor & 1 == 1 } else { minor == 2 }
}

fn power(c: &mut Client, on: bool, within_s: u64) -> Result<u64, &'static str> {
    let want = if on { Power::On } else { Power::Off };
    let start = sys::clock();
    c.set_power(on, d()).map_err(|_| "set power")?;
    loop {
        if c.status(d()).map_err(|_| "status")?.power == want {
            return Ok((sys::clock() - start) / 1_000_000);
        }
        if (sys::clock() - start) / 1_000_000_000 > within_s {
            return Err(if on { "power on" } else { "power off" });
        }
        pause(100);
    }
}

/// One discovery to its end; the devices it found.
fn discover(c: &mut Client) -> Result<alloc::vec::Vec<Device>, &'static str> {
    let until = seconds() + 5;
    let first = loop {
        match c.discover(
            DiscoverRequest {
                generation: 0,
                cursor: 0,
            },
            d(),
        ) {
            Ok(page) => break page,
            Err(oscar_bluetooth_control::Error::WouldBlock) if seconds() < until => pause(100),
            Err(_) => return Err("discover"),
        }
    };
    let started = seconds();
    loop {
        let mut devices = alloc::vec::Vec::new();
        let mut cursor = 0;
        let state = loop {
            let page = c
                .discover(
                    DiscoverRequest {
                        generation: first.generation,
                        cursor,
                    },
                    d(),
                )
                .map_err(|_| "discovery page")?;
            devices.extend_from_slice(&page.entries);
            match page.next_cursor {
                Some(next) if next > cursor => cursor = next,
                _ => break page.state,
            }
        };
        match state {
            DiscoveryState::Complete => return Ok(devices),
            DiscoveryState::Running if seconds() - started < 40 => pause(300),
            _ => return Err("discovery did not complete"),
        }
    }
}

fn find(c: &mut Client, keyboard: bool, search_s: u64) -> Result<DeviceId, &'static str> {
    let start = seconds();
    let mut round = 0;
    loop {
        round += 1;
        let devices = discover(c)?;
        let found: alloc::vec::Vec<&Device> = devices
            .iter()
            .filter(|d| d.id.transport == Transport::Classic && wanted(d.class, keyboard))
            .collect();
        println!(
            "search {round}: {} devices, {} {}",
            devices.len(),
            found.len(),
            if keyboard { "keyboards" } else { "mice" }
        );
        // Deliberately limited to the usb-redir fixture; a class or signal strength never identifies the test peer.
        if let Some(device) = found
            .iter()
            .find(|d| d.id.address == [1, 0xa1, 0xb2, 0xc3, 0xd4, 0x5a] && d.name.as_str() == "Script Keyboard 7Q")
        {
            return Ok(device.id);
        }
        if seconds() - start > search_s {
            return Err("nothing of that kind answered");
        }
    }
}

fn pair(c: &mut Client, id: DeviceId, pair_s: u64) -> Result<(), &'static str> {
    let start = seconds();
    let mut state = c.pair(id, d()).map_err(|_| "pair")?;
    let mut shown = None;
    loop {
        match state.state {
            PairingState::Paired => return Ok(()),
            PairingState::Failed => return Err("pairing failed"),
            PairingState::DisplayPasskey => {
                if shown != state.passkey {
                    shown = state.passkey;
                    if let Some(pin) = state.passkey {
                        if pin > 999_999 {
                            return Err("invalid display PIN");
                        }
                        println!("keyboard PIN displayed");
                    }
                }
            }
            _ => {}
        }
        if seconds() - start > pair_s {
            let _ = c.confirm(false, d());
            return Err("pairing took too long");
        }
        pause(200);
        state = c.pairing(d()).map_err(|_| "pairing")?;
    }
}

/// init restarts a service (initctl restart): its status, 0 when the new run has started.
fn restart(control: Handle, name: &str) -> Result<(), &'static str> {
    let (client, server) = sys::channel_create().map_err(|_| "channel")?;
    let mut connect = [0; 8];
    connect[..4].copy_from_slice(initctl::CONNECT);
    connect[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    let mut request = [0; initctl::REQUEST_BYTES];
    request[..4].copy_from_slice(initctl::REQUEST);
    request[4..8].copy_from_slice(&(initctl::Op::Restart as u32).to_le_bytes());
    request[16..16 + name.len()].copy_from_slice(name.as_bytes());
    let sent =
        sys::channel_write(control, &connect, &[server]).is_ok() && sys::channel_write(client, &request, &[]).is_ok();
    let mut status = None;
    while sent {
        let mut reply = [0; initctl::REPLY_BYTES];
        match sys::channel_read(client, &mut reply, &mut [], sys::after_ms(60_000)) {
            Ok((n, _)) if n == reply.len() && &reply[..4] == initctl::REPLY => {
                status = Some(i32::from_le_bytes(reply[4..8].try_into().unwrap()));
                if reply[8] == 2 {
                    break;
                }
            }
            _ => break,
        }
    }
    let _ = sys::close(client);
    if status == Some(0) { Ok(()) } else { Err("restart") }
}

fn flags(c: &mut Client, id: DeviceId) -> Result<u8, &'static str> {
    Ok(c.devices(d())
        .map_err(|_| "devices")?
        .iter()
        .find(|d| d.id == id)
        .map_or(0, |d| d.flags))
}

/// Paired with the synthetic keyboard only. Never label or log input from a real seat.
fn seat_state(seat: Handle, run: u32, usage: u8) -> Result<(), &'static str> {
    let until = sys::after_ms(10_000);
    while sys::clock() < until {
        let mut buf = [0u8; 128];
        let (n, _) = sys::channel_read(seat, &mut buf, &mut [], until).map_err(|_| "seat timeout")?;
        if n >= dross_rt::seat::HEADER + 7
            && buf[..4] == dross_rt::seat::MAGIC
            && u32::from_le_bytes(buf[8..12].try_into().unwrap()) == run
            && u32::from_le_bytes(buf[12..16].try_into().unwrap()) == dross_rt::seat::writer_id("btd")
            && u16::from_le_bytes(buf[6..8].try_into().unwrap()) as u32 == schema::SEAT_KEYBOARD_STATE
        {
            let state = &buf[dross_rt::seat::HEADER..][..7];
            if state == [0, usage, 0, 0, 0, 0, 0] {
                return Ok(());
            }
            if state[1..].contains(&0x1d) {
                return Err("report delivered before authorization");
            }
        }
    }
    Err("seat state missing")
}

fn run(b: &Bootstrap) -> Result<(), &'static str> {
    let seat = b.handle("seat").ok_or("no synthetic seat")?;
    let keyboard = b.value("kind") != Some("mouse");
    let view = b.handle("view").ok_or("no view")?;
    // SAFETY: the bootstrap's handle, used only here.
    let mut broker = directory::Client::new(unsafe { OwnedHandle::from_raw(view) });
    let mut c = connect(&mut broker)?;
    let on_ms = power(&mut c, true, 30)?;
    let described = c.describe(d()).map_err(|_| "describe")?;
    println!("power on after {on_ms} ms; operations {:#x}", described.operations);
    if described.operations & operation::PAIR == 0 {
        return Err("cannot pair");
    }
    let id = find(&mut c, keyboard, b.value_u64("search-s").unwrap_or(60))?;
    println!("pairing a {}", if keyboard { "keyboard" } else { "mouse" });
    if pair(&mut c, id, 5) != Err("pairing failed") || flags(&mut c, id)? != 0 {
        return Err("failed authentication retained");
    }
    println!("authentication failure left no bond");
    pair(&mut c, id, b.value_u64("pair-s").unwrap_or(120))?;
    let now = flags(&mut c, id)?;
    println!(
        "paired: {}",
        if now & flag::CONNECTED != 0 {
            "connected"
        } else {
            "not connected"
        }
    );
    if now & (flag::PAIRED | flag::CONNECTED) != flag::PAIRED | flag::CONNECTED {
        return Err("not paired and connected");
    }
    if b.value("cycle") == Some("0") {
        return Ok(());
    }
    seat_state(seat, 1, 4)?;
    let off_ms = power(&mut c, false, 30)?;
    seat_state(seat, 1, 0)?;
    println!("held key cleared when radio switched off");
    if let (Some(name), Some(control)) = (b.value("restart"), b.handle("control")) {
        restart(control, name)?;
        println!(
            "{name} restarted: what it knows of the {} is the store's",
            if keyboard { "keyboard" } else { "mouse" }
        );
        c = connect(&mut broker)?;
    }
    let on_ms = power(&mut c, true, 30)?;
    println!(
        "power off after {off_ms} ms, on again after {on_ms} ms; waiting for the {} to come back",
        if keyboard { "keyboard" } else { "mouse" }
    );
    let start = seconds();
    let back_s = b.value_u64("back-s").unwrap_or(60);
    loop {
        let now = flags(&mut c, id)?;
        if now & flag::CONNECTED != 0 {
            println!("back after {} s, paired {}", seconds() - start, now & flag::PAIRED != 0);
            seat_state(seat, 2, 6)?;
            c.forget(id, d()).map_err(|_| "forget")?;
            seat_state(seat, 2, 0)?;
            if flags(&mut c, id)? != 0 || c.connect(id, d()).is_ok() {
                return Err("forgotten key accepted");
            }
            println!("bonded input restored after restart; Forget released held key and revoked connection");
            // A separate explicit Pair; this time the authenticated keyboard ends the virtual cable.
            let again = find(&mut c, keyboard, 30)?;
            if again != id {
                return Err("wrong test keyboard");
            }
            pair(&mut c, again, 30)?;
            seat_state(seat, 2, 4)?;
            seat_state(seat, 2, 0)?;
            if flags(&mut c, id)? != 0 {
                return Err("virtual cable unplug did not forget");
            }
            power(&mut c, false, 30)?;
            power(&mut c, true, 30)?;
            if flags(&mut c, id)? != 0 || c.connect(id, d()).is_ok() {
                return Err("revoked association restored");
            }
            println!("virtual cable unplug released input and removed the stored bond");
            power(&mut c, false, 30)?;
            return Ok(());
        }
        if now & flag::PAIRED == 0 {
            return Err("forgotten across the power cycle");
        }
        if seconds() - start > back_s {
            return Err("did not come back");
        }
        pause(500);
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bluetooth-pair-check bootstrap");
    let _ = sys::close(boot);
    match run(&b) {
        Ok(()) => {
            println!("PASS");
            0
        }
        Err(step) => {
            println!("FAIL at {step}");
            1
        }
    }
}
