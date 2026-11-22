// SPDX-License-Identifier: GPL-2.0-only
//! WCD9340 configuration check for the OnePlus 6 microphone plan §11.2.
//! Not an authorization to read the codec. The caller must own an exclusive,
//! already accessible bus, use uncached reads, serialize all codec/WDSP users
//! and obtain Gate 1 consent. Never powers the bus or takes sample/status data.
//! An all-clear here is NOT evidence of graph stop, buffer erasure or reset.

/// Interpret an already obtained GPIO64 CTL/IO snapshot. Never treat a low
/// output latch alone as reset: require GPIO mux, output enable, low latch
/// and a low sampled pad. A false result means unknown, not "mic on". This
/// neither claims the pin nor says the observed level persists after sampling.
/// Source: SDM845 north tile at 0x03940000, CTL +0 and IO +4; see
/// dross/phone/plans/audio-earpiece-headphones.md, codec hardware table.
pub fn reset_observed_low(ctl: u32, io: u32) -> bool {
    ctl & (0xf << 2 | 1 << 9) == 1 << 9 && io & 0x03 == 0
}

/// Only these addresses may be requested. Order: bias, analog ADC, decimator,
/// digital mic clock. Kept explicit for comparison with the pinned Linux header.
pub const PLAN: [(u16, u8); 20] = [
    (0x0622, 0xc0),
    (0x0623, 0xc0),
    (0x0625, 0xc0),
    (0x0626, 0xc0),
    (0x060e, 0x80),
    (0x060f, 0x80),
    (0x0610, 0x80),
    (0x0611, 0x80),
    (0x0a31, 0x20),
    (0x0a41, 0x20),
    (0x0a51, 0x20),
    (0x0a61, 0x20),
    (0x0a71, 0x20),
    (0x0a81, 0x20),
    (0x0a91, 0x20),
    (0x0aa1, 0x20),
    (0x0ab1, 0x20),
    (0x0218, 0x01),
    (0x0219, 0x01),
    (0x021a, 0x01),
];

#[derive(Debug, PartialEq, Eq)]
pub enum NotClear<E> {
    Unreadable(u16, E),
    Active { address: u16, bits: u8 },
}

/// Stops on the first unreadable register or active bit. No fallback to a
/// cached value; successive calls start from scratch, not a partial snapshot.
pub fn check_config<E>(mut read: impl FnMut(u16) -> Result<u8, E>) -> Result<(), NotClear<E>> {
    for (address, mask) in PLAN {
        let bits = read(address).map_err(|e| NotClear::Unreadable(address, e))? & mask;
        if bits != 0 {
            return Err(NotClear::Active { address, bits });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reset_requires_gpio_output_and_matching_pad_and_latch() {
        for mux in 0..16 {
            for oe in 0..2 {
                for io in 0..4 {
                    assert_eq!(reset_observed_low(oe << 9 | mux << 2 | 3, io), mux == 0 && oe == 1 && io == 0);
                }
            }
        }
    }
    #[test]
    fn exact_order_and_clear_fields_only() {
        let mut plan = PLAN.into_iter();
        assert_eq!(
            check_config(|reg| {
                let (address, mask) = plan.next().unwrap();
                assert_eq!(reg, address);
                Ok::<_, ()>(!mask)
            }),
            Ok(())
        );
        assert!(plan.next().is_none());
    }
    #[test]
    fn every_enabled_bit_and_bus_fault_fails_closed() {
        for (i, (bad, mask)) in PLAN.into_iter().enumerate() {
            for bit in (0..8).map(|n| 1 << n).filter(|b| b & mask != 0) {
                let mut n = 0;
                assert_eq!(
                    check_config(|reg| {
                        n += 1;
                        Ok::<_, ()>(if reg == bad { bit } else { 0 })
                    }),
                    Err(NotClear::Active { address: bad, bits: bit })
                );
                assert_eq!(n, i + 1);
            }
            assert_eq!(
                check_config(|reg| if reg == bad { Err(()) } else { Ok(0) }),
                Err(NotClear::Unreadable(bad, ()))
            );
        }
    }
}
