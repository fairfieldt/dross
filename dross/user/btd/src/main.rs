//! btd: the Bluetooth owner (README.md). Bootstrap:
//! - `hci`: usbd's HCI link to the controller's USB function (user/hci-link/PROTOCOL.md);
//! - `power`: acpid's `bluetooth` channel (BTQ1/BTS1), where the platform switches the module's supply; without it
//!   the controller is on whenever it is there;
//! - `services`: the broker's admin connection, on which it registers `bluetooth/control`;
//! - `%names=0`: a discovery asks for no names, so it only inquires (an unattended run near other people's devices).
//!
//! Nothing is switched at start: the supply stays as acpid has it (off unless `%bluetooth=on`), and Settings' switch
//! (BTCT SetPower) turns it on and off. The log says what the controller is and how it came and went; never an
//! address but its OUI, a name or a key.
#![no_std]
#![no_main]
extern crate alloc;
use btd::{AcpiSwitch, Channel, UsbLink, lines};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, println, service::Service, sys};
use oscar_bluetooth_control::{
    BackendKind, Power,
    server::Server,
    service::{Backend, Controller},
    switched::Switched,
};
use bt_host::host::DiscoveryConfig;

// Its main thread reached at most 8.8 KiB of stack in vaio/bluetooth-qemu.conf's run (start-up, an inquiry and two
// names, the memory census, 2026-12-12): 64 KiB on 32-bit, where the 1 MiB every process had adds up, and pairing
// and HID are still to come.
dross_rt::main!(main, stack = 64 << 10);

/// A channel end from the bootstrap.
struct Datagrams {
    handle: Handle,
    failed: bool,
}

impl Channel for Datagrams {
    fn send(&mut self, bytes: &[u8]) -> bool {
        match sys::channel_write(self.handle, bytes, &[]) {
            Ok(()) => true,
            Err(Error::ShouldWait) => false,
            Err(_) => {
                self.failed = true;
                false
            }
        }
    }
    fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        let mut handles = [Handle(0); 4];
        match sys::channel_read(self.handle, buf, &mut handles, 0) {
            Ok((n, count)) => {
                for h in &handles[..count] {
                    let _ = sys::close(*h);
                }
                Some(n)
            }
            Err(Error::ShouldWait | Error::TimedOut) => None,
            Err(_) => {
                self.failed = true;
                None
            }
        }
    }
    fn failed(&self) -> bool {
        self.failed
    }
    fn pairing_draw(&mut self)->Option<u32>{let mut b=[0;4];sys::random(&mut b).ok()?;Some(u32::from_le_bytes(b))}
    fn random(&mut self, out: &mut [u8]) {
        let _ = sys::random(out);
    }
}

