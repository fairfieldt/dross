//! Private VAIO EC/SPIC suspend participant. pcid owns chipset restoration (including the M1533
//! interrupt router); the APM1 endpoint owns sleep AML and PM1/GPE saves. Neither operation is
//! repeated here. In particular, keep the interpreter, EC handler, grants and IRQ bindings alive.
use super::*;
use acpi_runtime::DENIED;
use dross_rt::protocol::vaio_sleep::{Gate, Op, Request as SleepRequest, Status};

const OWNER: u64 = 1 << 15;
const GPE0_EN: u16 = 0x8020; // R0248E0 FADT: 16-byte GPE0 block at 0x8018; EC0._GPE == 1.
const ISA: &CStr = c"\\_SB.PCI0.ISA";
const EC: &CStr = c"\\_SB.PCI0.ISA.EC0";

/// Read the AML view of the nine interrupt links. Unused pins can be off. Both OHCI
/// links must be on; the VAIO's _PRS offers IRQ 9 alone. Don't route missing pins anew
/// behind retained IRQ bindings or mask errors in _STA/_CRS as "off".
fn routes(runtime: &mut Runtime) -> Result<u16> {
    acpid::vaio_routes::snapshot(|name| {
        let link = path(ISA, name);
        Ok((integer(runtime, &link, "_STA")?, resources_of(runtime, &link, "_CRS").ok_or(DENIED)?))
    })
}

fn ec_window(runtime: &mut Runtime, host: &Platform) -> Result<[u8; 3]> {
    runtime.with_global_lock(LOCK_MS, || Ok([host.ec_read(0x9b)?, host.ec_read(0x9c)?, host.ec_read(0x9d)?]))?
}

fn validate(runtime: &mut Runtime, host: &Platform) -> Result<()> {
    // ECOK is the namespace flag set by _REG at startup. Do not run methods which would use the
    // BIOS's SMI mailbox instead of our EC if it's false. SCI delivery and EC GPE must be on.
    if runtime.acpi_mode_on()?
        && host.has_vaio_sci()
        && host.io_read(GPE0_EN, 1)? & 2 != 0
        && integer(runtime, EC, "ECOK")? == 1
        && integer(runtime, EC, "_GPE")? == 1
    {
        Ok(())
    } else {
        Err(DENIED)
    }
}

#[derive(Default)]
struct Hardware {
    saved: Option<(u16, u8)>, // AML links and backlight byte
}

