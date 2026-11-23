//! Private exchanges with the Deck's existing device and firmware owners.

use crate::{
    coordinator::{
        EnterOutcome, StepError,
        StepError::{Refused, Uncertain},
    },
    deck_wifi as wifi,
};
use dross_abi::pm::x86 as pm;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};

type PhaseResult<T> = Result<T, StepError<Error>>;

pub fn phase_error(error: StepError<Error>) -> Error {
    match error {
        Refused(error) | Uncertain(error) => error,
        StepError::Cancelled => Error::Busy,
    }
}

pub const PCI_FREEZE: u8 = 1;
pub const PCI_RESTORE: u8 = 2;
pub const PCI_THAW: u8 = 3;
// Private pcid::power::CANCEL_RESTORE.
pub const PCI_CANCEL_RESTORE: u8 = 5;
pub const ACPI_PREPARE: u32 = 1;
pub const ACPI_ARM: u32 = 2;
pub const ACPI_WAKE: u32 = 3;
pub const ACPI_ABORT: u32 = 4;

pub fn receive<const N: usize>(channel: Handle, deadline: u64) -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, count) = sys::channel_read(channel, &mut bytes, &mut handles, deadline)?;
    for handle in &handles[..count] {
        let _ = sys::close(*handle);
    }
    if n != N || count != 0 {
        return Err(Error::InvalidArgs);
    }
    Ok(bytes)
}

