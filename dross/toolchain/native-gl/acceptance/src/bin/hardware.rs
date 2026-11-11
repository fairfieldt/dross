//! Hardware correctness uses the same real shader/readback fixture as software.
//! A failed hardware operation retains the process-owned GPU connection for its
//! supervisor; it is never reported as a software pass or an ordinary exit.
use dross_native_gl::{Api, Context, Driver};

unsafe extern "C" {
    fn dross_gl_hardware_acceptance(driver: i32, es: i32) -> i32;
}

fn retain_custody(error: impl std::fmt::Debug) -> ! {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "native-gl-hardware: GPU_CUSTODY_RETAINED {error:?}"
    );
    loop {
        std::thread::park();
    }
}

fn main() {
    let boot = dross_host::take_bootstrap().expect("explicit native GPU bootstrap");
    dross_native_honeykrisp::initialize(&boot).expect("fresh delegated native GPU connection");
    let device = dross_native_honeykrisp::device().expect("successful native GPU initialization");
    let context = Context::hardware(
        device,
        Driver::ZinkHoneykrisp,
        Api::OpenGl { major: 3, minor: 2 },
        64,
        64,
    )
    .unwrap_or_else(|error| retain_custody(error));
    if context.proc_address(c"glGetString").is_null() {
        retain_custody("missing GL entrypoint");
    }
    drop(context);
    for _ in 0..3 {
        for es in [0, 1] {
            // SAFETY: the fixture creates, finishes and destroys all GL objects
            // on this thread after the explicit process transport initialization.
            let status = unsafe { dross_gl_hardware_acceptance(2, es) };
            if status != 0 {
                retain_custody((es, status));
            }
        }
    }
    // Keep the device screen alive during concurrent context creation. A new
    // constructor during its first creation or last destruction fails EBUSY;
    // that transition never waits while holding the process screen mutex.
    let keeper = Context::hardware(
        device,
        Driver::ZinkHoneykrisp,
        Api::Gles { major: 3, minor: 0 },
        64,
        64,
    )
    .unwrap_or_else(|error| retain_custody(error));
    keeper
        .release_current()
        .unwrap_or_else(|error| retain_custody(error));
    let workers: Vec<_> = (0..2)
        .map(|_| {
            std::thread::spawn(|| {
                // SAFETY: separate thread-owned contexts on the initialized
                // shared screen; no GL object is shared between those contexts.
                let status = unsafe { dross_gl_hardware_acceptance(2, 1) };
                if status != 0 {
                    retain_custody(status);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap_or_else(|error| retain_custody(error));
    }
    keeper
        .make_current()
        .unwrap_or_else(|error| retain_custody(error));
    drop(keeper);
    dross_c_runtime::finish();
    println!("native-gl-hardware: PASS (zink-honeykrisp; native offscreen GL/GLES)");
}
