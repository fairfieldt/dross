/// Parse a serial test key: a keyboard or modifier usage, never the absent-key value.
pub fn usage(text: &str) -> Option<u8> {
    let usage = u8::from_str_radix(text, 16).ok()?;
    (4..=0xe7).contains(&usage).then_some(usage)
}

#[cfg(test)]
mod tests {
    use super::usage;

    #[test]
    fn merged_uart_lines_do_not_become_an_absent_key() {
        let (_, rest) = "u 2ad 4".split_once(' ').unwrap();
        assert_eq!(usage(rest), None);
        assert_eq!(usage("4"), Some(4));
        assert_eq!(usage("2a"), Some(0x2a));
    }

    #[test]
    fn only_keyboard_and_modifier_usages_are_accepted() {
        for invalid in ["", "0", "1", "3", "e8", "ff", "100", "4 4", "-4"] {
            assert_eq!(usage(invalid), None, "{invalid}");
        }
        for valid in ["4", "2a", "E0", "e7"] {
            assert!(usage(valid).is_some(), "{valid}");
        }
    }
}
