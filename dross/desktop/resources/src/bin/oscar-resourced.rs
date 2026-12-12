//! oscar-resourced: the read-only resource service (oscar_resources), run by init as a service.
//!
//! Bootstrap: `admin`, the broker's admin connection it registers `desktop/resources` on; `pack`, the image's resources
//! pack (desktop/tools/desktop_graph.py `resources_pack`: the CA roots, Scrawl's word list), and the image's fonts as
//! `fonts-pack` or one by one as `file/NAME`, served as `fonts/NAME`. The first time a file is asked for it gets a
//! memory of its own, and every program after that gets a read-only handle to the same memory: the pack's own pages
//! where the file starts on a page of it (a pack built page-aligned, desktop_graph.pack's `align`), or else a copy.
//! With `boot-image` (dross_rt::protocol::boot_image), the fonts the image carries paged are served too, as boot-image's
//! memory, which is read from the disk as it is touched; a font in both is the pack's. They are served from when
//! boot-image answers, a moment after this starts serving: a program that lists the fonts before then (the Terminal,
//! started with the session) gets the pack's, which are what the desktop draws with.
//!
//! Restarted, it registers again; its clients connect again through their views (oscar_resources::client).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    println,
    protocol::{boot_image, directory, schema},
    sys,
};
use dross_abi::rights;
use oscar_resources::{GET, LIST, MAX_LIST, Reply, Request, SERVICE};

// Its main thread reached at most 1.7 KiB of stack on the VAIO (the memory census, 2026-12-12): 32 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 32 << 10);

const MAX_CLIENTS: usize = 60;
const PROVIDER_BIT: u64 = 0;
const STOP_BIT: u64 = 1;
const CLIENT_BITS: u64 = 2;
/// boot-image's answer to the LIST of its fonts: past every client's bit (CLIENT_BITS + MAX_CLIENTS).
const IMAGE_BIT: u64 = 62;
/// What a program may do with a file it is given: read and map it, and hand it on.
const FILE_RIGHTS: u32 = rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE;

/// Where a file's bytes are: a part of a mapped pack (the pack and where in it, for a pack), or a memory of its own.
enum Source {
    Bytes(&'static [u8], Option<(Handle, u64)>),
    Memory(Handle, u64),
    /// boot-image's, asked for the first time it is wanted.
    Paged,
}

struct File {
    name: String,
    source: Source,
}

struct Resourced {
    files: Vec<File>,
    image: Option<boot_image::Client>,
    /// The id of the LIST boot-image hasn't answered yet.
    listing: Option<u64>,
    provider: Option<OwnedHandle>,
    clients: Vec<OwnedHandle>,
    notify: Handle,
}

/// A memory's bytes, mapped read-only for the life of the service.
fn mapped(memory: Handle) -> Option<&'static [u8]> {
    let size = sys::mem_size(memory).ok()?;
    if size == 0 {
        return Some(&[]);
    }
    let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: mapped just now, read-only, never unmapped.
    Some(unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) })
}

impl Resourced {
    /// The files of a pack, under `prefix`.
    fn add_pack(&mut self, memory: Handle, prefix: &str, what: &str) {
        let Some(bytes) = mapped(memory) else {
            println!("resourced: {what} can't be mapped");
            return;
        };
        let Some(files) = oscar_desktop::pack::unpack(bytes) else {
            println!("resourced: {what} is not a pack");
            return;
        };
        for (name, data) in files {
            let offset = (data.as_ptr() as usize - bytes.as_ptr() as usize) as u64;
            self.files.push(File { name: format!("{prefix}{name}"), source: Source::Bytes(data, Some((memory, offset))) });
        }
    }

