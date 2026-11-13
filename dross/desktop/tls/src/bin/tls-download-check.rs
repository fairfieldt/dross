//! Measured HTTPS download through one network service: given a broker view
//! with `net/connect`, a resolver, the `ca` PEM memory and `%epoch`, fetch
//! `%bytes` from speed.cloudflare.com with certificate checks on, and log the
//! time to the response head and the body rate. Retries until the network is
//! up (DHCP) or two minutes pass.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use core::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{self, Deadline},
    protocol::{directory, schema::PROTOCOL_NETWORK},
    sys,
};
use oscar_http::{Request, Timeouts, native::NativeNetwork};
use oscar_tls::TlsConnector;

const HOST: &str = "speed.cloudflare.com:443";

static EPOCH: AtomicU64 = AtomicU64::new(0);
fn now() -> Option<u64> {
    let e = EPOCH.load(Ordering::Relaxed);
    (e != 0).then(|| e + sys::clock() / 1_000_000_000)
}

fn log(text: &str) {
    sys::log(&format!("tls-download: {text}"));
}

fn roots(memory: Handle) -> Option<Vec<u8>> {
    let size = sys::mem_size(memory).ok()?;
    if size > 1 << 20 {
        return None;
    }
    let address = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: read-only mapping copied before unmapping.
    let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, size as usize) }.to_vec();
    let _ = sys::vm_unmap(address, size);
    Some(bytes.into_iter().take_while(|b| *b != 0).collect())
}

fn ms(from: u64, to: u64) -> u64 {
    (to - from) / 1_000_000
}

/// One fetch on a new connection. Returns the body length.
fn fetch(c: &mut TlsConnector<NativeNetwork>, bytes: u64) -> Result<u64, String> {
    let path = format!("/__down?bytes={bytes}");
    let start = sys::clock();
    let mut r = oscar_http::send(
        c,
        HOST,
        &Request { method: "GET", path: &path, headers: &[("User-Agent", "dross-tls-check")], body: None },
        Timeouts { connect: Duration::from_secs(15), read: Duration::from_secs(10), write: Duration::from_secs(10) },
    )
    .map_err(|e| format!("{e:?}"))?;
    let head = sys::clock();
    if r.status() != 200 {
        return Err(format!("HTTP {}", r.status()));
    }
    let mut buffer = alloc::vec![0u8; 64 << 10];
    let mut total = 0u64;
    loop {
        match r.read(&mut buffer).map_err(|e| format!("body after {total} bytes: {e:?}"))? {
            0 => break,
            n => total += n as u64,
        }
    }
    let end = sys::clock();
    let body_ms = ms(head, end).max(1);
    log(&format!(
        "{bytes} requested: HTTP 200, head after {} ms, body {total} bytes in {body_ms} ms = {} kbit/s",
        ms(start, head),
        total * 8 / body_ms
    ));
    if total != bytes {
        return Err(format!("body {total} bytes, wanted {bytes}"));
    }
    Ok(total)
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).unwrap();
    let _ = sys::close(bootstrap);
    EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    let bytes = b.value_u64("bytes").unwrap_or(10_000_000);
    let rounds = b.value_u64("rounds").unwrap_or(3);
    let result = (|| -> Result<(), String> {
        let config = oscar_tls::config(&roots(b.handle("ca").ok_or("no ca")?).ok_or("ca memory")?, now)?;
        let mut directory = directory::Client::new(
            // SAFETY: the bootstrap gave this program the view handle.
            unsafe { dross_rt::owned::OwnedHandle::from_raw(b.handle("view").ok_or("no view")?) },
        );
        // The netd registers with the broker only once its driver says hello.
        let until = sys::clock() + 60_000_000_000;
        let connection = loop {
            match directory.connect("net/connect", PROTOCOL_NETWORK, directory::ENDPOINT_RIGHTS,
                                    Deadline::from_now(deadline::Duration::from_secs(10))) {
                Ok(c) => break c,
                Err(directory::ClientError::Status(_)) if sys::clock() < until => {
                    dross_rt::thread::sleep(deadline::Duration::from_millis(1000));
                }
                Err(e) => return Err(format!("broker {e:?}")),
            }
        };
        let mut c = TlsConnector {
            inner: NativeNetwork::new(Some(connection.endpoint.into_raw()), b.handle("resolver")),
            config,
            peer: None,
        };
        // A small fetch first: DHCP and DNS may still be on their way, and it times the handshake.
        let until = sys::clock() + 120_000_000_000;
        let mut tries = 0;
        loop {
            tries += 1;
            match fetch(&mut c, 1024) {
                Ok(_) => break,
                Err(e) if sys::clock() < until => {
                    if tries % 5 == 1 {
                        log(&format!("attempt {tries}: {e}"));
                    }
                    dross_rt::thread::sleep(deadline::Duration::from_millis(2000));
                }
                Err(e) => return Err(e),
            }
        }
        for _ in 0..rounds {
            fetch(&mut c, bytes)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            log("PASS");
            0
        }
        Err(e) => {
            log(&format!("FAIL {e}"));
            1
        }
    }
}
