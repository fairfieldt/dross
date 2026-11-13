//! Fixed source attestation, private backing, authenticated MSS, real files/WLFW and WLFW start-up.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
fn retain_until_reset() -> ! {
    loop {
        sys::yield_now()
    }
}
#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::bootstrap::Bootstrap;
    use ufsd::{
        hci::Hci,
        native::{Buffer, Registers, sdm845_dma},
        probe::{CONTROL_BYTES, NvInventory, NvSnapshot, NvStaging, PAYLOAD_BLOCKS},
    };
    let boot = match Bootstrap::read(handle) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    if boot.value_u64("qcom-rmtfs-publisher-schema") != Some(1)
        || boot.value_u64("qcom-rmtfs-snapshot-bytes") != Some(6422528)
    {
        return 1;
    }
    let (Some(grant), Some(power)) = (
        boot.handle("resource/qcom-rmtfs-publisher"),
        boot.handle("resource/qcom-ufs-power"),
    ) else {
        return 1;
    };
    let (Some(mss_power), Some(start_mss), Some(discover), Some(mba), Some(bundle), Some(wlan), Some(board)) = (
        boot.handle("resource/qcom-mss-power"),
        boot.handle("resource/qcom-mss-start"),
        boot.handle("resource/qcom-wlfw-discovery"),
        boot.handle("firmware/mba"),
        boot.handle("firmware/modem-bundle"),
        boot.handle("firmware/wlanmdsp"),
        boot.handle("firmware/bdwlan"),
    ) else {
        return 1;
    };
    let staging = match NvStaging::allocate_native() {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let lease = match sys::platform_power_acquire(power) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let registers = match Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let control = match Buffer::new(&mut space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let start = sys::clock();
    let issuer = match sys::rmtfs_publisher_bind(grant, lease, space.domain()) {
        Ok(v) => v,
        Err(e) => {
            println!("RMTFS bind refused {e:?}");
            retain_until_reset()
        }
    };
    let inventory = match NvInventory::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(_) => retain_until_reset(),
    };
    let mut snapshot = NvSnapshot::new(inventory, staging);
    if snapshot.capture().is_err() {
        let stop = snapshot.stop_and_zero();
        println!("RMTFS source blocks={} stop={stop:?}", snapshot.blocks());
        retain_until_reset()
    }
    let blocks = snapshot.blocks();
    let backing = match snapshot.seal_backing(issuer) {
        Ok(v) => v,
        Err(e) => {
            println!("RMTFS seal refused {e:?}; blocks={blocks}");
            retain_until_reset()
        }
    };
    drop(snapshot);
    let sealed_ns = sys::clock().saturating_sub(start);
    println!("RMTFS sealed blocks={blocks} elapsed_ns={sealed_ns}");
    if blocks != PAYLOAD_BLOCKS || sealed_ns > 4_000_000_000 {
        retain_until_reset()
    }
    let _mss_lease = match sys::platform_power_acquire(mss_power) {
        Ok(h) => h,
        Err(e) => {
            println!("RMTFS MSS power {e:?}");
            retain_until_reset()
        }
    };
    if let Err(e) = sys::mss_start(start_mss, mba, bundle) {
        println!("RMTFS MSS startup {e:?}");
        retain_until_reset()
    }
    // Discovery, then WLFW start-up to FW_READY, inside the same finite window.
    let result = sys::wlfw_discover(discover, wlan, backing, board);
    println!(
        "RMTFS genuine files/WLFW {result:?} elapsed_ns={}",
        sys::clock().saturating_sub(start)
    );
    let Ok(session) = result else { retain_until_reset() };
    // A GPS image (capture-rfsa-image.py --gps-seconds) talks to the location
    // service on the same session instead of starting WLAN.
    if let Some(ms) = boot.value_u64("gps-serve-ms") {
        // %gps-epoch-s=$boot-epoch and %gps-time-unc-ms: inject UTC once the
        // session runs, as the image's pack time plus uptime.
        let time = boot.value_u64("gps-epoch-s").zip(boot.value_u64("gps-time-unc-ms"));
        let code = gps::run(session, ms, time);
        println!("RMTFS GPS {code} elapsed_ns={}", sys::clock().saturating_sub(start));
        return code;
    }
    // Copy engines, HTC and WMI in their own watchdog window after mission mode.
    // An image made by tools/wifi-key-image.py carries the network key module.
    let started = match boot.handle("firmware/wifikey") {
        Some(key) => sys::wlan_start_with_key(session, key),
        None => sys::wlan_start(session),
    };
    println!("RMTFS WLAN start {started:?} elapsed_ns={}", sys::clock().saturating_sub(start));
    match started {
        Ok(_) => {
            let _ = sys::close(session);
            0
        }
        // The copy engines may own retained buffers: keep everything until reset.
        Err(_) => retain_until_reset(),
    }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    1
}

