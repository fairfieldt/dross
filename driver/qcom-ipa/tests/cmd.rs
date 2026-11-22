//! Immediate command payload bytes (`ipa_cmd.c`), including the refusals that
//! stop a wrong offset from becoming a write of the wrong region.

use qcom_ipa::cmd::{self, PipelineClear};

/// A base the hardware could report; the hashed-table offset field is only 12
/// bits, so a base has to be small for these tables to fit it. On this SoC the
/// hardware reports zero.
const MEM_OFFSET: u32 = 0x100;

#[test]
fn table_init_flags_carry_offsets_sizes_and_the_memory_base() {
    // A v4 filter table: 4 entries (bitmap + 3 endpoints), plain at 0x308,
    // hashed at 0x288.
    let flags = cmd::fltrt_flags(32, 0x308, MEM_OFFSET, 32, 0x288).unwrap();
    assert_eq!(flags & cmd::FLTRT_NHASH_SIZE_MASK, 32 << 28);
    assert_eq!(flags & cmd::FLTRT_NHASH_ADDR_MASK, ((0x308 + MEM_OFFSET) as u64) << 40);
    assert_eq!(flags & cmd::FLTRT_HASH_SIZE_MASK, 32);
    assert_eq!(flags & cmd::FLTRT_HASH_ADDR_MASK, ((0x288 + MEM_OFFSET) as u64) << 12);

    // A route table with no hashed region sets neither hash field.
    let flags = cmd::fltrt_flags(120, 0x508, MEM_OFFSET, 0, 0).unwrap();
    assert_eq!(flags & cmd::FLTRT_HASH_SIZE_MASK, 0);
    assert_eq!(flags & cmd::FLTRT_HASH_ADDR_MASK, 0);

    // Offsets that do not fit the 16-bit field are refused, not truncated.
    assert!(cmd::fltrt_flags(8, 0x1_0000, 0, 0, 0).is_err());
    assert!(cmd::fltrt_flags(0x1000, 0x100, 0, 0, 0).is_err());
    assert!(cmd::fltrt_flags(8, 0xfff0, 0x100, 0, 0).is_err());
    // The hashed table's offset field is 12 bits, so a base that pushes it out
    // is refused too rather than encoding a wrong address.
    assert!(cmd::fltrt_flags(8, 0x100, 0x100, 8, 0xf00).is_err());
    assert!(cmd::fltrt_flags(8, 0x100, 0, 8, 0x308).is_ok());
}

#[test]
fn table_init_payload_layout() {
    let flags = cmd::fltrt_flags(32, 0x308, 0, 32, 0x288).unwrap();
    let payload = cmd::table_init(0x1000_0000, flags, 0x2000_0000);
    assert_eq!(&payload[0..8], &0x1000_0000u64.to_le_bytes());
    assert_eq!(&payload[8..16], &flags.to_le_bytes());
    assert_eq!(&payload[16..24], &0x2000_0000u64.to_le_bytes());
    assert_eq!(payload.len(), cmd::PAYLOAD_MAX);
}

#[test]
fn header_init_payload_layout() {
    // The modem header region: 0x140 bytes at 0x688, written from the zero
    // buffer at 0x1_0000_0000.
    let payload = cmd::hdr_init_local(0x1_0000_0000, 0x688, 0x140, MEM_OFFSET).unwrap();
    let flags = 0x140 | ((0x688 + MEM_OFFSET) << 12);
    assert_eq!(&payload[0..8], &0x1_0000_0000u64.to_le_bytes());
    assert_eq!(&payload[8..12], &flags.to_le_bytes());
    assert_eq!(&payload[12..16], &[0, 0, 0, 0]);
    assert!(cmd::hdr_init_local(0, 0x688, 0x1000, MEM_OFFSET).is_err());
    assert!(cmd::hdr_init_local(0, 0xffff, 4, MEM_OFFSET).is_err());
}

#[test]
fn dma_shared_mem_payload_direction_and_bounds() {
    // Zeroing the modem's processing context: 0x200 bytes at 0x7d0, toward IPA.
    let payload = cmd::dma_shared_mem(0x200, 0x7d0, 0x1_0000_0000, true, MEM_OFFSET).unwrap();
    assert_eq!(&payload[0..2], &[0, 0], "clear-after-read is unused");
    assert_eq!(&payload[2..4], &0x200u16.to_le_bytes());
    assert_eq!(&payload[4..6], &((0x7d0 + MEM_OFFSET) as u16).to_le_bytes());
    assert_eq!(&payload[6..8], &[0, 0], "writing to the IPA sets no direction bit");
    assert_eq!(&payload[8..16], &0x1_0000_0000u64.to_le_bytes());

    // Reading from the IPA sets the direction bit.
    let payload = cmd::dma_shared_mem(4, 0x80, 0, false, MEM_OFFSET).unwrap();
    assert_eq!(&payload[6..8], &[1, 0]);

    // A zero size or an offset that would not fit is refused.
    assert!(cmd::dma_shared_mem(0, 0x80, 0, true, MEM_OFFSET).is_err());
    assert!(cmd::dma_shared_mem(4, 0xffff, 0, true, MEM_OFFSET).is_err());
}

#[test]
fn register_write_payload_carries_the_v3_5_1_clear_option() {
    // Before IPA v4.0 the pipeline-clear option is a payload field, not part
    // of the opcode.
    let payload = cmd::register_write(0x1008, 0x1234, 0xffff, PipelineClear::Full).unwrap();
    assert_eq!(&payload[0..2], &[0, 0]);
    assert_eq!(&payload[2..4], &0x1008u16.to_le_bytes());
    assert_eq!(&payload[4..8], &0x1234u32.to_le_bytes());
    assert_eq!(&payload[8..12], &0xffffu32.to_le_bytes());
    assert_eq!(&payload[12..16], &2u32.to_le_bytes());
    assert!(cmd::register_write(0x1_0000, 0, 0, PipelineClear::Hps).is_err());
}

#[test]
fn opcodes_match_ipa_cmd_h() {
    assert_eq!(cmd::IP_V4_FILTER_INIT, 0x3);
    assert_eq!(cmd::IP_V6_FILTER_INIT, 0x4);
    assert_eq!(cmd::IP_V4_ROUTING_INIT, 0x7);
    assert_eq!(cmd::IP_V6_ROUTING_INIT, 0x8);
    assert_eq!(cmd::HDR_INIT_LOCAL, 0x9);
    assert_eq!(cmd::REGISTER_WRITE, 0xc);
    assert_eq!(cmd::IP_PACKET_INIT, 0x10);
    assert_eq!(cmd::DMA_SHARED_MEM, 0x13);
    assert_eq!(cmd::IP_PACKET_TAG_STATUS, 0x14);
}

#[test]
fn the_dma_arena_base_must_be_a_page_multiple_below_4_gib() {
    // The platform maps DMA in 4 KiB pages: the base is a page multiple, and
    // the v3.5.1 ring registers take only the low 32 bits.
    let mut bytes = vec![0u8; 4096];
    assert!(qcom_ipa::dma::Arena::new(0x8000_0000, &mut bytes).is_ok());
    assert!(qcom_ipa::dma::Arena::new(0x8000_1000, &mut bytes).is_ok());
    assert!(qcom_ipa::dma::Arena::new(0x8000_0008, &mut bytes).is_err());
    assert!(qcom_ipa::dma::Arena::new(0x1_0000_0000, &mut bytes).is_err());
}
