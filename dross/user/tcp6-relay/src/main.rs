//! TCP from IPv6 to an IPv4 loopback port, over netd's native network capability. Linux programs reach the network
//! through unixd, which has IPv4 sockets only, so Dropbear on 127.0.0.1:22 can't take a connection to the phone's IPv6
//! link-local address. This listens on `[::]:PORT` (`%port`, default 22) and joins each connection it accepts to a new
//! one to `127.0.0.1:TO` (`%to-port`, default 22), byte for byte, both ways, until either side ends.
//!
//! Bootstrap: `network`, a native/network factory from unix-netd (`@CHANNEL=native/network` on netd's line).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::network::{
        Endpoint, Network, NetworkError, ReadResult, TcpStream, listener_rights as lr, stream_rights as sr,
    },
    sys,
};
dross_rt::main!(main);

/// What one read may take; netd's inline limit.
const CHUNK: usize = 16 * 1024;
const CONNECTIONS: usize = 4;

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}

struct Pair {
    outside: TcpStream,
    inside: TcpStream,
    /// Each direction's source has ended and the other side has been told.
    ended: [bool; 2],
    bytes: [u64; 2],
}

enum Moved {
    Nothing,
    Some,
    Done,
}

/// One read from `from`, written whole to `to`.
fn pump(from: &mut TcpStream, to: &mut TcpStream, ended: &mut bool, bytes: &mut u64) -> Moved {
    if *ended {
        return Moved::Nothing;
    }
    match from.read(CHUNK, soon()) {
        Ok(ReadResult::Data(data)) => match to.write_all(data.bytes(), soon()) {
            Ok(()) => {
                *bytes += data.len() as u64;
                Moved::Some
            }
            Err(_) => Moved::Done,
        },
        Ok(ReadResult::Eof) => {
            *ended = true;
            let _ = to.shutdown_send(soon());
            Moved::Some
        }
        Err(NetworkError::WouldBlock) => Moved::Nothing,
        Err(_) => Moved::Done,
    }
}

fn main(boot: Handle) -> i32 {
    let boot = Bootstrap::read(boot).expect("tcp6-relay bootstrap");
    let port = boot.value_u64("port").unwrap_or(22) as u16;
    let to = boot.value_u64("to-port").unwrap_or(22) as u16;
    let Some(factory) = boot.handle("network") else {
        println!("tcp6-relay: no network grant");
        return 1;
    };
    // SAFETY: this bootstrap handle is ours alone.
    let mut network = match Network::new(unsafe { OwnedHandle::from_raw(factory) }) {
        Ok(network) => network,
        Err(error) => {
            println!("tcp6-relay: network {error:?}");
            return 1;
        }
    };
    let mut listener = match network.listen_tcp(Endpoint::v6([0; 16], 0, port), lr::ALL, sr::ALL, 4, soon()) {
        Ok(listener) => listener,
        Err(error) => {
            println!("tcp6-relay: listen on [::]:{port} {error:?}");
            return 1;
        }
    };
    println!("tcp6-relay: [::]:{port} to 127.0.0.1:{to}");
    let wake = sys::notify_create().expect("tcp6-relay notification");
    let mut pairs: Vec<Pair> = Vec::new();
    let mut accepted = 0u64;
    loop {
        let mut moved = false;
        if pairs.len() < CONNECTIONS {
            match listener.accept(sr::ALL, soon()) {
                Ok(outside) => {
                    accepted += 1;
                    moved = true;
                    match network.connect_tcp(Endpoint::v4([127, 0, 0, 1], to), sr::ALL, soon()) {
                        Ok(inside) => {
                            println!("tcp6-relay: connection {accepted} accepted");
                            pairs.push(Pair { outside, inside, ended: [false; 2], bytes: [0; 2] });
                        }
                        Err(error) => println!("tcp6-relay: connection {accepted}: 127.0.0.1:{to} {error:?}"),
                    }
                }
                Err(NetworkError::WouldBlock) => {}
                Err(error) => {
                    println!("tcp6-relay: accept {error:?}");
                    return 1;
                }
            }
        }
        let mut index = 0;
        while index < pairs.len() {
            let pair = &mut pairs[index];
            let a = pump(&mut pair.outside, &mut pair.inside, &mut pair.ended[0], &mut pair.bytes[0]);
            let b = pump(&mut pair.inside, &mut pair.outside, &mut pair.ended[1], &mut pair.bytes[1]);
            moved |= matches!(a, Moved::Some) || matches!(b, Moved::Some);
            if matches!(a, Moved::Done) || matches!(b, Moved::Done) || pair.ended == [true; 2] {
                let pair = pairs.swap_remove(index);
                println!("tcp6-relay: connection closed after {} bytes in, {} out", pair.bytes[0], pair.bytes[1]);
                continue;
            }
            index += 1;
        }
        if !moved {
            let _ = sys::notify_wait(wake, sys::after_ms(1));
        }
    }
}