/// Stage C of the GPS plan: the location service's first exchange, on the WLFW
/// session's router, with the modem served in short steps throughout. Prints no
/// position: only states, counts, signal strengths and the NMEA sentence types.
#[cfg(target_arch = "aarch64")]
mod gps {
    use alloc::{string::String, vec::Vec};
    use dross_rt::{Error, Handle, deadline::Duration, println, sys, thread};
    use qcom_loc::{
        ids,
        messages::Event,
        nmea::{self, Sentence, Talker},
        session::{Client, Config, Output, Report, Step},
    };
    use wcn3990::qrtr::{Address, Packet, Server};

    /// The longest exchange an image may ask for; the boot has 60 s from modem start.
    const SERVE_MAX_MS: u64 = 25_000;
    const STEP_NS: u64 = 20_000_000;
    const STATUS_EVERY_NS: u64 = 3_000_000_000;
    const PAGE: u64 = 4096;
    /// Stand-in for the service's address. The kernel router checks the real
    /// one; a port only ever receives from the service it is bound to.
    const SERVER: Address = Address { node: 0, port: 1 };

    #[derive(Default)]
    struct Seen {
        sent: u32,
        control_skipped: u32,
        revision: Option<u32>,
        lock: Option<u32>,
        engine: Option<u32>,
        fix: Option<u32>,
        positions: u32,
        first_status: Option<u32>,
        sv_reports: u32,
        sv_last: u32,
        sv_tracked: u32,
        snr_max: f32,
        nmea: u32,
        first_nmea: Option<String>,
        requests: [u32; 3],
        unknown: u32,
        undecoded: u32,
        failed: bool,
        /// From the NMEA stream, for this status period: satellites in view per
        /// constellation (GP, GL, GA, GB), the distinct satellites with a C/N0,
        /// the strongest C/N0, and the most satellites a GSA said were used.
        in_view: [u8; 4],
        heard: Vec<(u8, u16, u8)>,
        used: u8,
        /// The same over the whole run.
        in_view_max: u8,
        heard_max: usize,
        snr_nmea_max: u8,
        used_max: u8,
        modem_time: bool,
        injected: Option<bool>,
    }

    fn talker(t: Talker) -> Option<u8> {
        Some(match t {
            Talker::Gp => 0,
            Talker::Gl => 1,
            Talker::Ga => 2,
            Talker::Gb => 3,
            _ => return None,
        })
    }

    /// Satellites, signal and the modem's time of day from one NMEA message.
    /// Positions in GGA/RMC are never read.
    fn sentences(text: &str, seen: &mut Seen, t: u64) {
        for line in nmea::lines(text) {
            match nmea::parse(line) {
                Ok(Sentence::Gsv(who, g)) => {
                    let Some(i) = talker(who) else { continue };
                    seen.in_view[i as usize] = g.in_view;
                    for sat in &g.satellites[..usize::from(g.count).min(4)] {
                        if let Some(snr) = sat.snr_dbhz.filter(|s| *s > 0) {
                            match seen.heard.iter_mut().find(|h| h.0 == i && h.1 == sat.prn) {
                                Some(h) => h.2 = h.2.max(snr),
                                None => seen.heard.push((i, sat.prn, snr)),
                            }
                            seen.snr_nmea_max = seen.snr_nmea_max.max(snr);
                        }
                    }
                    let total: u8 = seen.in_view.iter().fold(0u8, |a, b| a.saturating_add(*b));
                    seen.in_view_max = seen.in_view_max.max(total);
                    seen.heard_max = seen.heard_max.max(seen.heard.len());
                }
                Ok(Sentence::Gsa(_, a)) => {
                    seen.used = seen.used.max(a.used_count);
                    seen.used_max = seen.used_max.max(a.used_count);
                }
                Ok(Sentence::Rmc(_, r)) if !seen.modem_time => {
                    if let Some(time) = r.time {
                        seen.modem_time = true;
                        println!(
                            "gps: modem time {:02}:{:02}:{:02} valid={} date={} t={t}ms",
                            time.hour,
                            time.minute,
                            time.second,
                            r.valid,
                            r.date.is_some()
                        );
                    }
                }
                _ => {}
            }
        }
    }

