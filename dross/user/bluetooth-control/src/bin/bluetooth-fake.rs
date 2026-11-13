//! A Bluetooth control service with fixed nearby devices, for VMs: registers
//! `bluetooth/control` on the broker admin connection `services`. Its fake
//! keyboard's passkey is typed two seconds after it is shown.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, println, sys};
use oscar_bluetooth_control::{PairingState, fake::Fake, server::Server, service::{Backend, Controller}};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bluetooth-fake bootstrap");
    let _ = sys::close(boot);
    let Some(services) = b.handle("services") else {
        println!("bluetooth-fake: no services connection");
        return 1;
    };
    // SAFETY: the bootstrap's handle, used only here.
    let mut server = match Server::register(unsafe { OwnedHandle::from_raw(services) }) {
        Ok(s) => s,
        Err(e) => {
            println!("bluetooth-fake: register {e:?}");
            return 1;
        }
    };
    let mut controller = Controller::new(Fake::default());
    println!("bluetooth-fake: serving bluetooth/control");
    let mut shown = None;
    loop {
        let idle = server.poll(&mut controller).requests == 0;
        match (controller.backend().pairing().state, shown) {
            (PairingState::DisplayPasskey, None) => shown = Some(sys::clock()),
            (PairingState::DisplayPasskey, Some(at)) if sys::clock() - at > 2_000_000_000 => {
                controller.backend().type_passkey();
                shown = None;
            }
            (PairingState::DisplayPasskey, _) => {}
            _ => shown = None,
        }
        if idle {
            dross_rt::thread::sleep(Duration::from_millis(20));
        }
    }
}
