//! Private orderly power endpoint delegated to the boot Unix instance.

use dross_rt::{
    Error, Handle, sync::Mutex, deadline::Deadline, owned::{self, OwnedHandle},
    println, sys, unix_power::Action,
};

/// Keep the fallback and configured exit path from preparing the same session concurrently.
pub(crate) static TRANSITION: Mutex<()> = Mutex::new(());

pub fn start(listener: Handle, system: Handle) {
    let worker = dross_rt::thread::spawn(dross_rt::FOREVER, move || {
        // SAFETY: init moved this unique listener into the worker.
        serve(unsafe { OwnedHandle::from_raw(listener) }, system);
    }).expect("Unix power request worker");
    let _ = sys::close(worker);
}

fn serve(listener: OwnedHandle, system: Handle) {
    loop {
        let mut request = match owned::receive(listener.as_handle(), Deadline::FOREVER) {
            Ok(request) => request,
            Err(Error::PeerClosed) => return,
            Err(_) => continue,
        };
        if request.handles_len() != 1 {
            continue;
        }
        let Some(reply) = request.take_handle(0) else { continue };
        let action = Action::decode(request.bytes());
        let send = |status: i64| sys::channel_write(reply.as_handle().as_raw(), &status.to_le_bytes(), &[]);
        let Some(action) = action else {
            let _ = send(Error::InvalidArgs as i64);
            continue;
        };
        let Some(_transition) = TRANSITION.try_lock() else {
            let _ = send(Error::Busy as i64);
            continue;
        };
        // Validate the writable reply channel before changing session state.
        if sys::channel_progress(reply.as_handle().as_raw()).is_err() {
            continue;
        }
        let status = prepare();
        if let Err(error) = status {
            let _ = send(error as i64);
            continue;
        }
        let _ = send(0);
        println!("power: Unix instance requested {action:?}");
        match action {
            Action::PowerOff => sys::system_power_off(system),
            Action::Bootloader => {
                let result = sys::system_reset(system, dross_abi::restart::BOOTLOADER);
                println!("power: bootloader restart returned {result:?}; restarting normally");
            }
            Action::Restart => {}
        }
        let _ = sys::system_reset(system, dross_abi::restart::NORMAL);
        sys::system_exit(system, 0)
    }
}

fn prepare() -> Result<(), Error> {
    if crate::terminal::enabled() || crate::terminal_observed::active() || crate::terminal_retained::active() {
        return Err(Error::AccessDenied);
    }
    if !crate::drain_graphics() {
        return Err(Error::Busy);
    }
    if !crate::finish_disks("before a Unix power request") {
        return Err(Error::Busy);
    }
    Ok(())
}
