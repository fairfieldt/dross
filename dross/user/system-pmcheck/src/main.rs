//! Private staged hardware acceptance. On uncertainty keep all service
//! capabilities alive; init's timeout/watchdog resets the retained machine.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::pm;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use system_pmcheck::{Backend, D0NoWriteBackend, EnterOutcome, Mode, RunOutcome, Stage};
use deck_hdacheck::retained::wire as hda_wire;
dross_rt::main!(main);

// The USB tokens are u8 and take two per cycle.
const MAX_CYCLES: u64 = 100;
// Long enough for the network to return (about 3 s after USB, results/deck-20261105-power/dc-l)
// and the logs to drain, and for the camera to see the desktop in each cycle.
const CYCLE_GAP_MS: u64 = 45_000;

fn receive<const N: usize>(channel: Handle, timeout: u64) -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    let mut handles = [Handle(0); 64];
    let (n, count) = sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(timeout))?;
    for handle in &handles[..count] { let _ = sys::close(*handle); }
    if n != N || count != 0 { return Err(Error::InvalidArgs); }
    Ok(bytes)
}
fn q(bytes: &[u8], at: usize) -> u64 { u64::from_le_bytes(bytes[at..at+8].try_into().unwrap()) }
fn d(bytes: &[u8], at: usize) -> u32 { u32::from_le_bytes(bytes[at..at+4].try_into().unwrap()) }
fn gpu_status(channel: Handle) -> Result<(), Error> {
    let response = receive::<8>(channel, 10_000)?;
    if i64::from_le_bytes(response) != 0 {
        println!("system-pmcheck: GPU status {}", i64::from_le_bytes(response));
        return Err(Error::Busy);
    }
    Ok(())
}
struct Native<'a> {
    bootstrap: &'a Bootstrap,
    sequence: u64,
    usb_sequence: [u8; 2],
    window_sequence: u64,
    touch_sequence: u64,
    wifi_sequence: u64,
    epoch: u64,
    request: pm::Request,
    kernel_ready: bool,
    hda: Option<system_pmcheck::hda::Session>,
    no_write_enter: bool,
    pci_restored: bool,
    pci_thawed: bool,
    gpu_resumed: bool,
}
impl Native<'_> {
    fn hda(&mut self,operation:hda_wire::Operation)->Result<(),Error> {
        if operation==hda_wire::Operation::Restore && !(self.no_write_enter && self.pci_restored && self.pci_thawed && self.gpu_resumed) {return Err(Error::AccessDenied);}
        let channel=self.handle("hda")?;
        let session=self.hda.as_mut().ok_or(Error::BadHandle)?;
        let request=session.request(operation).map_err(|_|Error::InvalidArgs)?;
        let result=(|| {
            sys::channel_write(channel,&request.encode(),&[])?;
            let reply=receive::<64>(channel,if operation==hda_wire::Operation::Query{1000}else{7000})?;
            session.accept(&reply).map_err(|_|Error::Busy)
        })();
        if result.is_err(){session.fail();}result
    }

    fn handle(&self, name: &str) -> Result<Handle, Error> { self.bootstrap.handle(name).ok_or(Error::BadHandle) }
    // Every participant is back in its running state. pcid needs a higher epoch for its next
    // freeze; the other sequences keep counting, and acpid arms a fresh alarm at AcpiArm.
    fn next_cycle(&mut self, done: u32, cycles: u32) {
        println!("system-pmcheck: cycle {done} of {cycles} resumed; next in {CYCLE_GAP_MS} ms");
        self.epoch = sys::clock().max(self.epoch + 1);
        self.kernel_ready = false;
        let notify = sys::notify_create().expect("cycle gap timer");
        assert_eq!(sys::notify_wait(notify, sys::after_ms(CYCLE_GAP_MS)), Err(Error::TimedOut));
        let _ = sys::close(notify);
    }
    fn gpu(&self, opcode: u32) -> Result<(), Error> {
        let channel = self.handle("gpu")?;
        sys::channel_write(channel, &opcode.to_le_bytes(), &[])?;
        gpu_status(channel)
    }
    fn usb(&mut self, index: usize, suspend: bool) -> Result<(), Error> {
        let channel = self.handle(if index == 0 { "usb0" } else { "usb1" })?;
        self.usb_sequence[index] += 1;
        let token = self.usb_sequence[index];
        let request = [b'U', b'P', b'M', b'1', if suspend { 1 } else { 2 }, token, 0, 0];
        sys::channel_write(channel, &request, &[])?;
        let reply = receive::<16>(channel, 5000)?;
        if &reply[..4] != b"UPM1" || reply[4] != token || reply[5] != u8::from(suspend)
            || reply[6..8] != [0; 2] || q(&reply, 8) != 0 {
            println!("system-pmcheck: USB{index} response {reply:02x?}");
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn pci(&self, opcode: u8, expected: u8) -> Result<(), Error> {
        if opcode == 2 && !self.kernel_ready { return Err(Error::AccessDenied); }
        let channel = self.handle("pci-power")?;
        let mut request = [0; 16];
        request[..4].copy_from_slice(b"PPM1"); request[4] = opcode;
        request[5] = u8::from(opcode == 2); request[8..].copy_from_slice(&self.epoch.to_le_bytes());
        sys::channel_write(channel, &request, &[])?;
        let reply = receive::<32>(channel, 5000)?;
        if &reply[..4] != b"PPM1" || reply[4] != expected || reply[6..8] != [0; 2]
            || q(&reply, 8) != 0 || q(&reply, 16) != self.epoch || reply[30..32] != [0; 2] {
            println!("system-pmcheck: PCI opcode{opcode} response {reply:02x?}");
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn acpi(&mut self, opcode: u32, expected: u32) -> Result<(), Error> {
        let channel = self.handle("acpi")?;
        self.sequence += 1;
        let mut request = [0; 16];
        request[..4].copy_from_slice(b"APM1"); request[4..8].copy_from_slice(&opcode.to_le_bytes());
        request[8..].copy_from_slice(&self.sequence.to_le_bytes());
        sys::channel_write(channel, &request, &[])?;
        let reply = receive::<64>(channel, 7000)?;
        if &reply[..4] != b"APA1" || d(&reply, 4) != opcode || q(&reply, 8) != self.sequence
            || d(&reply, 16) != 0 || d(&reply, 20) != expected || reply[48..] != [0; 16] {
            println!("system-pmcheck: ACPI opcode{opcode} response {reply:02x?}");
            return Err(Error::Busy);
        }
        if opcode == 2 {
            self.request.earliest_fire_ns = q(&reply, 24);
            self.request.pm1a_sleep_value = q(&reply, 32);
            self.request.pm1b_sleep_value = q(&reply, 40);
            self.request.validate(sys::clock())?;
            println!("system-pmcheck: checked RTC deadline {} ns; PM1 {:#x}/{:#x}",
                self.request.earliest_fire_ns, self.request.pm1a_sleep_value, self.request.pm1b_sleep_value);
        }
        Ok(())
    }
    fn touch(&mut self, pause: bool) -> Result<(), Error> {
        let channel = self.handle("touch")?;
        self.touch_sequence += 1;
        let opcode = if pause { 1u32 } else { 2 };
        let mut request = [0; 16];
        request[..4].copy_from_slice(b"TIP1");
        request[4..8].copy_from_slice(&opcode.to_le_bytes());
        request[8..].copy_from_slice(&self.touch_sequence.to_le_bytes());
        sys::channel_write(channel, &request, &[])?;
        let reply = receive::<32>(channel, 5000)?;
        if &reply[..4] != b"TIA1" || d(&reply, 4) != opcode
            || q(&reply, 8) != self.touch_sequence || d(&reply, 16) != 0
            || d(&reply, 20) != u32::from(pause) || q(&reply, 24) != 0 {
            println!("system-pmcheck: touch opcode{opcode} response {reply:02x?}");
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn wifi(&mut self, pause: bool) -> Result<(), Error> {
        use system_pmcheck::wifi;
        let channel = self.handle("wifi")?;
        self.wifi_sequence = self.wifi_sequence.checked_add(1).ok_or(Error::NoResources)?;
        let request = wifi::request(pause, self.wifi_sequence).ok_or(Error::InvalidArgs)?;
        sys::channel_write(channel, &request, &[])?;
        let timeout = if pause { wifi::PAUSE_TIMEOUT_MS } else { wifi::RESUME_TIMEOUT_MS };
        let reply = receive::<32>(channel, timeout)?;
        if !wifi::valid_reply(&reply, 0, pause, self.wifi_sequence) {
            println!("system-pmcheck: Wi-Fi response {reply:02x?}");
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn window(&mut self, pause: bool) -> Result<(), Error> {
        let channel = self.handle("window")?; self.window_sequence += 1;
        let opcode = if pause { 1u32 } else { 2 };
        let mut request = [0; 16]; request[..4].copy_from_slice(b"DWP1");
        request[4..8].copy_from_slice(&opcode.to_le_bytes());
        request[8..].copy_from_slice(&self.window_sequence.to_le_bytes());
        sys::channel_write(channel, &request, &[])?;
        let reply = receive::<32>(channel, 10_000)?;
        if &reply[..4] != b"DWA1" || d(&reply, 4) != opcode || q(&reply, 8) != self.window_sequence
            || d(&reply, 16) != 0 || d(&reply, 20) != u32::from(pause) || q(&reply, 24) == 0 {
            return Err(Error::Busy);
        }
        Ok(())
    }
}
impl Backend for Native<'_> {
    type Error = Error;
    fn perform(&mut self, stage: Stage) -> Result<(), Error> {
        println!("system-pmcheck: begin {stage:?}");
        use Stage::*;
        match stage {
            HdaSeal=>self.hda(hda_wire::Operation::Seal), HdaQuery=>self.hda(hda_wire::Operation::Query), HdaRestore=>self.hda(hda_wire::Operation::Restore),
            WindowPause => self.window(true), WindowResume => self.window(false),
            TouchPause => self.touch(true), TouchResume => self.touch(false),
            WifiPause => self.wifi(true), WifiResume => self.wifi(false),
            GpuSuspend => self.gpu(3), GpuResume => self.gpu(4),
            Usb0Suspend => self.usb(0, true), Usb1Suspend => self.usb(1, true),
            Usb0Resume => self.usb(0, false), Usb1Resume => self.usb(1, false),
            PciFreeze => self.pci(1, 1), PciRestore => self.pci(2, 2), PciThaw => self.pci(3, 0),
            AcpiPrepare => self.acpi(1, 1), AcpiArm => self.acpi(2, 2),
            AcpiAbort => self.acpi(4, 0), AcpiWake => self.acpi(3, 0),
            KernelPreflight => {
                self.request.operation = pm::PREFLIGHT;
                self.kernel_ready = false;
                let flags = sys::system_suspend(self.handle("system")?, &self.request)?;
                if flags != pm::KERNEL_READY { return Err(Error::Busy); }
                println!("system-pmcheck: kernel flags {flags:#x}");
                Ok(())
            }
            KernelEnter => Err(Error::InvalidArgs),
        }?;
        match stage {PciFreeze=>{self.pci_restored=false;self.pci_thawed=false;},PciRestore=>self.pci_restored=true,PciThaw=>self.pci_thawed=true,GpuSuspend=>self.gpu_resumed=false,GpuResume=>self.gpu_resumed=true,_=>{}}
        println!("system-pmcheck: completed {stage:?}");
        // Separate private phase acknowledgements in the external 5fps camera
        // and let the SSH observer drain logs before its own dock is paused.
        let notify = sys::notify_create()?;
        let pause = sys::notify_wait(notify, sys::after_ms(250));
        let _ = sys::close(notify);
        if pause != Err(Error::TimedOut) { return Err(Error::Busy); }
        Ok(())
    }
    fn enter(&mut self) -> Result<EnterOutcome, Error> {
        println!("system-pmcheck: begin KernelEnter");
        self.request.operation = pm::ENTER;
        self.kernel_ready = false;
        let flags = sys::system_suspend(self.handle("system")?, &self.request)?;
        let outcome = match flags {
            pm::KERNEL_READY => EnterOutcome::NoSleep,
            value if value == (pm::KERNEL_READY | pm::RESUMED) => EnterOutcome::Resumed,
            _ => return Err(Error::Busy),
        };
        self.kernel_ready = true;
        println!("system-pmcheck: completed KernelEnter: {outcome:?}, flags {flags:#x}");
        Ok(outcome)
    }
}
impl D0NoWriteBackend for Native<'_> {
    fn enter_d0_no_write(&mut self)->Result<(),Error> {
        self.no_write_enter=false;
        match self.enter()? {
            EnterOutcome::NoSleep=>{self.no_write_enter=true;Ok(())},
            EnterOutcome::Resumed=>{self.kernel_ready=false;Err(Error::AccessDenied)},
        }
    }
}
fn retain_hda_controls(native:&Native<'_>)->! {
    let _live=native;
    match sys::notify_create() {
        Ok(notification)=>loop{let _=sys::notify_wait(notification,dross_rt::FOREVER);},
        Err(_)=>loop{sys::yield_now();},
    }
}
impl system_pmcheck::hda::Publication for Native<'_> {
    type Error=Error;
    type Held=core::convert::Infallible;
    fn observation(&mut self,milliseconds:u64)->Result<(),Error> {
        println!("system-pmcheck: observing checked HDA no-sleep recovery for {milliseconds} ms");
        let notify=sys::notify_create()?;
        let result=sys::notify_wait(notify,sys::after_ms(milliseconds));
        let _=sys::close(notify);
        if result==Err(Error::TimedOut){Ok(())}else{Err(Error::Busy)}
    }
    fn final_query(&mut self)->Result<(),Error>{self.hda(hda_wire::Operation::Query)}
    fn acknowledge(&mut self)->Result<(),Error>{
        // No delay or progress log between the fresh cached reply and publish.
        sys::channel_write(self.handle("ready")?,b"system-pmcheck no-sleep-restored\n",&[])
    }
    fn retain(&mut self,result:Result<(),(system_pmcheck::hda::PublicationStage,Error)>)->Self::Held {
        match result {
            Ok(())=>println!("system-pmcheck: HDA completion published; retaining coordinator/control until reset"),
            Err((stage,error))=>println!("system-pmcheck: HDA publication stopped at {stage:?}: {error:?}; retaining capabilities, no completion"),
        }
        retain_hda_controls(self)
    }
}
fn main(handle: Handle) -> i32 {
    let bootstrap = Bootstrap::read(handle).expect("system PM bootstrap"); let _ = sys::close(handle);
    let mode = match bootstrap.value("stage") {
        Some("acpi-abort") => Mode::AcpiAbort, Some("preflight") => Mode::Preflight,
        Some("sleep") => Mode::Sleep, _ => { println!("system-pmcheck: stage required"); return 1; }
    };
    let cycles = match bootstrap.value("cycles") {
        None => 1,
        Some(_) => match bootstrap.value_u64("cycles") {
            Some(n) if (1..=MAX_CYCLES).contains(&n) && mode == Mode::Sleep && bootstrap.handle("hda").is_none() => n as u32,
            _ => { println!("system-pmcheck: %cycles needs 1 to {MAX_CYCLES} with %stage=sleep and no HDA"); return 1; }
        },
    };
    let mut native = Native { bootstrap: &bootstrap, sequence: 0, usb_sequence: [0; 2], window_sequence: 0, touch_sequence: 0, wifi_sequence: 0,
        epoch: sys::clock().max(1), request: pm::Request { version: pm::VERSION, ..pm::Request::default() }, kernel_ready: false, hda:None, no_write_enter:false, pci_restored:false, pci_thawed:false, gpu_resumed:false };
    if bootstrap.handle("hda").is_some() {
        if mode!=Mode::Sleep {
            println!("system-pmcheck: HDA role requires the reviewed D0 NoWrite image; retaining capabilities");
            let notify=sys::notify_create().expect("HDA invalid mode retention");loop{let _=sys::notify_wait(notify,dross_rt::FOREVER);}
        }
        native.hda=system_pmcheck::hda::Session::new(native.epoch);
    }
    if let Err(error) = native.handle("gpu").and_then(gpu_status) {
        println!("system-pmcheck: GPU readiness failed {error:?}"); return 1;
    }
    let window = bootstrap.handle("window").is_some();
    let touch = bootstrap.handle("touch").is_some();
    let wifi = bootstrap.handle("wifi").is_some();
    let run=if native.hda.is_some() {system_pmcheck::run_d0_no_write_with_hda(&mut native,window,touch,wifi)}
        else if mode==Mode::Sleep {system_pmcheck::run_cycles(&mut native,cycles,window,touch,wifi,|native,done|native.next_cycle(done,cycles))}
        else {system_pmcheck::run(&mut native,mode,window,touch,wifi)};
    let outcome = match run {
        Ok(outcome) => outcome,
        Err((stage, error)) => {
            if mode == Mode::AcpiAbort && matches!(stage, Stage::AcpiPrepare | Stage::AcpiArm | Stage::AcpiAbort) {
                println!("system-pmcheck: preparation failed at {stage:?}: {error:?}; attempting checked firmware abort");
                match system_pmcheck::recover_preparation(&mut native, stage, window, touch, wifi) {
                    Ok(()) => {
                        println!("system-pmcheck: preparation failed; checked abort restored firmware and drivers");
                        // Give the external observer time to capture the failure.
                        let notify = sys::notify_create().expect("failure observation");
                        let _ = sys::notify_wait(notify, sys::after_ms(5000));
                        return 1;
                    }
                    Err((cleanup, error)) => println!("system-pmcheck: checked recovery stopped at {cleanup:?}: {error:?}"),
                }
            }
            println!("system-pmcheck: stopped at {stage:?}: {error:?}; retaining service capabilities until reset");
            let notify = sys::notify_create().expect("retention wait");
            loop { let _ = sys::notify_wait(notify, dross_rt::FOREVER); }
        }
    };
    if outcome == RunOutcome::PreflightValidated {
        println!("system-pmcheck: preflight validated; all participants retained until planned reset");
        if let Some(ready) = bootstrap.handle("ready") {
            if let Err(error) = sys::channel_write(ready, b"system-pmcheck validated\n", &[]) {
                println!("system-pmcheck: validation delivery failed {error:?}; retaining capabilities");
            }
        }
        let notify = sys::notify_create().expect("validated preflight retention");
        loop { let _ = sys::notify_wait(notify, dross_rt::FOREVER); }
    }
    if cycles > 1 && outcome == RunOutcome::Resumed { println!("system-pmcheck: cycle {cycles} of {cycles} resumed"); }
    println!("system-pmcheck: {outcome:?}; external desktop/input/network verification required");
    if native.hda.is_some() {
        if outcome!=RunOutcome::NoSleepRestored {
            println!("system-pmcheck: unsupported HDA publication outcome; retaining capabilities");
            retain_hda_controls(&native);
        }
        // Infallible cannot return to main's ordinary exit0/endpoint-close path.
        system_pmcheck::hda::finalize(&mut native);
    }
    if outcome == RunOutcome::NoSleepRestored {
        // The sleep image rejects this outcome's distinct acknowledgement.
        // Recovery is already complete; let the restored log transport drain
        // before init observes the mismatch and performs its bounded reset.
        println!("system-pmcheck: observing checked no-sleep recovery for 5000 ms");
        let notify = sys::notify_create().expect("no-sleep observation timer");
        assert_eq!(sys::notify_wait(notify, sys::after_ms(5000)), Err(Error::TimedOut));
        let _ = sys::close(notify);
    }
    let acknowledgement: &[u8] = if outcome == RunOutcome::NoSleepRestored {
        b"system-pmcheck no-sleep-restored\n"
    } else {
        b"system-pmcheck ready\n"
    };
    if let Some(ready) = bootstrap.handle("ready") {
        if let Err(error) = sys::channel_write(ready, acknowledgement, &[]) {
            println!("system-pmcheck: completion delivery failed {error:?}; retaining service capabilities until reset");
            let notify = sys::notify_create().expect("completion retention wait");
            loop { let _ = sys::notify_wait(notify, dross_rt::FOREVER); }
        }
    }
    0
}
