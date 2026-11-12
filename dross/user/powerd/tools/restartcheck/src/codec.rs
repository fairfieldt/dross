// SPDX-License-Identifier: GPL-2.0-or-later
//! Host-only oracle projection; no runtime, IPC or hardware call is linked.
fn main() {
    use apple_smc::restart::Action;
    for action in [Action::Metadata, Action::Warning, Action::Restart] {
        for id in 0..16 {
            let c = action.command();
            print!("{:016x} ", c.message(id).unwrap());
            if let Some(bytes) = c.payload() {
                for byte in bytes {
                    print!("{byte:02x}");
                }
            } else {
                print!("-");
            }
            println!();
        }
    }
}
