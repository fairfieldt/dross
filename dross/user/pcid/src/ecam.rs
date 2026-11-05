//! ECAM subword stores must not read/modify/write adjacent W1C status.
/// # Safety
/// `address` must be a writable, naturally aligned ECAM register of `width`
/// bytes. Caller validates that width is1,2 or4 and the register is in range.
pub unsafe fn write(address: u64, width: u8, value: u32) {
    match width {
        1 => unsafe { (address as *mut u8).write_volatile(value as u8) },
        2 => unsafe { (address as *mut u16).write_volatile(value as u16) },
        4 => unsafe { (address as *mut u32).write_volatile(value) },
        _ => unreachable!(),
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn subword_stores_preserve_adjacent_bytes() {
        let mut words = [0xa55a_ffffu32, 0x1122_3344];
        let address = words.as_mut_ptr() as u64;
        unsafe { super::write(address, 2, 0x1234) };
        assert_eq!(words, [0xa55a_1234, 0x1122_3344]);
        unsafe { super::write(address + 1, 1, 0x56) };
        assert_eq!(words, [0xa55a_5634, 0x1122_3344]);
    }
}
