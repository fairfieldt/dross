//! Software-only native Surfman gate; hardware selection requires admission.
#[path = "../surfman_fixture.rs"]
mod fixture;

fn main() {
    fixture::run(false);
}
