//! Measured HTTPS download through one network service: given a broker view
//! with `net/connect` (or a `network` endpoint), a resolver, the `ca` PEM
//! memory and `%epoch`, fetch `%bytes` from speed.cloudflare.com with
//! certificate checks on, and log the time to the response head and the body
//! rate. Retries until the network is up (DHCP) or two minutes pass.
//! `%rounds=0` downloads until stopped and logs one summary a minute: the soak.
//! `%host` and `%path` fetch `%bytes` from another server instead (the soak
//! uses one that does not rate-limit long runs). `%start` waits until that
//! uptime (s) first: before Wi-Fi is up, the client falls back to IPv6 by
//! wired and the run measures the wrong link (run 27).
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

const HOST: &str = "speed.cloudflare.com";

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

/// Where to fetch from: `host:443` and a path, or speed.cloudflare.com's sized download.
struct Source {
    address: String,
    path: Option<String>,
}

/// One fetch on a new connection. Returns the body length.
fn fetch(c: &mut TlsConnector<NativeNetwork>, source: &Source, bytes: u64) -> Result<u64, String> {
    fetch_quiet(c, source, bytes, false)
}
fn fetch_quiet(c: &mut TlsConnector<NativeNetwork>, source: &Source, bytes: u64, quiet: bool) -> Result<u64, String> {
    let path = source.path.clone().unwrap_or_else(|| format!("/__down?bytes={bytes}"));
    let start = sys::clock();
    let mut r = oscar_http::send(
        c,
        &source.address,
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
    if !quiet {
        log(&format!(
        "{bytes} requested: HTTP 200, head after {} ms, body {total} bytes in {body_ms} ms = {} kbit/s",
        ms(start, head),
        total * 8 / body_ms
        ));
    }
    if total != bytes {
        return Err(format!("body {total} bytes, wanted {bytes}"));
    }
    Ok(total)
}

/// Download forever; once a minute log downloads, failures, bytes and the rate.
fn soak(c: &mut TlsConnector<NativeNetwork>, source: &Source, bytes: u64) -> ! {
    let (mut minute, mut started) = (0u64, sys::clock());
    let (mut ok, mut failed, mut moved, mut busy_ns) = (0u64, 0u64, 0u64, 0u64);
    let mut last_error = String::new();
    loop {
        let t = sys::clock();
        match fetch_quiet(c, source, bytes, true) {
            Ok(n) => {
                ok += 1;
                moved += n;
                busy_ns += sys::clock() - t;
            }
            Err(e) => {
                failed += 1;
                last_error = e;
                dross_rt::thread::sleep(deadline::Duration::from_millis(2000));
            }
        }
        if sys::clock() - started >= 60_000_000_000 {
            minute += 1;
            let rate = if busy_ns == 0 { 0 } else { moved * 8 * 1000 / (busy_ns / 1000).max(1) };
            log(&format!(
                "soak minute {minute} at {} s: {ok} downloads, {failed} failed, {} MB, {rate} kbit/s while downloading{}",
                sys::clock() / 1_000_000_000,
                moved / 1_000_000,
                if failed > 0 { format!("; last error {last_error}") } else { String::new() }
            ));
            (ok, failed, moved, busy_ns, started) = (0, 0, 0, 0, sys::clock());
        }
    }
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).unwrap();
    let _ = sys::close(bootstrap);
    EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    let bytes = b.value_u64("bytes").unwrap_or(10_000_000);
    let rounds = b.value_u64("rounds").unwrap_or(3);
    let source = Source {
        address: format!("{}:443", b.value("host").unwrap_or(HOST)),
        path: b.value("path").map(String::from),
    };
    if let Some(start) = b.value_u64("start") {
        dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(start * 1_000_000_000));
    }
    let result = (|| -> Result<(), String> {
        let config = oscar_tls::config(&roots(b.handle("ca").ok_or("no ca")?).ok_or("ca memory")?, now)?;
        let network = match b.handle("network") {
            Some(network) => network,
            None => {
                let mut directory = directory::Client::new(
                    // SAFETY: the bootstrap gave this program the view handle.
                    unsafe { dross_rt::owned::OwnedHandle::from_raw(b.handle("view").ok_or("no view")?) },
                );
                // The netd registers with the broker only once its driver says hello.
                let until = sys::clock() + 60_000_000_000;
                loop {
                    match directory.connect("net/connect", PROTOCOL_NETWORK, directory::ENDPOINT_RIGHTS,
                                            Deadline::from_now(deadline::Duration::from_secs(10))) {
                        Ok(c) => break c.endpoint.into_raw(),
                        Err(directory::ClientError::Status(_)) if sys::clock() < until => {
                            dross_rt::thread::sleep(deadline::Duration::from_millis(1000));
                        }
                        Err(e) => return Err(format!("broker {e:?}")),
                    }
                }
            }
        };
        let mut c = TlsConnector {
            inner: NativeNetwork::new(Some(network), b.handle("resolver")),
            config,
            peer: None,
        };
        if rounds == 0 {
            soak(&mut c, &source, bytes);
        }
        // A small fetch first: DHCP and DNS may still be on their way, and it times the handshake.
        let until = sys::clock() + 120_000_000_000;
        let mut tries = 0;
        loop {
            tries += 1;
            // A small fetch where the server sizes it; else the first full one.
            let first = if source.path.is_none() { 1024 } else { bytes };
            let at = sys::clock();
            match fetch(&mut c, &source, first) {
                Ok(_) => break,
                Err(e) if sys::clock() < until => {
                    if tries <= 20 {
                        log(&format!("attempt {tries} at {} s took {} ms: {e}", at / 1_000_000_000, ms(at, sys::clock())));
                    }
                    dross_rt::thread::sleep(deadline::Duration::from_millis(2000));
                }
                Err(e) => return Err(e),
            }
        }
        for _ in 0..rounds {
            fetch(&mut c, &source, bytes)?;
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