impl Hardware {
    fn transition(&mut self, r: SleepRequest, runtime: &mut Runtime, host: &Platform, spic: &mut Spic) -> Status {
        use Status::*;
        let refusal = if matches!(r.op, Op::Wake | Op::Cancel) { Uncertain } else { Refused };
        // APM1 completed (including _WAK on rollback) before CANCEL or WAKE. Never touch the
        // window through a stale mapping. Sony's _PTS takes its own copy of the descriptor, so
        // PARK must *not* call _DIS the way a live stop does.
        if let Err(status) = validate(runtime, host) {
            println!("acpid: EC/SCI mode, binding or GPE not ready ({status})");
            return refusal;
        }
        let Ok(lines) = routes(runtime) else {
            println!("acpid: cannot verify PCI interrupt links");
            return refusal;
        };
        let expected = [spic::irq_select(SPIC_LINE).unwrap(), SPIC_BASE as u8, (SPIC_BASE >> 8) as u8];
        let Ok(window) = ec_window(runtime, host) else { return refusal };
        let Ok(Ok(light)) = runtime.with_global_lock(LOCK_MS, || host.ec_read(0x96)) else {
            return refusal;
        };
        if matches!(r.op, Op::Check | Op::Park) {
            if window != expected || spic.seat.is_none() || sys::clock() >= r.deadline {
                return Refused;
            }
            if r.op == Op::Check {
                return Done;
            }
            self.saved = Some((lines, light));
            if spic::park(&mut Window(host)).is_err() {
                return Uncertain;
            }
            spic.seat.as_mut().unwrap().mouse(0, 0, 0, 0);
            spic.middle = false;
            spic.held = None;
            if spic
                .seat
                .as_mut()
                .unwrap()
                .release_reset_hid(true, true, r.deadline.min(sys::after_ms(100)))
                .is_err()
                || sys::irq_ack(spic.irq).is_err()
            {
                return Uncertain;
            }
        } else {
            let Some((before, saved_light)) = self.saved else { return Uncertain };
            if before != lines {
                println!("acpid: PCI link mismatch before {before:#x}, now {lines:#x}");
                return Uncertain;
            }
            if window != expected {
                let template = resources::io_and_irq(SPIC_BASE, spic::WINDOW as u8, SPIC_LINE);
                if runtime.evaluate(&path(&spic.device, "_SRS"), &[Arg::Buffer(&template)]).is_err() || ec_window(runtime, host) != Ok(expected) {
                    return Uncertain;
                }
            }
            if light != saved_light
                && runtime.with_global_lock(LOCK_MS, || {
                    host.ec_write(0x96, saved_light)?;
                    host.ec_read(0x96)
                }) != Ok(Ok(saved_light))
            {
                return Uncertain;
            }
            host.service_sci(false); // poll and ack even if the PIC lost an edge
            if runtime.drain_work_bounded().is_err() || validate(runtime, host).is_err() {
                return Uncertain;
            }
            if sys::irq_ack(spic.irq).is_err() || spic::reactivate(&mut Window(host), spic.bluetooth).is_err() {
                return Uncertain;
            }
            self.saved = None;
        }
        if sys::clock() < r.deadline { Done } else { Uncertain }
    }
}

pub(super) struct Owner {
    ch: Option<Handle>,
    gate: Gate,
    hw: Hardware,
}
impl Owner {
    pub(super) fn new(b: &Bootstrap, wake: Handle) -> Self {
        let ch = b.handle("s3-owner").filter(|&ch| {
            if let Err(error) = sys::channel_bind(ch, wake, OWNER) {
                println!("acpid: EC sleep unavailable: {error:?}");
                let _ = sys::close(ch);
                false
            } else {
                true
            }
        });
        Self {
            ch,
            gate: Gate::default(),
            hw: Hardware::default(),
        }
    }
    pub(super) fn parked(&self) -> bool {
        self.gate.parked()
    }

    /// Called before normal device dispatch. Don't replay a parked SPIC edge as fresh input.
    pub(super) fn service(&mut self, runtime: &mut Runtime, host: &Platform, started: &mut Started, bits: u64, firmware_running: bool) -> u64 {
        let was_parked = self.parked();
        if let Some(ch) = self.ch {
            let hw = &mut self.hw;
            if let Err(error) = self.gate.poll(ch, |r| {
                let Some(spic) = started.spic.as_mut().filter(|_| started.ec && firmware_running) else {
                    return if matches!(r.op, Op::Wake | Op::Cancel) {
                        Status::Uncertain
                    } else {
                        Status::Refused
                    };
                };
                host.begin_startup(r.deadline.saturating_sub(sys::clock()).div_ceil(1_000_000).min(5_000));
                let status = hw.transition(r, runtime, host, spic);
                host.startup_complete();
                println!("acpid: EC/SPIC {:?} epoch {}: {status:?}", r.op, r.epoch);
                status
            }) {
                println!("acpid: detached EC sleep channel: {error:?}");
                let _ = sys::close(ch);
                self.ch = None;
            }
        }
        if self.parked() && firmware_running && bits & SCI_BIT != 0 {
            // Shared IRQ9 must still open for PCI peers before APM1 prepares, and after its
            // rollback. While APM1 has firmware parked, its control path owns SCI handling.
            host.service_sci(true);
            host.begin_operation();
            let result = runtime.drain_work_bounded();
            host.startup_complete();
            if let Err(status) = result {
                println!("acpid: parked SCI work did not drain ({status})");
            }
        }
        if was_parked { bits & !SPIC } else { bits }
    }
}