    struct Port {
        session: Handle,
        number: u32,
        tx: Handle,
        tx_at: *mut u8,
        rx: Handle,
        rx_at: *const u8,
    }

    fn page() -> Result<(Handle, u64), Error> {
        let memory = sys::mem_create(PAGE, 0)?;
        let at = sys::vm_map(memory, 0, PAGE, 0, dross_rt::abi::vm::READ | dross_rt::abi::vm::WRITE)?;
        Ok((memory, at))
    }

    fn clock_ms() -> u64 {
        sys::clock() / 1_000_000
    }

    fn handle(port: &Port, out: Output<'_>, seen: &mut Seen, started: u64) -> Result<(), Error> {
        for packet in &out.transmit {
            let Ok(p) = Packet::parse(packet) else { continue };
            if p.kind != 1 {
                // DEL_CLIENT and the like: the port API carries datagrams only.
                seen.control_skipped += 1;
                continue;
            }
            if p.body.len() > PAGE as usize {
                return Err(Error::InvalidArgs);
            }
            // SAFETY: tx_at maps PAGE bytes of this process's own Memory.
            unsafe { core::ptr::copy_nonoverlapping(p.body.as_ptr(), port.tx_at, p.body.len()) };
            sys::qrtr_send(port.session, port.number, port.tx, p.body.len())?;
            seen.sent += 1;
        }
        let t = sys::clock().saturating_sub(started) / 1_000_000;
        for report in out.reports {
            match report {
                Report::Entered(step) => println!("gps: step {step:?} t={t}ms"),
                Report::Revision(r) => {
                    seen.revision = Some(r);
                    println!("gps: revision {r}");
                }
                Report::Lock(l) => {
                    seen.lock = Some(l);
                    println!("gps: engine lock {l}");
                }
                Report::NmeaTypes { before, after } => println!("gps: nmea types {before:#x} -> {after:#x}"),
                Report::Retrying { step, cause } => println!("gps: retry {step:?} {cause:?}"),
                Report::Skipped { step, cause } => println!("gps: skipped {step:?} {cause:?}"),
                Report::Failed { step, cause } => {
                    println!("gps: FAIL {step:?} {cause:?} t={t}ms");
                    seen.failed = true;
                }
                Report::Restarted => println!("gps: service restarted t={t}ms"),
                Report::Injected { id, result } => {
                    println!("gps: injected {id:#06x} {result:?} t={t}ms");
                    seen.injected = Some(result.is_ok());
                }
                Report::Undecoded(u) => {
                    if seen.undecoded == 0 {
                        println!("gps: undecoded id={:?} len={} {:?}", u.id, u.length, u.error);
                    }
                    seen.undecoded += 1;
                }
                Report::Event(d) => match d.event {
                    Event::Position(p) => {
                        if seen.first_status.is_none() {
                            println!(
                                "gps: first position report status={} unc={:?} used={} t={t}ms",
                                p.status,
                                p.horizontal_uncertainty_m,
                                p.satellites_used.as_ref().map_or(0, |s| s.len())
                            );
                            seen.first_status = Some(p.status);
                        }
                        seen.positions += 1;
                    }
                    Event::Satellites(s) => {
                        seen.sv_reports += 1;
                        seen.sv_last = s.satellites.len() as u32;
                        seen.sv_tracked = s.satellites.iter().filter(|v| v.status == 3).count() as u32;
                        for v in &s.satellites {
                            if v.snr_dbhz > seen.snr_max {
                                seen.snr_max = v.snr_dbhz;
                            }
                        }
                    }
                    Event::Nmea(text) => {
                        if seen.first_nmea.is_none() {
                            // The sentence type only: a sentence can carry a position.
                            let kind: String = text.chars().take_while(|c| *c != ',').take(8).collect();
                            println!("gps: first nmea {kind} t={t}ms");
                            seen.first_nmea = Some(kind);
                        }
                        seen.nmea += 1;
                        sentences(text, seen, t);
                    }
                    Event::Engine(state) => {
                        seen.engine = Some(state);
                        println!("gps: engine state {state} t={t}ms");
                    }
                    Event::FixSession { state, .. } => {
                        seen.fix = Some(state);
                        println!("gps: fix session state {state} t={t}ms");
                    }
                    Event::TimeRequest(_) => {
                        if seen.requests[0] == 0 {
                            println!("gps: modem asks for time t={t}ms");
                        }
                        seen.requests[0] += 1;
                    }
                    Event::OrbitRequest(o) => {
                        if seen.requests[1] == 0 {
                            println!(
                                "gps: modem asks for orbit data max={} part={} servers={} t={t}ms",
                                o.max_file_size,
                                o.max_part_size,
                                o.servers.urls.len()
                            );
                        }
                        seen.requests[1] += 1;
                    }
                    Event::PositionRequest(_) => {
                        if seen.requests[2] == 0 {
                            println!("gps: modem asks for a position t={t}ms");
                        }
                        seen.requests[2] += 1;
                    }
                    Event::Unknown => {
                        if seen.unknown == 0 {
                            println!("gps: unknown indication {:#06x}", d.id);
                        }
                        seen.unknown += 1;
                    }
                    Event::Response { result, error } => {
                        if result != 0 {
                            println!("gps: stale response {:#06x} result={result} error={error}", d.id);
                        }
                    }
                    Event::Answer { .. } => {}
                },
                _ => {}
            }
        }
        Ok(())
    }