type Owner = Controller<Switched<UsbLink<Datagrams>, AcpiSwitch<Datagrams>>>;

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("btd bootstrap");
    let _ = sys::close(boot);
    let Some(hci) = b.handle("hci") else {
        println!("btd: no hci channel");
        return 1;
    };
    let Some(services) = b.handle("services") else {
        println!("btd: no services connection");
        return 1;
    };
    let supervisor = Service::from(&b);
    // SAFETY: the bootstrap's handle, used only here.
    let services = unsafe { OwnedHandle::from_raw(services) };
    let registered = if supervisor.start() > 1 { Server::resume(services) } else { Server::register(services) };
    let mut server = match registered {
        Ok(s) => s,
        Err(e) => {
            println!("btd: register {e:?}");
            return 1;
        }
    };
    let switch = b.handle("power").map(|handle| AcpiSwitch::new(Datagrams { handle, failed: false }));
    let has_switch = switch.is_some();
    let link = UsbLink::new(Datagrams { handle: hci, failed: false });
    // Names by Remote_Name_Request: a controller before 2.1 sends no extended inquiry response.
    let names = b.value("names") != Some("0");
    let discovery = DiscoveryConfig { names, ..DiscoveryConfig::new() };
    let backend = Switched::new(link, switch, BackendKind::UsbHci, sys::clock()).with_discovery(discovery);
    let mut seat=b.handle("seat").map(|h|dross_rt::seat::Seat::new(h,"btd",supervisor.start()));
    let mut last=[0;8];
    let backend=if let (Some(_),Some(store))=(&seat,b.handle("store")){
        // SAFETY: btd takes this private broker view once; neither the seat nor BTCT receives it.
        let store=oscar_bluetooth_control::links::Files::new(Some(unsafe{OwnedHandle::from_raw(store)}),supervisor.start()>1);
        backend.with_classic_input(alloc::rc::Rc::new(core::cell::RefCell::new(store)))
    }else{backend};
    let mut owner: Owner = Controller::new(backend);
    println!("btd: serving bluetooth/control (run {}); power {}{}", supervisor.start(),
        if has_switch { "through acpid's switch" } else { "on while a controller is there (no switch)" },
        if names { "" } else { "; discoveries ask no names" });
    let mut power = None;
    let mut sleep = b.handle("s3-owner");
    let mut gate = dross_rt::protocol::vaio_sleep::Gate::default();
    let mut supply_off = false;
    loop {
        if let Some(ch) = sleep {
            use dross_rt::protocol::vaio_sleep::Status;
            if let Err(e) = gate.poll(ch, |_| {
                let backend = owner.backend();
                // Never interrupt pairing, forget a HID session, or change the user's setting.
                // A timed-out switch request is not evidence that the module is off.
                if supply_off && backend.power() == Power::Off && !backend.busy()
                    && backend.transport().is_some_and(|l| l.absent_for_sleep()) { Status::Done }
                else { Status::Refused }
            }) {
                println!("btd: sleep channel: {e:?}");
                sleep = None;
            }
        }
        if gate.parked() {
            dross_rt::thread::sleep(Duration::from_millis(20));
            continue;
        }
        if supervisor.supervised() && supervisor.stop_requested() {
            if let Some(s)=&mut seat {s.mouse(0,0,0,0);let _=s.release_reset_hid(true,true,sys::after_ms(100));}
            println!("btd: stopping");
            return 0;
        }
        let now = sys::clock();
        owner.backend().poll(now);
        let notes = owner.backend().notes();
        if !notes.is_empty() {
            let arrived = owner.backend().transport().and_then(|l| l.info());
            let address = owner.backend().address();
            for note in &notes {
                use oscar_bluetooth_control::switched::Note;
                match note {
                    Note::Supply(on) => supply_off = !on,
                    Note::SwitchFailed(_) => supply_off = false,
                    _ => {}
                }
                for line in lines(note, arrived, address) {
                    println!("{line}");
                }
            }
        }
        let now_power = owner.backend().power();
        if let Some(s)=&mut seat {
            use oscar_bluetooth_control::host::Input;
            if notes.iter().any(|n|matches!(n,oscar_bluetooth_control::switched::Note::Present(_)|oscar_bluetooth_control::switched::Note::Lost)) || now_power!=Power::On && power==Some(Power::On) {
                s.keyboard(&[0;8],&last);s.mouse(0,0,0,0);last=[0;8];
            }
            if let Some(h)=owner.backend().host(){
                for report in h.input() {
                    match report {Input::Keyboard(keys)=>{s.keyboard(&keys,&last);last=keys;},
                        Input::Mouse{buttons,dx,dy,wheel}=>s.mouse(buttons,dx,dy,wheel)}
                }
            }
            let _=s.flush();
        }
        if power != Some(now_power) {
            power = Some(now_power);
            println!("btd: status: power {}", match now_power {
                Power::On => "on",
                Power::Off => "off",
                Power::Unknown => "changing",
            });
        }
        let served = server.poll(&mut owner).requests;
        let busy = owner.backend().busy();
        // Nothing waits on a notification here: the pace is the backend's. A procedure (start-up, a discovery, a
        // switch) is polled every 5 ms; an idle radio every 20 ms, so Settings sees answers at once; off, 50 ms.
        let ms = if busy || served > 0 { 5 } else if now_power == Power::On { 20 } else { 50 };
        dross_rt::thread::sleep(Duration::from_millis(ms));
    }
}
