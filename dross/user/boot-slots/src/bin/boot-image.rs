//! boot-image: the booted image's paged files, read from its slot as they are touched (dross_rt::protocol::boot_image,
//! where the protocol and what a pager of it promises are).
//!
//! Bootstrap:
//!   `image`         a block channel to the FAT volume that holds the slots (on the VAIO, filedisk's read-only view of
//!                   D:\dross\boot.img; on vaio-vm, atad's second disk, the same image)
//!   `%slot=`        init's $dross-boot-slot, what stage 1 loaded: `previous` is dross/previous.bin, anything else
//!                   dross/boot.bin
//!   `%readahead=N`  bytes a fault is answered with: the faulting page's aligned N, a power of two from 4096 to the
//!                   pager cluster (1 MiB). Default READAHEAD.
//!   `serve`, `serve2`, ...  its clients' channels, one each
//!
//! At its start it reads the slot file's place on the volume and the archive's headers, never the files themselves.
//! An image with no `paged/` members, or one it can't read, is served as an empty one: every GET is NotFound.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use boot_slots::{block_channel::Channel, image, read_bytes};
use dross_rt::owned::{self, Message, OwnedHandle};
use dross_rt::protocol::boot_image::{FILE_RIGHTS, GET, INFO, LIST, MAX_LIST, MEMBER_PREFIX, Reply, Request};
use dross_rt::protocol::vaio_sleep::{Gate, Op, Status};
use dross_rt::service::{Service, stop_message};
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, deadline::Deadline, println, sys};

// 64 KiB on 32-bit, as boot-update (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);

/// A fault's answer unless `%readahead=` says otherwise.
const READAHEAD: u64 = 64 << 10;
const PAGE: u64 = 4096;
const PAGER_BIT: u64 = 1;
const STOP_BIT: u64 = 2;
/// The serve channels' bits: one each, from this one.
const SERVE_BIT: u32 = 2;
/// How long after the last fault the counts are logged.
const QUIET_NS: u64 = 5_000_000_000;

struct File {
    name: String,
    /// Where its bytes start in the image file, and how many.
    offset: u64,
    size: u64,
    memory: Handle,
}

struct Image {
    channel: Channel,
    runs: Vec<image::Run>,
    files: Vec<File>,
    /// Where the image file starts on the volume, in bytes.
    start: u64,
}

/// Faults answered since the start, for the log.
#[derive(Default)]
struct Counts {
    faults: u64,
    bytes: u64,
    total_ns: u64,
    worst_ns: u64,
    logged: u64,
    last_ns: u64,
}

fn open(boot: &Bootstrap, pager: Handle) -> Result<Image, String> {
    let path = if boot.value("slot") == Some("previous") { boot_slots::PREVIOUS } else { boot_slots::BOOT };
    let mut channel = Channel::open(boot.handle("image").ok_or("no `image` channel")?)?;
    let runs = {
        let fs = boot_slots::open(&mut channel)?;
        let mut file = fs.root_dir().open_file(path).map_err(|e| format!("{path}: {e:?}"))?;
        // Joined into runs as they come: the clusters one by one (36 MiB is 9,000 of 4 KiB) held 256 KiB at once,
        // which stayed in this program's heap.
        let mut failed = None;
        let runs = image::runs(file.extents().map_while(|extent| match extent {
            Ok(extent) => Some((extent.offset, u64::from(extent.size))),
            Err(error) => {
                failed = Some(error);
                None
            }
        }));
        if let Some(error) = failed {
            return Err(format!("{path}'s clusters: {error:?}"));
        }
        runs
    };
    let size = runs.iter().map(|run| run.bytes).sum::<u64>();
    let start = runs.first().map_or(0, |run| run.volume);
    let mut found = image::members(size, MEMBER_PREFIX, |at, header| read_file(&mut channel, &runs, at, header))
        .map_err(|e| format!("{path}'s headers: {e}"))?;
    let mut files = Vec::new();
    for (id, member) in found.drain(..).enumerate() {
        let bytes = member.size.next_multiple_of(PAGE).max(PAGE);
        let memory = sys::mem_create_paged_flags(bytes, pager, id as u64, dross_abi::PAGED_PAGE_REQUESTS)
            .map_err(|e| format!("memory for {}: {e:?}", member.name))?;
        files.push(File { name: member.name, offset: member.offset, size: member.size, memory });
    }
    println!("boot-image: {path}, {} KiB at byte {start} of the volume in {} runs: {} paged files, {} KiB",
        size / 1024, runs.len(), files.len(), files.iter().map(|f| f.size).sum::<u64>() / 1024);
    Ok(Image { channel, runs, files, start })
}

