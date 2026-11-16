//! Exercises a `wifi/control` service through a broker view: describe, scan,
//! save, list, join, status, disconnect, forget and radio off/on. Exit 0 if
//! every step behaves. Bootstrap: `view`, a broker view with `wifi/control:wifi`;
//! `%mode=read` only describes, scans, reads status and lists, and `%mode=cycle`
//! turns the radio off and on and times the reconnect (both for real hardware).
//! `%mode=power` repeats that three times with 70 s connected and 70 s off, so
//! the SMC's 30 s power means cover each state; it logs when each state starts.
//! `%mode=soak` runs `%minutes` (30) and turns the radio off for 20 s every
//! 5 minutes, logging each rejoin time; it fails if any rejoin takes over 60 s.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle, println, protocol::{directory, schema}, sys};
use oscar_wifi_control::{Link, Radio, Readiness, ScanRequest, Security, client::{Client, SERVICE}, wire::NetworkRequest};
dross_rt::main!(main);

fn run(b: &Bootstrap) -> Result<(), &'static str> {
    let view = b.handle("view").ok_or("no view")?;
    // SAFETY: the bootstrap's handle, used only here.
    let mut broker = directory::Client::new(unsafe { OwnedHandle::from_raw(view) });
    let d = || Deadline::from_now(Duration::from_secs(20));
    let connection = (0..300)
        .find_map(|_| match broker.connect(SERVICE, schema::PROTOCOL_WIFI_CONTROL, directory::ENDPOINT_RIGHTS, d()) {
            Ok(c) => Some(c),
            Err(_) => {
                dross_rt::thread::sleep(Duration::from_millis(200));
                None
            }
        })
        .ok_or("connect")?;
    let mut c = Client::new(connection.endpoint);
    let mut desc = c.describe(d()).map_err(|_| "describe")?;
    println!("wifi-control-check: backend {:?} {:?}", desc.backend, desc.readiness);
    // An owner that boots its radio's firmware first (the phones' qcom-wland: WLFW to mission mode, 10 to 20 s after
    // boot) answers Unavailable until then; wait for it, up to 90 s.
    let asked = sys::clock();
    while desc.readiness == Readiness::Unavailable && sys::clock() - asked < 90_000_000_000 {
        dross_rt::thread::sleep(Duration::from_millis(500));
        desc = c.describe(d()).map_err(|_| "describe")?;
    }
    if desc.readiness != Readiness::Unavailable && sys::clock() - asked >= 500_000_000 {
        println!("wifi-control-check: backend {:?} after {} ms", desc.readiness, (sys::clock() - asked) / 1_000_000);
    }
    let page = c.scan(ScanRequest { generation: 0, cursor: 0 }, d()).map_err(|_| "scan")?;
    println!("wifi-control-check: scan {} networks", page.entries.len());
    let connected = |c: &mut Client, secs: u64| -> Result<u64, &'static str> {
            let start = sys::clock();
            while sys::clock() - start < secs * 1_000_000_000 {
                if c.status(d()).map_err(|_| "status")?.link == Link::Authorized {
                    return Ok((sys::clock() - start) / 1_000_000);
                }
                dross_rt::thread::sleep(Duration::from_millis(500));
            }
            Err("not connected")
        };
    if b.value("mode") == Some("soak") {
        connected(&mut c, 90)?;
        let start = sys::clock();
        let end = start + b.value_u64("minutes").unwrap_or(30) * 60_000_000_000;
        let mut cycle = 0;
        let mut rejoins = alloc::vec::Vec::new();
        loop {
            let next = start + (cycle + 1) * 300_000_000_000;
            if next + 80_000_000_000 > end {
                break;
            }
            dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(next));
            cycle += 1;
            c.set_radio(false, d()).map_err(|_| "radio off")?;
            println!("wifi-control-check: soak cycle {cycle}: radio off at {} ms", sys::clock() / 1_000_000);
            dross_rt::thread::sleep(Duration::from_secs(20));
            let on = sys::clock();
            c.set_radio(true, Deadline::from_now(Duration::from_secs(30))).map_err(|_| "radio on")?;
            connected(&mut c, 60)?;
            let ms = (sys::clock() - on) / 1_000_000;
            rejoins.push(ms);
            println!("wifi-control-check: soak cycle {cycle}: rejoined {ms} ms after radio on");
        }
        dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(end));
        let s = c.status(d()).map_err(|_| "status")?;
        println!("wifi-control-check: soak done: {cycle} cycles, rejoins {rejoins:?} ms, link {:?} signal {:?}", s.link, s.signal_dbm);
        return if s.link == Link::Authorized { Ok(()) } else { Err("not connected at the end") };
    }
    if b.value("mode") == Some("power") {
        connected(&mut c, 90)?;
        for cycle in 1..=3 {
            println!("wifi-control-check: cycle {cycle} connected idle from {} ms", sys::clock() / 1_000_000);
            dross_rt::thread::sleep(Duration::from_secs(70));
            let off = c.set_radio(false, d()).map_err(|_| "radio off")?;
            if off.radio != Radio::Off {
                return Err("radio off did not take");
            }
            println!("wifi-control-check: cycle {cycle} radio off from {} ms", sys::clock() / 1_000_000);
            dross_rt::thread::sleep(Duration::from_secs(70));
            let on = sys::clock();
            c.set_radio(true, Deadline::from_now(Duration::from_secs(30))).map_err(|_| "radio on")?;
            connected(&mut c, 60)?;
            let s = c.status(d()).map_err(|_| "status")?;
            println!("wifi-control-check: cycle {cycle} radio on at {} ms: reconnected after {} ms, signal {:?}",
                on / 1_000_000, (sys::clock() - on) / 1_000_000, s.signal_dbm);
        }
        return Ok(());
    }
    if b.value("mode") == Some("cycle") {
        // Real hardware: wait for the connection, radio off, radio on, time
        // the automatic reconnect.
        connected(&mut c, 90)?;
        let off = c.set_radio(false, d()).map_err(|_| "radio off")?;
        println!("wifi-control-check: radio off: radio {:?} link {:?}", off.radio, off.link);
        if off.radio != Radio::Off || off.link == Link::Authorized {
            return Err("radio off did not take");
        }
        dross_rt::thread::sleep(Duration::from_secs(3));
        c.set_radio(true, d()).map_err(|_| "radio on")?;
        let ms = connected(&mut c, 60)?;
        let s = c.status(d()).map_err(|_| "status")?;
        println!("wifi-control-check: radio on: reconnected in {ms} ms, signal {:?} frequency {:?}", s.signal_dbm, s.frequency_mhz);
        return Ok(());
    }
    if b.value("mode") == Some("read") {
        // Real hardware: look, don't touch.
        let status = c.status(d()).map_err(|_| "status")?;
        let saved = c.list(d()).map_err(|_| "list")?;
        println!("wifi-control-check: radio {:?} link {:?} signal {:?} frequency {:?}; {} saved networks",
            status.radio, status.link, status.signal_dbm, status.frequency_mhz, saved.len());
        return Ok(());
    }
    let best = page.entries.first().ok_or("no networks")?;
    let secret: &[u8] = if best.security == Security::Open { b"" } else { b"password1" };
    let net = NetworkRequest::new(best.security, best.ssid.as_bytes(), secret).map_err(|_| "request")?;
    let id = c.save(net, d()).map_err(|_| "save")?;
    let list = c.list(d()).map_err(|_| "list")?;
    if !list.iter().any(|n| n.id == id) {
        return Err("saved network not listed");
    }
    let s = c.join(id, d()).map_err(|_| "join")?;
    println!("wifi-control-check: joined, signal {:?}", s.signal_dbm);
    if c.status(d()).map_err(|_| "status")?.link != Link::Authorized {
        return Err("not authorized");
    }
    c.disconnect(d()).map_err(|_| "disconnect")?;
    c.forget(id, d()).map_err(|_| "forget")?;
    if c.set_radio(false, d()).map_err(|_| "radio off")?.radio != Radio::Off {
        return Err("radio still on");
    }
    c.set_radio(true, d()).map_err(|_| "radio on")?;
    Ok(())
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    let _ = sys::close(boot);
    match run(&b) {
        Ok(()) => {
            println!("wifi-control-check: PASS");
            0
        }
        Err(e) => {
            println!("wifi-control-check: FAIL {e}");
            1
        }
    }
}
