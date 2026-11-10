//! Read-only connectivity check; no credential and no game action.
use oscar_http::{Request, Timeouts, host::HostNetwork};
use oscar_tls::TlsConnector;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
fn now() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|t| t.as_secs())
}
fn main() {
    let config = oscar_tls::config(include_bytes!("../../webb3/ca/roots.pem"), now).unwrap();
    let mut connector = TlsConnector {
        inner: HostNetwork,
        config,
        peer: None,
    };
    let mut response = oscar_http::send(
        &mut connector,
        "lichess.org:443",
        &Request {
            method: "GET",
            path: "/api/user/lichess",
            headers: &[("Accept", "application/json")],
            body: None,
        },
        Timeouts {
            connect: Duration::from_secs(10),
            read: Duration::from_secs(10),
            write: Duration::from_secs(10),
        },
    )
    .unwrap();
    assert_eq!(response.status(), 200);
    let body = response.read_to_end(128 << 10).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["id"], "lichess");
    println!("Verified TLS and official public user API");
}
