//! Reads a delegated file and sends its contents over TCP before and after init restarts fsd.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, string::String};
use dross_rt::{
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{
        filesystem::{open_flags, Directory},
        network::{stream_rights, Endpoint, Network, ReadResult},
    },
    println, sys, Handle,
};

dross_rt::main!(main);

const MARKER: &[u8] = b"file from Oscar\n";

fn check(files: &mut Directory, network: &mut Network, target: Endpoint) -> Result<(), String> {
    let deadline = Deadline::from_now(Duration::from_secs(10));
    let mut file = files.open("marker", open_flags::READ, deadline)
        .map_err(|error| format!("opening marker: {error:?}"))?;
    let bytes = file.read_to_end(256, deadline).map_err(|error| format!("reading marker: {error:?}"))?;
    if bytes != MARKER {
        return Err("unexpected marker contents".into());
    }
    let mut stream = network.connect_tcp(target, stream_rights::ALL, deadline)
        .map_err(|error| format!("connecting to echo server: {error:?}"))?;
    stream.write_all(&bytes, deadline).map_err(|error| format!("sending marker: {error:?}"))?;
    let mut offset = 0;
    while offset < bytes.len() {
        let part = stream.read_wait(bytes.len() - offset, deadline)
            .map_err(|error| format!("receiving marker: {error:?}"))?;
        let ReadResult::Data(part) = part else { return Err("short echo".into()) };
        if part.bytes().is_empty() || !bytes[offset..].starts_with(part.bytes()) {
            return Err("incorrect echo".into());
        }
        offset += part.bytes().len();
    }
    Ok(())
}

fn run(boot: Handle) -> Result<(), String> {
    let seed = Bootstrap::read(boot).map_err(|error| format!("bootstrap: {error:?}"))?;
    let channel = |name| seed.handle(name).ok_or_else(|| format!("missing {name}"));
    let mut files = Directory::from_bootstrap(&seed, "files").ok_or("missing files view")?;
    if seed.value("prepare") == Some("1") {
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let flags = open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE;
        let mut file = files.open("marker", flags, deadline).map_err(|e| format!("creating marker: {e:?}"))?;
        file.write_all(0, MARKER, deadline).map_err(|e| format!("writing marker: {e:?}"))?;
        file.sync(deadline).map_err(|e| format!("syncing marker: {e:?}"))?;
        return files.sync(deadline).map_err(|e| format!("syncing directory: {e:?}"));
    }
    // SAFETY: the bootstrap transfers this fresh network endpoint to our only client.
    let endpoint = unsafe { OwnedHandle::from_raw(channel("network")?) };
    let mut network = Network::new(endpoint).map_err(|error| format!("network factory: {error:?}"))?;
    let port = seed.value("port").and_then(|p| p.parse().ok()).ok_or("missing echo port")?;
    let target = Endpoint::v4([10, 0, 2, 2], port);
    check(&mut files, &mut network, target)?;
    sys::channel_write(channel("before")?, b"ready", &[]).map_err(|error| format!("before: {error:?}"))?;

    let mut buf = [0; 8];
    let (count, handles) = sys::channel_read(channel("resume")?, &mut buf, &mut [], sys::after_ms(60_000))
        .map_err(|error| format!("waiting for restart: {error:?}"))?;
    if handles != 0 || &buf[..count] != b"resume" {
        return Err("invalid restart notification".into());
    }
    check(&mut files, &mut network, target)?;
    sys::channel_write(channel("after")?, b"ready", &[]).map_err(|error| format!("after: {error:?}"))?;
    Ok(())
}

fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("native-provider-check: {error}");
            1
        }
    }
}
