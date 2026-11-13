// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU ONLY: exact observed configuration with actual init/Unix/broker/powerd/
//! fixed client and actual AGX Endpoint/Broker over an idle CPU backend.
//! Notify/Channels replace all hardware; Linux setup/SSH programs are stubs.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_abi::{rights, vm};
use apple_smc::restart::{Action,Command,Completion,Fault,Source};
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::Duration,
    owned::OwnedHandle,
    sys,
};
use powerd::retained::{self, Reply, Route, Status};
#[path = "../../apple-agxd/tests/broker_backend.rs"]
mod backend;
#[path = "../../apple-agxd/src/broker.rs"]
mod broker;
#[path = "../../apple-agxd/src/rpc.rs"]
mod rpc;
#[path = "../../apple-agxd/src/service.rs"]
mod service;
#[path = "../../apple-agxd/src/terminal_owner.rs"]
mod terminal_owner;
dross_rt::main!(main);
fn sleep(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms));
}
fn park() -> ! {
    loop {
        sleep(1000)
    }
}
fn send(h: Handle, b: &[u8]) {
    sys::channel_write(h, b, &[]).unwrap();
}
fn recv(h: Handle, ms: u64) -> Vec<u8> {
    let mut b = [0; 128];
    let (n, h) = sys::channel_read(h, &mut b, &mut [], sys::after_ms(ms)).unwrap();
    assert_eq!(h, 0);
    b[..n].into()
}
fn memory(s: &str) -> Handle {
    let n = (s.len() as u64).next_multiple_of(4096).max(4096);
    let h = sys::mem_create(n, 0).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ | vm::WRITE).unwrap();
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), at as *mut u8, s.len()) };
    sys::vm_unmap(at, n).unwrap();
    h
}
fn text(h: Handle) -> String {
    let n = sys::mem_size(h).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ).unwrap();
    let b = unsafe { core::slice::from_raw_parts(at as *const u8, n as usize) };
    String::from_utf8(b[..b.iter().position(|v| *v == 0).unwrap_or(b.len())].into()).unwrap()
}
struct Model<'a> {
    report: Handle,
    case: &'a str,
    count: usize,
    deadline: Option<u64>,
}
impl Source for Model<'_> {
    // These fixtures model the SMC alone; the PMU step has nothing to record.
    fn pmu(&mut self, _: bool, _: u64) -> Result<(), apple_smc::restart::Fault> {
        Ok(())
    }
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault> {
        assert!(sys::clock() < deadline);
        if let Some(old) = self.deadline {
            assert_eq!(old, deadline)
        }
        self.deadline = Some(deadline);
        let (action, marker, payload) = match self.count {
            0 => (Action::Metadata, b'M', None),
            1 => (Action::Warning, b'W', Some(*b"tser")),
            2 => (Action::Restart, b'R', Some(*b"arhp")),
            _ => panic!("SMC model replay"),
        };
        assert_eq!(command.action(), action);
        assert_eq!(command.payload(), payload);
        self.count += 1;
        send(self.report, &[marker]);
        if self.case == "smc-failure" {
            return Err(Fault::Firmware(1));
        }
        if self.case == "smc-late" {
            sleep(2200);
            return Err(Fault::Deadline);
        }
        Ok(if action == Action::Metadata {
            Completion::Metadata([4, b'c', b'h', b'8', b'*', 0x40])
        } else {
            Completion::Written
        })
    }
}
fn actor(b: Bootstrap) -> i32 {
    let role=b.value("program").unwrap();
    assert!(b.handle("sealed-smc-restart").is_none());
    if role=="apple-watchdog" {assert_eq!(b.value("seconds"),Some("0"));}
    if role=="apple-smc" {
        let report=b.handle("mailbox").unwrap();
        let case=recv(report,2000);
        send(report,b"S");
        send(b.handle("ready").unwrap(),if case==b"readiness-bad" {b"bad"}else{b"ready"});
        if matches!(case.as_slice(),b"malformed-supervisor"|b"supervisor-peer-loss") {
            send(b.handle("power").unwrap(),&case);
        }
        let case_name=core::str::from_utf8(&case).unwrap();
        let mut service=b.handle("restart").map(|h|apple_smc::restart::Service::new(h).unwrap());
        let mut model=Model{report,case:case_name,count:0,deadline:None};
        // State polling is allowed; SRQ1/MBSE is never permitted on this graph.
        loop {
            if let Some(service)=&mut service {
                service.step(&mut model);
                if service.consumed(){park();}
            }
            let mut bytes=[0;128];
            match sys::channel_read(b.handle("power").unwrap(),&mut bytes,&mut [],0) {
                Ok((n,0))=>assert_ne!(&bytes[..n.min(4)],b"SRQ1"),
                Err(Error::TimedOut|Error::ShouldWait)=>{},
                other=>panic!("state {other:?}"),
            }
            assert_ne!(case.as_slice(),b"unexpected");sleep(1);
        }
    }
    if let Some(ready)=b.handle("ready") {send(ready,b"ready");}
    if role=="powerd" {
        assert!(b.handle("sealed-smc-restart").is_none());
        let supervisor=b.handle("retained-supervisor").unwrap();
        let fault=recv(b.handle("smc").unwrap(),2000);
        match fault.as_slice() {
            b"malformed-supervisor" => {
                let attachment=sys::notify_create().unwrap();
                sys::channel_write(supervisor,b"bad",&[attachment]).unwrap();
            },
            b"supervisor-peer-loss" => sys::close(supervisor).unwrap(),
            _ => unreachable!(),
        }
    }
    park()
}
fn agx(mut b: Bootstrap) -> i32 {
    let report = b.handle("hardware").unwrap();
    let case = recv(report, 2000);
    let case = core::str::from_utf8(&case).unwrap();
    if case == "owner-death" {
        send(report, b"D");
        return 7;
    }
    let raw = b.handle("terminal-retained").unwrap();
    let mut endpoint = terminal_owner::Endpoint::from_boot(&mut b)
        .unwrap()
        .unwrap();
    let index = b.handles.iter().position(|(n, _)| n == "factory").unwrap();
    let (_, factory) = b.handles.swap_remove(index);
    // SAFETY: this CPU fixture owns the unique received factory slot. Actual
    // Native::adopt verifies Channel type/rights just as the production owner.
    let factory = broker::Native::adopt(unsafe { OwnedHandle::from_raw(factory) })
        .ok()
        .unwrap();
    let mut broker = broker::Broker::new(backend::Cpu::new(), broker::Native)
        .ok()
        .unwrap();
    broker.add_factory(factory).ok().unwrap();
    assert_eq!(broker.admitted(), 1);
    assert!(broker.backend_mut().pins.is_empty());
    send(report, b"A");
    if case == "owner-timeout" {
        park();
    }
    if case == "late-proof" {
        sleep(7400);
    }
    if matches!(case, "wrong-epoch" | "wrong-route") {
        let mut bytes = [0; 32];
        let (n, h) = sys::channel_read(raw, &mut bytes, &mut [], sys::after_ms(7500)).unwrap();
        let r = retained::decode(&bytes[..n], h, Route::Agx).unwrap();
        broker.terminal_seal(Some(r.epoch)).unwrap();
        send(
            raw,
            &Reply {
                epoch: if case == "wrong-epoch" {
                    r.epoch + 1
                } else {
                    r.epoch
                },
                status: Status::CustodySealed,
            }
            .encode(if case == "wrong-route" {
                Route::Supervisor
            } else {
                Route::Agx
            }),
        );
    } else {
        // Same order as actual owner_service: private seal before any progress
        // or ordinary retirement. Fake backend does not execute firmware.
        while !endpoint.step(&mut broker) {
            broker.step(sys::clock());
            sleep(1);
        }
    }
    assert_eq!(broker.terminal_epoch(), Some(Some(1)));
    send(report, b"C");
    let realms: Vec<_> = broker.peers().map(|p| p.realm).collect();
    broker.backend_mut().quiescent = true;
    for realm in realms {
        assert_eq!(broker.owner_release_after_quiescence(realm), Err(-16));
    }
    broker.step(u64::MAX);
    assert_eq!(broker.admitted(), 1);
    assert!(broker.backend_mut().pins.is_empty());
    sleep(500);
    send(report, b"R");
    core::mem::forget((broker, endpoint, b));
    park();
}
fn main(boot: Handle) -> i32 {
    let b=Bootstrap::read(boot).unwrap();
    match b.value("program") {
        Some("apple-agxd")=>return agx(b),
        Some(_)=>return actor(b),
        None=>{},
    }
    let full=text(b.handle("module/case").unwrap());let full=full.trim();
    let reset=full=="reset" || full.starts_with("reset-");
    let case=if full=="reset"{"positive"}else if full=="reset-control"{"control"}else{full.strip_prefix("reset-").unwrap_or(full)};
    let system=b.handle("resource/system").unwrap();
    let own=b.handle("module/model").unwrap();
    let (smc_report,mail)=sys::channel_create().unwrap();
    let (agx_report,hardware)=sys::channel_create().unwrap();
    send(smc_report,case.as_bytes());send(agx_report,case.as_bytes());
    let mut conf=String::from(if reset {
        if case=="control"{include_str!("../../init/src/observed-reset-control.conf")}else{include_str!("../../init/src/observed-reset.conf")}
    }else{include_str!("../../init/src/observed-held.conf")});
    if case=="config-extra" {conf.push_str("native forbidden-owner\n");}
    if case=="actuator" {conf=conf.replace("@ctl=terminal-control","@ctl=terminal-control @state=sealed-smc-restart");}
    let mut seed=Builder::default()
        .value("apple-smc-chip",if case=="readiness-failure" {"1"}else{"33042"})
        .value("apple-smc-board","apple,j413")
        .value("boot-epoch","1794470000")
        .handle("resource/system",sys::dup(system,rights::ALL).unwrap())
        .handle("module/init.conf",memory(&conf))
        .handle("hardware/apple-agx",hardware)
        .handle("resource/apple-smc-mailbox",mail);
    for name in ["apple-watchdog","apple-usbd","apple-smc","apple-mtp","fsd","unix-netd","apple-agxd"] {
        seed=seed.handle(&alloc::format!("module/{name}"),sys::dup(own,rights::ALL).unwrap());
    }
    for name in ["unixd","serviced","powerd","power-terminalcheck","rootfs.tar","tpmtfw-j413.bin"] {
        let image=if name=="powerd" && matches!(case,"malformed-supervisor"|"supervisor-peer-loss") {own}else{b.handle(&alloc::format!("module/{name}")).unwrap()};
        seed=seed.handle(&alloc::format!("module/{name}"),sys::dup(image,rights::ALL).unwrap());
    }
    let sio_peer=if case=="native-root-custody" || reset {
        let (sender,receiver)=sys::channel_create().unwrap();
        let root=sys::dup(receiver,rights::READ|rights::WAIT|rights::TRANSFER).unwrap();
        sys::close(receiver).unwrap();
        assert_eq!(sys::dup(root,rights::ALL),Err(Error::AccessDenied));
        // The real SIO outer descriptor's exact rights, with an unread payload.
        send(sender,b"CPU-only queued descriptor; must remain unopened");
        seed=seed.handle("hardware/apple-sio-admac-deny",root);
        // Exact cold-deny outer resource rights; ordinary Notify substitutes
        // the object kind only. No cold-deny/SIO command or MMIO is possible.
        let all=sys::notify_create().unwrap();
        let cold=sys::dup(all,rights::READ|rights::WRITE|rights::TRANSFER).unwrap();
        sys::close(all).unwrap();
        assert_eq!(sys::dup(cold,rights::ALL),Err(Error::AccessDenied));
        seed=seed.handle("hardware/apple-pcie-cold-deny",cold);
        Some(sender)
    }else{None};
    if case=="extra-module" {seed=seed.handle("module/forbidden",sys::dup(own,rights::ALL).unwrap());}
    // CPU-only substitutions use ordinary Notify handles, never MMIO authority.
    for name in ["apple-watchdog","apple-usb-1-mmio","apple-usb-1-irq","apple-usb-1-dma","apple-smc-sram","apple-mtp-asc","apple-mtp-mailbox","apple-mtp-dockirq","apple-mtp-fifo","apple-mtp-dma","apple-mtp-irq"] {
        seed=seed.handle(&alloc::format!("resource/{name}"),sys::notify_create().unwrap());
    }
    for name in ["apple-watchdog-base","apple-watchdog-hz","apple-usb-1-base","apple-usb-1-irq","apple-usb-1-dma","apple-usb-1-granule","display-width","display-height","apple-smc-mailbox-base","apple-smc-mailbox-size","apple-smc-sram-base","apple-smc-sram-size","apple-mtp-asc-base","apple-mtp-asc-size","apple-mtp-mailbox-base","apple-mtp-mailbox-size","apple-mtp-dockirq-base","apple-mtp-dockirq-size","apple-mtp-fifo-base","apple-mtp-fifo-size","apple-mtp-dma","apple-mtp-irq","apple-mtp-sram-base","apple-mtp-sram-size"] {
        seed=seed.value(name,"4096");
    }
    let init=bootstrap::spawn(b.handle("module/production-init").unwrap(),"production-init",seed,u64::MAX).unwrap();
    let refused=matches!(case,"config-extra"|"actuator"|"extra-module"|"readiness-failure");
    if refused {
        sleep(1000);
        assert!(matches!(sys::channel_read(smc_report,&mut [0;32],&mut [],0),Err(Error::TimedOut|Error::ShouldWait|Error::PeerClosed)));
    }else{
        assert_eq!(recv(smc_report,3000),b"S");
        let until=sys::after_ms(9000);let mut ledger=Vec::new();let mut smc=Vec::new();
        while sys::clock()<until {
            let mut bytes=[0;8];
            match sys::channel_read(agx_report,&mut bytes,&mut [],0) {
                Ok((n,0))=>ledger.extend_from_slice(&bytes[..n]),
                Err(Error::TimedOut|Error::ShouldWait|Error::PeerClosed)=>{},
                other=>panic!("ledger {other:?}"),
            }
            match sys::channel_read(smc_report,&mut bytes,&mut [],0) {
                Ok((n,0))=>smc.extend_from_slice(&bytes[..n]),
                Err(Error::TimedOut|Error::ShouldWait)=>{},
                other=>panic!("SMC ledger {other:?}"),
            }
            sleep(2);
        }
        assert_eq!(smc.as_slice(),match case {"positive" if reset=>b"MWR"as&[u8],"smc-failure"|"smc-late"=>b"M",_=>b""});
        let expected:&[u8]=match case {"readiness-bad"=>b"","owner-death"=>b"D","control"|"owner-timeout"|"checked-exit-failure"|"malformed-supervisor"|"supervisor-peer-loss"=>b"A",_=>b"ACR"};
        assert_eq!(ledger,expected);
        // Exercise the actual /dev/kmsg reader through the actual Unix service.
        let img=sys::unix_image(system,"/usr/bin/kmsg").unwrap();
        let child=sys::spawn_linux(img,&["/usr/bin/kmsg","/tmp/observed.log"],&[],None).unwrap();
        assert_eq!(sys::process_wait(child,sys::after_ms(3000)),Ok(0));
        let log=text(sys::unix_image(system,"/tmp/observed.log").unwrap());
        let committed=!matches!(case,"control"|"owner-death"|"readiness-bad"|"checked-exit-failure"|"malformed-supervisor"|"supervisor-peer-loss");
        assert_eq!(log.contains("observed-held: commit epoch=1 records=14 live=12"),committed);
        let success=matches!(case,"held"|"native-root-custody");
        assert_eq!(log.contains("observed-held: validated AGX acknowledgement epoch=1 status=CustodySealed"),success);
        assert_eq!(log.contains("status: ResetHeld"),success);
        assert_eq!(log.contains("status: CommandAcknowledged"),reset && case=="positive");
        assert_eq!(log.contains("fixed SMC request eligible"),reset && matches!(case,"positive"|"smc-failure"|"smc-late"));
        if case=="control"{assert!(log.contains("zero terminal IPC"));}
        if case=="native-root-custody" {
            assert!(log.contains("nonduplicable=2; descriptors unopened, rights unchanged"));
            assert!(log.contains("status: ResetHeld"));
            dross_rt::println!("observed CPU: exact nonduplicable SIO/cold-deny rights retained; original slots moved before actual AGX seal");
        }
        dross_rt::println!("observed CPU: actual kmsg snapshot {} bytes; retained commit={committed} matching seal={success}",log.len());
    }
    if let Some(peer)=sio_peer {
        let mut info=[0u64;6];
        sys::raw(dross_rt::abi::sys::OBJECT_INFO,[peer.0 as u64,info.as_mut_ptr()as u64,0,0,0,0]).unwrap();
        assert_eq!(sys::channel_write(peer,b"custody remains live",&[]),Ok(()));
    }
    assert_eq!(sys::process_wait(init,0),Err(Error::TimedOut));
    dross_rt::println!("observed CPU: {full} PASS; actual init/Unix/broker/powerd/requester/AGX endpoint; hardware substituted; no reset or global census proof");
    sys::log_written();park()
}
