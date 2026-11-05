//! One thread answering many clients, each way it can wait for them: the echo checks they work, and the times compare them.
//! Measured with 20 rounds and 5 repeats: `results/stability/event-wait-20261105/native-load.txt`.
use alloc::vec::Vec;
use dross_abi::event::{self, Event};
use dross_rt::{
    Error,
    deadline::{Deadline, Duration},
    events::Events,
    owned::EventQueue,
    protocol::network::{
        Endpoint, Network, NetworkError, ReadResult, TcpStream, listener_rights as lr, signals,
        stream_rights as sr,
    },
    sys,
};
use super::{Failure, check};
const CLIENTS: usize = 64;
const ROUNDS: usize = 4;
const REPEATS: usize = 1;
const MESSAGE: usize = 64;
/// In a key: this is a reply, not a socket showing it is readable.
const REPLY: u64 = 1 << 32;

/// Reads what's there and writes it back; how many bytes that was.
fn echo(server: &mut TcpStream, deadline: Deadline) -> Result<usize, Failure> {
    match server.read(MESSAGE, deadline) {
        Ok(ReadResult::Data(data)) => send(server, data.bytes(), deadline),
        Ok(ReadResult::Eof) => Err(Failure::Check("load client closed")),
        // Told of a change that a read has already dealt with.
        Err(NetworkError::WouldBlock) => Ok(0),
        Err(e) => Err(e.into()),
    }
}
fn send(server: &mut TcpStream, bytes: &[u8], deadline: Deadline) -> Result<usize, Failure> {
    server.write_all(bytes, deadline)?;
    Ok(bytes.len())
}
/// Every client sends, `serve` answers all of them, and every client checks its answer. The time and the waits of `serve`.
fn rounds(
    clients: &mut [TcpStream],
    deadline: Deadline,
    mut serve: impl FnMut(usize, &mut u64) -> Result<(), Failure>,
) -> Result<(u64, u64), Failure> {
    let (mut spent, mut waits) = (0, 0);
    for round in 0..ROUNDS {
        let message = [round as u8; MESSAGE];
        for client in clients.iter_mut() {
            client.write_all(&message, deadline)?;
        }
        let start = sys::clock();
        serve(CLIENTS * MESSAGE, &mut waits)?;
        spent += sys::clock() - start;
        for client in clients.iter_mut() {
            let mut got = 0;
            while got < MESSAGE {
                match client.read_wait(MESSAGE - got, deadline)? {
                    ReadResult::Data(data) => {
                        check(data.bytes().iter().all(|b| *b == round as u8), "load echo")?;
                        got += data.len();
                    }
                    ReadResult::Eof => return Err(Failure::Check("load server closed")),
                }
            }
        }
    }
    Ok((spent, waits))
}
/// An observer per socket, whose channels a queue waits on. One event at a time, and each read asks for the next.
fn observers(clients: &mut [TcpStream], servers: &mut [TcpStream], deadline: Deadline) -> Result<(u64, u64), Failure> {
    let queue = EventQueue::create(CLIENTS)?;
    let mut watches = Vec::new();
    for (i, server) in servers.iter_mut().enumerate() {
        watches.push(server.observe(signals::READABLE | signals::ERROR | signals::PEER_CLOSED, i as u64, deadline)?);
    }
    let mut registrations = Vec::new();
    for (i, watch) in watches.iter().enumerate() {
        let channel = watch.as_handle().ok_or(Failure::Check("load observer"))?;
        registrations.push(queue.subscribe(channel, event::READABLE, i as u64)?);
    }
    let result = rounds(clients, deadline, |mut bytes, waits| {
        while bytes != 0 {
            *waits += 1;
            let i = queue.wait_until(deadline)?.key as usize;
            watches[i].receive(Deadline::IMMEDIATE)?;
            bytes -= echo(&mut servers[i], deadline)?;
            servers[i].rearm(&mut watches[i], deadline)?;
            registrations[i].rearm()?;
        }
        Ok(())
    })?;
    drop(registrations);
    for (server, watch) in servers.iter_mut().zip(&mut watches) {
        server.cancel(watch, deadline)?;
    }
    Ok(result)
}
fn watched(events: &mut Events, servers: &[TcpStream]) -> Result<Vec<u64>, Failure> {
    let mut ids = Vec::new();
    for (i, server) in servers.iter().enumerate() {
        let channel = server.as_handle().ok_or(Failure::Check("load stream"))?;
        ids.push(events.watch(channel, event::SOCKET_READABLE, i as u64)?);
    }
    Ok(ids)
}
/// What the service publishes: nothing to ask, and all that is ready at once.
fn published(clients: &mut [TcpStream], servers: &mut [TcpStream], deadline: Deadline) -> Result<(u64, u64), Failure> {
    let mut events = Events::new(CLIENTS)?;
    let ids = watched(&mut events, servers)?;
    let result = rounds(clients, deadline, |mut bytes, waits| {
        while bytes != 0 {
            *waits += 1;
            for taken in events.wait(deadline)? {
                bytes -= echo(&mut servers[taken.key as usize], deadline)?;
            }
        }
        Ok(())
    })?;
    for id in ids {
        events.forget(id)?;
    }
    Ok(result)
}
/// As `published`, with every read sent before any reply is waited for, so the service can answer them in one go.
fn completed(clients: &mut [TcpStream], servers: &mut [TcpStream], deadline: Deadline) -> Result<(u64, u64), Failure> {
    let mut events = Events::new(CLIENTS * 2)?;
    let ids = watched(&mut events, servers)?;
    let result = rounds(clients, deadline, |mut bytes, waits| {
        while bytes != 0 {
            *waits += 1;
            let mut batch = [Event::default(); dross_abi::EVENT_BATCH_LIMIT];
            let taken = events.wait(deadline)?;
            batch[..taken.len()].copy_from_slice(taken);
            let count = taken.len();
            for taken in &batch[..count] {
                let i = (taken.key & !REPLY) as usize;
                if taken.key & REPLY == 0 {
                    events.hold(ids[i]);
                    servers[i].read_async(&mut events, MESSAGE, deadline, i as u64 | REPLY)?;
                    continue;
                }
                match servers[i].finish_read(deadline) {
                    Ok(ReadResult::Data(data)) => bytes -= send(&mut servers[i], data.bytes(), deadline)?,
                    Ok(ReadResult::Eof) => return Err(Failure::Check("load client closed")),
                    Err(NetworkError::WouldBlock) => {}
                    Err(e) => return Err(e.into()),
                }
                events.release(ids[i]);
            }
        }
        Ok(())
    })?;
    for id in ids {
        events.forget(id)?;
    }
    Ok(result)
}
pub fn run(connect: &mut Network, listen: &mut Network) -> Result<(), Failure> {
    let deadline = Deadline::from_now(Duration::from_secs(60));
    let mut listener = listen.listen_tcp(Endpoint::v4([127, 0, 0, 1], 0), lr::ALL, sr::ALL, 128, deadline)?;
    let local = listener.info(deadline)?.local.ok_or(Failure::Check("load listener"))?;
    let (mut clients, mut servers) = (Vec::new(), Vec::new());
    for _ in 0..CLIENTS {
        clients.push(connect.connect_tcp(local, sr::ALL, deadline)?);
        servers.push(listener.accept_wait(sr::ALL, deadline)?);
    }
    type Way = fn(&mut [TcpStream], &mut [TcpStream], Deadline) -> Result<(u64, u64), Failure>;
    let ways: [(&str, Way); 3] = [("observers", observers), ("published", published), ("completed", completed)];
    for _ in 0..REPEATS {
        for (name, way) in ways {
            let (spent, waits) = way(&mut clients, &mut servers, deadline)?;
            let echoes = (CLIENTS * ROUNDS) as u64;
            sys::log(&alloc::format!(
                "native-net-test: load {CLIENTS} sockets, {name}: {} ns per echo, {} waits per 100",
                spent / echoes,
                waits * 100 / echoes,
            ));
        }
    }
    check(!matches!(servers[0].read(1, deadline), Err(NetworkError::NotSent(Error::Busy))), "load calls all finished")?;
    Ok(())
}
