//! qcom-ipad: the OnePlus 6/6T IPA owner, an init `service`.
//!
//! It takes the platform's IPA grants, loads the pinned `ipa_fws` through PAS15, sets the IPA and GSI up
//! (`qcom_ipa::driver`, following Linux's `ipa_probe`/`ipa_config`/`ipa_setup` order), tells the modem service
//! the shared-memory base over its readiness channel (`IPA1`), waits for that service's `UP01`, and then carries IP
//! packets: OIPL v1 from the network side becomes QMAP-framed uplink traffic on the AP->modem endpoint, and the
//! modem's aggregations come back as OIPL packets. One mux, one bearer, IPv4, MTU 1500.
//!
//! Bootstrap (the platform's own grant description, `qcom.rs`/`qcom_ipa.rs`):
//! `resource/qcom-ipa-power` (profile 9), `resource/qcom-ipa-regs`, `resource/qcom-ipa-shared`,
//! `resource/qcom-ipa-gsi` with `qcom-ipa-*-base`/`-size`, `resource/qcom-ipa-dma` with `qcom-ipa-dma-group` and
//! `-granule`, `resource/qcom-ipa-irq-311`/`-432` with their interrupt IDs, `resource/qcom-ipa-firmware`, and the
//! image's pinned `ipa_fws` memory (`ipa-fws`). Two channels: `ipa-init` (to the modem service) and `ip-link` (to the
//! network side).
//!
//! What it does not do: it does not speak QMI (the modem service owns the IPA handshake and the data call), does not
//! command the IPA microcontroller (the modem loads it), and never writes a clock, bus vote or SMMU register. On a
//! stop it writes the link down, stops and deallocates every channel, verifies the IPA memory canaries and exits, so
//! the next build takes the same grants and sets up from scratch.

#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::Handle;

dross_rt::main!(main);

#[cfg(target_arch = "aarch64")]
mod native {
    use alloc::vec::Vec;
    use dross_abi::{sys as n, vm};
    use dross_rt::Handle;
    use dross_rt::{
        bootstrap::Bootstrap,
        deadline::Duration,
        owned::OwnedHandle,
        pci::{DmaBuffer, DmaSpace},
        println,
        service::Service,
        sys, thread,
    };
    use qcom_ipa::{
        Error as Ipa,
        dma::Arena,
        driver::{ARENA_MIN, Driver},
        handshake::{self, Handshake},
        hw::{Delay, Mem, Regs as Registers},
        link::{Link, MAX_MESSAGE, Request},
    };

    /// How long one round may wait for an interrupt before the pump looks again. Bounds latency without a timer.
    const ROUND_NS: u64 = 20_000_000;
    /// Messages handled per channel per round, so a flooding peer cannot hold the round open.
    const MESSAGES_PER_ROUND: usize = 32;
    /// The DMA arena: the driver's own minimum is 200 KiB; the platform grants up to what we ask for.
    const ARENA_BYTES: usize = 256 << 10;

    /// One mapped register window, addressed only by offset.
    struct Window {
        base: u64,
        size: u32,
    }

    impl Window {
        fn read(&self, offset: u32) -> u32 {
            assert!(
                offset <= self.size.saturating_sub(4),
                "register offset outside the window"
            );
            dross_rt::io::device_fence();
            // SAFETY: the caller's offset was checked against this mapping, and accesses are aligned.
            let value = unsafe { ((self.base + u64::from(offset)) as *const u32).read_volatile() };
            dross_rt::io::device_fence();
            value
        }

        fn write(&mut self, offset: u32, value: u32) {
            assert!(
                offset <= self.size.saturating_sub(4),
                "register offset outside the window"
            );
            dross_rt::io::device_fence();
            // SAFETY: as in `read`.
            unsafe { ((self.base + u64::from(offset)) as *mut u32).write_volatile(value) };
            dross_rt::io::device_fence();
        }
    }

    struct Regs(Window);
    impl Registers for Regs {
        fn read(&mut self, offset: u32) -> u32 {
            self.0.read(offset)
        }
        fn write(&mut self, offset: u32, value: u32) {
            self.0.write(offset, value)
        }
    }

