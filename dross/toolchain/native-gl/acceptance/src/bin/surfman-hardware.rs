//! Real delegated Zink/Honeykrisp Surfman gate; no software fallback.
#[path = "../surfman_fixture.rs"]
mod fixture;

fn main() {
    fixture::run(true);
}
