//! Inspect a captured Cedar ROM and preflight ASIC_Init without device access.
use gpud_platform::atom::{Image, execute::Plan};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: atom-inspect CEDAR.rom")?;
    let bytes = std::fs::read(path)?;
    let image = Image::parse(&bytes, 0x1002, 0x68f9)?;
    let plan = Plan::compile(&image, 0)?;
    plan.validate_parameters(16)?;
    println!("ASIC_Init preflight: {} reachable tables, no device access", plan.table_count());
    Ok(())
}
