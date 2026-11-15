// SPDX-License-Identifier: GPL-2.0-or-later
// no_std on the host too, like pcid's own apple-pcie-link binary, so the test
// build's native.rs `use super::*` reaches dross_rt's println! without
// colliding with std's prelude macro.
#![no_std]
#![cfg_attr(target_os = "none", no_main)]
extern crate alloc;
#[cfg(not(target_os = "none"))]
extern crate std;
#[cfg(not(target_os = "none"))]
use std::{eprintln, println};
#[cfg(not(target_os = "none"))]
#[path = "../../../src/apple/link/ticket40_prefix.rs"]
mod ticket40;
#[cfg(not(target_os = "none"))]
#[path = "../../../src/apple/link/ticket41_prefix.rs"]
mod ticket41;

#[cfg(test)]
#[path = "../../../src/apple/link/native.rs"]
#[allow(dead_code)]
mod carrier_native;

#[cfg(any(target_os = "none", test))]
#[allow(dead_code)]
mod native;
#[cfg(target_os = "none")]
dross_rt::main!(native::main);

#[cfg(not(target_os = "none"))]
fn main() {
    use apple_otp_check::{Inspection, inspect};
    if std::env::args().nth(1).as_deref() == Some("--vectors") {
        for case in 0..5 {
            for revision in 0..=255 {
                let topology =
                    pcid::apple::link::parse_erom(&apple_otp_check::synthetic_erom(case, revision))
                        .unwrap();
                for id in [0x800, 0x840] {
                    let core = topology.components.iter().find(|c| c.id == id).unwrap();
                    println!(
                        "core,{case},{revision},{id},{},{}",
                        core.register_region().unwrap().base,
                        core.revision
                    );
                }
            }
        }
        let region = pcid::apple::link::parse_erom(&apple_otp_check::synthetic_erom(0, 9))
            .unwrap()
            .otp_region()
            .unwrap();
        for index in 0..region.words {
            let offset = region.offset as usize + index * 2;
            println!("otp,{},{offset},{}", region.page, (index as u16) ^ 0x5a5a);
        }
        let snapshot = std::env::args_os()
            .nth(2)
            .expect("--vectors requires original ticket40 snapshot");
        let frame = std::fs::read(snapshot).unwrap();
        let capture = pcid::apple::link::DiscoveryCapture::decode(&frame).unwrap();
        assert_eq!(capture.erom, ticket40::WORDS);
        assert_eq!(ticket40::SNAPSHOT_SHA256.len(), 64);
        assert!(!capture.hardware_complete && !capture.topology_complete && capture.otp.is_empty());
        assert!(capture.qualified_data().is_err());
        let mut calls = 0;
        let error = pcid::apple::link::scan_erom(|index| {
            calls += 1;
            capture
                .erom
                .get(index)
                .copied()
                .ok_or(pcid::apple::link::EromErrorKind::Truncated)
        })
        .unwrap_err();
        assert_eq!(
            error,
            pcid::apple::link::EromError {
                kind: pcid::apple::link::EromErrorKind::Truncated,
                index: 20
            }
        );
        assert_eq!(calls, 21);
        println!("prefix,20,20");
        let snapshot = std::env::args_os()
            .nth(3)
            .expect("--vectors requires original ticket41 snapshot");
        let frame = std::fs::read(snapshot).unwrap();
        let capture = pcid::apple::link::DiscoveryCapture::decode(&frame).unwrap();
        assert_eq!(capture.erom, ticket41::WORDS);
        assert_eq!(ticket41::SNAPSHOT_SHA256.len(), 64);
        assert!(!capture.hardware_complete && !capture.topology_complete && capture.otp.is_empty());
        assert!(capture.qualified_data().is_err());
        let mut calls = 0;
        let error = pcid::apple::link::scan_erom(|index| {
            calls += 1;
            capture
                .erom
                .get(index)
                .copied()
                .ok_or(pcid::apple::link::EromErrorKind::Truncated)
        })
        .unwrap_err();
        assert_eq!(
            error,
            pcid::apple::link::EromError {
                kind: pcid::apple::link::EromErrorKind::Truncated,
                index: 153
            }
        );
        assert_eq!(calls, 154);
        println!("prefix,153,153");
        return;
    }
    let path = std::env::args_os()
        .nth(1)
        .expect("usage: apple-otp-check SNAPSHOT");
    let bytes = std::fs::read(path).expect("read private snapshot");
    println!("Offline data check only; native hardware provenance must be established separately.");
    match inspect(&bytes) {
        Ok(Inspection::Diagnostic { capture, error }) => {
            println!(
                "DIAGNOSTIC EROM_words={} components={} OTP_halfwords={} topology_complete={} fault={:?} data_check={error:?}",
                capture.erom.len(),
                capture.component_count,
                capture.otp.len(),
                capture.topology_complete,
                capture.fault
            );
            std::process::exit(2);
        }
        Ok(Inspection::Complete { capture, otp }) => {
            println!(
                "DATA COMPLETE chip={:#x} GCI={:#x} EROM_words={} components={} OTP_halfwords={}",
                capture.chip,
                capture.gci_base,
                capture.erom.len(),
                capture.component_count,
                capture.otp.len()
            );
            match otp {
                Ok(otp) => println!(
                    "OTP tuple parsed: {otp:?}; firmware filenames deferred until observed board/antenna data is available"
                ),
                Err(error) => {
                    println!("OTP tuple parse failed: {error:?}");
                    std::process::exit(3);
                }
            }
        }
        Err(error) => {
            eprintln!("Malformed frame: {error:?}");
            std::process::exit(1);
        }
    }
}