    fn drain(port: &Port, client: &mut Client, seen: &mut Seen, started: u64) -> Result<(), Error> {
        let local = Address { node: 1, port: port.number };
        loop {
            let n = sys::qrtr_recv(port.session, port.number, port.rx)?;
            if n == 0 {
                return Ok(());
            }
            // SAFETY: rx_at maps PAGE bytes of this process's own Memory; n <= PAGE.
            let body: Vec<u8> = unsafe { core::slice::from_raw_parts(port.rx_at, n.min(PAGE as usize)) }.to_vec();
            let packet = Packet { kind: 1, source: SERVER, destination: local, confirm_rx: false, body: &body }
                .encode()
                .map_err(|_| Error::InvalidArgs)?;
            match client.receive(&packet, clock_ms()) {
                Ok(out) => handle(port, out, seen, started)?,
                Err(e) => println!("gps: client refused a datagram {e:?}"),
            }
        }
    }

    /// Read the modem's operating mode (DMS, service 2, GET_OPERATING_MODE 0x2D):
    /// read-only, so a run says whether the modem is online, in low-power mode or
    /// offline while the location service runs. Nothing here changes the mode.
    fn operating_mode(session: Handle, tx: Handle, tx_at: *mut u8, rx: Handle, rx_at: *const u8) {
        use wcn3990::qmi::{Builder, Kind, Message};
        let Ok(port) = sys::qrtr_open(session, 2) else {
            println!("gps: no DMS port");
            return;
        };
        let request = Builder::new(Kind::Request, 1, 0x2d).finish();
        // SAFETY: tx_at maps a page of this process's own Memory.
        unsafe { core::ptr::copy_nonoverlapping(request.as_ptr(), tx_at, request.len()) };
        if let Err(e) = sys::qrtr_send(session, port, tx, request.len()) {
            println!("gps: DMS send {e:?}");
            return;
        }
        let end = sys::clock() + 1_000_000_000;
        while sys::clock() < end {
            if serve(session).is_err() {
                return;
            }
            let Ok(n) = sys::qrtr_recv(session, port, rx) else { return };
            if n == 0 {
                continue;
            }
            // SAFETY: rx_at maps a page of this process's own Memory; n <= 4096.
            let body = unsafe { core::slice::from_raw_parts(rx_at, n.min(PAGE as usize)) };
            let Ok(m) = Message::parse(body) else { continue };
            if m.kind != Kind::Response || m.id != 0x2d {
                continue;
            }
            let result = m.field(2).ok().flatten().map(|r| r.to_vec());
            let mode = m.field(1).ok().flatten().and_then(|v| v.first().copied());
            let reason = m.field(0x10).ok().flatten().map(|v| v.to_vec());
            let restricted = m.field(0x11).ok().flatten().and_then(|v| v.first().copied());
            println!("gps: modem operating mode {mode:?} offline-reason={reason:x?} hw-restricted={restricted:?} result={result:x?}");
            return;
        }
        println!("gps: DMS operating mode not answered in 1 s");
    }

    fn serve(session: Handle) -> Result<u64, Error> {
        sys::modem_serve(session, STEP_NS).inspect_err(|e| println!("gps: serve {e:?}"))
    }

    pub fn run(session: Handle, ms: u64, time: Option<(u64, u64)>) -> i32 {
        match exchange(session, ms, time) {
            Ok(code) => code,
            Err(e) => {
                println!("gps: FAIL {e:?}");
                2
            }
        }
    }