    /// A read-only handle to `name`, made the first time it's asked for.
    fn get(&mut self, name: &str) -> Result<(Handle, u64), dross_rt::Error> {
        let file = self.files.iter_mut().find(|f| f.name == name).ok_or(dross_rt::Error::NotFound)?;
        if let Source::Paged = file.source {
            let image = self.image.as_mut().ok_or(dross_rt::Error::NotFound)?;
            let (memory, length) = image.get(name, Deadline::from_now(Duration::from_secs(10)))?;
            println!("resourced: shares {name} from boot-image");
            file.source = Source::Memory(memory.into_raw(), length);
        }
        if let Source::Bytes(data, packed) = file.source {
            let size = (data.len() as u64).next_multiple_of(4096).max(4096);
            // The pack's pages, where the file starts on one of an immutable pack (a boot module): no handle anywhere
            // can change them, as none can change a copy handed out. The pack's size is whole pages, so the file's
            // last page is the pack's too.
            let slice = packed.filter(|&(pack, offset)| {
                offset % 4096 == 0 && sys::mem_immutable(pack) && sys::mem_size(pack).is_ok_and(|whole| offset + size <= whole)
            }).and_then(|(pack, offset)| sys::mem_slice(pack, offset, size).ok());
            let memory = match slice {
                Some(memory) => {
                    println!("resourced: shares {name} from its pack");
                    memory
                }
                None => {
                    let memory = sys::mem_create(size, 0)?;
                    let at = match sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ | dross_abi::vm::WRITE) {
                        Ok(at) => at,
                        Err(error) => {
                            let _ = sys::close(memory);
                            return Err(error);
                        }
                    };
                    // SAFETY: a fresh writable mapping of `size` >= data.len() bytes.
                    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), at as *mut u8, data.len()) };
                    let _ = sys::vm_unmap(at, size);
                    println!("resourced: shares {name}");
                    memory
                }
            };
            file.source = Source::Memory(memory, data.len() as u64);
        }
        let Source::Memory(memory, length) = file.source else { unreachable!() };
        Ok((sys::dup(memory, FILE_RIGHTS)?, length))
    }

    fn list(&self, prefix: &str) -> Vec<u8> {
        let mut names = Vec::new();
        for file in self.files.iter().filter(|f| f.name.starts_with(prefix)) {
            if names.len() + file.name.len() + 1 > MAX_LIST {
                break;
            }
            names.extend_from_slice(file.name.as_bytes());
            names.push(b'\n');
        }
        names
    }

    /// boot-image's fonts, once its answer to the LIST has come: served from then on, as Paged.
    fn paged(&mut self) {
        let (Some(id), Some(image)) = (self.listing, self.image.as_mut()) else { return };
        let Some(answer) = image.list_answer(id) else { return };
        self.listing = None;
        match answer {
            Ok(names) => {
                let before = self.files.len();
                for name in names {
                    if !self.files.iter().any(|f| f.name == name) {
                        self.files.push(File { name, source: Source::Paged });
                    }
                }
                println!("resourced: {} fonts from boot-image", self.files.len() - before);
            }
            Err(error) => println!("resourced: boot-image lists no fonts: {error:?}"),
        }
    }

    fn accept(&mut self) {
        let Some(provider) = &self.provider else { return };
        while let Ok(message) = owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let room = self.clients.len() < MAX_CLIENTS;
            if room {
                self.clients.push(offer.endpoint);
            }
            if let Ok(reply) = directory::offer_reply(offer.id, if room { 0 } else { schema::STATUS_UNAVAILABLE }) {
                let _ = owned::try_send(provider.as_handle(), reply);
            }
        }
        self.bind();
    }

    fn bind(&self) {
        for (i, client) in self.clients.iter().enumerate() {
            let _ = sys::channel_bind(client.as_handle().as_raw(), self.notify, 1 << (CLIENT_BITS + i as u64));
        }
    }

    fn serve(&mut self) {
        let mut bytes = alloc::vec![0u8; 512];
        let mut handles = [Handle(0); 4];
        let mut gone = Vec::new();
        for i in 0..self.clients.len() {
            let raw = self.clients[i].as_handle().as_raw();
            loop {
                match sys::channel_read(raw, &mut bytes, &mut handles, 0) {
                    Ok((n, nh)) => {
                        for handle in &handles[..nh] {
                            let _ = sys::close(*handle);
                        }
                        let Some(request) = Request::decode(&bytes[..n]) else {
                            let _ = sys::channel_write(raw, &Reply { id: 0, status: dross_rt::Error::InvalidArgs as i32, length: 0, names: Vec::new() }.encode(), &[]);
                            continue;
                        };
                        let sent = match request.op {
                            GET => match self.get(&request.name) {
                                Ok((memory, length)) => {
                                    let reply = Reply { id: request.id, status: 0, length, names: Vec::new() }.encode();
                                    let sent = sys::channel_write(raw, &reply, &[memory]);
                                    if sent.is_err() {
                                        let _ = sys::close(memory);
                                    }
                                    sent
                                }
                                Err(error) => sys::channel_write(raw, &Reply { id: request.id, status: error as i32, length: 0, names: Vec::new() }.encode(), &[]),
                            },
                            LIST => {
                                let names = self.list(&request.name);
                                sys::channel_write(raw, &Reply { id: request.id, status: 0, length: names.len() as u64, names }.encode(), &[])
                            }
                            _ => Ok(()),
                        };
                        if sent.is_err() {
                            gone.push(i);
                            break;
                        }
                    }
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                    Err(_) => {
                        gone.push(i);
                        break;
                    }
                }
            }
        }
        for i in gone.into_iter().rev() {
            self.clients.remove(i);
        }
        self.bind();
    }
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("resourced bootstrap");
    let _ = sys::close(bootstrap);
    let mut run = dross_rt::service::Service::from(&b);
    let resumed = run.start() > 1;
    let _ = run.handoff();
    let notify = sys::notify_create().expect("notification");
    let mut d = Resourced { files: Vec::new(), image: None, listing: None, provider: None, clients: Vec::new(), notify };
    if let Some(pack) = b.handle("pack") {
        d.add_pack(pack, "", "pack");
    }
    if let Some(fonts) = b.handle("fonts-pack") {
        d.add_pack(fonts, "fonts/", "fonts-pack");
    }
    if let Some(channel) = b.handle("boot-image") {
        // SAFETY: a bootstrap handle, which only this uses.
        let mut image = boot_image::Client::new(unsafe { OwnedHandle::from_raw(channel) });
        // Asked now and taken when it comes (`paged`): boot-image answers once it has read the image's index, after
        // the disk's driver and filedisk are up, and the programs that start before then (the Terminal, the tray)
        // draw with the fonts in the pack.
        match image.list_ask("fonts/") {
            Ok(id) => {
                let _ = sys::channel_bind(image.handle(), notify, 1 << IMAGE_BIT);
                d.listing = Some(id);
            }
            Err(error) => println!("resourced: boot-image lists no fonts: {error:?}"),
        }
        d.image = Some(image);
    }
    for (name, handle) in &b.handles {
        if let Some(font) = name.strip_prefix("file/")
            && let Some(bytes) = mapped(*handle)
        {
            d.files.push(File { name: format!("fonts/{font}"), source: Source::Bytes(bytes, None) });
        }
    }
    if let Some(admin) = b.handle("admin") {
        // SAFETY: a bootstrap handle, which only this uses.
        let admin = unsafe { OwnedHandle::from_raw(admin) };
        let mut admin = if resumed { directory::Client::resumed(admin) } else { directory::Client::new(admin) };
        if let Ok((ours, theirs)) = Channel::pair() {
            let until = Deadline::from_now(Duration::from_secs(10));
            match admin.register(SERVICE, schema::PROTOCOL_RESOURCES, directory::ENDPOINT_RIGHTS, theirs.into_untyped(), until) {
                Ok(_) => {
                    let ours = ours.into_untyped();
                    let _ = sys::channel_bind(ours.as_handle().as_raw(), notify, 1 << PROVIDER_BIT);
                    d.provider = Some(ours);
                }
                Err(error) => println!("resourced: the broker refused {SERVICE}: {error:?}"),
            }
        }
        // The admin connection stays open for as long as the service exists.
        core::mem::forget(admin);
    }
    if let Some(stop) = run.stop_channel() {
        let _ = sys::channel_bind(stop, notify, 1 << STOP_BIT);
    }
    println!(
        "resourced: serving {} files{}",
        d.files.len(),
        if resumed { format!(", run {}", run.start()) } else { String::new() }
    );
    loop {
        if run.stop_requested() {
            let _ = run.stopped(&[], &[]);
            return 0;
        }
        d.paged();
        d.accept();
        d.serve();
        let _ = sys::notify_wait(notify, u64::MAX);
    }
}
