//! Boot defaults for identified PCI chipset functions.

pub const C600_LPC: u16 = 0x00f8; // 00:1f.0
pub const GEN_PMCON_3: u16 = 0xa4;
const C600_LPC_ID: u32 = 0x1d41_8086;
const AFTERG3_EN: u8 = 1;

/// The Mac Pro 6,1's C600 LPC bridge should power up when AC returns.
/// Preserve the other bits, use a byte store, and read the hardware again.
pub fn restore_on_ac_return(
    id: u32,
    mut read: impl FnMut() -> u8,
    mut write: impl FnMut(u8),
) -> Option<(u8, u8)> {
    if id != C600_LPC_ID {
        return None;
    }
    let before = read();
    if before & AFTERG3_EN != 0 {
        write(before & !AFTERG3_EN);
    }
    Some((before, read()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn recovery_default_preserves_other_bits_and_checks_readback() {
        let register = Cell::new(0xa5);
        assert_eq!(
            restore_on_ac_return(C600_LPC_ID, || register.get(), |v| register.set(v)),
            Some((0xa5, 0xa4))
        );
        assert_eq!(
            restore_on_ac_return(C600_LPC_ID, || register.get(), |_| panic!("already set")),
            Some((0xa4, 0xa4))
        );
        assert_eq!(
            restore_on_ac_return(C600_LPC_ID, || 0xa5, |v| assert_eq!(v, 0xa4)),
            Some((0xa5, 0xa5))
        );
    }

    #[test]
    fn other_bridges_are_untouched() {
        assert_eq!(
            restore_on_ac_return(0x2918_8086, || panic!("read"), |_| panic!("write")),
            None
        );
    }
}
