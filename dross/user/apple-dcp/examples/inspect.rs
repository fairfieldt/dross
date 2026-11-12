//! Offline inspection: inspect dtb FILE | inspect dimension FILE. No device IO.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 3 {
        return Err("use: inspect dtb|dimension|call FILE".into());
    }
    let bytes = std::fs::read(&args[2])?;
    match args[1].as_str() {
        "dtb" => {
            let dt = fdt::Fdt::new(&bytes).map_err(|e| format!("DTB: {e:?}"))?;
            let mut count = 0;
            for node in dt.all_nodes() {
                if !node
                    .compatible()
                    .is_some_and(|c| c.all().any(|s| s == "apple,t8112-dcp"))
                {
                    continue;
                }
                let info = apple_dcp::inventory(node.properties().map(|p| (p.name, p.value)))
                    .map_err(|e| format!("{}: {e:?}", node.name))?;
                println!(
                    "{}: {info:?}; codec-13.5={:?}",
                    node.name,
                    info.require_13_5()
                );
                count += 1;
            }
            if count != 1 {
                return Err(format!("expected one internal DCP; found {count}").into());
            }
        }
        "call" => println!(
            "{:?}",
            apple_dcp::call::decode(&bytes).map_err(|e| format!("{e:?}"))?
        ),
        "dimension" => println!(
            "{:?}",
            apple_dcp::timing::decode(&bytes).map_err(|e| format!("{e:?}"))?
        ),
        _ => return Err("use: inspect dtb|dimension|call FILE".into()),
    }
    Ok(())
}
