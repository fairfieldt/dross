#[path = "../composition_windowd.rs"]
mod cohort;
fn main() -> anyhow::Result<()> {
    cohort::run_damage(false)
}
