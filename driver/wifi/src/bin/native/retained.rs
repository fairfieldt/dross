// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Private non-WoW disconnect/stop/reinitialize/rejoin owner. No DMA is freed.
use super::*;
use alloc::string::String;
use deck_wifi::pm::{self, State};
use dross_rt::{Error, pci::Device};

#[derive(Default)]
struct Caps {
    pm: Option<u16>,
    msi: Option<u16>,
    msix: Option<u16>,
}
impl Caps {
    fn read(device: &Device) -> Result<Self, String> {
        let mut c = Self::default();
        let mut seen = 0u64;
        let mut at = device.config_read(0x34, 1).map_err(|e| alloc::format!("PCI capabilities: {e:?}"))? as u16;
        for _ in 0..48 {
            if at == 0 {
                return Ok(c);
            }
            if at < 0x40 || at > 0xfc || at & 3 != 0 {
                return Err(alloc::format!("malformed PCI capability"));
            }
            let bit = 1u64 << ((at - 0x40) / 4);
            if seen & bit != 0 {
                return Err(alloc::format!("PCI capability cycle"));
            }
            seen |= bit;
            let header = device.config_read(at, 2).map_err(|e| alloc::format!("PCI capability read: {e:?}"))?;
            let target = match header & 255 {
                1 => Some(&mut c.pm),
                5 => Some(&mut c.msi),
                0x11 => Some(&mut c.msix),
                _ => None,
            };
            if let Some(target) = target {
                if target.replace(at).is_some() {
                    return Err(alloc::format!("duplicate PCI capability"));
                }
            }
            at = (header >> 8) as u16;
        }
        Err(alloc::format!("PCI capability chain too long"))
    }
    fn interrupts_off(&self, device: &Device) -> Result<(), String> {
        for (at, mask) in [(self.msi, 1), (self.msix, 1 << 15)] {
            if let Some(at) = at {
                let control = device.config_read(at + 2, 2).map_err(|e| alloc::format!("PCI IRQ readback: {e:?}"))?;
                if control & mask != 0 {
                    return Err(alloc::format!("PCI IRQ source still enabled"));
                }
            }
        }
        Ok(())
    }
}
pub(super) struct Context<'a, 'fw> {
    pub device: &'a Device,
    pub firmware: &'a Firmware<'fw>,
    pub id: deck_wifi::Identity,
    pub physical: &'a [u8; efuse::PHYSICAL_SIZE],
    pub logical: &'a [u8; efuse::LOGICAL_SIZE],
    pub calibration: efuse::Calibration,
    pub paths: u8,
    pub channel: u8,
    pub command: u32,
    pub bar_index: usize,
    pub credentials: &'a credentials::Credentials,
    pub grant: &'a mut Option<coex::Snapshot>,
}
struct Driver<'a, 'fw> {
    io: &'a mut Native,
    connection: &'a mut connection::Connection,
    port: network::Port,
    context: Context<'a, 'fw>,
    caps: Caps,
    hardware_active: bool,
}
impl Driver<'_, '_> {
    fn pause(&mut self) -> Result<(), String> {
        let frame = self.connection.session.leaving_frame().map_err(|e| alloc::format!("leaving frame: {e:?}"))?;
        self.connection.session.close().map_err(|e| alloc::format!("RSN close: {e:?}"))?;
        self.port.link(false)?;
        let deadline = self.io.now_us() + 100_000;
        self.io.submit_frame(&frame, deadline)?;
        let deadline = self.io.now_us() + 300_000;
        pm::stop_dma(self.io, deadline).map_err(|e| alloc::format!("DMA idle: {e:?}"))?;
        self.io.transmit_enabled = false;
        if let Some(grant) = self.context.grant.as_ref() {
            let deadline = self.io.now_us() + 100_000;
            grant.restore(self.io, deadline).map_err(|e| alloc::format!("coexistence restore: {e:?}"))?;
        }
        self.context.grant.take();
        let deadline = self.io.now_us() + 2_000_000;
        power::off(self.io, deadline).map_err(|e| alloc::format!("MAC power off: {e:?}"))?;
        let end = self.io.now_us() + 100_000;
        loop {
            let actual = self.io.read8(0x100);
            if actual == 0xea {
                break;
            }
            if self.io.now_us() >= end {
                return Err(alloc::format!("MAC off CR {actual:#x}, expected0xea"));
            }
            self.io.delay_us(50);
        }
        // MAC is proven off. Later PCI errors retain this parked state and
        // cannot trigger cleanup MMIO during a held transition.
        self.hardware_active = false;
        let device = self.context.device;
        device.disable_irqs().map_err(|e| alloc::format!("PCI IRQ disable: {e:?}"))?;
        let command = device.config_read(4, 2).map_err(|e| alloc::format!("PCI command: {e:?}"))?;
        device.config_write(4, 2, command | 0x400).map_err(|e| alloc::format!("INTx disable: {e:?}"))?;
        self.caps.interrupts_off(device)?;
        device.config_write(4, 2, (command | 0x402) & !4).map_err(|e| alloc::format!("PCI BME off: {e:?}"))?;
        let actual = device.config_read(4, 2).map_err(|e| alloc::format!("PCI BME readback: {e:?}"))?;
        if actual & 0x406 != 0x402 {
            return Err(alloc::format!("PCI stopped command {actual:#x}"));
        }
        self.hardware_active = false;
        println!("deck-wifi: private pause: RSN erased, TX/RX idle, MAC off, IRQs off, BME off; all backing retained");
        Ok(())
    }
    fn validate_restore(&self) -> Result<(), String> {
        let d = self.context.device;
        if d.config_read(0, 4).map_err(|e| alloc::format!("PCI identity: {e:?}"))? != 0xc82210ec
            || d.config_read(8, 4).map_err(|e| alloc::format!("PCI class: {e:?}"))? >> 8 != d.info.class
        {
            return Err(alloc::format!("Wi-Fi PCI identity changed"));
        }
        let command = d.config_read(4, 2).map_err(|e| alloc::format!("PCI restore command: {e:?}"))?;
        if command & 0x406 != 0x402 {
            return Err(alloc::format!("PCI not restored/thawed with BME off"));
        }
        if let Some(at) = self.caps.pm {
            if d.config_read(at + 4, 2).map_err(|e| alloc::format!("PCI D0: {e:?}"))? & 3 != 0 {
                return Err(alloc::format!("Wi-Fi not in D0"));
            }
        }
        let bar = d.info.bars[self.context.bar_index];
        let low = d
            .config_read(0x10 + self.context.bar_index as u16 * 4, 4)
            .map_err(|e| alloc::format!("BAR readback: {e:?}"))?;
        if low as u64 & !15 != bar.phys & 0xfffffff0 || bar.phys >> 32 != 0 {
            return Err(alloc::format!("retained Wi-Fi BAR changed"));
        }
        self.caps.interrupts_off(d)?;
        Ok(())
    }
    fn rejoin(&mut self) -> Result<(), String> {
        let deadline = self.io.now_us() + 60_000_000;
        self.validate_restore()?;
        // An identical BME-off command write proves the public PCI mutation
        // gate was thawed before any device MMIO access. Busy/timeout leaves
        // the already-parked owner quarantined without touching hardware.
        let command = (self.context.command | 0x402) & !4;
        self.context.device.config_write(4, 2, command).map_err(|e| alloc::format!("PCI thaw gate: {e:?}"))?;
        if identify(self.io).map_err(|e| alloc::format!("resume identity: {e:?}"))?.sys_cfg != self.context.id.sys_cfg {
            return Err(alloc::format!("retained Wi-Fi chip changed"));
        }
        if self.io.now_us() >= deadline {
            return Err(alloc::format!("private resume deadline"));
        }
        self.hardware_active = true;
        let c = &mut self.context;
        self.io.update32(0x1010, 3 << 28, 1 << 28);
        power::on(self.io, (self.io.now_us() + 8_000_000).min(deadline))
            .map_err(|e| alloc::format!("resume MAC on: {e:?}"))?;
        reset_download(self.io);
        c.device.config_write(4, 2, c.command | 0x406).map_err(|e| alloc::format!("resume firmware DMA: {e:?}"))?;
        self.io.write8(0x1a0, 0);
        firmware::download(self.io, c.firmware, (self.io.now_us() + 8_000_000).min(deadline))
            .map_err(|e| alloc::format!("resume firmware: {e:?}"))?;
        setup_receive(self.io)?;
        radio::initialize(
            self.io,
            c.physical,
            radio::Config {
                cut: c.id.cut,
                rfe: c.calibration.rfe_option,
                crystal: c.calibration.crystal,
                paths: c.paths,
                channel: c.channel,
            },
            (self.io.now_us() + 15_000_000).min(deadline),
        )
        .map_err(|e| alloc::format!("resume radio: {e:?}"))?;
        pm::resume_rx(self.io, (self.io.now_us() + 100_000).min(deadline))
            .map_err(|e| alloc::format!("resume RX DMA: {e:?}"))?;
        let command_deadline = (self.io.now_us() + 100_000).min(deadline);
        send_command(self.io, &h2c::general_info(0), command_deadline)?;
        send_command(
            self.io,
            &h2c::phydm_info(1, c.calibration.rfe_option, c.id.cut, c.paths)
                .map_err(|e| alloc::format!("resume PHYDM: {e:?}"))?,
            command_deadline,
        )?;
        let plan = txpower::calculate(
            c.logical,
            txpower::Config {
                country: *b"US",
                rfe: c.calibration.rfe_option,
                paths: c.paths,
                channel: c.channel,
                bandwidth: 0,
            },
        )
        .map_err(|e| alloc::format!("resume gain plan: {e:?}"))?;
        txpower::apply(self.io, &plan, (self.io.now_us() + 100_000).min(deadline))
            .map_err(|e| alloc::format!("resume gain: {e:?}"))?;
        *c.grant = Some(
            coex::receive_path(self.io, c.channel, (self.io.now_us() + 100_000).min(deadline))
                .map_err(|e| alloc::format!("resume coexistence: {e:?}"))?,
        );
        let candidate = connection::select(self.io, c.credentials, (self.io.now_us() + 2_000_000).min(deadline))?;
        let calibrated = rfk::calibrate(
            self.io,
            c.logical,
            rfk::Config { cut: c.id.cut, rfe: c.calibration.rfe_option, paths: c.paths, channel: c.channel },
            (self.io.now_us() + 20_000_000).min(deadline),
        );
        self.io.pause_transmit();
        calibrated.map_err(|e| alloc::format!("resume RFK: {e:?}"))?;
        txpower::apply(self.io, &plan, (self.io.now_us() + 100_000).min(deadline))
            .map_err(|e| alloc::format!("resume calibrated gain: {e:?}"))?;
        let mut joined =
            connection::Connection::associate_until(self.io, c.calibration.mac, &candidate, c.credentials, deadline)?;
        joined.handshake(self.io, (self.io.now_us() + 10_000_000).min(deadline))?;
        *self.connection = joined;
        self.port.link(true)?;
        println!(
            "deck-wifi: private resume: fresh firmware/radio/RFK and new WPA2 association authorized; original DMA and OETH retained"
        );
        Ok(())
    }
    /// Known-owned running/partial-start failure only. Never call while Paused
    /// or Frozen; uncertain state is terminal and no backing is released.
    fn abort_active(&mut self) {
        let _ = self.connection.session.close();
        let _ = self.port.link(false);
        if !self.hardware_active {
            return;
        }
        self.io.pause_transmit();
        self.io.write8(0x100, 0);
        let _ = self.context.device.config_write(4, 2, (self.context.command | 0x402) & !4);
        let deadline = self.io.now_us() + 2_000_000;
        let _ = power::off(self.io, deadline);
        self.hardware_active = false;
    }
}
impl pm::Io for Driver<'_, '_> {
    fn pause(&mut self) -> Result<(), i32> {
        match Driver::pause(self) {
            Ok(()) => Ok(()),
            Err(error) => {
                println!("deck-wifi: private pause failed: {error}");
                self.abort_active();
                Err(pm::BUSY)
            }
        }
    }
    fn resume(&mut self) -> Result<(), i32> {
        match self.rejoin() {
            Ok(()) => Ok(()),
            Err(error) => {
                println!("deck-wifi: private resume failed: {error}");
                self.abort_active();
                Err(pm::BUSY)
            }
        }
    }
}