fn q(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
fn d(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

pub struct Owners<'a> {
    bootstrap: &'a Bootstrap,
    epoch: u64,
    usb_sequence: [u8; 2],
    window_sequence: u64,
    touch_sequence: u64,
    wifi_sequence: u64,
    acpi_sequence: u64,
    request: pm::Request,
    kernel_ready: bool,
    acpi_needs_abort: bool,
}

impl<'a> Owners<'a> {
    pub fn new(bootstrap: &'a Bootstrap, epoch: u64, report_refusal: bool) -> Self {
        Self {
            bootstrap,
            epoch,
            usb_sequence: [0; 2],
            window_sequence: 0,
            touch_sequence: 0,
            wifi_sequence: 0,
            acpi_sequence: 0,
            request: pm::Request {
                version: pm::VERSION,
                flags: if report_refusal {
                    pm::REPORT_PRE_ENTRY_REFUSAL
                } else {
                    0
                },
                ..pm::Request::default()
            },
            kernel_ready: false,
            acpi_needs_abort: false,
        }
    }

    pub fn start_cycle(&mut self, epoch: u64) {
        self.epoch = epoch;
        self.kernel_ready = false;
    }

    pub fn acpi_needs_abort(&self) -> bool {
        self.acpi_needs_abort
    }

    pub fn gpu_ready(&self) -> Result<(), Error> {
        let bytes = receive::<8>(self.handle("gpu")?, sys::after_ms(10_000))?;
        gpu_result(bytes).map_err(phase_error)
    }

    fn handle(&self, name: &str) -> Result<Handle, Error> {
        self.bootstrap.handle(name).ok_or(Error::BadHandle)
    }

    fn exchange<const N: usize>(
        &self,
        name: &str,
        request: &[u8],
        deadline: u64,
        limit_ms: u64,
    ) -> PhaseResult<[u8; N]> {
        let deadline = deadline.min(sys::after_ms(limit_ms));
        let channel = self.handle(name).map_err(Refused)?;
        if sys::clock() >= deadline {
            return Err(Refused(Error::TimedOut));
        }
        sys::channel_write(channel, request, &[]).map_err(|error| {
            if error == Error::ShouldWait {
                Refused(error)
            } else {
                Uncertain(error)
            }
        })?;
        let response = receive(channel, deadline).map_err(Uncertain)?;
        if sys::clock() >= deadline {
            return Err(Uncertain(Error::TimedOut));
        }
        Ok(response)
    }

    pub fn gpu(&self, opcode: u32, deadline: u64) -> PhaseResult<()> {
        gpu_result(self.exchange("gpu", &opcode.to_le_bytes(), deadline, 10_000)?)
    }

    pub fn usb(&mut self, index: usize, suspend: bool, deadline: u64) -> PhaseResult<()> {
        let name = ["usb0", "usb1"][index];
        let sequence = &mut self.usb_sequence[index];
        *sequence = sequence.checked_add(1).ok_or(Refused(Error::NoResources))?;
        let token = *sequence;
        let request = [
            b'U',
            b'P',
            b'M',
            b'1',
            if suspend { 1 } else { 2 },
            token,
            0,
            0,
        ];
        let reply = self.exchange::<16>(name, &request, deadline, 5000)?;
        if &reply[..4] == b"UPM1" && reply[4] == token && reply[6..8] == [0; 2] {
            let status = q(&reply, 8) as i64;
            if status == 0 && reply[5] == u8::from(suspend) {
                return Ok(());
            }
            if suspend
                && reply[5] == 0
                && let Some(error) = Error::from_status(status)
            {
                return Err(Refused(error));
            }
        }
        println!("powerd: USB{index} response {reply:02x?}");
        Err(Uncertain(Error::Busy))
    }

    pub fn pci(&self, opcode: u8, deadline: u64) -> PhaseResult<()> {
        if opcode == PCI_RESTORE && !self.kernel_ready
            || opcode == PCI_CANCEL_RESTORE && self.kernel_ready
        {
            return Err(Uncertain(Error::AccessDenied));
        }
        let expected = match opcode {
            PCI_FREEZE => 1,
            PCI_RESTORE | PCI_CANCEL_RESTORE => 2,
            PCI_THAW => 0,
            _ => return Err(Refused(Error::InvalidArgs)),
        };
        let mut request = [0; 16];
        request[..4].copy_from_slice(b"PPM1");
        request[4] = opcode;
        request[5] = u8::from(opcode == PCI_RESTORE);
        request[8..].copy_from_slice(&self.epoch.to_le_bytes());
        let reply = self.exchange::<32>("pci-power", &request, deadline, 5000)?;
        if &reply[..4] == b"PPM1" && reply[6..8] == [0; 2] && reply[30..32] == [0; 2] {
            let status = q(&reply, 8) as i64;
            let epoch = q(&reply, 16);
            if reply[4] == expected && status == 0 && epoch == self.epoch {
                return Ok(());
            }
            // A preflight refusal leaves pcid Running with no saved functions.
            if opcode == PCI_FREEZE
                && reply[4] == 0
                && epoch < self.epoch
                && d(&reply, 24) == 0
                && let Some(error) = Error::from_status(status)
            {
                return Err(Refused(error));
            }
        }
        println!("powerd: PCI opcode{opcode} response {reply:02x?}");
        Err(Uncertain(Error::Busy))
    }

    pub fn acpi(&mut self, opcode: u32, deadline: u64) -> PhaseResult<()> {
        let expected = match opcode {
            ACPI_PREPARE => 1,
            ACPI_ARM => 2,
            ACPI_WAKE | ACPI_ABORT => 0,
            _ => return Err(Refused(Error::InvalidArgs)),
        };
        self.acpi_sequence = next(self.acpi_sequence)?;
        let request = request(b"APM1", opcode, self.acpi_sequence);
        let reply = self.exchange::<64>("acpi", &request, deadline, 7000)?;
        if &reply[..4] != b"APA1"
            || d(&reply, 4) != opcode
            || q(&reply, 8) != self.acpi_sequence
            || reply[48..] != [0; 16]
        {
            return Err(Uncertain(Error::InvalidArgs));
        }
        let status = d(&reply, 16);
        let state = d(&reply, 20);
        if status != 0 || state != expected {
            println!("powerd: ACPI opcode{opcode} response {reply:02x?}");
            // The owner explicitly records a prep/arm failure and admits
            // checked Abort in this state, even if Prepare itself failed.
            if matches!(opcode, ACPI_PREPARE | ACPI_ARM)
                && (1..=i32::MAX as u32).contains(&status)
                && state == 3
                && reply[24..48] == [0; 24]
            {
                self.acpi_needs_abort = true;
                return Err(Refused(Error::Busy));
            }
            return Err(Uncertain(Error::Busy));
        }
        self.acpi_needs_abort = expected != 0;
        if opcode == ACPI_ARM {
            self.request.earliest_fire_ns = q(&reply, 24);
            self.request.pm1a_sleep_value = q(&reply, 32);
            self.request.pm1b_sleep_value = q(&reply, 40);
            self.request.validate(sys::clock()).map_err(Refused)?;
            println!(
                "powerd: checked RTC deadline {} ns",
                self.request.earliest_fire_ns
            );
        }
        Ok(())
    }

    pub fn touch(&mut self, pause: bool, deadline: u64) -> PhaseResult<()> {
        self.touch_sequence = next(self.touch_sequence)?;
        let opcode = action(pause);
        let request = request(b"TIP1", opcode, self.touch_sequence);
        let reply = self.exchange::<32>("touch", &request, deadline, 5000)?;
        if &reply[..4] == b"TIA1"
            && d(&reply, 4) == opcode
            && q(&reply, 8) == self.touch_sequence
            && q(&reply, 24) == 0
        {
            let status = d(&reply, 16) as i32 as i64;
            if status == 0 && d(&reply, 20) == u32::from(pause) {
                return Ok(());
            }
            if pause
                && d(&reply, 20) == 0
                && let Some(error) = Error::from_status(status)
            {
                return Err(Refused(error));
            }
        }
        println!("powerd: touch opcode{opcode} response {reply:02x?}");
        Err(Uncertain(Error::Busy))
    }

    pub fn wifi(&mut self, pause: bool, deadline: u64) -> PhaseResult<()> {
        self.wifi_sequence = next(self.wifi_sequence)?;
        let request =
            wifi::request(pause, self.wifi_sequence).ok_or(Refused(Error::InvalidArgs))?;
        let limit = if pause {
            wifi::PAUSE_TIMEOUT_MS
        } else {
            wifi::RESUME_TIMEOUT_MS
        };
        let reply = self.exchange::<32>("wifi", &request, deadline, limit)?;
        if !wifi::valid_reply(&reply, 0, pause, self.wifi_sequence) {
            println!("powerd: Wi-Fi response {reply:02x?}");
            return Err(Uncertain(Error::Busy));
        }
        Ok(())
    }

    pub fn window(&mut self, pause: bool, deadline: u64) -> PhaseResult<()> {
        self.window_sequence = next(self.window_sequence)?;
        let opcode = action(pause);
        let request = request(b"DWP1", opcode, self.window_sequence);
        let reply = self.exchange::<32>("window", &request, deadline, 10_000)?;
        if &reply[..4] != b"DWA1"
            || d(&reply, 4) != opcode
            || q(&reply, 8) != self.window_sequence
            || d(&reply, 16) != 0
            || d(&reply, 20) != u32::from(pause)
            || q(&reply, 24) == 0
        {
            return Err(Uncertain(Error::Busy));
        }
        Ok(())
    }

    pub fn preflight(&mut self, deadline: u64) -> PhaseResult<()> {
        match self.kernel(pm::PREFLIGHT, deadline)? {
            pm::KERNEL_READY => Ok(()),
            pm::PRE_ENTRY_REFUSED => Err(Refused(Error::Busy)),
            _ => Err(Uncertain(Error::InvalidArgs)),
        }
    }

    pub fn enter(&mut self, deadline: u64) -> PhaseResult<EnterOutcome> {
        let outcome = match self.kernel(pm::ENTER, deadline)? {
            pm::PRE_ENTRY_REFUSED => return Err(Refused(Error::Busy)),
            pm::KERNEL_READY => EnterOutcome::NoSleep,
            flags if flags == pm::KERNEL_READY | pm::RESUMED => EnterOutcome::Resumed,
            _ => return Err(Uncertain(Error::InvalidArgs)),
        };
        self.kernel_ready = true;
        Ok(outcome)
    }

    fn kernel(&mut self, operation: u32, deadline: u64) -> PhaseResult<u64> {
        self.request.operation = operation;
        self.kernel_ready = false;
        let now = sys::clock();
        if now >= deadline {
            return Err(Refused(Error::TimedOut));
        }
        self.request.validate(now).map_err(Refused)?;
        let handle = self.handle("system").map_err(Refused)?;
        let flags = sys::system_suspend(handle, &self.request).map_err(Uncertain)?;
        println!("powerd: kernel operation {operation}, flags {flags:#x}");
        Ok(flags)
    }
}

fn gpu_result(bytes: [u8; 8]) -> PhaseResult<()> {
    let status = i64::from_le_bytes(bytes);
    if status != 0 {
        println!("powerd: GPU status {status}");
        return Err(Uncertain(Error::from_status(status).unwrap_or(Error::Busy)));
    }
    Ok(())
}

fn next(sequence: u64) -> PhaseResult<u64> {
    sequence.checked_add(1).ok_or(Refused(Error::NoResources))
}

fn action(pause: bool) -> u32 {
    if pause { 1 } else { 2 }
}

fn request(magic: &[u8; 4], opcode: u32, sequence: u64) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(magic);
    bytes[4..8].copy_from_slice(&opcode.to_le_bytes());
    bytes[8..].copy_from_slice(&sequence.to_le_bytes());
    bytes
}
