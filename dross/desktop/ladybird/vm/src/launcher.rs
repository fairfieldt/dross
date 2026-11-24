//! Ordinary catalog launch through production launcher, resources and windows.
use super::*;
use dross_rt::{Error, Handle, protocol::{directory::{self, Client, ENDPOINT_RIGHTS, Rule, Server},
    filesystem::{Directory, FileError, open_flags}, schema::{PROTOCOL_FILES, PROTOCOL_NETWORK, PROTOCOL_RESOLVER, PROTOCOL_RESOURCES}}, shell_grant};
use std::{collections::VecDeque, sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}}, thread::JoinHandle};

fn soon() -> Deadline { Deadline::from_now(Duration::from_secs(10)) }
fn channel(raw: Handle) -> Channel { unsafe { Channel::from_raw(raw) } }
fn send(channel: &Channel, mut message: Message) {
    let until = sys::after_ms(10_000);
    loop {
        match channel.try_send(message) {
            Ok(()) => return,
            Err(error) if error.error == Error::ShouldWait && sys::clock() < until => message = error.message,
            Err(error) => panic!("launcher fixture send: {:?}", error.error),
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

// Transparent transports preserve every protocol byte and MOVE handle. The
// providers remain the real FSD and Netstack3; this fixture adds only a broker
// namespace containing the launcher's allowed services.
fn drain_closed(from: &Channel, to: &Channel, queue: &mut VecDeque<Message>, mut eof: bool, stop: &AtomicBool) {
    let until = sys::after_ms(10_000);
    while !stop.load(Ordering::Acquire) {
        // A failed send can reveal closure before the final inbound messages
        // have been read. Keep receiving that finite tail as space becomes free.
        if !eof && queue.len() < 8 {
            match from.receive(Deadline::IMMEDIATE) {
                Ok(message) => queue.push_back(message),
                Err(Error::PeerClosed) => eof = true,
                Err(Error::ShouldWait | Error::TimedOut) => {},
                Err(error) => panic!("launcher relay final receive: {error:?}"),
            }
        }
        if let Some(message) = queue.pop_front() {
            match to.try_send(message) {
                Ok(()) => {},
                Err(error) if error.error == Error::ShouldWait => queue.push_front(error.message),
                // Both endpoints closed: there is no recipient for this tail.
                Err(error) if error.error == Error::PeerClosed => return,
                Err(error) => panic!("launcher relay final send: {:?}", error.error),
            }
        }
        if eof && queue.is_empty() { return; }
        assert!(sys::clock() < until, "launcher service relay could not drain final replies");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn relay(left: Channel, right: Channel, stop: Arc<AtomicBool>) {
    let mut queues: [VecDeque<Message>; 2] = Default::default();
    while !stop.load(Ordering::Acquire) {
        for (index, from, to) in [(0, &left, &right), (1, &right, &left)] {
            if queues[index].len() < 8 {
                match from.receive(Deadline::IMMEDIATE) {
                    Ok(message) => queues[index].push_back(message),
                    Err(Error::PeerClosed) => {
                        // Requests destined for the closed side cannot complete.
                        queues[1 - index].clear();
                        drain_closed(from, to, &mut queues[index], true, &stop);
                        return;
                    },
                    Err(Error::ShouldWait | Error::TimedOut) => {},
                    Err(error) => panic!("launcher service relay: {error:?}"),
                }
            }
            if let Some(message) = queues[index].pop_front() {
                match to.try_send(message) {
                    Ok(()) => {},
                    Err(error) if error.error == Error::ShouldWait => queues[index].push_front(error.message),
                    Err(error) if error.error == Error::PeerClosed => {
                        queues[index].clear();
                        drain_closed(to, from, &mut queues[1 - index], false, &stop);
                        return;
                    },
                    Err(error) => panic!("launcher service relay send: {:?}", error.error),
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn check_relay_eof() {
    for reverse_request in [false, true] {
        let (origin, left) = Channel::pair().unwrap();
        let (recipient, right) = Channel::pair().unwrap();
        // Force the final response to wait in the relay rather than relying on
        // scheduling to encounter backpressure at exactly the EOF boundary.
        for _ in 0..dross_rt::abi::CHANNEL_DEPTH {
            right.try_send(Message::try_from_bytes(b"queued").unwrap()).unwrap();
        }
        let memory = image(b"final reply capability");
        let mut final_reply = Message::try_from_bytes(b"final").unwrap();
        final_reply.try_push_handle(memory.try_duplicate(READ_ONLY).unwrap().into_untyped()).unwrap();
        origin.try_send(final_reply).unwrap();
        drop(origin);
        if reverse_request { recipient.try_send(Message::try_from_bytes(b"request after provider EOF").unwrap()).unwrap(); }
        let stop = Arc::new(AtomicBool::new(false));
        let worker = std::thread::spawn(move || relay(left, right, stop));
        std::thread::sleep(std::time::Duration::from_millis(25));
        for _ in 0..dross_rt::abi::CHANNEL_DEPTH {
            let message = recipient.receive(soon()).unwrap();
            assert_eq!(message.bytes(), b"queued"); assert_eq!(message.handle_count(), 0);
        }
        let mut final_reply = recipient.receive(soon()).unwrap();
        assert_eq!(final_reply.bytes(), b"final"); assert_eq!(final_reply.handle_count(), 1);
        let memory = final_reply.take_handle(0).unwrap().try_into_memory().unwrap();
        let mapping = memory.map(0, memory.size().unwrap(), dross_rt::abi::vm::READ).unwrap();
        assert_eq!(unsafe { std::slice::from_raw_parts(mapping.address() as *const u8, 22) }, b"final reply capability");
        assert!(matches!(recipient.receive(soon()), Err(Error::PeerClosed)));
        worker.join().unwrap();
    }
    println!("ladybird-launcher-vm: backpressured final replies and capabilities drained before EOF");
}

fn provider(provider: Handle, source: Handle, name: &'static str, protocol: u32, stop: Arc<AtomicBool>, resolver_live: Arc<AtomicUsize>) {
    let provider = channel(provider);
    let mut files = if protocol == PROTOCOL_FILES { Some(Directory::new(unsafe { OwnedHandle::from_raw(source) }).unwrap()) } else { None };
    let mut services = if protocol == PROTOCOL_FILES { None } else { Some(Client::new(unsafe { OwnedHandle::from_raw(source) })) };
    let mut connections = Vec::new();
    while !stop.load(Ordering::Acquire) {
        let message = match provider.receive(Deadline::from_now(Duration::from_millis(20))) {
            Ok(message) => message,
            Err(Error::ShouldWait | Error::TimedOut) => continue,
            Err(Error::PeerClosed) => break,
            Err(error) => panic!("launcher service provider: {error:?}"),
        };
        let offer = directory::decode_offer(message).unwrap();
        assert_eq!(offer.protocol, protocol);
        let endpoint = if let Some(files) = &mut files {
            files.open_directory_endpoint("", true, soon()).unwrap()
        } else { services.as_mut().unwrap().connect(name, protocol, ENDPOINT_RIGHTS, soon()).unwrap().endpoint };
        let source = endpoint.into_raw();
        let destination = offer.endpoint.into_raw();
        let stopping = stop.clone();
        let live = resolver_live.clone();
        if protocol == PROTOCOL_RESOLVER { live.fetch_add(1, Ordering::AcqRel); }
        connections.push(std::thread::spawn(move || {
            relay(channel(source), channel(destination), stopping);
            if protocol == PROTOCOL_RESOLVER { live.fetch_sub(1, Ordering::AcqRel); }
        }));
        send(&provider, directory::offer_reply(offer.id, 0).unwrap());
    }
    for connection in connections { connection.join().unwrap(); }
}

struct Broker { stop: Arc<AtomicBool>, resolver_live: Arc<AtomicUsize>, workers: Vec<JoinHandle<()>>, services: OwnedHandle, admin: OwnedHandle, check: OwnedHandle }
impl Broker {
    fn new(files: OwnedHandle, network: &mut network::Fixture) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let resolver_live = Arc::new(AtomicUsize::new(0));
        let mut workers = Vec::new();
        let mut providers = Vec::new();
        let mut rules = Vec::new();
        let mut files = Some(files);
        for (name, protocol) in [("files", PROTOCOL_FILES), ("net/connect", PROTOCOL_NETWORK),
            ("net/datagram", PROTOCOL_NETWORK), ("net/resolve", PROTOCOL_RESOLVER)] {
            let (client, server) = Channel::pair().unwrap();
            providers.push((name, protocol, server.into_raw()));
            rules.push(Rule { name: name.into(), protocol, rights: ENDPOINT_RIGHTS });
            let source = if protocol == PROTOCOL_FILES { files.take().unwrap() } else { network.browser_services() }.into_raw();
            let raw = client.into_raw();
            let stopping = stop.clone();
            let live = resolver_live.clone();
            workers.push(std::thread::spawn(move || provider(raw, source, name, protocol, stopping, live)));
        }
        rules.push(Rule { name: "desktop/resources".into(), protocol: PROTOCOL_RESOURCES, rights: ENDPOINT_RIGHTS });
        let (services, view) = Channel::pair().unwrap();
        let (admin, administration) = Channel::pair().unwrap();
        let (check, check_server) = Channel::pair().unwrap();
        let view = view.into_raw();
        let administration = administration.into_raw();
        let check_server = check_server.into_raw();
        let stopping = stop.clone();
        workers.push(std::thread::spawn(move || {
            let mut server = Server::new().unwrap();
            server.add_view(unsafe { OwnedHandle::from_raw(view) }, rules, false).unwrap();
            server.add_view(unsafe { OwnedHandle::from_raw(administration) }, vec![], true).unwrap();
            server.add_view(unsafe { OwnedHandle::from_raw(check_server) }, vec![Rule {
                name: "desktop/resources".into(), protocol: PROTOCOL_RESOURCES, rights: ENDPOINT_RIGHTS,
            }], false).unwrap();
            for (name, protocol, raw) in providers { server.add_provider(name, protocol, ENDPOINT_RIGHTS, unsafe { OwnedHandle::from_raw(raw) }).unwrap(); }
            while !stopping.load(Ordering::Acquire) {
                server.step();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }));
        Self { stop, resolver_live, workers, services: services.into_untyped(), admin: admin.into_untyped(), check: check.into_untyped() }
    }
    fn finish(self) {
        self.stop.store(true, Ordering::Release);
        for worker in self.workers { worker.join().unwrap(); }
    }
}

fn header(files: &[(&str, u64)]) -> (Vec<u8>, u64) {
    let mut bytes = b"DROSSPK1".to_vec();
    bytes.extend_from_slice(&(files.len() as u32).to_le_bytes());
    let mut offset = 12 + files.iter().map(|(name, _)| 20 + name.len() as u64).sum::<u64>();
    for (name, size) in files {
        bytes.extend_from_slice(&(name.len() as u32).to_le_bytes()); bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes()); bytes.extend_from_slice(&size.to_le_bytes()); offset += size;
    }
    (bytes, offset)
}

fn programs(browser: &Memory, grants: &[(&str, Memory)]) -> Memory {
    let chooser = image(include_bytes!(env!("OSCAR_LADYBIRD_CHOOSER")));
    let mut files = vec![("oscar-ladybird".to_owned(), browser)];
    for (grant, memory) in grants {
        if let Some(name) = grant.strip_prefix("ladybird-").and_then(|name| name.strip_suffix("-image")) {
            files.push((format!("oscar-ladybird-{name}"), memory));
        }
    }
    assert_eq!(files.len(), 9, "production launcher needs all eight real helpers");
    files.push(("oscar-file-chooser".into(), &chooser));
    let sizes: Vec<_> = files.iter().map(|(name, memory)| (name.as_str(), memory.size().unwrap())).collect();
    let (header, size) = header(&sizes);
    let memory = unsafe { Memory::from_raw(sys::mem_create(size.next_multiple_of(4096), 0).unwrap()) };
    let mapping = memory.map(0, size.next_multiple_of(4096), dross_rt::abi::vm::READ | dross_rt::abi::vm::WRITE).unwrap();
    let output = mapping.address() as *mut u8;
    unsafe { std::ptr::copy_nonoverlapping(header.as_ptr(), output, header.len()) };
    let mut offset = header.len();
    for ((name, source), (_, size)) in files.iter().zip(&sizes) {
        let input = source.map(0, *size, dross_rt::abi::vm::READ).unwrap();
        unsafe { std::ptr::copy_nonoverlapping(input.address() as *const u8, output.add(offset), *size as usize) };
        offset += *size as usize;
        println!("ladybird-launcher-vm: programs-pack {name} {size} bytes");
    }
    let packed = unsafe { std::slice::from_raw_parts(output, size as usize) };
    let index = oscar_desktop::pack::unpack(packed).unwrap();
    assert_eq!(index.len(), 10);
    assert!(index.iter().all(|(_, bytes)| bytes.starts_with(b"\x7fELF")));
    drop(mapping);
    memory
}

fn resources(roots: &[u8]) -> Memory {
    let original = oscar_desktop::pack::unpack(include_bytes!(env!("OSCAR_LADYBIRD_RESOURCES_PACK"))).unwrap();
    let files: Vec<_> = original.into_iter().map(|(name, bytes)| (name, if name == "ca/roots.pem" { roots } else { bytes })).collect();
    let sizes: Vec<_> = files.iter().map(|(name, bytes)| (*name, bytes.len() as u64)).collect();
    let (mut bytes, _) = header(&sizes);
    for (_, file) in files { bytes.extend_from_slice(file); }
    image(&bytes)
}

fn request(channel: &Channel, id: u64, kind: shell_grant::Kind, argument: &str) {
    request_status(channel, id, kind, argument, 0);
}

fn request_status(channel: &Channel, id: u64, kind: shell_grant::Kind, argument: &str, expected: i32) {
    let request = shell_grant::Request { id, kind, pid: 1, reach: "ladybird".into(), command: "ladybird-vm".into(), argument: argument.into() };
    send(channel, Message::try_from_bytes(&request.encode()).unwrap());
    let reply = channel.receive(Deadline::from_now(Duration::from_secs(30))).unwrap();
    assert_eq!(reply.handle_count(), 0);
    assert_eq!(shell_grant::decode_reply(reply.bytes()), Some((id, expected)), "ordinary launcher request {request:?}");
}

// Inline handlers include Document in their scope chain. Spell window.close()
// explicitly, because bare close() would call document.close() instead.
const CANCEL_PAGE: &str = r#"<!doctype html><title>Picker lifetime</title>
<style>html,body{margin:0;height:100%;background:#26394b}button{position:absolute;left:40px;width:180px;height:50px;border:0}#child{top:40px;background:#bd7134}#retry{top:120px;background:#965ca7}input{display:none}</style>
<script>
let childReady=false, childTimer=false;
function pickerReady(){childReady=true;return window}
function pickerTimed(){childTimer=true;let color=childReady&&childTimer?'#286943':'#d62857';document.documentElement.style.background=color;document.body.style.background=color}
function spawnChild(){let w=window.open('about:blank');w.document.write(`<!doctype html><title>Pending picker</title><style>html,body{margin:0;height:100%;background:#61556e}button{position:absolute;left:40px;top:40px;width:180px;height:50px;border:0;background:#cd9531}input{display:none}</style><body onload="try{if(opener===null){document.body.style.background='#e25141';return}if(typeof opener.pickerReady!=='function'){document.body.style.background='#e2b241';return}if(opener.pickerReady()!==opener){document.body.style.background='#e28641';return}document.body.style.background='#4b2c63'}catch(error){document.body.style.background='#d657a5'}"><button onclick="setTimeout(()=>{document.body.style.background='#25a9b6';try{opener.pickerTimed()}catch(error){document.body.style.background='#dc456f'}finally{window.close()}},5000);document.getElementById('pick').click()">Open file</button><input id=pick type=file>`);w.document.close()}
</script>
<button id=child onclick=spawnChild()>Open tab</button><button id=retry onclick="document.getElementById('pick').click()">Open file</button><input id=pick type=file>"#;

fn cancel_picker(shell: &Channel, launcher: &Process, seat: &Channel, at: u64) {
    request(shell, 6, shell_grant::Kind::Open, "file:///picker-cancel.html");
    wait_color(at, launcher, 0x26394b, 350_000);
    let (x, y) = wait_color(at, launcher, 0xbd7134, 6_000).center();
    click(seat, x, y);
    let until = sys::after_ms(30_000);
    loop {
        for (color, failure) in [(0xe25141, "null opener"), (0xe2b241, "missing opener callback"), (0xe28641, "opener identity changed"), (0xd657a5, "opener callback threw")] {
            assert!(region(at, color).count < 200_000, "script-created child: {failure}");
        }
        if region(at, 0x4b2c63).count >= 350_000 { break; }
        assert!(launcher.wait_until(Deadline::IMMEDIATE).is_err());
        assert!(sys::clock() < until, "script-created child did not verify its opener");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    println!("ladybird-launcher-vm: script-created child verified opener and parent callback");
    let (x, y) = wait_color(at, launcher, 0xcd9531, 6_000).center();
    click(seat, x, y);
    // These pixels belong to the actual native chooser, which has no page
    // content. The child's timer must call the opener and close its own tab
    // without modal input; only that callback can paint the parent green.
    wait_color(at, launcher, oscar_desktop::theme::Theme::PAPER, 60_000);
    wait_color(at, launcher, 0x286943, 350_000);
    let (x, y) = wait_color(at, launcher, 0x965ca7, 6_000).center();
    click(seat, x, y);
    wait_color(at, launcher, oscar_desktop::theme::Theme::PAPER, 60_000);
    key(seat, 41, 0); // Escape dismisses the second, independent chooser.
    wait_color(at, launcher, 0x286943, 350_000);
    request(shell, 7, shell_grant::Kind::Close, "");
    println!("ladybird-launcher-vm: closing a requesting tab canceled its real chooser; reopen and Escape passed");
}

pub fn run(windowd: Channel, browser: &Memory, grants: &[(&str, Memory)], epoch: &str,
    network: &mut network::Fixture, seat: &Channel, at: u64)
{
    check_relay_eof();
    let mut files = dross_host::files(soon()).unwrap();
    match files.create_directory("launcher-files", soon()) { Ok(()) | Err(FileError::Exists) => {}, other => panic!("launcher files: {other:?}") }
    let mut files = files.open_directory("launcher-files", true, soon()).unwrap();
    let html = b"<!doctype html><style>html,body{margin:0;height:100%;background:#4876a3}</style><title>Launcher selected file</title>";
    let mut selected = files.open("selected.html", open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, soon()).unwrap();
    selected.write_all(0, html, soon()).unwrap(); selected.sync(soon()).unwrap(); drop(selected);
    let mut cancel = files.open("picker-cancel.html", open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, soon()).unwrap();
    cancel.write_all(0, CANCEL_PAGE.as_bytes(), soon()).unwrap(); cancel.sync(soon()).unwrap(); drop(cancel);
    let broker = Broker::new(files.open_directory_endpoint("", true, soon()).unwrap(), network);
    let resource_image = image(include_bytes!(env!("OSCAR_LADYBIRD_RESOURCED")));
    let fonts = image(include_bytes!(env!("OSCAR_LADYBIRD_FONTS_PACK")));
    let resources = resources(&network.roots);
    let (stop_resources, stop_service) = Channel::pair().unwrap();
    let mut boot = Message::try_from_bytes(b"program oscar-resourced\n").unwrap();
    grant(&mut boot, "admin", broker.admin.try_duplicate(rights::ALL).unwrap());
    grant(&mut boot, "pack", resources.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "fonts-pack", fonts.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "service/stop", stop_service.into_untyped());
    let resourced = launch::spawn(resource_image.as_handle(), "oscar-resourced", boot, Default::default()).unwrap();
    let mut check = Client::new(broker.check.try_duplicate(rights::ALL).unwrap());
    let ready_by = sys::after_ms(10_000);
    loop {
        if check.connect("desktop/resources", PROTOCOL_RESOURCES, ENDPOINT_RIGHTS, soon()).is_ok() { break; }
        assert!(sys::clock() < ready_by, "production resource service did not register");
        assert!(resourced.wait_until(Deadline::IMMEDIATE).is_err());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    drop(check);
    let launcher_image = image(include_bytes!(env!("OSCAR_LADYBIRD_LAUNCHER")));
    let catalog = image(include_bytes!(env!("OSCAR_LADYBIRD_APPS")));
    let programs = programs(browser, grants);
    let (shell, shell_server) = Channel::pair().unwrap();
    let (stop_launcher, launcher_control) = Channel::pair().unwrap();
    let mut boot = Message::try_from_bytes(format!("program oscar-launcher\nboot-epoch {epoch}\nmax-width 800\nmax-height 600\ngraphics-provider software\n").as_bytes()).unwrap();
    grant(&mut boot, "windowd", windowd.into_untyped());
    grant(&mut boot, "services", broker.services.try_duplicate(rights::ALL).unwrap());
    grant(&mut boot, "programs-pack", programs.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "apps", catalog.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "fonts-pack", fonts.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "shell-grants", shell_server.into_untyped());
    grant(&mut boot, "control", launcher_control.into_untyped());
    let launcher = launch::spawn(launcher_image.as_handle(), "oscar-launcher", boot, Default::default()).unwrap();
    // A selected-file failure happens after service delegation but before the
    // bootstrap MOVE. Every resolver endpoint must close before retry, without
    // relying on handle-slot exhaustion to expose a leak in the launcher.
    let baseline = broker.resolver_live.load(Ordering::Acquire);
    for attempt in 0..3 {
        request_status(&shell, 100 + attempt, shell_grant::Kind::Open,
            "file:///missing-launch-file.html", Error::NotFound as i32);
        let until = sys::after_ms(5_000);
        while broker.resolver_live.load(Ordering::Acquire) != baseline {
            assert!(sys::clock() < until, "failed launcher attempt retained a resolver capability");
            assert!(launcher.wait_until(Deadline::IMMEDIATE).is_err());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    println!("ladybird-launcher-vm: repeated failed selected-file launches released resolver capabilities");
    request(&shell, 1, shell_grant::Kind::Open, &network.url(true));
    wait_color(at, &launcher, 0x123456, 200_000);
    network.verify_requests(true);
    let button = wait_color(at, &launcher, 0xcc4422, 6_000);
    let (x, y) = button.center(); click(seat, x, y);
    wait_color(at, &launcher, 0x22aa55, 200_000);
    request(&shell, 2, shell_grant::Kind::Open, ""); // Activate the existing instance.
    request(&shell, 3, shell_grant::Kind::Close, "");
    println!("ladybird-launcher-vm: catalog, programs-pack, resources, HTTPS, activation and close passed");
    request(&shell, 4, shell_grant::Kind::Open, "file:///selected.html");
    wait_color(at, &launcher, 0x4876a3, 200_000);
    let changed = b"<!doctype html><style>html,body{margin:0;height:100%;background:#5a8b42}</style><title>Launcher reloaded file</title>";
    let mut selected = files.open("selected.html", open_flags::WRITE | open_flags::TRUNCATE, soon()).unwrap();
    selected.write_all(0, changed, soon()).unwrap(); selected.sync(soon()).unwrap(); drop(selected);
    key(seat, 21, 1);
    wait_color(at, &launcher, 0x5a8b42, 200_000);
    request(&shell, 5, shell_grant::Kind::Close, "");
    assert!(files.open_directory(".apps/oscar-ladybird", false, soon()).is_ok());
    cancel_picker(&shell, &launcher, seat, at);
    sys::channel_write(stop_launcher.as_handle().as_raw(), b"stop", &[]).unwrap();
    let reply = stop_launcher.receive(Deadline::from_now(Duration::from_secs(30))).unwrap();
    assert_eq!(reply.bytes(), &0i64.to_le_bytes());
    assert_eq!(launcher.wait_until(soon()).unwrap(), 0);
    sys::channel_write(stop_resources.as_handle().as_raw(), b"halt", &[]).unwrap();
    let reply = stop_resources.receive(soon()).unwrap();
    assert!(reply.bytes().starts_with(b"stopped"));
    assert_eq!(resourced.wait_until(soon()).unwrap(), 0);
    broker.finish();
    println!("ladybird-launcher-vm: ordinary HTTPS and selected-file launch, private profile and cleanup PASS");
}
