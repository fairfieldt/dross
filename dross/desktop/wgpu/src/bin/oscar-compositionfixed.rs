#[path = "../composition_load.rs"]
mod load;
fn main() -> anyhow::Result<()> {
    load::run(load::Size::Fixed)
}
