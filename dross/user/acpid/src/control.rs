//! Optional private firmware preparation endpoint; never writes SLP_EN.
use crate::platform::Platform;
use acpi_runtime::control::{Environment, FirmwareBackend, Machine, Request, State};
use acpi_runtime::{DENIED, INVALID_ARGUMENT, Result, Runtime, TIMEOUT};
use deck_power::rtc::{ArmedAlarm, Error as RtcError, Rtc, RtcIo};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};

struct RtcPorts {
    nmi_masked: bool,
}
impl RtcIo for RtcPorts {
    fn nmi_masked(&mut self) -> bool {
        self.nmi_masked
    }
    fn select(&mut self, value: u8) {
        unsafe {
            core::arch::asm!("out dx, al",in("dx")0x70u16,in("al")value,options(nomem,nostack,preserves_flags));
        }
    }
    fn read_data(&mut self) -> u8 {
        let value: u8;
        unsafe {
            core::arch::asm!("in al, dx",in("dx")0x71u16,out("al")value,options(nomem,nostack,preserves_flags));
        }
        value
    }
    fn write_data(&mut self, value: u8) {
        unsafe {
            core::arch::asm!("out dx, al",in("dx")0x71u16,in("al")value,options(nomem,nostack,preserves_flags));
        }
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
    }
    fn relax(&mut self) {
        sys::yield_now();
    }
}
fn rtc_error(error: RtcError) -> i32 {
    if error == RtcError::Timeout {
        TIMEOUT
    } else {
        DENIED
    }
}
struct NativeEnvironment<'a> {
    host: &'a Platform,
    rtc: Rtc<RtcPorts>,
    alarm: Option<ArmedAlarm>,
}
impl Environment for NativeEnvironment<'_> {
    fn begin(&mut self) {
        self.host.begin_operation();
    }
    fn end(&mut self) {
        self.host.startup_complete();
    }
    fn pause_sci(&mut self) {
        self.host.pause_polling();
    }
    fn resume_sci(&mut self) {
        self.host.enable_polling();
    }
    fn arm_recovery(&mut self) -> Result<u64> {
        let alarm = self.rtc.arm_relative(20).map_err(rtc_error)?;
        let deadline = alarm.earliest_fire_us.checked_mul(1000);
        self.alarm = Some(alarm); // ownership retained before any fallible check
        deadline.ok_or(INVALID_ARGUMENT)
    }
    fn cancel_recovery(&mut self) -> Result<()> {
        let result = if let Some(alarm) = &self.alarm {
            self.rtc.cancel_checked(alarm)
        } else {
            self.rtc.recover()
        };
        if let Err(error) = result {
            // This retry independently disables AIE if full restoration fails.
            // Keep the token/snapshot until every original field is verified.
            if let Err(recovery) = self.rtc.recover() {
                println!("acpid: RTC restore failed {error:?}, recovery {recovery:?}");
                return Err(rtc_error(recovery));
            }
        }
        self.alarm = None;
        Ok(())
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
}
pub struct Control<'a> {
    channel: Option<Handle>,
    machine: Machine,
    environment: NativeEnvironment<'a>,
    vector: u32,
    coordinated_pc: bool,
    pending: Option<([u8; 64], u64)>,
}
impl<'a> Control<'a> {
    pub fn new(b: &Bootstrap, host: &'a Platform, runtime: &Runtime) -> Result<Option<Self>> {
        let Some(channel) = b.handle("control") else {
            return Ok(None);
        };
        let vector = b.value_u64("wake-vector").ok_or(INVALID_ARGUMENT)?;
        let nmi_masked = match b.value("rtc-nmi-mask") {
            Some("0") => false,
            Some("1") => true,
            _ => return Err(INVALID_ARGUMENT),
        };
        let (day, month) = runtime.rtc_alarm_fields();
        if !runtime.namespace_initialized()
            || !host.has_rtc_ports()
            || vector == 0
            || vector >= 0x100000
            || vector & 4095 != 0
            || day >= 128
            || month >= 128
            || (day != 0 && day < 0x0d)
            || (month != 0 && month < 0x0d)
            || (day != 0 && day == month)
        {
            return Err(INVALID_ARGUMENT);
        }
        println!(
            "acpid: private preparation enabled, vector={vector:#x}, RTC NMI masked={nmi_masked}"
        );
        Ok(Some(Self {
            channel: Some(channel),
            machine: Machine::new(),
            vector: vector as u32,
            coordinated_pc: matches!(b.value("machine"),Some("pc"|"sony-c1msx")),
            pending: None,
            environment: NativeEnvironment {
                host,
                rtc: Rtc::new(RtcPorts { nmi_masked }, 50_000, day, month),
                alarm: None,
            },
        }))
    }
    pub fn running(&self) -> bool {
        self.machine.state() == State::Running
    }
    fn detach(&mut self, runtime: &mut Runtime) {
        if let Some(channel) = self.channel.take() {
            let _ = sys::close(channel);
        }
        self.pending = None;
        if self.coordinated_pc && !self.running() {
            // _WAK may touch the EC. On the VAIO this is unsafe before both
            // controllers have re-taken BIOS ownership. Only a sequenced
            // Abort/Wake from the live coordinator establishes that boundary.
            println!("acpid: S3 coordinator lost; firmware state retained");
            return;
        }
        let mut backend = FirmwareBackend {
            runtime,
            environment: &mut self.environment,
            wake_vector: self.vector,
        };
        let result = self.machine.disconnect(&mut backend);
        println!(
            "acpid: private preparation detached, restore={result:?}, state={:?}",
            self.machine.state()
        );
    }
    fn flush(&mut self, runtime: &mut Runtime) -> bool {
        let Some((packet, deadline)) = self.pending else {
            return true;
        };
        let Some(channel) = self.channel else {
            return false;
        };
        match sys::channel_write(channel, &packet, &[]) {
            Ok(()) => {
                self.pending = None;
                true
            }
            Err(Error::ShouldWait) if sys::clock() < deadline => false,
            Err(_) => {
                self.detach(runtime);
                false
            }
        }
    }
    pub fn step(&mut self, runtime: &mut Runtime) {
        if !self.flush(runtime) {
            return;
        }
        let Some(channel) = self.channel else {
            return;
        };
        let mut bytes = [0; 64];
        let mut handles = [Handle(0); 64];
        match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
            Ok((n, count)) => {
                for &handle in &handles[..count] {
                    let _ = sys::close(handle);
                }
                let request = if count == 0 {
                    Request::decode(&bytes[..n])
                } else {
                    Err(INVALID_ARGUMENT)
                };
                let Ok(request) = request else {
                    self.detach(runtime);
                    return;
                };
                let mut backend = FirmwareBackend {
                    runtime,
                    environment: &mut self.environment,
                    wake_vector: self.vector,
                };
                let reply = self.machine.request(request, &mut backend);
                println!(
                    "acpid: private seq {} {:?} -> {:?}, status {}, RTC deadline {}",
                    request.seq,
                    request.op,
                    reply.state,
                    reply.status,
                    reply.values.earliest_fire_ns
                );
                self.pending = Some((reply.encode(), sys::after_ms(1_000)));
                self.flush(runtime);
            }
            Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(_) => self.detach(runtime),
        }
    }
}
