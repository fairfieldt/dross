//! Read-only native HTTPS acceptance; never accepts credentials or game commands.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use core::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_http::{Request, Timeouts, native::NativeNetwork};
use oscar_tls::TlsConnector;
static EPOCH: AtomicU64 = AtomicU64::new(0);
fn now() -> Option<u64> {
    let e = EPOCH.load(Ordering::Relaxed);
    (e != 0).then(|| e + sys::clock() / 1_000_000_000)
}
fn roots(memory: Handle) -> Option<Vec<u8>> {
    let size = sys::mem_size(memory).ok()?;
    if size > 1 << 20 {
        return None;
    }
    let address = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: read-only mapping copied before unmapping.
    let bytes =
        unsafe { core::slice::from_raw_parts(address as *const u8, size as usize) }.to_vec();
    let _ = sys::vm_unmap(address, size);
    Some(bytes.into_iter().take_while(|b| *b != 0).collect())
}
dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).unwrap();
    let _ = sys::close(bootstrap);
    EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    let ca = oscar_resources::client::ca_roots(&b).map(|pem| pem.to_vec())
        .or_else(|| roots(b.handle("ca")?)).expect("CA roots");
    let mut c = TlsConnector {
        inner: NativeNetwork::new(b.handle("network"), b.handle("resolver")),
        config: oscar_tls::config(
            &ca,
            now,
        )
        .unwrap(),
        peer: None,
    };
    println!("lichess-probe: native DNS/TCP/TLS public GET starting");
    let result = (|| {
        let mut r = oscar_http::send(
            &mut c,
            "lichess.org:443",
            &Request {
                method: "GET",
                path: "/api/user/lichess",
                headers: &[("Accept", "application/json")],
                body: None,
            },
            Timeouts {
                connect: Duration::from_secs(10),
                read: Duration::from_secs(5),
                write: Duration::from_secs(5),
            },
        )?;
        println!("lichess-probe: verified TLS, HTTP {}", r.status());
        let status = r.status();
        let body = r.read_to_end(128 << 10)?;
        let v: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|_| oscar_http::Error::Protocol("invalid public JSON"))?;
        if status != 200 || v["id"] != "lichess" {
            return Err(oscar_http::Error::Protocol("unexpected public response"));
        }
        Ok::<(), oscar_http::Error>(())
    })();
    match result {
        Ok(()) => {
            println!("lichess-probe: PASS public HTTPS");
            0
        }
        Err(e) => {
            println!("lichess-probe: FAILED {:?}", e);
            1
        }
    }
}
