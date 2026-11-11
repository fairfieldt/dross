// SPDX-License-Identifier: GPL-2.0-or-later
//! Host projection of the production bounded parser, with no hardware access.
extern crate alloc;
#[path = "../../user/pcid/src/apple/link/erom.rs"]
#[allow(dead_code)]
mod erom;

use std::io::Read;

fn main() {
    if let Err(error) = check() {
        eprintln!("Topology data rejected: {error}");
        std::process::exit(1);
    }
}

fn check() -> Result<(), String> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take((erom::MAX_WORDS * 4 + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "input read")?;
    if bytes.is_empty() || bytes.len() > erom::MAX_WORDS * 4 || bytes.len() % 4 != 0 {
        return Err("bounded whole EROM words required".into());
    }
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    let topology = erom::parse(&words).map_err(|error| format!("{error:?}"))?;
    let otp = topology
        .otp_region()
        .map_err(|error| format!("{error:?}"))?;
    println!(
        "{{\"scope\":\"offline topology data only\",\"words\":{},\"component_count\":{},\"gci_base\":{},\"otp_page\":{},\"otp_offset\":{},\"otp_halfwords\":{},\"components\":[",
        topology.words,
        topology.components.len(),
        otp.gci_base,
        otp.page,
        otp.offset,
        otp.words
    );
    for (index, component) in topology.components.iter().enumerate() {
        if index != 0 {
            println!(",");
        }
        print!(
            "{{\"index\":{},\"manufacturer\":{},\"id\":{},\"revision\":{},\"slave_ports\":{},\"regions\":[",
            component.source_index,
            component.manufacturer,
            component.id,
            component.revision,
            component.slave_ports
        );
        for (index, region) in component.regions.iter().enumerate() {
            if index != 0 {
                print!(",");
            }
            print!(
                "{{\"base\":{},\"bytes\":{},\"port\":{},\"kind\":\"{:?}\",\"size_kind\":\"{:?}\"}}",
                region.base, region.bytes, region.port, region.kind, region.size_kind
            );
        }
        print!("]}}");
    }
    println!("]}}");
    Ok(())
}