    /// The IPA's local memory window: canaries, and the shared-memory base register is read from the IPA window.
    struct Local(Window);
    impl Mem for Local {
        fn read32(&mut self, offset: u32) -> u32 {
            self.0.read(offset)
        }
        fn write32(&mut self, offset: u32, value: u32) {
            self.0.write(offset, value)
        }
    }

    /// Bounded waiting: sleep for the long waits, spin briefly for the short ones so a command does not pay a
    /// scheduler round trip.
    struct Wait;
    impl Delay for Wait {
        fn delay_us(&mut self, micros: u32) {
            let nanos = u64::from(micros) * 1_000;
            if nanos >= 200_000 {
                thread::sleep(Duration::from_nanos(nanos));
            } else {
                let until = sys::clock().saturating_add(nanos);
                while sys::clock() < until {
                    sys::yield_now();
                }
            }
        }
    }

    /// The startup handles and values, all required.
    struct Grants {
        power: Handle,
        regs: Handle,
        gsi: Handle,
        shared: Handle,
        dma: Handle,
        irq311: Handle,
        irq432: Handle,
        firmware: Handle,
        image: Handle,
        ipa_init: Handle,
        ip_link: Handle,
        regs_base: u64,
        regs_size: u64,
        gsi_base: u64,
        gsi_size: u64,
        shared_base: u64,
        shared_size: u64,
        irq311_source: u32,
        irq432_source: u32,
        dma_group: u64,
        dma_granule: u64,
    }

    fn grants(boot: &Bootstrap) -> Option<Grants> {
        let handle = |name: &str| boot.handle(name);
        let value = |name: &str| boot.value_u64(name);
        Some(Grants {
            power: handle("resource/qcom-ipa-power")?,
            regs: handle("resource/qcom-ipa-regs")?,
            gsi: handle("resource/qcom-ipa-gsi")?,
            shared: handle("resource/qcom-ipa-shared")?,
            dma: handle("resource/qcom-ipa-dma")?,
            irq311: handle("resource/qcom-ipa-irq-311")?,
            irq432: handle("resource/qcom-ipa-irq-432")?,
            firmware: handle("resource/qcom-ipa-firmware")?,
            image: handle("ipa-fws")?,
            ipa_init: handle("ipa-init")?,
            ip_link: handle("ip-link")?,
            regs_base: value("qcom-ipa-regs-base")?,
            regs_size: value("qcom-ipa-regs-size")?,
            gsi_base: value("qcom-ipa-gsi-base")?,
            gsi_size: value("qcom-ipa-gsi-size")?,
            shared_base: value("qcom-ipa-shared-base")?,
            shared_size: value("qcom-ipa-shared-size")?,
            irq311_source: value("qcom-ipa-irq-311")? as u32,
            irq432_source: value("qcom-ipa-irq-432")? as u32,
            dma_group: value("qcom-ipa-dma-group")?,
            dma_granule: value("qcom-ipa-dma-granule")?,
        })
    }

