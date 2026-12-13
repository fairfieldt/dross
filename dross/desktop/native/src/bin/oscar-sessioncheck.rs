//! Private bounded real-shell witness. The interactive session has no test mode.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../session_diagnostic.rs"]
mod session_diagnostic;
#[path = "../session_spawn.rs"]
mod session_spawn;
use alloc::{collections::VecDeque, string::String, vec, vec::Vec};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    owned::OwnedHandle,
    println, sys,
};
use oscar_desktop::{
    keyboard::ascii_key,
    protocol::{Input, KeyState, MAX_PACKET, Message, Packet},
};
use oscar_desktop_native::session_check::{self as proof, Check};
use session_diagnostic::{Diagnostic, Site, Snapshot};
dross_rt::main!(main);

#[derive(Default)]
struct Queue {
    packets: VecDeque<Vec<u8>>,
    bytes: usize,
}
impl Queue {
    fn push(&mut self, packet: Vec<u8>) -> Result<(), Error> {
        self.bytes = self
            .bytes
            .checked_add(packet.len())
            .filter(|n| *n <= proof::MAX_RELAY)
            .ok_or(Error::NoResources)?;
        self.packets.push_back(packet);
        Ok(())
    }
    fn flush(&mut self, channel: Handle) -> Result<(), Error> {
        while let Some(bytes) = self.packets.front() {
            match sys::channel_write(channel, bytes, &[]) {
                Ok(()) => {
                    self.bytes -= bytes.len();
                    self.packets.pop_front();
                }
                Err(Error::ShouldWait) => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
    fn empty(&self) -> bool {
        self.packets.is_empty()
    }
}
fn read(channel: Handle, bytes: &mut [u8]) -> Result<usize, Error> {
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, count) = sys::channel_read(channel, bytes, &mut handles, 0)?;
    for handle in &handles[..count] {
        let _ = sys::close(*handle);
    }
    if count != 0 || n == 0 {
        Err(Error::InvalidArgs)
    } else {
        Ok(n)
    }
}
fn keys(queue: &mut Queue, bytes: &[u8]) -> Result<(), Error> {
    for &byte in bytes {
        let (usage, shift) = ascii_key(byte).ok_or(Error::InvalidArgs)?;
        let modifiers = if shift { 0x02 } else { 0 };
        for state in [KeyState::Press, KeyState::Release] {
            let input = Input::SeatKey { usage, state, modifiers };
            queue.push(
                Packet::new(0, 0, Message::Input(input))
                    .encode()
                    .map_err(|_| Error::InvalidArgs)?,
            )?;
        }
    }
    Ok(())
}
/// Milliseconds since `start`, for the outcome's step times.
fn since(start: u64) -> u64 {
    sys::clock().saturating_sub(start) / 1_000_000
}
/// The last bytes the shell wrote, printable, with the nonce replaced so the
/// log never holds it. A cut-off nonce at the front is dropped with the first
/// 32 bytes when older output was discarded.
fn shown(tail: &VecDeque<u8>, truncated: bool, nonce: &[u8; 16]) -> String {
    let mut hex = Vec::new();
    for byte in nonce {
        hex.extend_from_slice(alloc::format!("{byte:02x}").as_bytes());
    }
    let bytes: Vec<u8> = tail.iter().copied().collect();
    let mut redacted = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(&hex) {
            redacted.extend_from_slice(b"NONCE");
            i += hex.len();
        } else {
            redacted.push(bytes[i]);
            i += 1;
        }
    }
    let skip = if truncated { hex.len().min(redacted.len()) } else { 0 };
    let mut text = String::new();
    for &byte in &redacted[skip..] {
        match byte {
            b'\r' => text.push_str("\\r"),
            b'\n' => text.push_str("\\n"),
            0x1b => text.push_str("\\e"),
            b'\\' | b'"' => {
                text.push('\\');
                text.push(byte as char);
            }
            0x20..=0x7e => text.push(byte as char),
            _ => text.push_str(&alloc::format!("\\x{byte:02x}")),
        }
    }
    text
}
const TAIL: usize = 256;
fn required(b: &Bootstrap, name: &str) -> Result<Handle, Error> {
    b.handle(name).ok_or(Error::BadHandle)
}
#[derive(Default)]
struct Owner {
    app: Option<Handle>,
    bridge: Option<Handle>,
    seat: Option<Handle>,
    session: Option<Handle>,
    pty: Option<Handle>,
    diagnostic: Diagnostic,
}
fn close(slot: &mut Option<Handle>) -> Result<(), Error> {
    if let Some(handle) = *slot {
        sys::close(handle)?;
        *slot = None;
    }
    Ok(())
}
impl Owner {
    fn cleanup(&mut self) -> Result<(), Error> {
        let deadline = sys::after_ms(proof::CLEANUP_MS);
        // EOF asks the real terminal to close its window and session to stop
        // windowd. Keep its Seat alive until that checked compositor exit;
        // input EOF is an error, not a successful supervisor shutdown.
        let mut failed = close(&mut self.app).is_err();
        failed |= close(&mut self.bridge).is_err();
        for (name, process) in [("session", self.session), ("PTY bridge", self.pty)] {
            if let Some(process) = process {
                match sys::process_wait(process, deadline) {
                    Ok(0) => println!("sessioncheck: {name} exit0 acknowledged"),
                    other => {
                        println!("sessioncheck: {name} cleanup {other:?}");
                        failed = true;
                    }
                }
            }
        }
        if failed {
            return Err(Error::Busy);
        }
        close(&mut self.seat)?;
        // These are process capabilities after confirmed exit, not DMA backing.
        close(&mut self.session)?;
        close(&mut self.pty)?;
        Ok(())
    }
}
// SAFETY: these fresh channel endpoints have one owner until a successful
// Builder.send moves them. The launch transaction disarms every moved owner
// before spawn can reuse its numeric slot, and disarms bootstrap on success.
impl session_spawn::Moved for OwnedHandle {
    fn commit(self) {
        let _ = self.into_raw();
    }
}
struct Launch {
    builder: Option<Builder>,
    image: Handle,
    /// The image's shared toolkit (`toolkit`), lent to the session where the image has one.
    toolkit: Option<Handle>,
    linux: bool,
    trace: session_diagnostic::Launch,
}
impl session_spawn::Launch for Launch {
    type Handle = OwnedHandle;
    type Error = Error;
    fn send(&mut self) -> Result<OwnedHandle, Error> {
        self.trace.last = if self.linux {
            Site::BridgeSend
        } else {
            Site::SessionSend
        };
        let handle = self.builder.take().ok_or(Error::InvalidArgs)?.send()?;
        self.trace.bootstrap = handle.0;
        // SAFETY: Builder returns a fresh uniquely owned bootstrap endpoint.
        Ok(unsafe { OwnedHandle::from_raw(handle) })
    }
    fn spawn(&mut self, bootstrap: &OwnedHandle) -> Result<OwnedHandle, Error> {
        self.trace.last = if self.linux {
            Site::BridgeSpawn
        } else {
            Site::SessionSpawn
        };
        let handle = if self.linux {
            sys::spawn_linux(
                self.image,
                &["unix-terminal-bridge"],
                &[],
                Some(bootstrap.as_handle().as_raw()),
            )?
        } else {
            let boot = Some(bootstrap.as_handle().as_raw());
            match self.toolkit {
                Some(toolkit) => sys::spawn_with_toolkit(self.image, "oscar-session", boot, u64::MAX, None, Some(toolkit))?,
                None => sys::spawn(self.image, "oscar-session", boot, u64::MAX)?,
            }
        };
        self.trace.process = handle.0;
        // SAFETY: successful spawn returns one fresh Process capability.
        Ok(unsafe { OwnedHandle::from_raw(handle) })
    }
}
fn start(b: &Bootstrap, owner: &mut Owner) -> Result<(), Error> {
    owner.diagnostic.at(Site::BridgeChannels, 0);
    let (bridge, bridge_child) = sys::channel_create()?;
    owner.bridge = Some(bridge);
    owner.diagnostic.trace.bridge_peer = bridge.0;
    owner.diagnostic.trace.bridge.child = bridge_child.0;
    // SAFETY: the newly created child endpoint has no other closing owner.
    let bridge_child = unsafe { OwnedHandle::from_raw(bridge_child) };
    let builder = Builder::default()
        .handle("terminal", bridge_child.as_handle().as_raw())
        .value("columns", "87")
        .value("rows", "24");
    owner.diagnostic.at(Site::BridgeImage, 0);
    let image = required(b, "terminal-bridge")?;
    owner.diagnostic.trace.bridge.image = image.0;
    let mut bridge_launch = Launch {
        builder: Some(builder),
        image,
        toolkit: None,
        linux: true,
        trace: owner.diagnostic.trace.bridge,
    };
    let launched = session_spawn::launch(&mut bridge_launch, alloc::vec![bridge_child]);
    owner.diagnostic.trace.bridge = bridge_launch.trace;
    owner
        .diagnostic
        .at(bridge_launch.trace.last, bridge_launch.trace.bootstrap);
    owner.pty = Some(launched?.into_raw());
    owner.diagnostic.at(Site::AppChannels, 0);
    let (app, app_child) = sys::channel_create()?;
    owner.app = Some(app);
    owner.diagnostic.trace.app_peer = app.0;
    owner.diagnostic.trace.session.child = app_child.0;
    // SAFETY: each fresh child endpoint is uniquely owned until send commits.
    let app_child = unsafe { OwnedHandle::from_raw(app_child) };
    owner.diagnostic.at(Site::SeatChannels, 0);
    let (seat, seat_child) = sys::channel_create()?;
    owner.seat = Some(seat);
    owner.diagnostic.trace.seat_writer = seat.0;
    owner.diagnostic.trace.session.second_child = seat_child.0;
    let seat_child = unsafe { OwnedHandle::from_raw(seat_child) };
    owner.diagnostic.at(Site::SessionCapabilities, 0);
    let mut builder = Builder::default()
        .handle("display", required(b, "display")?)
        .handle("scanout", required(b, "scanout")?)
        .handle("input", seat_child.as_handle().as_raw())
        .handle("terminal", app_child.as_handle().as_raw())
        .handle("module/oscar-windowd-gpu", required(b, "windowd-gpu")?)
        .handle("module/oscar-terminal", required(b, "terminal-image")?)
        .value("app", "terminal")
        .value("client-width", "800")
        .value("client-height", "500");
    // The terminal's fonts, as the session passes them on.
    for (name, handle) in &b.handles {
        if name.starts_with("file/") {
            builder = builder.handle(name, *handle);
        }
    }
    for key in [
        "width",
        "height",
        "stride",
        "format",
        "offset",
        "gpu-bus",
        "rotation",
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "VK_DRIVER_FILES",
    ] {
        if let Some(value) = b.value(key) {
            builder = builder.value(key, value);
        }
    }
    let builder = dross_rt::protocol::gpu::connections(b, builder)?;
    owner.diagnostic.at(Site::SessionImage, 0);
    let image = required(b, "session")?;
    owner.diagnostic.trace.session.image = image.0;
    let mut session_launch = Launch {
        builder: Some(builder),
        image,
        toolkit: b.handle("toolkit"),
        linux: false,
        trace: owner.diagnostic.trace.session,
    };
    let launched = session_spawn::launch(&mut session_launch, alloc::vec![app_child, seat_child]);
    owner.diagnostic.trace.session = session_launch.trace;
    owner
        .diagnostic
        .at(session_launch.trace.last, session_launch.trace.bootstrap);
    owner.session = Some(launched?.into_raw());
    Ok(())
}

fn interaction(b: &Bootstrap, owner: &mut Owner) -> Result<(), Error> {
    let diag = &mut owner.diagnostic;
    diag.at(Site::AppEndpoint, 0);
    let app = owner.app.ok_or(Error::BadHandle)?;
    diag.at(Site::BridgeEndpoint, 0);
    let bridge = owner.bridge.ok_or(Error::BadHandle)?;
    diag.at(Site::SeatEndpoint, 0);
    let seat = owner.seat.ok_or(Error::BadHandle)?;
    diag.at(Site::PhysicalEndpoint, 0);
    let physical = required(b, "input")?;
    let mut nonce = [0; 16];
    diag.at(Site::Entropy, 0);
    sys::random(&mut nonce)?;
    let mut check = Check::new(nonce);
    let start = sys::clock();
    let (mut focus_ms, mut command_ms, mut reply_ms) = (None, None, None);
    let mut tail = VecDeque::with_capacity(TAIL);
    let mut truncated = false;
    diag.at(Site::TimerCreate, 0);
    let timer = sys::notify_create()?;
    for (channel, bit, site) in [
        (app, 1, Site::BindApp),
        (bridge, 2, Site::BindBridge),
        (physical, 4, Site::BindPhysical),
    ] {
        diag.at(site, channel.0);
        sys::channel_bind(channel, timer, bit)?;
    }
    let deadline = sys::after_ms(proof::INTERACTION_MS);
    let mut probe_at = 0;
    let mut to_bridge = Queue::default();
    let mut to_app = Queue::default();
    let mut to_seat = Queue::default();
    let mut bytes = vec![0; MAX_PACKET];
    let mut eof = false;
    let (mut physical_packets, mut app_bytes, mut pty_bytes, mut probes, mut commands, mut exits) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    println!("sessioncheck: real session/PTY started; bounded synthetic Enter readiness probe");
    let result = (|| {
        loop {
            if sys::clock() >= deadline {
                diag.at(Site::Deadline, 0);
                return Err(Error::TimedOut);
            }
            for _ in 0..8 {
                diag.at(Site::PhysicalRead, physical.0);
                match read(physical, &mut bytes) {
                    Ok(n) => {
                        physical_packets = physical_packets.saturating_add(1);
                        diag.at(Site::PhysicalDecode, physical.0);
                        if !matches!(
                            Packet::decode(&bytes[..n]),
                            Ok(Packet {
                                message: Message::Input(_)
                                    | Message::SeatReset
                                    | Message::SeatMotion { .. }
                                    | Message::SeatWheel { .. },
                                ..
                            })
                        ) {
                            return Err(Error::InvalidArgs);
                        }
                        diag.at(Site::PhysicalQueue, physical.0);
                        to_seat.push(bytes[..n].to_vec())?;
                    }
                    Err(Error::ShouldWait | Error::TimedOut) => break,
                    Err(error) => return Err(error),
                }
            }
            for _ in 0..8 {
                diag.at(Site::AppRead, app.0);
                match read(app, &mut bytes) {
                    Ok(n) => {
                        app_bytes = app_bytes.saturating_add(n as u64);
                        diag.at(Site::AppCheck, app.0);
                        check.app(&bytes[..n]).map_err(|_| Error::InvalidArgs)?;
                        if check.focused && focus_ms.is_none() {
                            focus_ms = Some(since(start));
                        }
                        if check.command_complete() && command_ms.is_none() {
                            command_ms = Some(since(start));
                        }
                        diag.at(Site::AppQueue, app.0);
                        to_bridge.push(bytes[..n].to_vec())?;
                    }
                    Err(Error::ShouldWait | Error::TimedOut) => break,
                    Err(error) => return Err(error),
                }
            }
            if !eof {
                for _ in 0..8 {
                    diag.at(Site::BridgeRead, bridge.0);
                    match read(bridge, &mut bytes) {
                        Ok(n) => {
                            pty_bytes = pty_bytes.saturating_add(n as u64);
                            diag.at(Site::BridgeCheck, bridge.0);
                            for &byte in &bytes[..n] {
                                if tail.len() == TAIL {
                                    tail.pop_front();
                                    truncated = true;
                                }
                                tail.push_back(byte);
                            }
                            check.pty(&bytes[..n]).map_err(|_| Error::InvalidArgs)?;
                            if check.replied && reply_ms.is_none() {
                                reply_ms = Some(since(start));
                            }
                            diag.at(Site::BridgeQueue, bridge.0);
                            to_app.push(bytes[..n].to_vec())?;
                        }
                        Err(Error::ShouldWait | Error::TimedOut) => break,
                        Err(Error::PeerClosed) => {
                            diag.source = Some(Error::PeerClosed as i64);
                            check.eof().map_err(|_| Error::Busy)?;
                            eof = true;
                            break;
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
            diag.at(Site::BridgeWrite, bridge.0);
            to_bridge.flush(bridge)?;
            diag.at(Site::AppWrite, app.0);
            to_app.flush(app)?;
            if check.focused && !check.command_queued {
                diag.at(Site::ArmCommand, seat.0);
                check.queue_command().map_err(|_| Error::Busy)?;
                diag.at(Site::CommandKeys, seat.0);
                keys(&mut to_seat, check.command())?;
                commands = commands.saturating_add(1);
                println!(
                    "sessioncheck: focused GUI terminal proved by real app input; sole fresh nonce command queued"
                );
            } else if !check.focused && sys::clock() >= probe_at {
                diag.at(Site::ProbeKeys, seat.0);
                keys(&mut to_seat, b"\r")?;
                probes = probes.saturating_add(1);
                probe_at = sys::after_ms(proof::PROBE_MS);
            }
            if check.replied && !check.exit_queued && to_app.empty() {
                diag.at(Site::ArmExit, seat.0);
                check.queue_exit().map_err(|_| Error::Busy)?;
                diag.at(Site::ExitKeys, seat.0);
                keys(&mut to_seat, b"exit\r")?;
                exits = exits.saturating_add(1);
                println!(
                    "sessioncheck: exact fresh nonce/arithmetic reply received from real PTY and forwarded; exit queued through Seat"
                );
            }
            diag.at(Site::SeatWrite, seat.0);
            to_seat.flush(seat)?;
            if eof && to_app.empty() && to_bridge.empty() {
                let _ = sys::close(timer);
                return Ok(());
            }
            diag.at(Site::NotificationWait, timer.0);
            match sys::notify_wait(timer, sys::after_ms(5)) {
                Ok(_) | Err(Error::TimedOut) => {}
                Err(error) => return Err(error),
            }
        }
    })();
    // Times are ms after the first probe: the terminal's first Enter, the
    // last byte of the command reaching the PTY, and the shell's reply.
    println!(
        "sessioncheck: steps focus={focus_ms:?} command={command_ms:?} reply={reply_ms:?} end={} ms",
        since(start)
    );
    if result.is_err() {
        println!(
            "sessioncheck: PTY output tail \"{}\"",
            shown(&tail, truncated, &nonce)
        );
        diag.snapshot = Snapshot {
            physical_packets,
            app_bytes,
            pty_bytes,
            probes,
            commands,
            exits,
            queued_bytes: [to_bridge.bytes, to_app.bytes, to_seat.bytes],
            queued_packets: [
                to_bridge.packets.len(),
                to_app.packets.len(),
                to_seat.packets.len(),
            ],
            focused: check.focused,
            command_queued: check.command_queued,
            command_complete: check.command_complete(),
            replied: check.replied,
            response_forwarded: check.response_forwarded,
            exit_queued: check.exit_queued,
        };
    }
    result
}

fn main(handle: Handle) -> i32 {
    let b = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(_) => return 1,
    };
    let root_close = sys::close(handle);
    let mut owner = Owner::default();
    owner.diagnostic.trace.root_bootstrap = handle.0;
    owner.diagnostic.trace.root_close_status = root_close.err().map_or(0, |e| e as i64);
    owner.diagnostic.trace.physical = b.handle("input").map_or(0, |h| h.0);
    if let Some(pci) = b.handle("pci") {
        owner.diagnostic.trace.unused_pci = pci.0;
        owner.diagnostic.trace.pci_close_status = sys::close(pci).err().map_or(0, |e| e as i64);
    }
    let result = start(&b, &mut owner).and_then(|()| interaction(&b, &mut owner));
    if let Err(error) = result
        && let Some(frame) = owner.diagnostic.fail(error as i64)
    {
        println!(
            "sessioncheck: FIRST_ERROR before cleanup propagated={error:?} source={:?} context={frame:?}",
            Error::from_status(frame.source)
        );
        if frame.site.bridge_transport()
            && let Some(process) = owner.pty
        {
            println!(
                "sessioncheck: bridge-origin process {process:?} pre-cleanup status {:?}",
                sys::process_wait(process, 0)
            );
        }
    }
    let cleanup = owner.cleanup();
    if cleanup.is_err() {
        println!(
            "sessioncheck: uncertain child/display cleanup {cleanup:?}; retaining capabilities until bounded reset"
        );
        let timer = sys::notify_create().expect("retention timer");
        loop {
            let _ = sys::notify_wait(timer, dross_rt::FOREVER);
        }
    }
    match result {
        Ok(()) => {
            println!(
                "sessioncheck: PASS real session, GUI input, fresh shell reply, PTY EOF and checked child/compositor exit; verify firmware-restore completion log"
            );
            0
        }
        Err(error) => {
            println!("sessioncheck: failed {error:?}; child cleanup completed");
            1
        }
    }
}
