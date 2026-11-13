//! Checks tcp6-relay end to end inside one machine: connects to `[::1]:PORT` (`%port`, default 2222), expects an SSH
//! server's version line through the relay, sends its own, and expects the server's key exchange packet back, so bytes
//! have crossed the relay both ways. Exit 0 on success. Bootstrap: `network`, a native/network factory from unix-netd.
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
    protocol::network::{Endpoint, Network, ReadResult, stream_rights as sr},
};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let boot = Bootstrap::read(boot).expect("tcp6-relay-check bootstrap");
    let port = boot.value_u64("port").unwrap_or(2222) as u16;
    let deadline = Deadline::from_now(Duration::from_secs(10));
    let result = (|| {
        let factory = boot.handle("network").ok_or("no network grant")?;
        // SAFETY: this bootstrap handle is ours alone.
        let mut network = Network::new(unsafe { OwnedHandle::from_raw(factory) }).map_err(|_| "network")?;
        let mut loopback = [0; 16];
        loopback[15] = 1;
        let mut stream = network.connect_tcp(Endpoint::v6(loopback, 0, port), sr::ALL, deadline).map_err(|_| "connect")?;
        let mut got = Vec::new();
        while !got.contains(&b'\n') {
            match stream.read_wait(256, deadline).map_err(|_| "read version")? {
                ReadResult::Data(data) => got.extend_from_slice(data.bytes()),
                ReadResult::Eof => return Err("closed before the version line"),
            }
        }
        if !got.starts_with(b"SSH-2.0-") {
            return Err("not an SSH version line");
        }
        stream.write_all(b"SSH-2.0-tcp6-relay-check\r\n", deadline).map_err(|_| "write version")?;
        // The server's KEXINIT follows its version line; 20 bytes after the line is a packet header and more.
        let line = got.iter().position(|&b| b == b'\n').unwrap() + 1;
        while got.len() < line + 20 {
            match stream.read_wait(4096, deadline).map_err(|_| "read key exchange")? {
                ReadResult::Data(data) => got.extend_from_slice(data.bytes()),
                ReadResult::Eof => return Err("closed before key exchange"),
            }
        }
        Ok(line)
    })();
    match result {
        Ok(line) => {
            println!("tcp6-relay-check: PASS [::1]:{port}: {} and key exchange both ways", line);
            0
        }
        Err(why) => {
            println!("tcp6-relay-check: FAIL {why}");
            1
        }
    }
}
