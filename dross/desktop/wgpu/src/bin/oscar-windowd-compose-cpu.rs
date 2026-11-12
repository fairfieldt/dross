//! Private finite composition cohort; not selected by the desktop launcher.
#[path = "../composition_windowd.rs"]
mod cohort;
fn main() -> anyhow::Result<()> {
    cohort::run(false, false)
}
