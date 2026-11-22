use crate::{
    Error, Image, Region,
    scm::{Call, Outcome, Request, Response, State},
};
use alloc::{vec, vec::Vec};
fn put(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn fixture() -> Vec<u8> {
    let mut b = vec![0; 0x400];
    b[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
    put(&mut b, 20, 1);
    put(&mut b, 28, 52);
    b[40..42].copy_from_slice(&52u16.to_le_bytes());
    b[42..44].copy_from_slice(&32u16.to_le_bytes());
    b[44..46].copy_from_slice(&3u16.to_le_bytes());
    put(&mut b, 52 + 16, 148);
    put(&mut b, 84 + 4, 0x200);
    put(&mut b, 84 + 16, 16);
    put(&mut b, 84 + 24, 2 << 24);
    put(&mut b, 116, 1);
    put(&mut b, 116 + 4, 0x300);
    put(&mut b, 116 + 12, 0x5000);
    put(&mut b, 116 + 16, 32);
    put(&mut b, 116 + 20, 64);
    put(&mut b, 116 + 24, (1 << 27) | 5);
    put(&mut b, 116 + 28, 4096);
    for n in 0..32 {
        b[0x300 + n] = n as u8;
    }
    b
}
#[test]
fn parser_metadata_relocation_and_bss() {
    let b = fixture();
    let plan = Image::parse(&b).unwrap().plan(Region::GPU_ZAP, |_| None).unwrap();
    plan.validate_gpu_zap().unwrap();
    assert_eq!(plan.metadata.len(), 164);
    assert_eq!(&plan.metadata[..148], &b[..148]);
    assert_eq!(&plan.metadata[148..], &b[0x200..0x210]);
    assert_eq!(plan.segments[0].destination, Region::GPU_ZAP.base);
    assert_eq!(plan.footprint, 4096);
    let staged = plan.staged_bytes().unwrap();
    assert_eq!(&staged[..32], &b[0x300..0x320]);
    assert!(staged[32..].iter().all(|b| *b == 0));
}
#[test]
fn split_segment_size_and_destination_are_checked() {
    let b = fixture();
    let mut mdt = b[..148].to_vec();
    mdt.extend_from_slice(&b[0x200..0x210]);
    let image = Image::parse(&mdt).unwrap();
    assert!(image.is_split());
    assert_eq!(image.plan(Region::GPU_ZAP, |_| None), Err(Error::Missing));
    assert_eq!(image.plan(Region::GPU_ZAP, |_| Some(&b[0x300..0x31f])), Err(Error::Length));
    assert!(image.plan(Region { base: Region::GPU_ZAP.base, size: 16 }, |_| Some(&b[0x300..0x320])).is_err());
}
#[test]
fn rejects_header_truncation_and_overflow() {
    let b = fixture();
    for n in 0..148 {
        assert!(Image::parse(&b[..n]).is_err());
    }
    let mut bad = b.clone();
    put(&mut bad, 116 + 16, 100);
    assert!(Image::parse(&bad).is_err());
    let mut bad = b.clone();
    put(&mut bad, 84 + 24, 0);
    assert!(Image::parse(&bad).is_err());
    let mut bad = b.clone();
    put(&mut bad, 116 + 12, 0xfffffff0);
    put(&mut bad, 116 + 20, 0x10000);
    assert_eq!(Image::parse(&bad).unwrap().plan(Region::GPU_ZAP, |_| None), Err(Error::Outside));
    let mut bad = b;
    put(&mut bad, 116 + 24, 5);
    assert_eq!(Image::parse(&bad).unwrap().plan(Region::GPU_ZAP, |_| None), Err(Error::Outside));
}
fn reply(a0: i64, a6: u64) -> Response {
    Response { a0: a0 as u64, a1: 0, a2: 0, a3: 0, a6 }
}
#[test]
fn fixed_pas13_and_pas15_calls_only() {
    use crate::scm::{GPU_PAS, IPA_PAS};
    assert_eq!(Request::Probe64.registers(GPU_PAS).unwrap(), [0xc2000601, 1, 0x82000601, 0, 0, 0, 0, 0]);
    assert_eq!(
        Request::InitImage { metadata_address: 0x88000000, metadata_bytes: 6684 }.registers(GPU_PAS).unwrap(),
        [0x42000201, 0x82, 13, 0x88000000, 0, 0, 0, 0]
    );
    assert_eq!(
        Request::MemSetup { region: Region::GPU_ZAP, image_bytes: 4096 }.registers(GPU_PAS).unwrap(),
        [0x42000202, 3, 13, 0x8c415000, 4096, 0, 0, 0]
    );
    // The IPA's own MemSetup: PAS15 into ipa_fw_mem, with the footprint the parsed image gives (ipa_data-v3.5.1
    // memory layout leaves the loaded segments below 0x6000 in the stock image).
    assert_eq!(
        Request::MemSetup { region: Region::IPA_FW, image_bytes: 0x2000 }.registers(IPA_PAS).unwrap(),
        [0x42000202, 3, 15, 0x8c400000, 0x2000, 0, 0, 0]
    );
    assert!(Request::InitImage { metadata_address: 0x88000004, metadata_bytes: 6684 }.registers(GPU_PAS).is_err());
    // Neither a wider footprint than the region nor a third region or PAS id is ever built.
    assert!(Request::MemSetup { region: Region::GPU_ZAP, image_bytes: 0x3000 }.registers(GPU_PAS).is_err());
    assert!(Request::MemSetup { region: Region::IPA_FW, image_bytes: 0x11000 }.registers(IPA_PAS).is_err());
    assert!(Request::MemSetup { region: Region::IPA_FW, image_bytes: 0x1000 }.registers(GPU_PAS).unwrap().len() == 8);
    for pas in [0, 1, 13, 14, 15, 16, 22] {
        let supported = Request::Supported.registers(pas);
        assert_eq!(supported.is_ok(), pas == 13 || pas == 15, "PAS {pas}");
        let reset = Request::AuthAndReset.registers(pas);
        assert_eq!(reset.is_ok(), pas == 13 || pas == 15, "PAS {pas}");
    }
}
#[test]
fn interrupted_resume_preserves_a6_and_original_arguments() {
    let request = Request::InitImage { metadata_address: 0x88000000, metadata_bytes: 6684 };
    let mut call = Call::new(request, 13, 0, 100).unwrap();
    let original = call.next(0).unwrap().unwrap();
    call.returned(reply(1, 0xabcd), 1).unwrap();
    assert_eq!(call.state(), State::Interrupted);
    let mut expected = original;
    expected[0] = 1;
    expected[6] = 0xabcd;
    assert_eq!(call.next(2).unwrap().unwrap(), expected);
    call.returned(Response { a0: 0, a1: 7, a2: 8, a3: 9, a6: 0 }, 3).unwrap();
    assert_eq!(call.outcome(), Some(Outcome::Returned { results: [7, 8, 9] }));
}
#[test]
fn busy_is_backed_off_and_not_reissued_before_delay() {
    let mut call = Call::new(Request::Supported, 13, 0, 1_000_000_000).unwrap();
    let original = call.next(0).unwrap().unwrap();
    call.returned(reply(-12, 99), 10).unwrap();
    assert_eq!(call.next(20).unwrap(), None);
    assert_eq!(call.next(30_000_010).unwrap().unwrap(), original);
}
#[test]
fn deadline_and_waitqueue_quarantine_issued_ownership() {
    let mut call = Call::new(Request::Supported, 13, 0, 10).unwrap();
    assert_eq!(call.next(10), Err(Error::Deadline));
    assert!(call.never_issued());
    let mut call = Call::new(Request::Supported, 13, 0, 10).unwrap();
    call.next(0).unwrap();
    call.returned(reply(1, 55), 1).unwrap();
    assert_eq!(call.next(10), Err(Error::Uncertain));
    assert_eq!(call.state(), State::Quarantined);
    assert!(!call.definitive());
    assert!(!call.never_issued());
    let mut call = Call::new(Request::Supported, 13, 0, 10).unwrap();
    call.next(0).unwrap();
    assert_eq!(call.returned(reply(2, 55), 1), Err(Error::Uncertain));
    assert_eq!(call.state(), State::Quarantined);
}
#[test]
fn interrupted_loop_has_a_finite_resume_budget() {
    let mut call = Call::new(Request::Supported, 13, 0, 1_000_000).unwrap();
    for _ in 0..64 {
        call.next(0).unwrap();
        call.returned(reply(1, 42), 1).unwrap();
    }
    call.next(0).unwrap();
    assert_eq!(call.returned(reply(1, 42), 1), Err(Error::Uncertain));
}

/// A committed fixture with the pinned image's exact envelope: 33088 bytes, the five captured program headers,
/// and deterministic bytes in the three loaded segments. The real `ipa_fws.elf` (which this must accept) is a
/// proprietary vendor file kept in `results/`, so the test pins the structure and the example checks the bytes.
fn ipa_fixture() -> Vec<u8> {
    let mut b = vec![0u8; crate::ipa_fws::IMAGE_BYTES];
    b[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
    b[16..20].copy_from_slice(&[2, 0, 0xa4, 0]);
    put(&mut b, 20, 1);
    put(&mut b, 24, 0);
    put(&mut b, 28, 52);
    put(&mut b, 36, 3);
    b[40..42].copy_from_slice(&52u16.to_le_bytes());
    b[42..44].copy_from_slice(&32u16.to_le_bytes());
    b[44..46].copy_from_slice(&5u16.to_le_bytes());
    // (p_type, p_offset, p_vaddr, p_paddr, p_filesz, p_memsz, p_flags, p_align)
    let headers: [(u32, u32, u32, u32, u32, u32, u32, u32); 5] = [
        (0, 0, 0, 0, 212, 0, 0x0700_0000, 0),
        (0, 4096, 0x5000, 0x5000, 6600, 8192, 0x0220_0000, 0x1000),
        (1, 12288, 0x01e0_8000, 0, 14528, 16384, 0x0800_0007, 0x1000),
        (1, 28672, 0x01e5_e000, 0x4000, 128, 128, 0x0800_0007, 0x1000),
        (1, 32768, 0x01e5_e080, 0x4080, 320, 320, 0x0800_0007, 0x1000),
    ];
    for (index, header) in headers.into_iter().enumerate() {
        let at = 52 + index * 32;
        put(&mut b, at, header.0);
        put(&mut b, at + 4, header.1);
        put(&mut b, at + 8, header.2);
        put(&mut b, at + 12, header.3);
        put(&mut b, at + 16, header.4);
        put(&mut b, at + 20, header.5);
        put(&mut b, at + 24, header.6);
        put(&mut b, at + 28, header.7);
    }
    for (at, len) in [(212, 6600), (12288, 14528), (28672, 128), (32768, 320)] {
        for (i, byte) in b[at..at + len].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(7).wrapping_add(at as u8);
        }
    }
    // The single-file form keeps the hash segment at its PHDR's p_offset (4096) instead of packed after the
    // header as the `.mdt` form does; both hold the same 6600 bytes, which is why both plan to one metadata.
    let hash = b[212..6812].to_vec();
    b[4096..4096 + hash.len()].copy_from_slice(&hash);
    b
}

#[test]
fn the_pinned_ipa_envelope_plans_inside_ipa_fw_mem() {
    use crate::ipa_fws;
    let image = ipa_fixture();
    let plan = ipa_fws::validate(&image).unwrap();
    assert_eq!(plan.metadata.len(), ipa_fws::METADATA_BYTES);
    assert_eq!(plan.footprint, ipa_fws::FOOTPRINT);
    assert_eq!(plan.relocation_base, 0);
    assert_eq!(plan.segments.len(), 3);
    // InitImage's metadata is the header followed by the hash segment, as qcom_mdt_read_metadata builds it for a
    // non-split image: the ELF header, then the hash at its p_offset.
    assert_eq!(&plan.metadata[..212], &image[..212]);
    assert_eq!(&plan.metadata[212..], &image[4096..10696]);
    // __qcom_mdt_load places by p_paddr, not p_vaddr: 0, 0x4000 and 0x4080 into the reservation.
    let staged = plan.staged_bytes().unwrap();
    assert_eq!(staged.len(), Region::IPA_FW.size as usize);
    assert_eq!(&staged[..14528], &image[12288..26816]);
    assert_eq!(&staged[0x4000..0x4080], &image[28672..28800]);
    assert_eq!(&staged[0x4080..0x41c0], &image[32768..33088]);
    assert!(staged[0x41c0..].iter().all(|b| *b == 0));
}

#[test]
fn another_ipa_image_is_refused_by_the_pinned_envelope() {
    use crate::ipa_fws;
    let good = ipa_fixture();
    assert_eq!(ipa_fws::validate(&good[..good.len() - 1]), Err(Error::Length));
    // A different program header (a build whose segments sit elsewhere) is refused rather than staged.
    for at in [52 + 24, 52 + 32 + 12, 52 + 64 + 8, 52 + 96 + 12, 52 + 128 + 16] {
        let mut bytes = good.clone();
        put(&mut bytes, at, 0);
        assert_eq!(ipa_fws::validate(&bytes), Err(Error::Format), "header word at {at}");
    }
    // So is an image whose segments no longer fit ipa_fw_mem, or one that is split.
    let mut bytes = good.clone();
    put(&mut bytes, 52 + 128 + 16, (crate::ipa_fws::FOOTPRINT as u32));
    assert!(ipa_fws::validate(&bytes).is_err());
    let mut bytes = good;
    put(&mut bytes, 52 + 64 + 4, 0x20_0000);
    assert!(ipa_fws::validate(&bytes).is_err());
}
