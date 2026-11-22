//! Checks the stock OnePlus 6/6T `ipa_fws` against Linux v6.12 `qcom_mdt_load` semantics, in both forms the
//! vendor partition ships: the split `ipa_fws.mdt` + `.b00`-`.b04` and the single `ipa_fws.elf`.
//!
//! `__qcom_mdt_load` places each valid PT_LOAD segment at `p_paddr - mem_reloc` with `mem_reloc` the lowest
//! segment p_paddr for a relocatable image, copies `p_filesz` bytes from the split file (`bNN`, indexed by PHDR
//! number) or from the monolithic image at `p_offset`, and zeroes the rest of `p_memsz`; `qcom_mdt_pas_init`
//! passes `max(ALIGN(p_paddr + p_memsz, 4 KiB)) - min(p_paddr)` to PAS MemSetup and the ELF header followed by the
//! hash segment to InitImage. Both shipped forms must produce the same metadata, the same staged bytes and the
//! same paces through the fixed PAS15 descriptors; if they do not, the image is not the one TrustZone was given.
//!
//! Usage: ipa-firmware FIRMWARE_DIR   (ipa_fws.mdt, ipa_fws.b00-ipa_fws.b04, ipa_fws.elf)
use qcom_mdt::{
    Image, Region,
    scm::{Call, IPA_PAS, Request},
};
use std::{collections::BTreeMap, fs, path::PathBuf};

fn describe(plan: &qcom_mdt::Plan) {
    println!("  metadata {} bytes, footprint {:#x}, relocation base {:#x}", plan.metadata.len(), plan.footprint, plan.relocation_base);
    for segment in &plan.segments {
        println!(
            "  PHDR{} at {:#x} ({:#x} memory, {} bytes of data)",
            segment.index,
            segment.destination,
            segment.memory_size,
            segment.data.len()
        );
    }
}

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("firmware directory"));
    let mut parts = BTreeMap::new();
    for n in 0u16..128 {
        if let Ok(bytes) = fs::read(dir.join(format!("ipa_fws.b{n:02}"))) {
            parts.insert(n, bytes);
        }
    }
    let mdt = fs::read(dir.join("ipa_fws.mdt")).expect("ipa_fws.mdt");
    let elf = fs::read(dir.join("ipa_fws.elf")).expect("ipa_fws.elf");

    let split_image = Image::parse(&mdt).expect("mdt is an ELF32 MDT");
    println!("split: ipa_fws.mdt {} bytes, {} PHDRs, split={}", mdt.len(), split_image.programs().len(), split_image.is_split());
    let split = split_image.plan(Region::IPA_FW, |n| parts.get(&n).map(Vec::as_slice)).expect("split plan");
    split.validate_ipa_fw().expect("split plan is inside ipa_fw_mem");
    describe(&split);

    let full_image = Image::parse(&elf).expect("elf is an ELF32 MDT");
    println!("single: ipa_fws.elf {} bytes, {} PHDRs, split={}", elf.len(), full_image.programs().len(), full_image.is_split());
    assert!(!full_image.is_split(), "the .elf form must carry every segment inline");
    let full = full_image.plan(Region::IPA_FW, |_| None).expect("single plan");
    full.validate_ipa_fw().expect("single plan is inside ipa_fw_mem");
    describe(&full);

    assert_eq!(split.metadata, full.metadata, "InitImage metadata differs between the shipped forms");
    assert_eq!(split.relocation_base, full.relocation_base);
    assert_eq!(split.footprint, full.footprint);
    assert_eq!(split.segments, full.segments, "staged segments differ between the shipped forms");
    assert_eq!(split.staged_bytes().unwrap(), full.staged_bytes().unwrap());
    // The regions after the loaded image stay zero: nothing outside ipa_fw_mem's first footprint is written.
    let staged = full.staged_bytes().unwrap();
    assert_eq!(staged.len(), Region::IPA_FW.size as usize);
    assert!(staged[full.footprint as usize..].iter().all(|b| *b == 0));

    for (request, name) in [
        (Request::Supported, "Supported"),
        (Request::InitImage { metadata_address: 0x8c400000, metadata_bytes: full.metadata.len() as u64 }, "InitImage"),
        (Request::MemSetup { region: Region::IPA_FW, image_bytes: full.footprint }, "MemSetup"),
        (Request::AuthAndReset, "AuthAndReset"),
    ] {
        let frame = request.registers(IPA_PAS).expect("fixed PAS15 descriptor");
        println!("{name}: {frame:016x?}");
        // The same requests must be refused for a PAS that is not the IPA's.
        assert!(request.registers(14).is_err());
    }
    // A call owns its PAS id: a PAS15 request never builds a PAS13 frame.
    let call = Call::new(Request::AuthAndReset, IPA_PAS, 0, 1000).unwrap();
    assert_eq!(call.pas(), IPA_PAS);
    println!("ipa_fws: both shipped forms agree; PAS15 descriptors fixed");
}
