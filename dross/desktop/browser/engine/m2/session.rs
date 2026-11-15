//! The tabs a browser that ended without being closed opens again. The browser keeps its tabs' addresses in its
//! profile as they change, and removes them when it is closed. When the GPU's owner restarts or fails under it
//! (apple-agxd RESTART.md), it exits with GPU_LOST; when the driver faults on the lost GPU, its supervisor says so
//! (oscar_native_supervisor::START_AGAIN). Either way the launcher starts it again on a fresh GPU connection, and
//! it opens the kept tabs.

use std::path::Path;
use std::time::{Duration, Instant};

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

/// Keeps the tabs whenever they change, at most once a second.
#[derive(Default)]
pub struct Keeper {
    kept: Vec<String>,
    looked: Option<Instant>,
}

impl Keeper {
    /// Whether it is time to look at the tabs again.
    pub fn due(&mut self) -> bool {
        if self.looked.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            return false;
        }
        self.looked = Some(Instant::now());
        true
    }

    pub fn keep(&mut self, urls: Vec<String>) {
        if urls != self.kept {
            save(&urls);
            self.kept = urls;
        }
    }
}

/// A closed browser keeps nothing to open again.
pub fn clear() {
    if dross_host::has_files() {
        let _ = std::fs::remove_file(FILE);
    }
}

/// The tabs kept, once: the file goes when read.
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
