//! qcom-wland: the phones' Wi-Fi owner, an init `service`. It brings WLAN to mission mode over WLFW (`wlfw.rs`, a
//! client of the modem service's QRTR endpoint), then runs WCN3990's copy engines and the station (`wcn3990::radio`),
//! serves `wifi/control` on the broker, keeps saved networks in fsd's private `wifi` store and carries frames to netd
//! on OETH.
//!
//! Bootstrap: `resource/qcom-wlan-firmware` (WLAN's rails and MSA assignment), `resource/qcom-wlan-regs` with
//! `%regs-base`, `resource/qcom-wlan-irq` with `%irq` (the first of twelve CE interrupts), `resource/qcom-wlan-dma`
//! with `%dma-group` (qcom.rs grants them); `qrtr` (modemd's endpoint) and `board-data` (the bdwlan bundle);
//! `ethernet` (netd's OETH), `services` (broker admin, for wifi/control), `store` (a broker view with `wifi:files`),
//! and init's `service/stop` and `service/handoff`. Any of the last four may be missing; Wi-Fi then lacks that part
//! only.
//!
//! The copy engines can't be stopped once WMI is up, so a stop leaves the network and hands the next run the DMA
//! domain, every buffer and the radio's state (DRIVER-RESTART.md, section 2); the next run carries on without
//! touching the firmware. A stop before the radio is ready exits with nothing to hand over.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::Handle;
dross_rt::main!(main);

#[cfg(target_arch = "aarch64")]
mod native {
    use alloc::{collections::VecDeque, vec::Vec};
    use dross_abi::vm;
    use dross_rt::{
        Handle,
        bootstrap::Bootstrap,
        deadline::{Deadline, Duration},
        events::Events,
        owned::OwnedHandle,
        pci::{DmaBuffer, DmaSpace},
        println,
        service::{Reader, Service, Writer},
        sys,
    };
    use oscar_ethernet::{Info, Link as OLink, Packet, decode, encode};
    use dross_abi::secure_firmware as sf;
    use oscar_wifi_control::{
        owner::{self, Store},
        server::Server,
        service::{Authority, Controller},
        wire::Request,
    };
    use qcom_wland::{
        backend::{Wlan, target},
        wlfw::{self, Platform, Wlfw},
    };
    use wcn3990::{
        copy_engine::{Arena, Registers},
        radio::{self, Dma, Radio},
        station,
    };

    /// Longest wait between rounds: bounds the control service's latency, which is polled.
    const ROUND_NS: u64 = 50_000_000;
    /// Between automatic join attempts while disconnected.
    const RETRY_NS: u64 = 10_000_000_000;
    /// How long a stop waits for the network to be left before handing over.
    const QUIET_NS: u64 = 2_000_000_000;
    const CE_COUNT: usize = 12;
    /// The WLAN block's CE registers and shadow index registers (snoc::regs), mapped from the granted block.
    const CE_WINDOW: (u32, u32) = (wcn3990::snoc::regs::CE0, 0xd000);
    const SHADOW_WINDOW: (u32, u32) = (0x32000, 0x1000);

    struct Mmio {
        ce: u64,
        shadow: u64,
    }
    impl Mmio {
        fn address(&self, offset: u32) -> Option<u64> {
            let inside = |(base, size): (u32, u32)| (base..base + size).contains(&offset) && offset % 4 == 0;
            if inside(CE_WINDOW) {
                Some(self.ce + u64::from(offset - CE_WINDOW.0))
            } else if inside(SHADOW_WINDOW) {
                Some(self.shadow + u64::from(offset - SHADOW_WINDOW.0))
            } else {
                None
            }
        }
    }
    impl Registers for Mmio {
        fn read(&mut self, offset: u32) -> u32 {
            let Some(at) = self.address(offset) else { return u32::MAX };
            dross_rt::io::device_fence();
            // SAFETY: inside a mapping of the granted WLAN block, aligned.
            let value = unsafe { (at as *const u32).read_volatile() };
            dross_rt::io::device_fence();
            value
        }
        fn write(&mut self, offset: u32, value: u32) {
            let Some(at) = self.address(offset) else { return };
            // Descriptors and buffers in the non-cached arenas are visible before the index.
            dross_rt::io::device_fence();
            // SAFETY: as in `read`.
            unsafe { (at as *mut u32).write_volatile(value) };
            dross_rt::io::device_fence();
        }
    }

