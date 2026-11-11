// SPDX-License-Identifier: GPL-2.0-only
//! CPU RAM fixture; no actual audio, PMGR, GPIO, clock, DMA or IRQ authority.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../../src/model.rs"]
mod model;
use apple_audio::{
    Bus,
    controller::{Action, Engine, Kind, Phase},
};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    assert!(b.handles.is_empty());
    let expected = [
        (Bus::I2c1, Action::MaskInterrupts),
        (Bus::I2c1, Action::ResetFifos),
        (Bus::I2c3, Action::MaskInterrupts),
        (Bus::I2c3, Action::ResetFifos),
    ];
    let mut engine = Engine::new(model::Model::new());
    let proof = engine.run(10000).unwrap();
    assert_eq!(engine.phase(), Phase::Configured);
    assert_eq!(engine.custody().ledger, expected);
    assert_eq!(proof.after.map(|s| s.status), [0x10106; 2]);
    assert_eq!(proof.after.map(|s| s.control), [0x90f; 2]);
    assert_eq!(proof.pins.raw[4], 0x76a02);
    assert_eq!(engine.run(20000).unwrap_err().kind, Kind::Reused);
    assert_eq!(engine.custody().ledger, expected);
    println!("AUDIO CONTROLLER CPU: production Engine and exact four-store ledger PASS");
    for index in 0..4 {
        let mut m = model::Model::new();
        m.expire_fence = Some(index);
        let mut engine = Engine::new(m);
        assert_eq!(engine.run(10000).unwrap_err().kind, Kind::Deadline);
        assert_eq!(engine.custody().ledger, &expected[..index]);
        assert_eq!(engine.run(20000).unwrap_err().kind, Kind::Reused);
        let mut m = model::Model::new();
        m.fail_store = Some(index);
        let mut engine = Engine::new(m);
        assert_eq!(engine.run(10000).unwrap_err().kind, Kind::Io);
        assert_eq!(engine.custody().ledger, &expected[..=index]);
    }
    let mut m = model::Model::new();
    m.high_shutdown = true;
    let mut engine = Engine::new(m);
    assert_eq!(engine.run(10000).unwrap_err().kind, Kind::Pins);
    assert!(engine.custody().ledger.is_empty());
    let mut m = model::Model::new();
    m.bad_post = true;
    let mut engine = Engine::new(m);
    assert_eq!(engine.run(10000).unwrap_err().kind, Kind::State);
    assert_eq!(engine.custody().ledger, &expected[..2]);
    println!(
        "AUDIO CONTROLLER CPU: fence/possible-store/shutdown/post-state failures retain without retry PASS"
    );
    println!("AUDIO CONTROLLER CPU: PASS; RAM only, no hardware silence or protection proof");
    0
}
