//! Exercises a `wifi/control` service through a broker view: describe, scan,
//! save, list, join, status, disconnect, forget and radio off/on. Exit 0 if
//! every step behaves. Bootstrap: `view`, a broker view with `wifi/control:wifi`;
//! `%mode=read` only describes, scans, reads status and lists (for real hardware).
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle, println, protocol::{directory, schema}, sys};
use oscar_wifi_control::{Link, Radio, ScanRequest, Security, client::{Client, SERVICE}, wire::NetworkRequest};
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
    let desc = c.describe(d()).map_err(|_| "describe")?;
    println!("wifi-control-check: backend {:?} {:?}", desc.backend, desc.readiness);
    let page = c.scan(ScanRequest { generation: 0, cursor: 0 }, d()).map_err(|_| "scan")?;
    println!("wifi-control-check: scan {} networks", page.entries.len());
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
