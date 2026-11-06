//! Inspect a captured Cedar ROM and preflight ASIC_Init without device access.
use gpud_platform::atom::{Image, execute::Plan};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: atom-inspect CEDAR.rom [COMMAND_INDEX]")?;
    let bytes = std::fs::read(path)?;
    let image = Image::parse(&bytes, 0x1002, 0x68f9)?;
    for c in gpud_platform::atom::display::connectors(&image)? {
        println!("connector: {c:?}");
    }
    let root = std::env::args().nth(2).map(|v| v.parse::<usize>()).transpose()?.unwrap_or(0);
    let plan = Plan::compile(&image, root)?;
    plan.validate_parameters(16)?;
    println!("Command preflight: {} reachable tables, no device access", plan.table_count());
    Ok(())
}