    fn exchange(session: Handle, ms: u64, time: Option<(u64, u64)>) -> Result<i32, Error> {
        if ms == 0 || ms > SERVE_MAX_MS {
            return Err(Error::InvalidArgs);
        }
        let started = sys::clock();
        let end = started + ms * 1_000_000;
        let number = loop {
            match sys::qrtr_open(session, ids::SERVICE) {
                Ok(n) => break n,
                Err(Error::NotFound) if sys::clock() < started + 2_000_000_000 => {
                    serve(session)?;
                }
                Err(e) => {
                    println!("gps: no port to service 16 {e:?}");
                    return Err(e);
                }
            }
        };
        let (tx, tx_at) = page()?;
        let (rx, rx_at) = page()?;
        operating_mode(session, tx, tx_at as *mut u8, rx, rx_at as *const u8);
        let port = Port { session, number, tx, tx_at: tx_at as *mut u8, rx, rx_at: rx_at as *const u8 };
        let server = Server { service: ids::SERVICE, instance: u32::from(ids::VERSION), address: SERVER };
        let mut client =
            Client::new(Address { node: 1, port: number }, server, Config::default()).map_err(|_| Error::InvalidArgs)?;
        let mut seen = Seen::default();
        let out = client.begin(clock_ms()).map_err(|_| Error::InvalidArgs)?;
        handle(&port, out, &mut seen, started)?;
        let mut status_at = started + STATUS_EVERY_NS;
        let mut steps = 0u32;
        while sys::clock() < end && !matches!(client.step(), Step::Failed | Step::Restarted | Step::Closed) {
            serve(session)?;
            steps += 1;
            drain(&port, &mut client, &mut seen, started)?;
            let out = client.tick(clock_ms()).map_err(|_| Error::InvalidArgs)?;
            handle(&port, out, &mut seen, started)?;
            if let Some((epoch_s, unc_ms)) = time
                && seen.injected.is_none()
                && client.step() == Step::Running
                && !client.busy()
            {
                // Wall time is the pack time plus time since the kernel started.
                let utc_ms = epoch_s.saturating_mul(1000).saturating_add(sys::clock() / 1_000_000);
                let unc = u32::try_from(unc_ms).unwrap_or(u32::MAX);
                println!("gps: injecting time unc={}s", unc / 1000);
                seen.injected = Some(false);
                match client.inject_time(utc_ms, unc, clock_ms()) {
                    Ok(out) => handle(&port, out, &mut seen, started)?,
                    Err(e) => println!("gps: time not injected {e:?}"),
                }
            }
            if sys::clock() >= status_at {
                status_at += STATUS_EVERY_NS;
                println!(
                    "gps: t={}s {:?} view={} heard={} max={}dBHz used={} sv={}/{} nmea={} pos={}",
                    sys::clock().saturating_sub(started) / 1_000_000_000,
                    client.step(),
                    seen.in_view.iter().map(|v| *v as u32).sum::<u32>(),
                    seen.heard.len(),
                    seen.heard.iter().map(|h| h.2).max().unwrap_or(0),
                    seen.used,
                    seen.sv_tracked,
                    seen.sv_last,
                    seen.nmea,
                    seen.positions
                );
                seen.heard.clear();
                seen.used = 0;
            }
            thread::sleep(Duration::from_nanos(5_000_000));
        }
        // Stop the session if it started, and serve until it is answered or 1 s passes.
        if let Ok(out) = client.stop(clock_ms()) {
            handle(&port, out, &mut seen, started)?;
            let stop_end = sys::clock() + 1_000_000_000;
            while sys::clock() < stop_end && client.busy() {
                serve(session)?;
                drain(&port, &mut client, &mut seen, started)?;
                thread::sleep(Duration::from_nanos(5_000_000));
            }
        }
        let c = client.counters();
        println!(
            "gps: done {:?} steps={steps} sent={} skipped={} ind={} rev={:?} lock={:?} engine={:?} fix={:?}",
            client.step(),
            seen.sent,
            seen.control_skipped,
            c.indications,
            seen.revision,
            seen.lock,
            seen.engine,
            seen.fix
        );
        println!(
            "gps: nmea view<={} heard<={} max={}dBHz used<={} time={} injected={:?}",
            seen.in_view_max,
            seen.heard_max,
            seen.snr_nmea_max,
            seen.used_max,
            seen.modem_time,
            seen.injected
        );
        println!(
            "gps: sv={}/{} max={:.0}dBHz reports={} nmea={} first={:?} pos={} status={:?} undecoded={} asks={:?}",
            seen.sv_tracked,
            seen.sv_last,
            seen.snr_max,
            seen.sv_reports,
            seen.nmea,
            seen.first_nmea,
            seen.positions,
            seen.first_status,
            seen.undecoded,
            seen.requests
        );
        Ok(if seen.failed { 3 } else { 0 })
    }
}
