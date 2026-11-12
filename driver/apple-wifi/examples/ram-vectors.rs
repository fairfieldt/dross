//! CPU-only differential companion; accepts generated cap/seed pairs.
use apple_wifi::ram::*;
use std::io::{self, BufRead};
fn main() {
    let id =
        Identity { chip_raw: 0x10074387, manufacturer: 0x4bf, core_id: 0x83e, core_revision: 18, core_base: CORE_BASE };
    for line in io::stdin().lock().lines() {
        let words: Vec<u32> = line.unwrap().split_whitespace().map(|v| v.parse().unwrap()).collect();
        let (cap, seed) = (words[0], words[1]);
        let count = bank_count(cap);
        println!("R {:08x} {:08x}", CORE_BASE + 4, cap);
        let banks: Vec<_> = (0..count).map(|i| seed.wrapping_add(i as u32 * 37)).collect();
        if let Ok(mut plan) = DiscoveryPlan::modeled(id, cap, 100, 0) {
            assert_eq!(plan.next(1).unwrap(), Some(Operation::RequireQualifiedPassiveOwner));
            assert_eq!(plan.next(1).unwrap(), Some(Operation::ReadCapability { address: CORE_BASE + 4 }));
            let mut selected = 0;
            while let Some(op) = plan.next(1).unwrap() {
                match op {
                    Operation::WriteBankSelector { address, value } => {
                        selected = value as usize;
                        println!("W {address:08x} {value:08x}");
                    }
                    Operation::ReadBankInfo { address } => println!("R {address:08x} {:08x}", banks[selected]),
                    _ => panic!("unexpected operation"),
                }
            }
        } else {
            assert_eq!(count, 0);
        }
        let total: u32 = banks.iter().map(|&b| bank_bytes(b)).sum();
        let valid = Geometry::decode(id, cap, &banks, &[Extent { base: RAM_BASE, bytes: MAX_CAPACITY }]).is_ok();
        println!("SIZE {total} ACCEPT {}", u8::from(valid));
    }
}