/// `buf.len()` bytes at `at` in the image file.
fn read_file(channel: &mut Channel, runs: &[image::Run], at: u64, buf: &mut [u8]) -> Result<(), String> {
    let pieces = image::locate(runs, at, buf.len() as u64).ok_or("past the image's end")?;
    let mut done = 0;
    for (volume, bytes) in pieces {
        read_bytes(channel, volume, &mut buf[done..done + bytes as usize]).map_err(|e| format!("read: {e}"))?;
        done += bytes as usize;
    }
    Ok(())
}

/// Answers a fault on file `id`: the window around `offset` (or the whole cluster for a request without one).
fn fault(image: &mut Image, id: u64, cluster: u64, offset: Option<u64>, readahead: u64, buf: &mut Vec<u8>) -> Result<u64, String> {
    let file = image.files.get(id as usize).ok_or("no such file")?;
    let (start, length) = match offset {
        Some(offset) => image::window(offset, file.size, readahead),
        None => image::window(cluster * dross_abi::PAGER_CLUSTER, file.size, dross_abi::PAGER_CLUSTER),
    };
    let (offset, memory) = (file.offset, file.memory);
    let content = file.size.saturating_sub(start).min(length);
    buf.clear();
    buf.resize(length as usize, 0);
    // Whole 512-byte blocks: the archive pads each member to them.
    let read = content.next_multiple_of(image::HEADER).min(length) as usize;
    read_file(&mut image.channel, &image.runs, offset + start, &mut buf[..read])?;
    buf[content as usize..].fill(0);
    sys::mem_supply(memory, start, buf).map_err(|e| format!("supply: {e:?}"))?;
    Ok(length)
}

fn answer(image: Option<&Image>, request: &Request) -> (Reply, Option<Handle>) {
    let mut reply = Reply { id: request.id, status: 0, length: 0, names: Vec::new() };
    let files = image.map_or(&[][..], |image| &image.files[..]);
    match request.op {
        GET => match files.iter().find(|file| file.name == request.name) {
            Some(file) => match sys::dup(file.memory, FILE_RIGHTS) {
                Ok(handle) => {
                    reply.length = file.size;
                    return (reply, Some(handle));
                }
                Err(error) => reply.status = error as i32,
            },
            None => reply.status = Error::NotFound as i32,
        },
        LIST => {
            for file in files.iter().filter(|file| file.name.starts_with(request.name.as_str())) {
                if reply.names.len() + file.name.len() + 1 > MAX_LIST {
                    break;
                }
                reply.names.extend_from_slice(file.name.as_bytes());
                reply.names.push(b'\n');
            }
            reply.length = reply.names.len() as u64;
        }
        INFO => reply.length = image.map_or(0, |image| image.start),
        _ => reply.status = Error::InvalidArgs as i32,
    }
    (reply, None)
}

