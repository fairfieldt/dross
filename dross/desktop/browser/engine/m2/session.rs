//! The tabs a browser that lost its GPU opens again. When the GPU's owner restarts or fails under the browser
//! (apple-agxd RESTART.md), its contexts can't be made current again; the browser keeps its tabs' addresses in its
//! profile and exits with GPU_LOST, and the launcher starts it again on a fresh GPU connection, which opens them.

use std::path::Path;

use url::Url;

/// The exit status that says the GPU was lost and the tabs kept: the supervisor passes it on, and the launcher
/// starts the browser again (EX_TEMPFAIL).
pub const GPU_LOST: i32 = 75;
/// At most this many tabs come back.
const MOST: usize = 32;
const FILE: &str = "/profile/gpu-lost-tabs";

/// Keeps the tabs' addresses, the active one first. Without a profile (no files grant) nothing is kept.
pub fn save(urls: &[String]) {
    if !dross_host::has_files() {
        return;
    }
    if let Err(error) = std::fs::write(FILE, encode(urls)) {
        println!("browser: kept no tabs: {error}");
    }
}

/// The tabs a GPU loss kept, once: the file goes when read.
pub fn take() -> Vec<Url> {
    if !dross_host::has_files() || !Path::new(FILE).exists() {
        return Vec::new();
    }
    let text = std::fs::read_to_string(FILE).unwrap_or_default();
    let _ = std::fs::remove_file(FILE);
    decode(&text)
}

fn encode(urls: &[String]) -> String {
    urls.iter().take(MOST).map(|url| format!("{url}\n")).collect()
}

/// Only what the address bar could open again: http(s) and about: pages, one per line.
fn decode(text: &str) -> Vec<Url> {
    text.lines()
        .filter_map(|line| Url::parse(line.trim()).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https" | "about"))
        .take(MOST)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_tabs_come_back_in_order() {
        let urls = ["https://example.com/".to_string(), "about:blank".to_string()];
        let back: Vec<String> = decode(&encode(&urls)).iter().map(Url::to_string).collect();
        assert_eq!(back, urls);
    }

    #[test]
    fn only_pages_the_address_bar_opens_come_back() {
        let back = decode("file:///etc/passwd\nnot a url\nhttp://a.test/\n\njavascript:alert(1)\n");
        assert_eq!(back.iter().map(Url::as_str).collect::<Vec<_>>(), ["http://a.test/"]);
    }

    #[test]
    fn at_most_so_many_tabs() {
        let urls: Vec<String> = (0..100).map(|i| format!("https://t{i}.test/")).collect();
        assert_eq!(decode(&encode(&urls)).len(), MOST);
    }
}
