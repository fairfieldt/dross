//! Offline FDT validator only. No native calls or register access.
use std::io::Read;
fn main() {
    let mut data = Vec::new();
    std::io::stdin()
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut data)
        .unwrap();
    if data.len() > 2 * 1024 * 1024 {
        std::process::exit(2);
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        use sha2::{Digest, Sha256};
        let result = (|| {
            if args.len() != 3 || args[0] != "--bound" || args[2].len() != 64 {
                return None;
            }
            let boot = args[1].parse::<u64>().ok()?;
            let mut adt = [0; 4];
            for (i, s) in args[2].as_bytes().chunks_exact(16).enumerate() {
                adt[i] = u64::from_str_radix(core::str::from_utf8(s).ok()?, 16).ok()?;
            }
            let hash = Sha256::digest(&data);
            let fdt = core::array::from_fn(|i| {
                u64::from_be_bytes(hash[i * 8..i * 8 + 8].try_into().unwrap())
            });
            nvmed::ans::packet::inspect(
                &data,
                nvmed::ans::guard::Binding {
                    boot,
                    custody: 1,
                    fdt,
                    adt,
                },
            )
            .ok()
        })();
        println!("final-fdt-ans-binding={}", result.is_some());
        if result.is_none() {
            std::process::exit(2);
        }
        return;
    }
    let valid = match fdt::Fdt::new(&data) {
        Ok(tree) => match nvmed::ans::layout::inspect(&tree) {
            Ok(_) => true,
            Err(e) => {
                eprintln!("{e:?}");
                false
            }
        },
        Err(e) => {
            eprintln!("{e:?}");
            false
        }
    };
    println!("final-fdt-ans-topology={valid}");
    if !valid {
        std::process::exit(2);
    }
}
