//! Source-write projection from the actual production controller state machine.
extern crate alloc;
mod model;
use apple_audio::{Bus, controller};
fn main() {
    let mut engine = controller::Engine::new(model::Model::new());
    let proof = engine.run(10000).unwrap();
    assert_eq!(proof.after.map(|s| s.status), [0x10106; 2]);
    for &(bus, action) in &engine.custody().ledger {
        println!(
            "W {} {:x} {:08x}",
            if bus == Bus::I2c1 { 1 } else { 3 },
            action.offset(),
            action.value()
        );
    }
}
