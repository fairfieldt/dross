use super::{framing::*, *};
fn put16(b: &mut [u8], at: usize, n: u16) {
    b[at..at + 2].copy_from_slice(&n.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, n: u32) {
    b[at..at + 4].copy_from_slice(&n.to_le_bytes());
}
fn shared(version: u8, flags: u32) -> [u8; 112] {
    let mut b = [0; 112];
    put32(&mut b, 0, u32::from(version) | flags);
    put32(&mut b, 40, 0x740100);
    put32(&mut b, 44, 0x740104);
    put32(&mut b, 48, 0x740200);
    b
}
fn rings(version: u8) -> [u8; 60] {
    let mut b = [0; 60];
    for (i, ptr) in [0x740300, 0x740400, 0x740500, 0x740600, 0x740700].iter().enumerate() {
        put32(&mut b, i * 4, *ptr);
    }
    put16(&mut b, 52, if version == 5 { 6 } else { 4 });
    put16(&mut b, 54, 6);
    put16(&mut b, 56, 3);
    b
}
fn tcm() -> TcmRegion {
    TcmRegion::new(0x740000, 0x10000).unwrap()
}
#[test]
fn shared_versions_counts_and_index_layouts_are_observed() {
    for version in 5..=7 {
        for (flags, mode, size) in
            [(0, IndexLayout::Tcm, 0), (0x10000, IndexLayout::Dma32, 72), (0x110000, IndexLayout::Dma16, 36)]
        {
            let bytes = shared(version, flags);
            let shared = SharedInfo::decode(&bytes, 0x740000, tcm()).unwrap();
            assert_eq!(shared.version.number(), version);
            assert_eq!(shared.indices, mode);
            assert_eq!(shared.max_rxbufpost, 255);
            let info = RingInfo::decode(&rings(version), &shared, tcm()).unwrap();
            assert_eq!((info.flow_rings, info.submission_rings, info.completion_rings), (4, 6, 3));
            assert_eq!(info.index_buffer_bytes, size);
            assert_eq!(info.tcm_indices.is_some(), mode == IndexLayout::Tcm);
        }
    }
}
#[test]
fn untrusted_shared_metadata_is_bounded_before_use() {
    let valid = shared(7, 0);
    for length in 0..112 {
        assert!(SharedInfo::decode(&valid[..length], 0x740000, tcm()).is_err());
    }
    for version in [0, 4, 8, 255] {
        assert_eq!(SharedInfo::decode(&shared(version, 0), 0x740000, tcm()), Err(Error::Unsupported));
    }
    assert!(TcmRegion::new(u32::MAX - 8, 16).is_err());
    assert!(TcmRegion::new(1, 0).is_err());
    for pointer in [0, 0x73fffc, 0x740001, 0x74fff0, 0xfffffffc, 0x740000] {
        let mut b = valid;
        put32(&mut b, 48, pointer);
        assert!(SharedInfo::decode(&b, 0x740000, tcm()).is_err());
    }
    assert!(SharedInfo::decode(&valid, 0x74fff0, tcm()).is_err());
    assert_eq!(SharedInfo::decode(&shared(7, 0x100000), 0x740000, tcm()), Err(Error::Unsupported));
    let mut b = valid;
    put16(&mut b, 34, 2049);
    assert_eq!(SharedInfo::decode(&b, 0x740000, tcm()), Err(Error::Limit));
    let mut b = valid;
    put32(&mut b, 36, u32::MAX);
    assert_eq!(SharedInfo::decode(&b, 0x740000, tcm()), Err(Error::Limit));
}
#[test]
fn unsupported_ring_counts_aliases_and_outside_index_arrays_are_refused() {
    let s = SharedInfo::decode(&shared(7, 0x2000000), 0x740000, tcm()).unwrap();
    let good = rings(7);
    for len in 0..60 {
        assert!(RingInfo::decode(&good[..len], &s, tcm()).is_err());
    }
    for (offset, value) in [(52, 513), (52, u16::MAX), (54, 0), (54, 5), (54, 7), (56, 0), (56, 4)] {
        let mut b = good;
        put16(&mut b, offset, value);
        assert!(RingInfo::decode(&b, &s, tcm()).is_err());
    }
    for (offset, ptr) in [(0, 0x74fff0), (4, 0x74fff0), (8, 0x740400), (12, 0x740300), (16, 0x740200), (16, 0x740100)] {
        let mut b = good;
        put32(&mut b, offset, ptr);
        assert!(RingInfo::decode(&b, &s, tcm()).is_err());
    }
    let s = SharedInfo::decode(&shared(5, 0), 0x740000, tcm()).unwrap();
    for count in [0, 1, 515, u16::MAX] {
        let mut b = rings(5);
        put16(&mut b, 52, count);
        assert!(RingInfo::decode(&b, &s, tcm()).is_err());
    }
}
#[test]
fn ring_indices_preserve_empty_slot_and_bound_each_contiguous_advance() {
    for id in [5, 512, u16::MAX] {
        assert_eq!(CommonRing::from_id(id), Err(Error::Unsupported));
    }
    let g = CommonRing::ControlSubmit.geometry(Version::from_advertised(7).unwrap());
    for r in 0..64 {
        for w in 0..64 {
            let i = Indices::new(g, r, w).unwrap();
            assert_eq!(i.readable() + i.writable(), 63);
            for max in [0, 1, 8, 64, u16::MAX] {
                let read = i.read_span(max);
                let write = i.write_span(max);
                assert!(read.end <= g.buffer_bytes() && write.end <= g.buffer_bytes());
                let nr = ((read.end - read.start) / 40) as u16;
                let nw = ((write.end - write.start) / 40) as u16;
                i.advance_read(nr).unwrap();
                i.advance_write(nw).unwrap();
            }
            assert!(i.advance_read(i.readable().min(64 - r) + 1).is_err());
            assert!(i.advance_write(i.writable().min(64 - w) + 1).is_err());
        }
    }
    assert!(Indices::new(g, 64, 0).is_err());
    assert!(Indices::new(g, 0, u16::MAX).is_err());
    assert!(IndexLayout::Dma16.decode(&[64, 0], g).is_err());
    assert_eq!(IndexLayout::Dma32.decode(&[63, 0, 255, 255], g), Ok(63));
    assert!(IndexLayout::Tcm.decode(&[0, 0], g).is_err());
}
#[test]
fn completion_rejection_never_accepts_a_foreign_or_oversized_payload() {
    let id = BufferId::new(2047).unwrap();
    assert!(BufferId::new(2048).is_err());
    assert!(BufferId::new(u32::MAX).is_err());
    assert!(PostedBuffer::new(BufferKind::Event, id, 0).is_err());
    assert!(PostedBuffer::new(BufferKind::Event, id, 8193).is_err());
    let posted = PostedBuffer::new(BufferKind::Event, id, 8192).unwrap();
    let mut b = [0; 24];
    b[0] = 14;
    put32(&mut b, 4, 2047);
    put16(&mut b, 12, 48);
    let c = BufferCompletion::decode(&b).unwrap();
    assert_eq!(posted.payload_range(c, 32, 8192), Ok(32..80));
    assert_eq!(posted.payload_range(c, 32, 79), Err(Error::Malformed));
    assert_eq!(posted.payload_range(c, 8192 - 47, 8192), Err(Error::Malformed));
    assert_eq!(posted.payload_range(c, u32::MAX, 8192), Err(Error::Malformed));
    let other = PostedBuffer::new(BufferKind::Event, BufferId::new(0).unwrap(), 8192).unwrap();
    assert_eq!(other.payload_range(c, 0, 8192), Err(Error::Stale));
    let wrong_kind = PostedBuffer::new(BufferKind::IoctlResponse, id, 8192).unwrap();
    assert_eq!(wrong_kind.payload_range(c, 0, 8192), Err(Error::Stale));
    for len in 0..24 {
        assert!(BufferCompletion::decode(&b[..len]).is_err());
    }
    for kind in [0, 1, 2, 10, 16, 18, 36, 255] {
        let mut x = b;
        x[0] = kind;
        assert_eq!(BufferCompletion::decode(&x), Err(Error::Unsupported));
    }
    for bad in [2048, u32::MAX] {
        let mut x = b;
        put32(&mut x, 4, bad);
        assert!(BufferCompletion::decode(&x).is_err());
    }
    let mut x = b;
    put16(&mut x, 12, 8193);
    assert!(BufferCompletion::decode(&x).is_err());
    let mut x = b;
    put16(&mut x, 8, (-16i16) as u16);
    assert_eq!(posted.payload_range(BufferCompletion::decode(&x).unwrap(), 0, 8192), Err(Error::Firmware(-16)));
    let mut x = b;
    x[0] = 12;
    assert!(BufferCompletion::decode(&x).is_err()); // transaction zero is outside ControlSlot's cohort
    put16(&mut x, 14, 1);
    let c = BufferCompletion::decode(&x).unwrap();
    assert_eq!(wrong_kind.payload_range(c, u32::MAX, 8192), Ok(0..48)); // no IOCTL RX offset
}