/// Serve only cached terminal failure; no MMIO/PCI/timer callbacks occur.
pub(super) fn failed(channel: Handle) -> ! {
    let mut session = pm::Session::default();
    session.fail();
    let mut channel = Some(channel);
    let mut pending = None;
    let timer = sys::notify_create().ok();
    struct Never;
    impl pm::Io for Never {
        fn pause(&mut self) -> Result<(), i32> {
            Err(pm::BUSY)
        }
        fn resume(&mut self) -> Result<(), i32> {
            Err(pm::BUSY)
        }
    }
    loop {
        control(&mut channel, &mut pending, &mut session, &mut Never);
        if let Some(timer) = timer {
            let _ = sys::notify_wait(timer, sys::after_ms(5));
        } else {
            sys::yield_now();
        }
    }
}
fn control(
    channel: &mut Option<Handle>,
    pending: &mut Option<[u8; 32]>,
    session: &mut pm::Session,
    io: &mut impl pm::Io,
) {
    let Some(ch) = *channel else {
        return;
    };
    if pending.is_none() {
        let mut bytes = [0; 64];
        let mut handles = [Handle(0); 64];
        match sys::channel_read(ch, &mut bytes, &mut handles, 0) {
            Ok((n, count)) => {
                for &h in &handles[..count] {
                    let _ = sys::close(h);
                }
                let reply = session.handle(&bytes[..n], count, io);
                if let Some(r) = pm::Reply::decode(&reply) {
                    println!(
                        "deck-wifi: private power op={} sequence={} status={} state={:?}",
                        r.op, r.sequence, r.status, r.state
                    );
                }
                *pending = Some(reply);
            }
            Err(Error::TimedOut | Error::ShouldWait) => return,
            Err(Error::PeerClosed) if session.peer_closed(false) => {
                println!("deck-wifi: healthy Running power peer closed; endpoint detached");
                let _ = sys::close(ch);
                *channel = None;
                return;
            }
            Err(_) => {
                session.fail();
                let _ = sys::close(ch);
                *channel = None;
                return;
            }
        }
    }
    if let Some(bytes) = pending {
        match sys::channel_write(ch, bytes, &[]) {
            Ok(()) => *pending = None,
            Err(Error::ShouldWait) => {}
            Err(_) => {
                session.peer_closed(true);
                *pending = None;
                let _ = sys::close(ch);
                *channel = None;
            }
        }
    }
}
pub(super) fn serve<'a, 'fw>(
    io: &'a mut Native,
    connection: &'a mut connection::Connection,
    ethernet: Handle,
    power: Handle,
    context: Context<'a, 'fw>,
) -> ! {
    fn stop_initial(io: &mut Native, connection: &mut connection::Connection, device: &Device) {
        let _ = connection.session.close();
        io.pause_transmit();
        io.write8(0x100, 0);
        if let Ok(command) = device.config_read(4, 2) {
            let _ = device.config_write(4, 2, (command | 0x402) & !4);
        }
        let deadline = io.now_us() + 2_000_000;
        let _ = power::off(io, deadline);
    }
    let caps = match Caps::read(context.device) {
        Ok(c) => c,
        Err(e) => {
            println!("deck-wifi: private owner setup failed: {e}");
            stop_initial(io, connection, context.device);
            failed(power)
        }
    };
    let port = match network::Port::new(ethernet) {
        Ok(p) => p,
        Err(e) => {
            println!("deck-wifi: private OETH setup failed: {e}");
            stop_initial(io, connection, context.device);
            failed(power)
        }
    };
    let mut owner = Driver { io, connection, port, context, caps, hardware_active: true };
    let mut session = pm::Session::default();
    let mut channel = Some(power);
    let mut pending = None;
    let mut terminal_reported = false;
    loop {
        control(&mut channel, &mut pending, &mut session, &mut owner);
        if session.state() == State::Failed && owner.hardware_active {
            owner.abort_active();
        }
        let state = session.state();
        let result = if state == State::Running && pending.is_none() {
            owner.port.step(owner.io, owner.connection)
        } else {
            owner.port.dormant()
        };
        if !matches!(result, Ok(true)) && session.state() != State::Failed {
            println!("deck-wifi: private owner OETH/RSN failure {result:?}; retaining resources");
            if state == State::Running {
                owner.abort_active();
            }
            session.fail();
            if let Some(reply) = pending.as_mut() {
                if let Some(failed) = pm::quarantine_reply(reply) {
                    *reply = failed;
                }
            }
        }
        if session.state() == State::Failed && !terminal_reported {
            owner.port.report();
            owner.connection.report();
            terminal_reported = true;
        }
        // This wait never accesses the radio, even in a held PCI transition.
        let _ = sys::notify_wait(owner.io.timer, sys::after_ms(if session.state() == State::Running { 1 } else { 5 }));
    }
}
