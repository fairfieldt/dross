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