fn serve(image: Option<&Image>, channel: Handle) {
    // SAFETY: a bootstrap channel, which this program holds and never closes.
    let channel = unsafe { owned::BorrowedHandle::<owned::Untyped>::from_raw(channel) };
    while let Ok(mut message) = owned::receive(channel, Deadline::IMMEDIATE) {
        let Some(request) = Request::decode(message.bytes()) else { continue };
        drop(message.take_handle(0));
        let (reply, handle) = answer(image, &request);
        let Ok(mut out) = Message::try_from_bytes(&reply.encode()) else { continue };
        if let Some(handle) = handle {
            // SAFETY: a fresh duplicate, owned by nothing else.
            if out.try_push_handle(unsafe { OwnedHandle::from_raw(handle) }).is_err() {
                continue;
            }
        }
        let _ = owned::try_send(channel, out);
    }
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("boot-image bootstrap");
    let _ = sys::close(handle);
    let service = Service::from(&boot);
    let readahead = boot.value("readahead").and_then(|v| v.parse::<u64>().ok())
        .filter(|v| v.is_power_of_two() && (PAGE..=dross_abi::PAGER_CLUSTER).contains(v)).unwrap_or(READAHEAD);
    let wake = sys::notify_create().expect("boot-image notify");
    let (pager, requests) = sys::channel_create().expect("boot-image pager channel");
    let _ = sys::channel_bind(requests, wake, PAGER_BIT);
    let mut image = match open(&boot, pager) {
        Ok(image) => Some(image),
        Err(why) => {
            println!("boot-image: serving no files: {why}");
            None
        }
    };
    let stop = service.stop_channel();
    if let Some(stop) = stop {
        let _ = sys::channel_bind(stop, wake, STOP_BIT);
    }
    let serving: Vec<Handle> = boot.handles.iter().filter(|(name, _)| name.starts_with("serve")).map(|(_, h)| *h).collect();
    for (i, &channel) in serving.iter().enumerate() {
        let _ = sys::channel_bind(channel, wake, 1 << (SERVE_BIT as usize + i).min(63));
    }
    println!("boot-image: {} clients; a fault reads {} KiB", serving.len(), readahead / 1024);
    let mut counts = Counts::default();
    let mut buf = vec![];
    let owner = boot.handle("s3-owner");
    if let Some(ch) = owner { sys::channel_bind(ch, wake, 1).expect("boot-image S3 notification"); }
    let mut gate = Gate::default();
    let mut request = [0u8; 24];
    loop {
        if let Some(ch) = owner {
            if let Err(e) = gate.poll(ch, |req| {
                let Some(img) = image.as_mut() else { return Status::Refused };
                if img.files.is_empty() { return Status::Refused; }
                match req.op {
                    Op::Check | Op::Park => Status::Done, // between faults, no lower request outstanding
                    Op::Wake | Op::Cancel => {
                        // boot-update can rename the running slot. Re-read its archive
                        // at the retained runs, never substitute a newly installed image.
                        let runs = &img.runs;
                        let size = runs.iter().map(|r| r.bytes).sum();
                        let found = image::members(size, MEMBER_PREFIX, |at, h| read_file(&mut img.channel, runs, at, h));
                        if found.is_ok_and(|m| m.len() == img.files.len() && m.iter().zip(&img.files).all(|(m,f)|
                            (m.name.as_str(), m.offset, m.size) == (f.name.as_str(), f.offset, f.size))) {
                            Status::Done
                        } else { Status::Uncertain }
                    }
                }
            }) { println!("boot-image: S3 control: {e:?}"); }
            if gate.parked() {
                let _ = sys::notify_wait(wake, FOREVER);
                continue;
            }
        }
        if stop.is_some_and(stop_message) {
            break;
        }
        // Faults first: a program is stopped on each.
        let mut busy = false;
        while let Ok((n, _)) = sys::channel_read(requests, &mut request, &mut [], 0) {
            busy = true;
            let word = |i: usize| u64::from_le_bytes(request[i * 8..i * 8 + 8].try_into().unwrap());
            let (id, cluster, offset) = (word(0), word(1), (n == 24).then(|| word(2)));
            let began = sys::clock();
            let result = match image.as_mut() {
                Some(image) => fault(image, id, cluster, offset, readahead, &mut buf),
                None => Err(String::from("no image")),
            };
            let took = sys::clock().saturating_sub(began);
            match result {
                Ok(bytes) => {
                    counts.faults += 1;
                    counts.bytes += bytes;
                    counts.total_ns += took;
                    counts.worst_ns = counts.worst_ns.max(took);
                }
                Err(why) => {
                    println!("boot-image: a fault on file {id}, cluster {cluster}: {why}");
                    if let Some(file) = image.as_ref().and_then(|image| image.files.get(id as usize)) {
                        let _ = sys::mem_supply_failed(file.memory, cluster * dross_abi::PAGER_CLUSTER);
                    }
                }
            }
            counts.last_ns = sys::clock();
        }
        // A large answer's buffer goes back once the faults stop.
        if buf.capacity() > 64 << 10 {
            buf = vec![];
        }
        for &channel in &serving {
            serve(image.as_ref(), channel);
        }
        if busy {
            continue;
        }
        let quiet = counts.faults != counts.logged && sys::clock().saturating_sub(counts.last_ns) >= QUIET_NS;
        if quiet {
            counts.logged = counts.faults;
            println!("boot-image: {} faults, {} KiB read, {} us each on average, the slowest {} us ({} KiB a fault)",
                counts.faults, counts.bytes / 1024, counts.total_ns / counts.faults.max(1) / 1000,
                counts.worst_ns / 1000, readahead / 1024);
        }
        let deadline = if counts.faults != counts.logged { counts.last_ns + QUIET_NS } else { FOREVER };
        let _ = sys::notify_wait(wake, deadline);
    }
    println!("boot-image: stopping; the files' memory goes with it");
    0
}
