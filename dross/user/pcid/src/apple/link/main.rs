// SPDX-License-Identifier: GPL-2.0-or-later
//! Trusted J413 cold-link, retained mapping and read-only topology diagnostics.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[path = "native.rs"]
mod native;

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod target {
    use super::*;
    use native::{Native, PinCtrl, Seed};
    use pcid::apple::{
        self,
        link::{Engine, Fault, GpioState, MAX_RUN_NS},
    };

    struct Pins(apple_pinctrl::client::Client);
    impl Pins {
        fn observed(value: apple_pinctrl::Observation) -> GpioState {
            println!(
                "apple-pcie-link: AP166 raw={:#x} asserted={} owner_asserted={} sample={} GPIO-power={:#x} power_sample={} uncertain={}",
                value.raw,
                value.reset_asserted,
                value.owner_asserted,
                value.measured_ns,
                value.power.raw,
                value.power.measured_ns,
                value.uncertain || value.power.uncertain
            );
            GpioState {
                bank_active_stable: value.bank_active_stable() && !value.uncertain,
                asserted: value.reset_asserted,
            }
        }
    }
    impl PinCtrl for Pins {
        fn read_state(&mut self, deadline: u64) -> Result<GpioState, Fault> {
            self.0
                .read_state(deadline)
                .map(Self::observed)
                .map_err(|e| {
                    println!("apple-pcie-link: AP166 ReadState {e:?}");
                    Fault::Transport
                })
        }
        fn assert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault> {
            let value = self.0.assert_reset(deadline).map_err(|e| {
                println!("apple-pcie-link: AP166 AssertReset {e:?}");
                Fault::Transport
            })?;
            if !value.owner_asserted
                || !value.reset_asserted
                || !apple_pinctrl::reset_asserted(value.raw)
            {
                return Err(Fault::Reset);
            }
            Ok(Self::observed(value))
        }
        fn deassert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault> {
            let value = self.0.deassert_reset(deadline).map_err(|e| {
                println!("apple-pcie-link: AP166 DeassertReset {e:?}");
                Fault::Transport
            })?;
            if value.owner_asserted
                || value.reset_asserted
                || !apple_pinctrl::reset_deasserted(value.raw)
            {
                return Err(Fault::Reset);
            }
            Ok(Self::observed(value))
        }
    }
    fn header(name: &str, header: Option<apple::Header>) {
        if let Some(h) = header {
            if h.absent() {
                println!("apple-pcie-link: {name} absent identity={:#x}", h.words[0]);
            } else {
                println!(
                    "apple-pcie-link: {name} vendor={:#06x} device={:#06x} pci_revision={:#x} class={:#x} header={:#x} command={:#x} inherited_BME={:?}",
                    h.vendor(),
                    h.device(),
                    h.pci_revision(),
                    h.class(),
                    h.header_type(),
                    h.command(),
                    h.bus_master_enabled()
                );
                if h.header_type() & 0x7f == 0 {
                    println!(
                        "apple-pcie-link: {name} raw_BARS={:08x?}; sizes unprobed, no BAR mapping",
                        h.raw_bars()
                    );
                }
            }
        }
    }
    fn finish(engine: &mut Engine<Native<Pins>>, deadline: u64) {
        apple::link::cold_progress::note(apple::link::cold_progress::Stage::FinishEntry, 0, 0);
        if engine.custody().cold_mode() {
            let mode = engine.custody().mode();
            let result = engine.establish_cold_deny(deadline);
            let (topology, passive) = if result.is_ok() {
                engine.continue_cold_mode(mode, deadline)
            } else { (None, None) };
            if let Some(name) = mode.diagnostic_name() {
                let terminal = passive.as_ref().or(topology.as_ref()).unwrap_or(&result);
                let op = if passive.is_some() { dross_abi::pcie_cold_deny::PASSIVE1 }
                    else if topology.is_some() { dross_abi::pcie_cold_deny::TOPOLOGY }
                    else { dross_abi::pcie_cold_deny::CHECK };
                apple::link::cold_progress::note(apple::link::cold_progress::Stage::DiagnosticTerminal,
                    op, if terminal.is_ok() { 1 } else { 2 });
                println!("apple-pcie-link: {name} terminal phase={:?} result={terminal:?} original_deadline={deadline}", engine.phase());
            }
            println!(
                "apple-pcie-link: cold deny result={result:?} original_deadline={deadline}; retained, no Domain/MAP conversion"
            );
            if let Some(result)=passive{
                println!("apple-pcie-link: cold passive1 result={result:?} phase={:?} original_deadline={deadline}",engine.phase());
                engine.cold_custody().print_cold_passive_evidence();
            }
            if let Some(result)=topology{
                println!("apple-pcie-link: cold topology result={result:?} phase={:?} original_deadline={deadline}",engine.phase());
                engine.cold_custody().print_cold_topology_evidence();
            }
            engine.cold_custody().print_cold_evidence();
            return;
        }
        match engine.map_retained_probe(deadline) {
            Ok(proof) => println!(
                "apple-pcie-link: retained mapping only group={:#x} IOVA={:#x} bytes={} sampled={}..{}; no BME/MSI/RID/firmware/data activation",
                proof.group, proof.iova, proof.bytes, proof.started_ns, proof.finished_ns
            ),
            Err(error) => {
                println!(
                    "apple-pcie-link: retained mapping STOP {error:?}; no retry/unmap/reclaim; reset required"
                );
                return;
            }
        }
        let inventory = engine.inventory_retained_topology(deadline);
        println!(
            "apple-pcie-link: retained topology result={inventory:?}; diagnostic inventory only"
        );
        // Raw diagnostics are emitted after the bounded hardware operation.
        // They grant no passive/RAM, DMA or current kernel fault eligibility.
        if let Some(capture) = engine.retained_topology_capture() {
            println!(
                "apple-pcie-link: retained topology complete={} fault={:?} parser={:?} chip={:#x} chip_sample={} map_sample={}..{} sample={}..{} deadline={} pointer={:?}->{:?} cores={:?}",
                capture.complete,
                capture.fault,
                capture.parser_error,
                capture.chip_raw,
                capture.chip_finished_ns,
                capture.mapping.started_ns,
                capture.mapping.finished_ns,
                capture.started_ns,
                capture.finished_ns,
                capture.deadline,
                capture.erom_pointer,
                capture.erom_pointer_after,
                capture.cores
            );
            println!(
                "apple-pcie-link: retained topology group before={:08x?} after={:08x?}",
                capture.before, capture.after
            );
            for (name, words) in [("raw", &capture.raw), ("audit", &capture.audit)] {
                for (index, chunk) in words.chunks(8).enumerate() {
                    println!(
                        "apple-pcie-link: retained topology {name} index={} words={chunk:08x?}",
                        index * 8
                    );
                }
            }
        }
        if inventory.is_err() {
            return;
        }
        if let Err(error) = engine.custody().ready() {
            println!("apple-pcie-link: ready delivery {error:?}; group retained");
        }
        if engine.custody().mode() == apple::link::cold_deny::Mode::Wifi {
            engine.cold_custody().wifi();
        }
    }
    fn wait_for_released_group<P: PinCtrl>(hardware: &Native<P>) {
        use dross_abi::pcie_dependent as s;
        let mut waited = 0u64;
        loop {
            match hardware.dma_group_state() {
                Some(Err(error)) => {
                    // Not silently: on #283 a syscall-number clash made every query fail and the wait never ran.
                    println!("apple-pcie-link: restart without handoff: DMA group state unavailable ({error:?}); not waiting for the release");
                    return;
                }
                None | Some(Ok(s::GROUP_FREE)) => {
                    if waited > 0 {
                        println!("apple-pcie-link: restart without handoff: DMA group released after {waited} ms");
                    }
                    return;
                }
                Some(Ok(state)) => {
                    if waited == 5_000 {
                        println!("apple-pcie-link: restart without handoff: DMA group not released (state {state}); the link stays untouched");
                    }
                    let pause = if waited < 5_000 { 20 } else { 10_000 };
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(pause));
                    waited += pause;
                }
            }
        }
    }
    pub fn run(boot: Handle) -> Result<i32, dross_rt::Error> {
        let mut seed = Seed::receive(boot)?;
        let owned = seed.pinctrl.take().ok_or(dross_rt::Error::BadHandle)?;
        // A later run of the service reuses the same endpoint: its request IDs continue from the clock.
        let pins = if seed.service_start > 1 {
            apple_pinctrl::client::Client::resumed(owned.as_handle().as_raw())?
        } else {
            apple_pinctrl::client::Client::new(owned.as_handle().as_raw())?
        };
        let _ = owned.into_raw(); // Client now owns this actual checked endpoint.
        let mut hardware = Native::new(seed, Pins(pins))?;
        if hardware.adopted() {
            // The cold path ran in an earlier run this boot; the link is kept and the chip is off.
            hardware.wifi();
            return Ok(0);
        }
        if hardware.restarted() && hardware.mode() == apple::link::cold_deny::Mode::Wifi {
            // A later run with no handoff: the run before ended without one (a crash or a failed start). Its DMA
            // group's release may still be running in the dead run's teardown, or waiting for Bluetooth, and it ends
            // by taking the link down: touch nothing until the kernel reports the group free (run 274 reset hallow
            // when both happened at once). Sealed, or never free: Wi-Fi stays off without touching the hardware.
            wait_for_released_group(&hardware);
            // The chip may still be powered and linked; power it off as radio-off does, so the cold path starts from
            // a cold link.
            let off_by = sys::clock().checked_add(MAX_RUN_NS).ok_or(dross_rt::Error::InvalidArgs)?;
            match Engine::new(&mut hardware).power_off(off_by) {
                Ok(()) => println!("apple-pcie-link: restart without handoff: chip powered off before the cold path"),
                Err(failure) => println!("apple-pcie-link: restart without handoff: power-off failed {failure:?}; trying the cold path"),
            }
            if let Some([command, memory, prefetch]) = hardware.reset_root_windows() {
                if [command, memory, prefetch] != [0, 0, 0x0001_0001] {
                    println!("apple-pcie-link: restart without handoff: root COMMAND {command:#x}, windows {memory:#x}/{prefetch:#x} back to the cold path's 0, 0/0x10001");
                }
            }
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(100));
        }
        let mut engine = Engine::new(hardware);
        if !engine.custody().start_progress_observer()? {
            println!("apple-pcie-link: progress observer startup timed out; retained without admission");
            // The observer borrows the exact factory slot. Never drop/reuse it
            // even when startup has not completed on another CPU.
            loop {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(100));
            }
        }
        let deadline = sys::clock()
            .checked_add(MAX_RUN_NS)
            .ok_or(dross_rt::Error::InvalidArgs)?;
        match engine.bring_up(deadline) {
            Ok(observation) => {
                println!(
                    "apple-pcie-link: actual link UP observed {}..{}; before={:?} after={:?}; no DMA/RF/firmware operation",
                    observation.started_ns,
                    observation.finished_ns,
                    observation.before,
                    observation.after
                );
                match engine.number_root_bus(deadline) {
                    Ok(proof) => {
                        println!(
                            "apple-pcie-link: root buses before={:#010x} after={:#010x} assigned={} sampled={}..{}; command and BAR0/1 unchanged, MSICFG={:#x} unchanged",
                            proof.before.words[6],
                            proof.after.words[6],
                            proof.assigned,
                            proof.started_ns,
                            proof.finished_ns,
                            proof.msi_config
                        );
                        println!(
                            "apple-pcie-link: all 64 raw RID2SID unchanged={:08x?}; no route/MSI/BME/BAR write",
                            proof.routes
                        );
                        match engine.inventory() {
                            Ok(inventory) => {
                                header("root00:00.0", inventory.root);
                                header("wifi01:00.0", inventory.wifi);
                                header("bluetooth01:00.1", inventory.bluetooth);
                                for cap in inventory.wifi_caps {
                                    println!(
                                        "apple-pcie-link: wifi capability offset={:#x} id={:#x} next={:#x} raw={:#x}",
                                        cap.offset, cap.id, cap.next, cap.header
                                    );
                                }
                                let both = inventory.blocked.is_none()
                                    && inventory
                                        .wifi
                                        .is_some_and(|h| h.bus_master_enabled() == Some(false))
                                    && inventory
                                        .bluetooth
                                        .is_some_and(|h| h.bus_master_enabled() == Some(false));
                                if both {
                                    println!(
                                        "apple-pcie-link: OBSERVED expected Wi-Fi/BT PCI identities with BME off; chip/OTP and DMA transport remain unqualified"
                                    );
                                    match engine.size_wifi_bars(deadline) {
                                        Ok(proof) => {
                                            for size in proof.sizes {
                                                println!(
                                                    "apple-pcie-link: OBSERVED Wi-Fi BAR offset={:#x} mask_low={:#x} mask_high={:#x} bytes={:#x}; exact original restored, no BAR assignment/mapping",
                                                    size.offset,
                                                    size.mask_low,
                                                    size.mask_high,
                                                    size.bytes
                                                );
                                            }
                                            println!(
                                                "apple-pcie-link: sizing audit PASS sampled={}..{}; root/Wi-Fi/BT COMMANDs zero, complete BARs restored, port-MSICFG/RID/windows/other function unchanged; no MMIO chip/OTP access",
                                                proof.started_ns, proof.finished_ns
                                            );
                                            match engine.identify_chip(deadline) {
                                                Ok(registers) => {
                                                    println!(
                                                        "apple-pcie-link: OBSERVED chipid raw={:#010x} chip={:#x} revision={} package={} core_count_field={} soc_type={} sampled={}..{}; BAR0 bus={:#x} cpu={:#x} BAR2 bus={:#x} root MEM={:#x} prefetch={:#x} selector={:#x}->{:#x}; BME off, BT/MSI/RIDs unchanged, no firmware/RF/DMA",
                                                        registers.identity.raw,
                                                        registers.identity.chip,
                                                        registers.identity.revision,
                                                        registers.identity.package,
                                                        registers.identity.core_count_field,
                                                        registers.identity.soc_type,
                                                        registers.started_ns,
                                                        registers.finished_ns,
                                                        registers.placement.bar0_bus,
                                                        registers.placement.bar0_cpu,
                                                        registers.placement.bar2_bus,
                                                        registers.placement.memory_window,
                                                        registers.placement.disabled_prefetch,
                                                        registers.selector_before,
                                                        registers.selector_after
                                                    );
                                                    finish(&mut engine, deadline);
                                                }
                                                Err(error) => println!(
                                                    "apple-pcie-link: registers STOP phase={:?} fault={:?} possibly_mutated={} last_port={:?}; no late store, rollback, retry or DMA",
                                                    error.phase,
                                                    error.fault,
                                                    error.retained,
                                                    error.last_port
                                                ),
                                            }
                                        }
                                        Err(error) => println!(
                                            "apple-pcie-link: sizing STOP phase={:?} fault={:?} possibly_mutated={} last_port={:?}; no assignment, late restore or retry",
                                            error.phase,
                                            error.fault,
                                            error.retained,
                                            error.last_port
                                        ),
                                    }
                                } else {
                                    println!(
                                        "apple-pcie-link: UNAVAILABLE function missing/changed, BME state, or link loss; inherited group retained"
                                    );
                                }
                            }
                            Err(error) => println!(
                                "apple-pcie-link: inventory UNAVAILABLE {error:?}; no BAR fallback; group retained"
                            ),
                        }
                    }
                    Err(error) => println!(
                        "apple-pcie-link: bridge STOP phase={:?} fault={:?} possibly_mutated={} last_port={:?}; no endpoint read, rollback or retry",
                        error.phase, error.fault, error.retained, error.last_port
                    ),
                }
            }
            Err(error) => println!(
                "apple-pcie-link: STOP phase={:?} fault={:?} possibly_mutated={} last_port={:?}; no rollback or retry",
                error.phase, error.fault, error.retained, error.last_port
            ),
        }
        engine.custody().print_trace();
        println!(
            "apple-pcie-link: retain phase={:?} possibly_mutated={}; MMIO pages and group state held until watchdog reset",
            engine.phase(),
            engine.retained()
        );
        // The bounded hardware runner supplies the mandatory watchdog. Neither
        // failure nor a trained link is a quiescent teardown/close proof.
        loop {
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(100));
        }
    }
}

fn main(boot: Handle) -> i32 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    match target::run(boot) {
        Ok(code) => code,
        Err(error) => {
            println!(
                "apple-pcie-link: bootstrap/authority failure {error:?}; no hardware sequence begun"
            );
            3
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = sys::close(boot);
        println!("apple-pcie-link: unsupported platform");
        3
    }
}
