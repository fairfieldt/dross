//! A cheap identity check before trying a shipped service. The loader still validates the executable.
pub fn matches(bytes: &[u8], class: u8, machine: u16) -> bool {
    bytes.len() >= 20 && bytes.starts_with(b"\x7fELF") && bytes[4..6] == [class, 1]
        && bytes[16..18] == 2u16.to_le_bytes() && bytes[18..20] == machine.to_le_bytes()
}

#[cfg(test)]
mod tests {
    #[test]
    fn service_images_match_the_receivers_class_and_machine() {
        for (class, machine) in [(1, 3u16), (2, 62), (2, 183), (2, 243)] {
            let mut head = [0; 20];
            head[..4].copy_from_slice(b"\x7fELF");
            head[4..6].copy_from_slice(&[class, 1]);
            head[16..18].copy_from_slice(&2u16.to_le_bytes());
            head[18..20].copy_from_slice(&machine.to_le_bytes());
            assert!(super::matches(&head, class, machine));
            assert!(!super::matches(&head, 3 - class, machine));
            assert!(!super::matches(&head, class, machine + 1));
            assert!(!super::matches(&head[..19], class, machine));
        }
    }
}
