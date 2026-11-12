// SPDX-License-Identifier: GPL-2.0-only
//! CPU-only normal-kernel9 module. Never place this in a physical packet.
#![no_std]
#![no_main]
extern crate alloc;
use apple_sio_admac_deny_probe::{Fault, Ops, Probe, model::Model, native::Native};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let seed = Bootstrap::read(boot).unwrap();
    assert!(
        seed.handles.is_empty(),
        "CPU-only fixture accepts no physical descriptor/capability"
    );
    assert_eq!(seed.value("program"), Some("sio-deny-probe-cpu-only"));
    assert_eq!(seed.value("cpu"), Some("0"));
    let (a, _b) = sys::channel_create().unwrap();
    let mut actual = Native;
    // The source-matched normal kernel365f9a44/build9 deliberately has no118.
    // These are real SVC failures; they do not establish actual wrapper success.
    assert_eq!(actual.claim(a.0), Err(Error::BadSyscall));
    assert_eq!(actual.advance(a.0, 1), Err(Error::BadSyscall));
    assert_eq!(actual.query(a.0, 1), Err(Error::BadSyscall));
    println!(
        "SIO PROBE CPU: real SVC118 CLAIM/ADVANCE/QUERY BadSyscall on normal365/build9; no SID2 grant"
    );
    let mut model = Model::new();
    let mut p = Probe::new();
    p.run(7, 8, &mut model).unwrap();
    assert!(p.ready_sent);
    assert!(p.snapshot.unwrap().phase == 11);
    for action in ["claim", "advance", "query"] {
        let mut model = Model::new();
        model.late = Some(action);
        let mut p = Probe::new();
        assert_eq!(p.run(7, 8, &mut model), Err(Fault::Late));
        assert!(!p.ready_sent);
    }
    for action in ["claim", "advance", "query", "ready"] {
        let mut model = Model::new();
        model.fail = Some(action);
        let mut p = Probe::new();
        assert!(p.run(7, 8, &mut model).is_err());
        assert!(!p.ready_sent);
        let calls = model.calls.len();
        assert_eq!(p.run(7, 8, &mut model), Err(Fault::Reused));
        assert_eq!(model.calls.len(), calls);
    }
    println!(
        "SIO PROBE CPU: same client modeled118 success, late replies and sticky failure custody PASS; modeled only, no actual denied-state/native timing/power proof"
    );
    0
}
