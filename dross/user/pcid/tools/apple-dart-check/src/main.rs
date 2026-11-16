// SPDX-License-Identifier: GPL-2.0-or-later
// no_std like pcid's own apple-pcie-link binary, so native.rs's `use super::*`
// reaches dross_rt's println! without colliding with std's prelude macro.
#![no_std]
extern crate alloc;
extern crate std;
use std::{println, vec::Vec};
#[cfg(test)]
#[path = "../../../src/apple/link/native.rs"]
#[allow(dead_code)]
mod carrier_native;
fn vectors() {
    use pcid::apple::link::{DartArea, DartGeometry};
    use std::io::{self, BufRead};
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let words: Vec<_> = line
            .split_ascii_whitespace()
            .map(|v| u32::from_str_radix(v, 16).unwrap())
            .collect();
        assert_eq!(words.len(), 4);
        match DartGeometry::decode(words.try_into().unwrap()) {
            Err(_) => println!("X"),
            Ok(g) => {
                println!(
                    "G {} {} {} {} {} {} {}",
                    g.page_shift, g.version, g.pa_width, g.va_width, g.sids, g.clients, g.ports
                );
                for offset in [0, 4, 8, 12] {
                    println!("R 0 {offset:x}");
                }
                for r in g.plan().unwrap() {
                    println!(
                        "R {} {:x}",
                        if r.area() == DartArea::Dart { 0 } else { 1 },
                        r.offset()
                    );
                }
                for offset in [0, 4, 8, 12] {
                    println!("R 0 {offset:x}");
                }
            }
        }
    }
}
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--vectors") {
        vectors();
        return;
    }

    let path = std::env::args_os()
        .nth(1)
        .expect("usage: apple-dart-check private-AWDO-file");
    let bytes = std::fs::read(path).unwrap();
    println!("Offline AWDO data only; native provenance is established separately.");
    println!(
        "{:?}",
        apple_dart_check::inspect(&bytes).map(|v| match v {
            apple_dart_check::Inspection::Complete { capture, geometry } =>
                (capture.words.len(), Some(geometry)),
            apple_dart_check::Inspection::Diagnostic { capture, .. } => (capture.words.len(), None),
        })
    );
}
