// SPDX-License-Identifier: GPL-2.0-or-later
//! Actual ARM64 data path over ordinary RAM. No device, IRQ or DMA handles.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{vec, vec::Vec};
use apple_otp_check::{Inspection, SaveError, Sink, inspect, synthetic_erom};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned, println, sys,
};
use pcid::apple::{
    Header,
    link::{self, BarSnapshot, DiscoveryCapture, Fault},
};
#[path = "../../../../src/apple/link/halfword.rs"]
mod halfword;
#[path = "../../../../src/apple/link/ticket40_prefix.rs"]
mod ticket40;
#[path = "../../../../src/apple/link/ticket41_prefix.rs"]
mod ticket41;
dross_rt::main!(main);

struct Ram(Vec<u8>);
impl Sink for Ram {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SaveError> {
        self.0 = bytes.to_vec();
        Ok(())
    }
    fn readback(&mut self) -> Result<Vec<u8>, SaveError> {
        Ok(self.0.clone())
    }
}
fn group() -> BarSnapshot {
    let mut root = Header { words: [0; 16] };
    root.words[0] = 0x100c106b;
    root.words[1] = 2;
    root.words[2] = 0x06040000;
    root.words[3] = 0x00010000;
    root.words[6] = 0x10100;
    root.words[8..12].copy_from_slice(&[0xc100c000, 0x0001fff1, 0, 0]);
    let mut wifi = Header { words: [0; 16] };
    wifi.words[0] = 0x443314e4;
    wifi.words[1] = 2;
    wifi.words[2] = 0x02800007;
    wifi.words[4..10].copy_from_slice(&[0xc1000004, 0, 0xc0000004, 0, 0, 0]);
    let mut bluetooth = Header { words: [0; 16] };
    bluetooth.words[0] = 0x5f7114e4;
    bluetooth.words[2] = 0x02800007;
    BarSnapshot {
        root,
        wifi,
        bluetooth,
        msi_config: 0,
        routes: [0; pcid::apple::RID2SID_ENTRIES],
    }
}
fn main(boot: Handle) -> i32 {
    let seed = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    assert_eq!(seed.handles.len(), 1);
    assert_eq!(seed.handles[0].0, "snapshot");
    // SAFETY: the fixture adopts this one uniquely owned received endpoint.
    let snapshot = unsafe { owned::OwnedHandle::<owned::Untyped>::from_raw(seed.handles[0].1) };
    for case in 0..5 {
        for revision in 0..=255 {
            let rom = synthetic_erom(case, revision);
            let topology = link::parse_erom(&rom).unwrap();
            let region = topology.otp_region().unwrap();
            assert_eq!(
                (region.gci_base, region.page, region.offset, region.words),
                (0x18824000, 0x18825000, 0x13c, 368)
            );
            assert_eq!(topology.components[1].revision, revision);
        }
    }
    #[repr(align(4096))]
    struct Page([u16; 2048]);
    let mut page = Page([0; 2048]);
    for i in 0..368 {
        page.0[0x13c / 2 + i] = (i as u16) ^ 0x5a5a;
    }
    for i in 0..368 {
        // SAFETY: this fixture owns the naturally aligned RAM array. It uses
        // the exact native ldrh helper, without any physical mapping authority.
        assert_eq!(
            unsafe { halfword::read(page.0.as_ptr().add(0x13c / 2 + i) as u64) },
            (i as u16) ^ 0x5a5a
        );
    }
    println!("OTP CPU: 1280 synthetic topology vectors and exact 368 native halfword loads PASS");
    let mut calls = 0;
    let error = link::scan_erom(|index| {
        calls += 1;
        ticket40::WORDS
            .get(index)
            .copied()
            .ok_or(link::EromErrorKind::Truncated)
    })
    .unwrap_err();
    assert_eq!(
        error,
        link::EromError {
            kind: link::EromErrorKind::Truncated,
            index: 20
        }
    );
    assert_eq!(calls, 21);
    assert_eq!(ticket40::SNAPSHOT_SHA256.len(), 64);
    println!(
        "OTP CPU: actual ticket40 prefix consumed; next word20 required, no topology/GCI proof PASS"
    );
    let mut calls = 0;
    let error = link::scan_erom(|index| {
        calls += 1;
        ticket41::WORDS
            .get(index)
            .copied()
            .ok_or(link::EromErrorKind::Truncated)
    })
    .unwrap_err();
    assert_eq!(
        error,
        link::EromError {
            kind: link::EromErrorKind::Truncated,
            index: 153
        }
    );
    assert_eq!(calls, 154);
    assert_eq!(ticket41::SNAPSHOT_SHA256.len(), 64);
    println!(
        "OTP CPU: actual ticket41 prefix consumed; next word153 required, no topology/GCI proof PASS"
    );
    let mut tuple = vec![0x15, 0];
    tuple.extend_from_slice(&[8, 0, 0, 0]);
    tuple.extend_from_slice(b"synthetic\0M=TEST V=fixture m=1\0");
    tuple[1] = (tuple.len() - 2) as u8;
    tuple.push(0);
    tuple.resize(736, 0);
    let otp = tuple
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let mut capture = DiscoveryCapture {
        chip: 0x10074387,
        chip_after: 0x10074387,
        erom_pointer: 0x18ef0000,
        erom_pointer_after: 0x18ef0000,
        gci_base: 0x18824000,
        erom: synthetic_erom(0, 9),
        otp,
        component_count: 3,
        before: Some(group()),
        after: Some(group()),
        topology_complete: true,
        otp_complete: true,
        hardware_complete: true,
        fault: None,
        erom_error: None,
        chip_finished_ns: 100,
        started_ns: 101,
        finished_ns: 200,
        deadline: 1000,
        selector_before: 0x18000000,
        selector_after: 0x18000000,
    };
    let frame = capture.encode().unwrap();
    let mut sink = Ram(Vec::new());
    assert_eq!(
        apple_otp_check::save(&mut sink, &frame).unwrap(),
        link::snapshot_saved_ack(&frame).unwrap()
    );
    assert!(matches!(
        inspect(&sink.0).unwrap(),
        Inspection::Complete { otp: Ok(_), .. }
    ));
    let ready = owned::receive(
        snapshot.as_handle(),
        Deadline::from_now(Duration::from_secs(5)),
    )
    .unwrap();
    assert_eq!(ready.handle_count(), 0);
    assert_eq!(ready.bytes(), link::SNAPSHOT_READY);
    sys::channel_write(snapshot.as_handle().as_raw(), &frame, &[]).unwrap();
    let saved = owned::receive(
        snapshot.as_handle(),
        Deadline::from_now(Duration::from_secs(5)),
    )
    .unwrap();
    assert_eq!(saved.handle_count(), 0);
    assert_eq!(saved.bytes(), link::snapshot_saved_ack(&frame).unwrap());
    println!(
        "OTP CPU: actual hosted exporter RAM admission, private file readback and saved ACK PASS"
    );
    for end in 0..frame.len() {
        assert!(inspect(&frame[..end]).is_err());
    }
    for count in 0..368 {
        let mut partial = capture.clone();
        partial.otp.truncate(count);
        assert!(matches!(
            inspect(&partial.encode().unwrap()).unwrap(),
            Inspection::Diagnostic { .. }
        ));
    }
    // A complete EROM remains saveable when its actual descriptor covers only
    //4KiB. It must not authorize the OTP tuple parser or claim native success.
    capture.erom[6] = 0x18824005;
    capture.otp.clear();
    capture.otp_complete = false;
    capture.hardware_complete = false;
    capture.fault = Some(Fault::Otp);
    capture.after = None;
    let frame = capture.encode().unwrap();
    apple_otp_check::save(&mut sink, &frame).unwrap();
    match inspect(&sink.0).unwrap() {
        Inspection::Diagnostic { capture, .. } => {
            assert!(capture.topology_complete);
            assert_eq!(capture.erom.len(), 11);
            assert!(capture.otp.is_empty());
        }
        _ => panic!("partial data gained parser authority"),
    }
    println!(
        "OTP CPU: PASS; production parser/frame/collector and native ldrh over RAM only, no hardware provenance"
    );
    0
}