    /// Map one device window read/write.
    fn map_window(resource: Handle, base: u64, size: u64) -> sys::Result<Window> {
        let memory = sys::mem_physical(resource, base, size)?;
        let mapped = match sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE) {
            Ok(mapped) => mapped,
            Err(error) => {
                let _ = sys::close(memory);
                return Err(error);
            }
        };
        // The mapping owns the memory handle's frames; closing the handle keeps the mapping.
        let _ = sys::close(memory);
        let size = u32::try_from(size).map_err(|_| dross_abi::Error::InvalidArgs)?;
        Ok(Window { base: mapped, size })
    }

    /// The two wired interrupts on one notification: bit 0 the IPA's, bit 1 GSI's.
    struct Irqs {
        notification: OwnedHandle,
        bindings: Vec<OwnedHandle>,
    }

    impl Irqs {
        fn new(ipa: (Handle, u32), gsi: (Handle, u32)) -> sys::Result<Self> {
            // SAFETY: a new notification this owner keeps.
            let notification = unsafe { OwnedHandle::from_raw(sys::notify_create()?) };
            let holder = notification.as_handle().as_raw();
            let mut bindings = Vec::new();
            for (resource, source, bits) in [(ipa.0, ipa.1, 1u64), (gsi.0, gsi.1, 2u64)] {
                let irq = match sys::irq_bind(resource, source, holder, bits, 0) {
                    Ok(irq) => irq,
                    Err(error) => {
                        // The bindings already made are dropped with `bindings`.
                        return Err(error);
                    }
                };
                // SAFETY: the binding just returned and nothing else owns it.
                bindings.push(unsafe { OwnedHandle::from_raw(irq) });
            }
            Ok(Self {
                notification,
                bindings,
            })
        }

        fn wait(&self, deadline_ns: u64) -> u64 {
            sys::notify_wait(self.notification.as_handle().as_raw(), deadline_ns).unwrap_or(0)
        }

        /// Re-enable the wired interrupts after servicing them.
        fn ack(&self) {
            for binding in &self.bindings {
                let _ = sys::irq_ack(binding.as_handle().as_raw());
            }
        }
    }

    /// Send one message on a channel, counting a closed peer as a failure the caller handles.
    fn send(channel: Handle, bytes: &[u8]) -> bool {
        sys::channel_write(channel, bytes, &[]).is_ok()
    }

    /// Wait for the modem service's readiness answer, or give up at the crate's bound.
    ///
    /// Returns `Ok(true)` when `UP01` arrived, `Ok(false)` when the service was asked to stop.
    fn await_up01(
        service: &Service,
        irqs: &Irqs,
        ipa_init: Handle,
        handshake: &mut Handshake,
    ) -> Result<bool, Ipa> {
        let mut message = [0u8; handshake::MESSAGE_LEN];
        loop {
            if service.stop_requested() {
                return Ok(false);
            }
            match sys::channel_read(ipa_init, &mut message, &mut [], 0) {
                Ok((n, 0)) if n != 0 => {
                    match handshake.received(handshake::decode(&message[..n])) {
                        Ok(true) => return Ok(true),
                        Ok(false) => {}
                        Err(error) => {
                            println!("qcom-ipad: modem readiness channel: {error:?}");
                            return Err(error);
                        }
                    }
                }
                // A channel read carrying handles is not this protocol.
                Ok((_, handles)) if handles != 0 => {
                    println!("qcom-ipad: modem readiness channel carried attachments");
                    return Err(Ipa::Protocol);
                }
                _ => {}
            }
            if handshake.timed_out(sys::clock() / 1_000_000) {
                return Err(Ipa::Timeout);
            }
            irqs.wait(sys::clock().saturating_add(ROUND_NS));
            irqs.ack();
        }
    }

    /// Bring the link down (when there is one) and stop the device, in that order. Every step reports.
    fn shutdown(
        driver: &mut Driver<'_, Regs, Regs, Local, Wait>,
        link: Option<&mut Link>,
        ip_link: Handle,
    ) {
        let mut message = [0u8; MAX_MESSAGE];
        if let Some(link) = link {
            if link.up_now() {
                if let Ok(bytes) = link.down(&mut message) {
                    if !send(ip_link, bytes) {
                        println!("qcom-ipad: the network side is gone; link down not delivered");
                    }
                }
            }
        }
        match driver.stop() {
            Ok(()) => println!("qcom-ipad: channels stopped, canaries intact"),
            Err(error) => println!("qcom-ipad: stop: {error:?}"),
        }
    }

    /// How a round ended.
    enum Round {
        Continue,
        /// A stop was requested: leave cleanly.
        Stop,
        /// The bearer is gone (the modem service, the network side, or the device itself): the link
        /// is invalidated and the run ends so init starts it again.
        Lost,
    }

    /// What a round found on the modem service's channel.
    enum Modem {
        Up,
        /// The modem service closed the channel or sent something that is not the protocol: the
        /// bearer is no longer backed by a modem, so the link is invalidated.
        Gone,
    }

    /// Check the modem service's channel while the data path runs.
    ///
    /// Nothing is expected on it after `UP01`: the modem service closing it means the modem is gone,
    /// and any message (a repeated `UP01`, a `DOWN`, anything else) is not this protocol. Either way
    /// the bearer stops being trustworthy, so the caller brings the link down and stops.
    fn watch_modem(ipa_init: Handle) -> Modem {
        let mut message = [0u8; handshake::MESSAGE_LEN];
        match sys::channel_read(ipa_init, &mut message, &mut [], 0) {
            // Nothing pending: the peer is still there.
            Ok((0, 0)) => Modem::Up,
            Ok((_, handles)) if handles != 0 => {
                println!("qcom-ipad: the modem service sent attachments; no bearer");
                Modem::Gone
            }
            Ok(_) => {
                println!("qcom-ipad: the modem service sent a message after UP01; no bearer");
                Modem::Gone
            }
            // A closed channel is the modem service's absence; a timeout cannot happen with no deadline.
            Err(dross_abi::Error::ShouldWait) => Modem::Up,
            Err(error) => {
                println!("qcom-ipad: the modem service is gone ({error:?}); taking the link down");
                Modem::Gone
            }
        }
    }

    /// The packet round: network-side messages up, modem aggregations down.
    fn pump(
        service: &Service,
        driver: &mut Driver<'_, Regs, Regs, Local, Wait>,
        link: &mut Link,
        ip_link: Handle,
        ipa_init: Handle,
        irqs: &Irqs,
    ) -> Round {
        if service.stop_requested() {
            return Round::Stop;
        }
        irqs.wait(sys::clock().saturating_add(ROUND_NS));
        irqs.ack();

        // The modem side must still be there for any of this to mean anything.
        if let Modem::Gone = watch_modem(ipa_init) {
            return Round::Lost;
        }

        // Uplink: what the network side asked to send.
        let mut message = [0u8; MAX_MESSAGE];
        for _ in 0..MESSAGES_PER_ROUND {
            match sys::channel_read(ip_link, &mut message, &mut [], 0) {
                Ok((0, _)) => break,
                Ok((n, handles)) => {
                    if handles != 0 {
                        println!("qcom-ipad: ip-link carried attachments; dropping the link");
                        return Round::Lost;
                    }
                    match link.decode(&message[..n]) {
                        Ok(Request::Transmit(packet)) => match driver.transmit(packet) {
                            // A full transmit queue is backpressure, not an error.
                            Err(Ipa::NoMemory) => break,
                            Err(error) => println!("qcom-ipad: transmit: {error:?}"),
                            Ok(()) => {}
                        },
                        Err(error) => println!("qcom-ipad: ip-link message refused: {error:?}"),
                    }
                }
                Err(_) => break,
            }
        }

        // Downlink and completions.
        let mut out = [0u8; MAX_MESSAGE];
        let mut sent = 0u32;
        let polled = driver.poll(|ip| {
            // One frame per message; the link's generation and MTU were checked above by `packet`.
            let framed = link.packet(ip, &mut out)?;
            if !send(ip_link, framed) {
                return Err(Ipa::Protocol);
            }
            sent += 1;
            Ok(())
        });
        match polled {
            Ok(stats) => {
                if stats.dropped != 0 || sent != stats.packets {
                    println!(
                        "qcom-ipad: round: {} aggregations, {} packets, {} sent, {} dropped, {} exceptions",
                        stats.aggregations, stats.packets, sent, stats.dropped, stats.exceptions
                    );
                }
            }
            Err(error) => {
                println!("qcom-ipad: poll: {error:?}");
                return Round::Lost;
            }
        }
        // A completion that named no transfer of ours leaves the device quarantined: the bearer is
        // no longer trustworthy, so the link goes down and the run ends.
        if let Some(endpoint) = driver.quarantined() {
            println!("qcom-ipad: device quarantined at {endpoint}; taking the link down");
            return Round::Lost;
        }
        Round::Continue
    }

    /// Report a refusal and leave with a nonzero status.
    ///
    /// Init restarts a service that exits, and every refusal here is boot-invariant (a wrong grant, a refused
    /// firmware, an unsatisfied identity contract, hardware that is not what the driver expects), so a restart
    /// would print the same paragraph again. The first run of a boot says what happened; later runs say only that
    /// the same step refused, which keeps a filmed test boot readable.
    fn refuse(service: &Service, detail: core::fmt::Arguments<'_>) -> i32 {
        match service.start() {
            0 | 1 => println!("{detail}"),
            run => println!(
                "qcom-ipad: run {run}: refused before setup; the first run's line says where"
            ),
        }
        1
    }

    pub fn run(handle: dross_rt::Handle) -> i32 {
        let Ok(boot) = Bootstrap::read(handle) else {
            println!("qcom-ipad: no bootstrap");
            return 1;
        };
        let service = Service::from(&boot);
        let Some(g) = grants(&boot) else {
            return refuse(
                &service,
                format_args!("qcom-ipad: missing IPA grants or values; not starting"),
            );
        };
        // The lease is held for the life of the run: every later step depends on it.
        let Ok(_power) = sys::platform_power_acquire(g.power) else {
            return refuse(
                &service,
                format_args!("qcom-ipad: IPA power profile refused"),
            );
        };
        // One PAS15 load of the pinned image; everything below reads registers, so refuse to go on without it.
        if let Err(error) = sys::raw(
            n::IPA_FIRMWARE,
            [g.firmware.0 as u64, g.image.0 as u64, 0, 0, 0, 0],
        ) {
            return refuse(
                &service,
                format_args!("qcom-ipad: ipa_fws not loaded: {error:?}; not touching the IPA"),
            );
        }
        // The domain first: it is what IPA_MEMORY maps the hardware's identity regions into, and it needs the lease
        // just acquired. Without those regions the IPA cannot reach the modem's own tables in SMEM item 497, so a
        // refusal ends the run before a register is touched rather than leaving a half-usable device.
        //
        // `qcom-ipa-dma-group` is the platform's opaque tag for the bank it registered, not a stream id: it is
        // passed to the kernel unchanged. The kernel authenticates the exact master when the domain is created and
        // again for IPA_MEMORY, so a wrong bank cannot be chosen here and nothing here compares it to a number.
        let mut space = match DmaSpace::platform(g.dma, g.dma_group, g.dma_granule) {
            Ok(space) => space,
            Err(error) => {
                return refuse(
                    &service,
                    format_args!("qcom-ipad: DMA domain refused: {error:?}"),
                );
            }
        };
        // IMEM always, SMEM item 497 when this boot has it: identity in this domain, once per boot. The word is
        // IMEM | SMEM << 32; neither is scripted here, but a refusal is sticky for the boot and leaves nothing
        // mapped, so it is fatal for this run.
        match sys::raw(n::IPA_MEMORY, [space.domain().0 as u64, 0, 0, 0, 0, 0]) {
            Ok(map) => println!(
                "qcom-ipad: IPA identity regions: imem 0x{:x}, smem 0x{:x}",
                map as u32,
                (map >> 32) as u32
            ),
            Err(error) => {
                return refuse(
                    &service,
                    format_args!(
                        "qcom-ipad: IPA_MEMORY refused: {error:?}; the IPA cannot reach its identity regions"
                    ),
                );
            }
        }
        let (Ok(ipa), Ok(gsi), Ok(shared)) = (
            map_window(g.regs, g.regs_base, g.regs_size),
            map_window(g.gsi, g.gsi_base, g.gsi_size),
            map_window(g.shared, g.shared_base, g.shared_size),
        ) else {
            return refuse(
                &service,
                format_args!("qcom-ipad: register windows not mapped"),
            );
        };
        let Ok(irqs) = Irqs::new((g.irq311, g.irq311_source), (g.irq432, g.irq432_source)) else {
            return refuse(
                &service,
                format_args!("qcom-ipad: IPA interrupts not bound"),
            );
        };
        let buffer = match space.alloc_noncached(ARENA_BYTES) {
            Ok(buffer) => buffer,
            Err(error) => {
                return refuse(&service, format_args!("qcom-ipad: no DMA arena: {error:?}"));
            }
        };
        let DmaBuffer { iova, ptr, len, .. } = buffer;
        if len < ARENA_MIN {
            return refuse(
                &service,
                format_args!("qcom-ipad: DMA arena {len} bytes is under the driver's {ARENA_MIN}"),
            );
        }
        // SAFETY: this mapping belongs to this process for the life of the run, `space` keeps it alive, nothing else
        // holds a view of it, and the driver only reaches it through the offsets it allocated.
        let bytes: &'static mut [u8] =
            unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len) };
        let arena = match Arena::new(iova, bytes) {
            Ok(arena) => arena,
            Err(error) => {
                return refuse(
                    &service,
                    format_args!(
                        "qcom-ipad: DMA arena at 0x{iova:x} cannot hold GSI rings: {error:?}"
                    ),
                );
            }
        };
        let mut driver = match Driver::new(Regs(ipa), Regs(gsi), Local(shared), Wait, arena) {
            Ok(driver) => driver,
            Err(error) => {
                return refuse(&service, format_args!("qcom-ipad: driver: {error:?}"));
            }
        };
        if let Err(error) = driver.setup() {
            println!("qcom-ipad: IPA setup failed: {error:?}");
            // Release whatever the failed step left behind, so the next run can take the same grants.
            shutdown(&mut driver, None, g.ip_link);
            return 1;
        }
        println!(
            "qcom-ipad: IPA ready, shared memory base 0x{:x} size 0x{:x}",
            driver.mem_offset(),
            driver.mem_size()
        );

        let mut link = match Link::new(qcom_ipa::link::MTU) {
            Ok(link) => link,
            Err(error) => {
                println!("qcom-ipad: link: {error:?}");
                shutdown(&mut driver, None, g.ip_link);
                return 1;
            }
        };

        // Tell the modem service the shared-memory base, then wait for its answer.
        let mut readiness = Handshake::new();
        let message = match readiness.announce(sys::clock() / 1_000_000, driver.mem_offset()) {
            Ok(message) => message,
            Err(error) => {
                println!("qcom-ipad: readiness: {error:?}");
                shutdown(&mut driver, Some(&mut link), g.ip_link);
                return 1;
            }
        };
        if !send(g.ipa_init, &message) {
            println!("qcom-ipad: the modem service is not there for IPA1");
            shutdown(&mut driver, Some(&mut link), g.ip_link);
            return 1;
        }
        match await_up01(&service, &irqs, g.ipa_init, &mut readiness) {
            Ok(true) => println!("qcom-ipad: modem service answered UP01"),
            Ok(false) => {
                shutdown(&mut driver, Some(&mut link), g.ip_link);
                let _ = service.stopped(&[], &[]);
                return 0;
            }
            Err(error) => {
                println!("qcom-ipad: no IPA up: {error:?}");
                shutdown(&mut driver, Some(&mut link), g.ip_link);
                return 1;
            }
        }

        // The modem is up: start the data channels under this bearer's generation, then publish the link.
        driver.set_generation(link.generation());
        if let Err(error) = driver.start_modem() {
            println!("qcom-ipad: modem channels: {error:?}");
            shutdown(&mut driver, Some(&mut link), g.ip_link);
            return 1;
        }
        link.up();
        let mut info = [0u8; MAX_MESSAGE];
        match link.info(&mut info) {
            Ok(bytes) if send(g.ip_link, bytes) => {
                println!("qcom-ipad: link up, MTU {}", link.mtu())
            }
            Ok(_) => {
                println!("qcom-ipad: the network side is not there for the link's Info");
                shutdown(&mut driver, Some(&mut link), g.ip_link);
                return 1;
            }
            Err(error) => {
                println!("qcom-ipad: link Info: {error:?}");
                shutdown(&mut driver, Some(&mut link), g.ip_link);
                return 1;
            }
        }

        let mut rounds: u64 = 0;
        loop {
            match pump(
                &service,
                &mut driver,
                &mut link,
                g.ip_link,
                g.ipa_init,
                &irqs,
            ) {
                Round::Continue => {}
                Round::Stop => {
                    shutdown(&mut driver, Some(&mut link), g.ip_link);
                    let _ = service.stopped(&[], &[]);
                    return 0;
                }
                Round::Lost => {
                    // The bearer is gone: the link was taken down and the device stopped; end the
                    // run so init starts a fresh one with the same grants.
                    shutdown(&mut driver, Some(&mut link), g.ip_link);
                    return 1;
                }
            }
            rounds += 1;
            if rounds % 500 == 0 {
                let c = driver.counters;
                println!(
                    "qcom-ipad: tx={} rx={} tx-bytes={} rx-bytes={} dropped={} exceptions={} commands={} correlation={} stale={}",
                    c.tx_packets,
                    c.rx_packets,
                    c.tx_bytes,
                    c.rx_bytes,
                    c.dropped,
                    c.exceptions,
                    c.commands,
                    c.correlation_failures,
                    c.stale_completions
                );
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    native::run(handle)
}

#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    dross_rt::println!("qcom-ipad: SDM845 only");
    1
}