    /// One non-cached buffer the device sees.
    struct Buffer(DmaBuffer);
    impl Arena for Buffer {
        fn iova(&self) -> u64 {
            self.0.iova
        }
        fn len(&self) -> usize {
            self.0.len
        }
        fn read(&mut self, offset: usize, out: &mut [u8]) {
            assert!(offset + out.len() <= self.0.len);
            // SAFETY: inside the buffer's mapping.
            unsafe { core::ptr::copy_nonoverlapping((self.0.ptr + offset as u64) as *const u8, out.as_mut_ptr(), out.len()) };
        }
        fn write(&mut self, offset: usize, bytes: &[u8]) {
            assert!(offset + bytes.len() <= self.0.len);
            // SAFETY: as in `read`.
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), (self.0.ptr + offset as u64) as *mut u8, bytes.len()) };
        }
    }

    /// The WLAN domain and every buffer made in it, in order (the handoff's), or a previous run's to hand back.
    struct Space {
        space: DmaSpace,
        made: Vec<(Handle, u64, usize)>,
        replay: VecDeque<DmaBuffer>,
    }
    impl Dma for &mut Space {
        type Buffer = Buffer;
        fn alloc(&mut self, bytes: usize, _device_writes: bool) -> wcn3990::Result<Buffer> {
            let bytes = bytes.next_multiple_of(4096);
            let buffer = match self.replay.pop_front() {
                Some(b) if b.len == bytes => b,
                Some(_) => return Err(wcn3990::Error::Correlation),
                None => self.space.alloc_noncached(bytes).map_err(|_| wcn3990::Error::Busy)?,
            };
            self.made.push((buffer.mem, buffer.iova, buffer.len));
            Ok(Buffer(buffer.view()))
        }
    }

    /// What WLFW needs of the kernel and the image (wlfw::Platform).
    struct Kernel {
        firmware: Handle,
        board: Option<wcn3990::board_data::BoardData<Bundle>>,
    }
    /// The image's bdwlan bundle, mapped read-only.
    struct Bundle(&'static [u8]);
    // SAFETY: a boot module: immutable, mapped read-only for the life of the process.
    unsafe impl wcn3990::wlan_asset::ImmutableSource for Bundle {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        fn read(&self, offset: u64, bytes: &mut [u8]) -> wcn3990::Result<()> {
            let at = usize::try_from(offset).map_err(|_| wcn3990::Error::Range)?;
            bytes.copy_from_slice(self.0.get(at..at + bytes.len()).ok_or(wcn3990::Error::Range)?);
            Ok(())
        }
    }
    impl Platform for Kernel {
        fn assign(&mut self, region: wcn3990::wlfw::MsaRegion) -> bool {
            let secure = u64::from(region.secure);
            sys::secure_firmware(self.firmware, sf::WLAN_ASSIGN, region.base, u64::from(region.size), secure, 0)
                .inspect_err(|e| println!("qcom-wland: MSA {:#x}+{:#x} refused {e:?}", region.base, region.size))
                .is_ok()
        }
        fn power(&mut self) -> bool {
            sys::secure_firmware(self.firmware, sf::WLAN_POWER, 0, 0, 0, 0)
                .inspect_err(|e| println!("qcom-wland: WLAN rails refused {e:?}"))
                .is_ok()
        }
        fn board(&mut self, id: u32) -> Option<Vec<u8>> {
            self.board.as_ref()?.select(id).ok()
        }
    }
    fn board_data(boot: &Bootstrap) -> Option<wcn3990::board_data::BoardData<Bundle>> {
        let module = boot.handle("board-data")?;
        let bytes = sys::mem_size(module).ok()?;
        let at = sys::vm_map(module, 0, bytes, 0, vm::READ).ok()?;
        // SAFETY: the mapping above, read-only and never unmapped.
        let slice = unsafe { core::slice::from_raw_parts(at as *const u8, bytes as usize) };
        wcn3990::board_data::BoardData::verify(Bundle(slice))
            .inspect_err(|e| println!("qcom-wland: board data refused {e:?}"))
            .ok()
    }

    /// WLFW to mission mode over modemd's endpoint, answering wifi/control (Unavailable) meanwhile. True once WLAN is
    /// in mission mode; false on a stop (the caller exits), or keeps serving if WLFW can't start this boot.
    fn mission(boot: &Bootstrap, service: &Service, server: &mut Option<Server>, controller: &mut Controller<Wlan<Mmio, &'static mut Space>>) -> bool {
        let (Some(channel), Some(firmware)) = (boot.handle("qrtr"), boot.handle("resource/qcom-wlan-firmware")) else {
            println!("qcom-wland: no QRTR endpoint or WLAN firmware grant; no Wi-Fi");
            return idle(service, server, controller);
        };
        let mut kernel = Kernel { firmware, board: board_data(boot) };
        let mut wlfw = Wlfw::default();
        let mut message = alloc::vec![0u8; wlfw::MESSAGE_MAX];
        loop {
            let now = sys::clock();
            while let Ok((n, _)) = sys::channel_read(channel, &mut message, &mut [], 0) {
                wlfw.message(&message[..n], now);
            }
            wlfw.poll(&mut kernel, now);
            while let Some(out) = wlfw.take() {
                let _ = sys::channel_write(channel, &out, &[]);
            }
            for line in wlfw.log.drain(..) {
                println!("qcom-wland: {line}");
            }
            if wlfw.ready() {
                return true;
            }
            if wlfw.failed() {
                println!("qcom-wland: WLAN didn't reach mission mode; no Wi-Fi until restart");
                return idle(service, server, controller);
            }
            if let Some(server) = server.as_mut() {
                server.poll(controller);
            }
            if service.stop_requested() {
                return false;
            }
            dross_rt::thread::sleep(Duration::from_millis(5));
        }
    }
    /// No Wi-Fi this run: answer wifi/control (Unavailable) until a stop.
    fn idle(service: &Service, server: &mut Option<Server>, controller: &mut Controller<Wlan<Mmio, &'static mut Space>>) -> bool {
        loop {
            if service.stop_requested() {
                return false;
            }
            if let Some(server) = server.as_mut() {
                server.poll(controller);
            }
            dross_rt::thread::sleep(Duration::from_nanos(ROUND_NS * 4));
        }
    }

    fn handle(b: &Bootstrap, name: &str) -> Option<OwnedHandle> {
        // SAFETY: the bootstrap's handle, used only through this owner.
        b.handle(name).map(|h| unsafe { OwnedHandle::from_raw(h) })
    }

    /// The WLAN block's two windows, once WLFW has it in mission mode (ShouldWait before).
    fn map(regs: Handle, base: u64) -> dross_rt::sys::Result<Mmio> {
        let window = |(offset, size): (u32, u32)| -> dross_rt::sys::Result<u64> {
            let memory = sys::mem_physical(regs, base + u64::from(offset), u64::from(size))?;
            let at = sys::vm_map(memory, 0, u64::from(size), 0, vm::READ | vm::WRITE);
            let _ = sys::close(memory);
            at
        };
        Ok(Mmio { ce: window(CE_WINDOW)?, shadow: window(SHADOW_WINDOW)? })
    }

    /// The twelve CE interrupts on one notification, bit n for CE n.
    struct Interrupts {
        notification: OwnedHandle,
        bindings: Vec<OwnedHandle>,
    }
    fn interrupts(resource: Handle, first: u32, events: &mut Events) -> dross_rt::sys::Result<Interrupts> {
        // SAFETY: a new notification this owner keeps.
        let notification = unsafe { OwnedHandle::from_raw(sys::notify_create()?) };
        let mut bindings = Vec::new();
        for ce in 0..CE_COUNT as u32 {
            let irq = sys::irq_bind(resource, first + ce, notification.as_handle().as_raw(), 1 << ce, 0)?;
            // SAFETY: the binding just returned.
            bindings.push(unsafe { OwnedHandle::from_raw(irq) });
        }
        events.watch(notification.as_handle(), dross_abi::event::PENDING, 1)?;
        Ok(Interrupts { notification, bindings })
    }

    pub fn run(boot: Bootstrap) -> i32 {
        let mut service = Service::from(&boot);
        let resumed = service.start() > 1;
        let (Some(regs), Some(irq), Some(dma)) =
            (boot.handle("resource/qcom-wlan-regs"), boot.handle("resource/qcom-wlan-irq"), boot.handle("resource/qcom-wlan-dma"))
        else {
            println!("qcom-wland: no WLAN grants; no Wi-Fi");
            return 1;
        };
        let (Some(base), Some(first_irq), Some(group)) = (boot.value_u64("regs-base"), boot.value_u64("irq"), boot.value_u64("dma-group")) else {
            println!("qcom-wland: %regs-base, %irq or %dma-group missing; no Wi-Fi");
            return 1;
        };
        let ethernet = handle(&boot, "ethernet");
        let mut store = Store::new(handle(&boot, "store"), resumed);
        let mut server = match handle(&boot, "services").map(|s| Server::register_with(s, resumed)) {
            Some(Ok(server)) => Some(server),
            Some(Err(e)) => {
                println!("qcom-wland: wifi/control not registered: {e:?}");
                None
            }
            None => None,
        };
        let Ok(mut events) = Events::new(4) else { return 1 };
        if let Some(e) = ethernet.as_ref() {
            let _ = events.watch(e.as_handle(), dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED, 2);
        }
        if let Some(stop) = service.stop_channel() {
            // SAFETY: borrowed for the watch only; Service keeps it.
            let _ = events.watch(unsafe { dross_rt::owned::BorrowedHandle::<dross_rt::owned::Untyped>::from_raw(stop) }, dross_abi::event::READABLE, 3);
        }
        let mut controller = Controller::new(Wlan::<Mmio, &'static mut Space>::default());
        // The domain and buffers live for the whole process; the radio borrows them, and a stop reads what was made.
        let space: &'static mut Space;
        let mut saved: Option<Vec<u64>> = None;
        match service.handoff() {
            Some(h) => {
                let mut r = Reader::new(&h);
                let taken = (|| -> Option<(Space, Vec<u64>)> {
                    let words = r.bytes()?.chunks_exact(8).map(|w| u64::from_le_bytes(w.try_into().unwrap())).collect();
                    let domain = r.handle()?;
                    let next = r.u64()?;
                    let mut replay = VecDeque::new();
                    for _ in 0..r.u64()? {
                        let (mem, iova, len) = (r.handle()?, r.u64()?, r.u64()? as usize);
                        replay.push_back(DmaBuffer::adopt(mem, domain, iova, len).ok()?);
                    }
                    let space = DmaSpace::adopt(domain, 4096, next).ok()?;
                    Some((Space { space, made: Vec::new(), replay }, words))
                })();
                let Some((adopted, words)) = taken else {
                    println!("qcom-wland: the previous run's handoff is unreadable; Wi-Fi is unavailable until restart");
                    return 1;
                };
                space = alloc::boxed::Box::leak(alloc::boxed::Box::new(adopted));
                saved = Some(words);
            }
            None => {
                // WLFW first: the kernel refuses the domain and the block until WLAN's rails are on.
                if !mission(&boot, &service, &mut server, &mut controller) {
                    return 0;
                }
                let made = match DmaSpace::platform(dma, group, 4096) {
                    Ok(space) => space,
                    Err(e) => {
                        println!("qcom-wland: WLAN DMA domain refused {e:?}; no Wi-Fi");
                        idle(&service, &mut server, &mut controller);
                        return 0;
                    }
                };
                space = alloc::boxed::Box::leak(alloc::boxed::Box::new(Space { space: made, made: Vec::new(), replay: VecDeque::new() }));
            }
        }
        let mmio = match map(regs, base) {
            Ok(m) => m,
            Err(e) => {
                println!("qcom-wland: WLAN registers refused {e:?}; no Wi-Fi");
                return 1;
            }
        };
        let irqs = match interrupts(irq, first_irq as u32, &mut events) {
            Ok(i) => i,
            Err(e) => {
                println!("qcom-wland: CE interrupts refused {e:?}; no Wi-Fi");
                return 1;
            }
        };
        let mut mac = [0u8; 6];
        let _ = sys::random(&mut mac);
        let space: *mut Space = space;
        // SAFETY: `space` is leaked: the radio is its only user until a stop drops the radio and reads it again.
        let lent: &'static mut Space = unsafe { &mut *space };
        let started = match saved.as_deref() {
            Some(words) => Radio::resume(mmio, lent, words),
            None => Radio::start(mmio, lent, mac),
        };
        match started {
            Ok(radio) => controller.backend_mut().radio = Some(radio),
            Err(e) => {
                println!("qcom-wland: copy engines not started: {e:?}; no Wi-Fi");
                return 1;
            }
        }
        println!("qcom-wland: copy engines {} (run {})", if saved.is_some() { "taken over" } else { "started" }, service.start());
        serve(&mut controller, &mut store, server.as_mut(), ethernet, events, irqs, &service, space)
    }

    #[allow(clippy::too_many_arguments)]
    fn serve(
        controller: &mut Controller<Wlan<Mmio, &'static mut Space>>,
        store: &mut Store,
        mut server: Option<&mut Server>,
        ethernet: Option<OwnedHandle>,
        mut events: Events,
        irqs: Interrupts,
        service: &Service,
        space: *mut Space,
    ) -> i32 {
        let raw = ethernet.as_ref().map(|c| c.as_handle().as_raw());
        let (mut info_sent, mut link_reported) = (false, false);
        let mut store_seen = false;
        let mut last_attempt = 0u64;
        let mut joining_scan = false;
        let mut bytes = alloc::vec![0u8; oscar_ethernet::MAX_PACKET];
        let mut handles = [Handle(0); 4];
        let mut report = sys::clock();
        loop {
            let now = sys::clock();
            let mut busy = false;
            if let Some(server) = server.as_deref_mut() {
                let served = server.poll(controller);
                busy |= served.requests > 0;
                if served.networks_changed {
                    match store.save(controller) {
                        Ok(()) => println!("qcom-wland: saved networks written"),
                        Err(e) => println!("qcom-wland: saved networks not written: {e}"),
                    }
                }
            }
            if service.stop_requested() {
                return stop(controller, service, raw, space);
            }
            // CE interrupts: clear each one's status, unmask, then poll.
            let bits = sys::notify_wait(irqs.notification.as_handle().as_raw(), now).unwrap_or(0);
            let wlan = controller.backend_mut();
            let Some(radio) = wlan.radio.as_mut() else { return 1 };
            for ce in 0..CE_COUNT {
                if bits & (1 << ce) != 0 {
                    radio.interrupt(ce);
                    let _ = sys::irq_ack(irqs.bindings[ce].as_handle().as_raw());
                }
            }
            match radio.poll(now) {
                Ok(moved) => busy |= moved,
                Err(e) => {
                    // The firmware or our view of it broke: say so, and keep the device's memory until reset.
                    println!("qcom-wland: radio stopped: {e:?}; Wi-Fi is unavailable until restart");
                    wlan.radio = None;
                    loop {
                        if let Some(server) = server.as_deref_mut() {
                            server.poll(controller);
                        }
                        if service.stop_requested() {
                            return 0;
                        }
                        dross_rt::thread::sleep(Duration::from_nanos(ROUND_NS * 4));
                    }
                }
            }
            while let Some(line) = radio.take_log() {
                println!("qcom-wland: {line}");
            }
            let mac = radio.mac();
            wlan.follow();
            // A join asked for while the last link was leaving starts once it is down.
            if let Some(id) = wlan.pending
                && wlan.radio.as_ref().is_some_and(|r| r.link().is_none())
            {
                wlan.pending = None;
                let _ = controller.handle(Authority::ManageProfilesAndRadio, Request::Join(id), now);
            }
            // Automatic joining and rejoining: scan, then the strongest saved network heard.
            let wlan = controller.backend_mut();
            let idle = wlan.enabled && !wlan.held && wlan.pending.is_none()
                && wlan.radio.as_ref().is_some_and(|r| r.stage() == radio::Stage::Ready && r.link().is_none());
            if idle && joining_scan && wlan.scanning.is_none() {
                joining_scan = false;
                let results = wlan.radio.as_ref().map(|r| r.scan_results().to_vec()).unwrap_or_default();
                let candidates = owner::candidates(&*controller, |ssid| {
                    results.iter().filter(|s| s.ssid == ssid).map(|s| s.rssi.clamp(-128, 0) as i16).max()
                });
                for id in candidates {
                    let joinable = controller.profiles().any(|(i, p)| i == id && target(&results, p).is_some());
                    if joinable && controller.handle(Authority::ManageProfilesAndRadio, Request::Join(id), now).is_ok() {
                        break;
                    }
                }
            } else if idle && !joining_scan && now - last_attempt > RETRY_NS {
                last_attempt = now;
                if !store_seen {
                    // Networks saved before the store was reachable stay; the store adds the rest once.
                    if let Ok(networks) = store.load() {
                        store_seen = true;
                        if controller.profiles().next().is_none() {
                            owner::provision(controller, &networks);
                            println!("qcom-wland: {} saved networks", networks.len());
                        }
                    }
                }
                if controller.profiles().next().is_some() {
                    let scan = oscar_wifi_control::ScanRequest { generation: 0, cursor: 0 };
                    joining_scan = controller.handle(Authority::ManageProfilesAndRadio, Request::Scan(scan), now).is_ok();
                }
            }
            // OETH: Info once the address is known, link changes, then frames both ways.
            let wlan = controller.backend_mut();
            if let (Some(raw), Some(radio)) = (raw, wlan.radio.as_mut()) {
                if !info_sent && let Some(mac) = mac {
                    let info = encode(Packet::Info(Info { mac, mtu: 1500, link: OLink { up: false, mbps: 0 } })).unwrap();
                    info_sent = sys::channel_write(raw, &info, &[]).is_ok();
                }
                let up = info_sent && radio.link().is_some_and(|(_, l)| l == station::Link::Up);
                if up != link_reported && sys::channel_write(raw, &encode(Packet::Link(OLink { up, mbps: 0 })).unwrap(), &[]).is_ok() {
                    link_reported = up;
                    println!("qcom-wland: OETH link {}", if up { "up" } else { "down" });
                }
                while let Some(frame) = radio.receive() {
                    busy = true;
                    if !up || encode(Packet::Frame(&frame)).map(|p| sys::channel_write(raw, &p, &[])).is_err() {
                        radio.counters.rx_dropped += 1;
                    }
                }
                for _ in 0..32 {
                    let Ok((n, nh)) = sys::channel_read(raw, &mut bytes, &mut handles, 0) else { break };
                    for h in &handles[..nh] {
                        let _ = sys::close(*h);
                    }
                    if let Ok(Packet::Frame(frame)) = decode(&bytes[..n]) {
                        busy = true;
                        radio.send(frame);
                    }
                }
            }
            if now - report > 30_000_000_000 {
                report = now;
                if let Some(c) = wlan.radio.as_ref().map(|r| r.counters) {
                    println!(
                        "qcom-wland: {} rx={} tx={} rx_dropped={} tx_dropped={} interrupts={} htt_errors={}",
                        if link_reported { "connected" } else { "disconnected" },
                        c.rx_frames, c.tx_frames, c.rx_dropped, c.tx_dropped, c.interrupts, c.htt_errors
                    );
                }
            }
            if !busy {
                let _ = events.wait(Deadline::from_now(Duration::from_nanos(ROUND_NS)));
            }
        }
    }

    /// Init's stop: leave the network, wait until the radio is quiet, then hand over the domain, the buffers and the
    /// radio's state, and exit.
    fn stop(controller: &mut Controller<Wlan<Mmio, &'static mut Space>>, service: &Service, raw: Option<Handle>, space: *mut Space) -> i32 {
        println!("qcom-wland: stop requested");
        // netd marks the link down while no run serves it; the next run says Info and Link again.
        if let Some(raw) = raw {
            let _ = sys::channel_write(raw, &encode(Packet::Link(OLink { up: false, mbps: 0 })).unwrap(), &[]);
        }
        let Some(mut radio) = controller.backend_mut().radio.take() else { return 0 };
        let started = sys::clock();
        radio.leave(started);
        while !radio.quiet() && sys::clock() - started < QUIET_NS {
            if radio.poll(sys::clock()).is_err() {
                break;
            }
            dross_rt::thread::sleep(Duration::from_millis(5));
        }
        let saved = match radio.save() {
            Ok(saved) => saved,
            Err(e) => {
                println!("qcom-wland: radio not handed over ({e:?}); Wi-Fi returns after a restart of the phone");
                return 0;
            }
        };
        drop(radio);
        // SAFETY: the radio that borrowed the space is gone.
        let space = unsafe { &mut *space };
        let mut w = Writer::default();
        let state: Vec<u8> = saved.iter().flat_map(|v| v.to_le_bytes()).collect();
        w.bytes(&state).handle(space.space.domain()).u64(space.space.next()).u64(space.made.len() as u64);
        for &(mem, iova, len) in &space.made {
            w.handle(mem).u64(iova).u64(len as u64);
        }
        match service.stopped(&w.bytes, &w.handles) {
            Ok(()) => println!("qcom-wland: handed over ({} buffers)", space.made.len()),
            Err(e) => println!("qcom-wland: handoff refused {e:?}; Wi-Fi returns after a restart of the phone"),
        }
        0
    }
}

#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    let Ok(boot) = dross_rt::bootstrap::Bootstrap::read(handle) else { return 1 };
    native::run(boot)
}

#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    dross_rt::println!("qcom-wland: SDM845 only");
    1
}
