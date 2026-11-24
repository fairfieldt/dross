//! Validate bootstrap arguments and identify an explicitly selected local file.
use alloc::{string::String, vec::Vec};

pub fn valid_argument(value: &str) -> bool {
    !value.is_empty() && value.len() <= 16 * 1024 && !value.chars().any(char::is_control)
}

/// Only local file URLs name files in the launcher's delegated user directory.
/// The browser gets the selected File endpoint, never this directory itself.
pub fn local_file(value: &str) -> Result<Option<String>, ()> {
    if !valid_argument(value) { return Err(()); }
    if !value.get(..5).is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:")) {
        return Ok(None);
    }
    let rest = value.get(7..).filter(|_| &value[5..7] == "//").ok_or(())?;
    let slash = rest.find('/').ok_or(())?;
    let host = &rest[..slash];
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") { return Err(()); }
    let path = &rest[slash + 1..];
    let encoded = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = (bytes.next().ok_or(())? as char).to_digit(16).ok_or(())?;
            let low = (bytes.next().ok_or(())? as char).to_digit(16).ok_or(())?;
            decoded.push((high * 16 + low) as u8);
        } else { decoded.push(byte); }
    }
    let path = String::from_utf8(decoded).map_err(|_| ())?;
    if path.is_empty() || path.chars().any(char::is_control)
        || path.split('/').any(|part| part.is_empty() || matches!(part, "." | "..")) {
        return Err(());
    }
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_urls_preserve_selected_file_names() {
        assert_eq!(local_file("file:///Documents/a%20b.html#part").unwrap().as_deref(), Some("Documents/a b.html"));
        assert_eq!(local_file("FILE://LOCALHOST/%E2%98%83%3F.html?query").unwrap().as_deref(), Some("☃?.html"));
        assert_eq!(local_file("https://example.test/a.html").unwrap(), None);
        assert_eq!(local_file("data:text/html,hello").unwrap(), None);
    }
    #[test]
    fn rejects_ambient_hosts_traversal_and_bootstrap_injection() {
        for value in ["file:", "file:/a", "file://remote/a", "file://user@localhost/a", "file:///",
            "file:///a/%2e%2e/b", "file:///a//b", "file:///%00", "file:///%ff", "file:///%z0",
            "file:///%", "file:///a\n@files", "https://x.test/\rarg bad"] {
            assert!(local_file(value).is_err(), "{value:?}");
        }
    }
}
