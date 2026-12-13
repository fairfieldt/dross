//! Private synchronous control path; no public power protocol or caller-
//! supplied PM1 values. The request comes from init with its lifecycle held.
use dross_abi::pm;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    println,
    protocol::vaio_sleep::{Op, Request, Status},
    sys,
};
use powerd::vaio_plan::{self, Io, Mode, Outcome};

fn exchange<const N: usize>(ch: Handle, bytes: &[u8], deadline: u64) -> Result<[u8; N], Error> {
    sys::channel_write(ch, bytes, &[])?;
    let mut b = [0; N];
    let mut h = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, count) = sys::channel_read(ch, &mut b, &mut h, deadline)?;
    for handle in &h[..count] {
        let _ = sys::close(*handle);
    }
    if n != N || count != 0 || sys::clock() >= deadline {
        return Err(Error::InvalidArgs);
    }
    Ok(b)
}
struct Control<'a> {
    b: &'a Bootstrap,
    epoch: u64,
    seq: u64,
    req: pm::Request,
}
fn q(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
impl Control<'_> {
    fn firmware(&mut self, op: u32, expected: u32) -> Status {
        self.seq += 1;
        let mut b = [0; 16];
        b[..4].copy_from_slice(b"APM1");
        b[4..8].copy_from_slice(&op.to_le_bytes());
        b[8..].copy_from_slice(&self.seq.to_le_bytes());
        let Some(ch) = self.b.handle("s3-acpi") else {
            return Status::Refused;
        };
        let Ok(r) = exchange::<64>(ch, &b, sys::after_ms(15_000)) else {
            return Status::Uncertain;
        };
        if &r[..4] != b"APA1" || r[4..16] != b[4..16] || r[48..] != [0; 16] {
            return Status::Uncertain;
        }
        let state = u32::from_le_bytes(r[20..24].try_into().unwrap());
        if state == 3
            && (1..=i32::MAX).contains(&i32::from_le_bytes(r[16..20].try_into().unwrap()))
            && r[24..48] == [0; 24]
        {
            return Status::Refused; // checked firmware failure; explicit abort required
        }
        if state != expected || r[16..20] != [0; 4] {
            return Status::Uncertain;
        }
        if op == 2 {
            self.req.earliest_fire_ns = q(&r, 24);
            self.req.pm1a_sleep_value = q(&r, 32);
            self.req.pm1b_sleep_value = q(&r, 40);
            if self.req.validate(sys::clock()).is_err() {
                return Status::Refused;
            }
        } else if r[24..48] != [0; 24] {
            return Status::Uncertain;
        }
        Status::Done
    }
}
impl Io for Control<'_> {
    fn firmware_check(&mut self) -> bool {
        let status = self.firmware(5, 0);
        if status != Status::Done {
            println!("powerd: S3 firmware check: {status:?}");
        }
        status == Status::Done
    }
    fn owner(&mut self, name: &str, op: Op) -> Status {
        let Some(ch) = self.b.handle(&alloc::format!("s3/{name}")) else {
            return Status::Refused;
        };
        let r = Request {
            op,
            epoch: self.epoch,
            deadline: sys::after_ms(match (op, name) {
                (Op::Check, _) => 3_000,
                (Op::Wake | Op::Cancel, "atad") => 60_000, // repeat the physical 64 MiB DMA/PIO proof
                _ => 30_000,
            }),
        };
        let result = exchange::<32>(ch, &r.encode(), r.deadline)
            .ok()
            .and_then(|b| r.status(&b, 0))
            .unwrap_or(Status::Uncertain);
        println!("powerd: S3 {op:?} {name}: {result:?}");
        result
    }
    fn prepare(&mut self) -> Status {
        let s = self.firmware(1, 1);
        if s == Status::Done {
            self.firmware(2, 2)
        } else {
            s
        }
    }
    fn kernel(&mut self, rehearse: bool) -> Outcome {
        let ch = self.b.handle("system-reset").unwrap();
        for op in [pm::PREFLIGHT, pm::ENTER] {
            self.req.operation = op;
            if self.req.validate(sys::clock()).is_err() {
                return Outcome::Denied;
            }
            let flags = sys::system_suspend(ch, &self.req);
            println!("powerd: S3 kernel op {op}: {flags:?}");
            match flags {
                Ok(pm::PRE_ENTRY_REFUSED) => return Outcome::Denied,
                Ok(pm::KERNEL_READY) if op == pm::PREFLIGHT && rehearse => {
                    return Outcome::Rehearsed;
                }
                Ok(pm::KERNEL_READY) if op == pm::PREFLIGHT => continue,
                Ok(pm::KERNEL_READY) => return Outcome::NoSleep,
                Ok(flags) if op == pm::ENTER && flags == pm::KERNEL_READY | pm::RESUMED => {
                    return Outcome::Resumed;
                }
                Err(_) if op == pm::PREFLIGHT => return Outcome::Denied, // validation only
                _ => return Outcome::Retained,
            }
        }
        unreachable!()
    }
    fn finish(&mut self, woke: bool) -> bool {
        self.firmware(if woke { 3 } else { 4 }, 0) == Status::Done
    }
}
pub fn step(b: &Bootstrap, ch: Handle, running: bool) {
    let mut bytes = [0; 17];
    let Ok((16, 0)) = sys::channel_read(ch, &mut bytes, &mut [], 0) else {
        return;
    };
    let mode = match &bytes[..4] {
        b"S3CK" => Mode::Check,
        b"S3PC" => Mode::Rehearse,
        b"S3GO" => Mode::Sleep,
        _ => return,
    };
    let epoch = q(&bytes, 8);
    if bytes[4..8] != [0; 4] || epoch == 0 {
        return;
    }
    let names = match b.value("s3-profile") {
        Some("sony-c1msx") => vaio_plan::SONY,
        Some("piix") => vaio_plan::PC,
        _ => &[],
    };
    let vector = b.value_u64("wake-vector").unwrap_or(0);
    let missing = names
        .iter()
        .find(|name| b.handle(&alloc::format!("s3/{name}")).is_none());
    let outcome = if !running || names.is_empty() || b.handle("system-reset").is_none() {
        println!("powerd: S3 unavailable: no running desktop/platform entry route");
        Outcome::Denied
    } else if !(4096..0x100000).contains(&vector) || vector % 4096 != 0 {
        println!("powerd: S3 unavailable: kernel has no usable wake vector");
        Outcome::Denied
    } else if let Some(name) = missing {
        println!("powerd: S3 unavailable: missing owner {name}");
        Outcome::Denied
    } else {
        let mut io = Control {
            b,
            epoch,
            seq: epoch,
            req: pm::Request {
                version: pm::VERSION,
                flags: pm::REPORT_PRE_ENTRY_REFUSAL,
                ..Default::default()
            },
        };
        vaio_plan::attempt(&mut io, names, mode)
    };
    println!("powerd: S3 epoch {epoch}: {outcome:?}");
    bytes[..4].copy_from_slice(match outcome {
        Outcome::Ready => b"S3OK",
        Outcome::Rehearsed => b"S3PC",
        Outcome::Resumed => b"S3UP",
        Outcome::Denied => b"S3NO",
        Outcome::NoSleep => b"S3NS",
        Outcome::Retained => b"S3XX",
    });
    let _ = sys::channel_write(ch, &bytes[..16], &[]);
    if outcome == Outcome::Retained {
        // Unproven hardware state. Do not run periodic CPU policy, drive
        // session end, or restart any owner on this path.
        loop {
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(60));
        }
    }
}
