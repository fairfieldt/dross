//! Native GL correctness fixture. Uses software rendering and no GPU authority.
use dross_native_gl::{Api, Context, CreationStage, Error, MesaError};

unsafe extern "C" {
    fn dross_gl_acceptance(es: i32) -> i32;
}

fn main() {
    let _ = dross_host::take_bootstrap();
    // SAFETY: this fixture has not created threads or entered the C runtime.
    // Native capability restrictions must survive Mesa's development overrides.
    unsafe {
        std::env::set_var(
            "MESA_EXTENSION_OVERRIDE",
            "GL_EXT_memory_object_fd GL_EXT_semaphore_fd",
        );
    }
    dross_c_runtime::link();
    let invalid = Context::software(
        Api::OpenGl {
            major: 99,
            minor: 0,
        },
        64,
        64,
    )
    .err()
    .expect("invalid arguments must fail");
    assert!(
        matches!(invalid, Error::Create(details)
            if details.stage == CreationStage::Arguments && details.native_errno != 0),
        "incorrect argument failure: {invalid:?}"
    );
    let mut first = Context::software(Api::OpenGl { major: 3, minor: 2 }, 64, 64).unwrap();
    assert_eq!(first.dimensions(), (64, 64));
    assert!(!first.proc_address(c"glGetString").is_null());
    assert!(
        first
            .proc_address(c"glDrossFunctionThatDoesNotExist")
            .is_null()
    );
    let unsupported = Context::software(Api::OpenGl { major: 4, minor: 9 }, 64, 64)
        .err()
        .expect("unsupported version must fail");
    assert!(
        matches!(unsupported, Error::Create(details)
            if details.stage == CreationStage::StateTracker
                && details.mesa_error == Some(MesaError::BadVersion)),
        "incorrect version failure: {unsupported:?}"
    );
    first.release_current().unwrap();
    first.make_current().unwrap();
    assert_eq!(first.resize(0, 10), Err(Error::Resize));
    assert_eq!(first.dimensions(), (64, 64));
    let second = Context::software(Api::Gles { major: 3, minor: 0 }, 64, 64).unwrap();
    assert_eq!(first.release_current(), Err(Error::ReleaseCurrent));
    first.resize(96, 48).unwrap();
    assert_eq!(first.dimensions(), (96, 48));
    assert_eq!(first.release_current(), Err(Error::ReleaseCurrent));
    first.make_current().unwrap();
    drop(second);
    first.release_current().unwrap();
    drop(first);
    for _ in 0..3 {
        // SAFETY: the C fixture creates and destroys all GL resources on this thread.
        assert_eq!(unsafe { dross_gl_acceptance(0) }, 0);
        assert_eq!(unsafe { dross_gl_acceptance(1) }, 0);
    }
    let threads: Vec<_> = (0..2)
        .map(|_| {
            std::thread::spawn(|| {
                // SAFETY: each worker owns separate contexts and uses per-thread GL dispatch.
                assert_eq!(unsafe { dross_gl_acceptance(1) }, 0);
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    println!("native-gl: repeated create/close and independent thread contexts passed");
    println!("native-gl: PASS (software context; hardware and EGL acceptance remain separate)");
    dross_c_runtime::finish();
}
