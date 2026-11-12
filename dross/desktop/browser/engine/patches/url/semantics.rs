use std::ffi::OsString;
use std::path::{Path, PathBuf};
use url::Url;

fn bytes_path(bytes: &[u8]) -> PathBuf {
    // The source checker requires a byte-native host, matching Dross OsString.
    PathBuf::from(unsafe { OsString::from_encoded_bytes_unchecked(bytes.to_vec()) })
}
fn native() -> bool { std::env::var_os("DROSS_URL_HELPERS").is_some() }

#[test]
fn preserves_non_utf8_native_bytes() {
    let path = bytes_path(b"/tmp/a\x80\xff#.txt");
    let url = Url::from_file_path(&path).unwrap();
    assert_eq!(url.as_str(), "file:///tmp/a%80%FF%23.txt");
    assert_eq!(url.to_file_path().unwrap().as_os_str().as_encoded_bytes(), path.as_os_str().as_encoded_bytes());
}

#[test]
fn escapes_reserved_bytes_and_decodes_exactly_once() {
    let path = bytes_path(b"/tmp/a %?#\\b");
    let url = Url::from_file_path(&path).unwrap();
    assert_eq!(url.as_str(), "file:///tmp/a%20%25%3F%23%5Cb");
    assert_eq!(url.to_file_path().unwrap(), path);
    let literal = Url::from_file_path("/tmp/%00").unwrap();
    assert_eq!(literal.path(), "/tmp/%2500");
    assert_eq!(literal.to_file_path().unwrap(), Path::new("/tmp/%00"));
    let url = Url::parse("file:///tmp/a%2Fb").unwrap();
    assert_eq!(url.to_file_path().unwrap(), Path::new("/tmp/a/b"));
}

#[test]
fn rejects_relative_and_drive_relative_inputs() {
    for text in ["", "tmp/a", "../a", "C:\\a", "https://example.com/a"] {
        assert!(Url::from_file_path(text).is_err(), "{text}");
        assert!(Url::from_directory_path(text).is_err(), "{text}");
    }
}

#[test]
fn directory_root_and_join_keep_their_meaning() {
    assert_eq!(Url::from_file_path("/").unwrap().as_str(), "file:///");
    assert_eq!(Url::from_directory_path("/").unwrap().as_str(), "file:///");
    let dir = Url::from_directory_path("/var/www/").unwrap();
    assert_eq!(dir.as_str(), "file:///var/www/");
    assert_eq!(dir.join("index.html").unwrap().as_str(), "file:///var/www/index.html");
    let file = Url::from_file_path("/var/www").unwrap();
    assert_eq!(file.join("index.html").unwrap().as_str(), "file:///var/index.html");
}

#[test]
fn only_empty_or_localhost_authority_is_a_local_path() {
    for text in ["file:///tmp/a", "file://localhost/tmp/a", "file://LOCALHOST/tmp/a"] {
        assert_eq!(Url::parse(text).unwrap().to_file_path().unwrap(), Path::new("/tmp/a"));
    }
    for text in ["file://server/tmp/a", "file://127.0.0.1/tmp/a", "file://[::1]/tmp/a"] {
        assert!(Url::parse(text).unwrap().to_file_path().is_err(), "{text}");
    }
}

#[test]
fn nul_follows_the_selected_platform_policy() {
    let path = bytes_path(b"/tmp/a\0b");
    let url = Url::parse("file:///tmp/a%00b").unwrap();
    if native() {
        assert!(Url::from_file_path(&path).is_err());
        assert!(Url::from_directory_path(&path).is_err());
        assert!(url.to_file_path().is_err());
    } else {
        // Verify the pinned host implementation is unchanged, including this
        // existing discrepancy between its NUL documentation and Unix tests.
        assert_eq!(Url::from_file_path(&path).unwrap().path(), "/tmp/a%00b");
        assert_eq!(url.to_file_path().unwrap(), path);
    }
}

#[test]
fn queries_fragments_and_malformed_percent_keep_upstream_parser_behavior() {
    let url = Url::parse("file:///tmp/a%3Fb?query#fragment").unwrap();
    assert_eq!(url.to_file_path().unwrap(), Path::new("/tmp/a?b"));
    let url = Url::parse("file:///tmp/%GG").unwrap();
    assert_eq!(url.to_file_path().unwrap(), Path::new("/tmp/%GG"));
}

#[test]
fn scheme_and_origin_contracts_are_unchanged() {
    // Upstream documents that to_file_path itself does not check the scheme.
    assert_eq!(Url::parse("custom:/tmp/a").unwrap().to_file_path().unwrap(), Path::new("/tmp/a"));
    assert!(Url::parse("data:text/plain,a").unwrap().to_file_path().is_err());
    let first = Url::from_file_path("/tmp/a").unwrap();
    let second = Url::from_file_path("/tmp/a").unwrap();
    assert_ne!(first.origin(), second.origin());
    assert_eq!(Url::parse("https://example.com/a").unwrap().origin().ascii_serialization(), "https://example.com");
}

#[test]
fn retains_pinned_file_url_drive_letter_normalization() {
    let path = Url::parse("file:///tmp/C%3A").unwrap().to_file_path().unwrap();
    assert_eq!(path.as_os_str().as_encoded_bytes(), b"/tmp/C:/");
}
