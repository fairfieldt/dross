//! Original NetQuake dedicated engine. The renderer is deliberately unused;
//! this process provides real QuakeC simulation and protocol15 over local UDP.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use std::{
    ffi::{CStr, CString, c_char, c_int},
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};
static READY: AtomicU32 = AtomicU32::new(0);
static NOTIFIED: AtomicBool = AtomicBool::new(false);
static CONTROL: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicBool = AtomicBool::new(false);
unsafe extern "C" {
    fn oscar_quake_server_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
    fn oscar_server_request_stop();
    fn oscar_server_request_restart();
}
#[unsafe(no_mangle)]
unsafe extern "C" fn oscar_server_ready(port: c_int, map: *const c_char) {
    if NOTIFIED.swap(true, Ordering::AcqRel) {
        return;
    }
    let map = unsafe { CStr::from_ptr(map) }.to_string_lossy();
    println!("oscar-quakeserver: ready protocol15 port {port} map {map}");
    let ready = READY.swap(0, Ordering::AcqRel);
    if ready != 0 {
        let mut message = *b"ready\0\0";
        message[5..7].copy_from_slice(&(port as u16).to_le_bytes());
        let _ = sys::channel_write(Handle(ready), &message, &[]);
        let _ = sys::close(Handle(ready));
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn oscar_server_restarted() {
    let control=CONTROL.load(Ordering::Acquire);
    if control!=0 { let _=sys::channel_write(Handle(control),b"restarted",&[]); }
    println!("oscar-quakeserver: new game map start active");
}
fn main() -> Result<()> {
    let bootstrap = if std::env::var("DROSS_BOOTSTRAP").as_deref() == Ok("1") {
        let b = Bootstrap::read(Handle(1)).map_err(|e| anyhow!("bootstrap: {e:?}"))?;
        let _ = sys::close(Handle(1));
        Some(b)
    } else {
        None
    };
    let mut arguments: Vec<String> = std::env::args().collect();
    if arguments.len() == 1 {
        let value = |key, default: &str| {
            bootstrap
                .as_ref()
                .and_then(|b| b.value(key))
                .unwrap_or(default)
                .to_owned()
        };
        arguments.extend([
            "-dedicated".into(),
            "1".into(),
            "-basedir".into(),
            value("quake", "/root/quake"),
            "-port".into(),
            value("port", "0"),
            "-ip".into(),
            value("bind", "127.0.0.1"),
            "+deathmatch".into(),
            "0".into(),
            "+coop".into(),
            "0".into(),
            "+map".into(),
            value("map", "start"),
        ]);
    }
    ensure!(
        arguments.iter().any(|a| a == "-dedicated"),
        "this executable requires -dedicated"
    );
    if let Some(ready) = bootstrap.as_ref().and_then(|b| b.handle("ready")) {
        READY.store(ready.0, Ordering::Release);
    }
    let control = bootstrap.as_ref().and_then(|b| b.handle("control"));
    let thread = control.map(|control| {
        CONTROL.store(control.0,Ordering::Release);
        std::thread::spawn(move || {
            while !DONE.load(Ordering::Acquire) {
                let mut message = [0; 16];
                match sys::channel_read(control, &mut message, &mut [], sys::after_ms(100)) {
                    Ok((4, 0)) if &message[..4] == b"stop" => {
                        unsafe { oscar_server_request_stop() };
                        break;
                    }
                    Ok((7,0)) if &message[..7]==b"restart" => {
                        unsafe { oscar_server_request_restart() };
                    }
                    Err(Error::PeerClosed) => {
                        unsafe { oscar_server_request_stop() };
                        break;
                    }
                    Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {}
                    Err(_) => {
                        unsafe { oscar_server_request_stop() };
                        break;
                    }
                }
            }
            CONTROL.store(0,Ordering::Release);
            let _ = sys::close(control);
        })
    });
    let arguments: Vec<_> = arguments
        .iter()
        .map(|a| CString::new(a.as_bytes()))
        .collect::<std::result::Result<_, _>>()?;
    let mut argv: Vec<_> = arguments
        .iter()
        .map(|a| a.as_ptr() as *mut c_char)
        .collect();
    argv.push(std::ptr::null_mut());
    let status = unsafe { oscar_quake_server_main(arguments.len() as c_int, argv.as_mut_ptr()) };
    DONE.store(true, Ordering::Release);
    if let Some(thread) = thread {
        thread
            .join()
            .map_err(|_| anyhow!("control thread panicked"))?;
    }
    ensure!(status == 0, "server exited {status}");
    println!("oscar-quakeserver: stopped cleanly");
    Ok(())
}
