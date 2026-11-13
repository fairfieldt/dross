//! Compare production Rust codecs/arithmetic with the pinned C fixture output.
use apple_wifi::{
    Error,
    msgbuf::{framing::*, *},
};
use std::{collections::BTreeMap, fs};
fn hex(text: &str) -> Vec<u8> {
    assert_eq!(text.len() % 2, 0);
    text.as_bytes().chunks_exact(2).map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
}
fn main() {
    let text = fs::read_to_string(std::env::args().nth(1).expect("explicit C vector file")).unwrap();
    assert_eq!(text.lines().next().unwrap(), "layout 60 52 54 56 40 24");
    let vectors: BTreeMap<_, _> = text
        .lines()
        .filter(|line| !line.starts_with("layout ") && !line.starts_with("cursor "))
        .map(|line| {
            let (k, v) = line.split_once(' ').unwrap();
            (k, hex(v))
        })
        .collect();
    let tcm = TcmRegion::new(0x740000, 0x10000).unwrap();
    for v in 5..=7 {
        let bytes = &vectors[format!("shared{v}").as_str()];
        let s = SharedInfo::decode(bytes, 0x740000, tcm).unwrap();
        assert_eq!(s.version.number(), v);
        assert_eq!(s.indices, IndexLayout::Tcm);
        assert_eq!(s.ring_info, 0x200..0x23c);
        assert_eq!(s.mailbox, Some([0x100..0x104, 0x104..0x108]));
        assert_eq!((s.flags2, s.flags3), if v == 5 { (0, 0) } else { (0x12345678, 0x87654321) });
        let info = RingInfo::decode(&vectors[format!("rings{v}").as_str()], &s, tcm).unwrap();
        assert_eq!((info.flow_rings, info.submission_rings, info.completion_rings), (4, 6, 3));
        assert_eq!(info.descriptors, 0x300..0x350);
        assert_eq!(info.tcm_indices, Some([0x400..0x418, 0x500..0x518, 0x600..0x60c, 0x700..0x70c]));
        for id in 0..5 {
            let geometry = CommonRing::from_id(id).unwrap().geometry(s.version);
            let descriptor = &vectors[format!("descriptor{v}_{id}").as_str()];
            assert_eq!(&descriptor[4..8], geometry.descriptor_fields());
            geometry.check_descriptor(descriptor).unwrap();
            for at in 4..8 {
                let mut bad = descriptor.clone();
                bad[at] ^= 0x80;
                assert_eq!(geometry.check_descriptor(&bad), Err(Error::Unsupported));
            }
        }
    }
    for (name, kind, id) in [("eventpost", BufferKind::Event, 2047), ("ioctlpost", BufferKind::IoctlResponse, 0)] {
        let post = PostedBuffer::new(kind, BufferId::new(id).unwrap(), 8192).unwrap();
        assert_eq!(post.post_prefix(), vectors[name][..16]);
    }
    let event = BufferCompletion::decode(&vectors["eventreply"]).unwrap();
    assert_eq!(
        (event.kind, event.id.value(), event.interface, event.flags, event.status, event.flow_ring_id, event.length),
        (BufferKind::Event, 2047, 2, 0xa5, -16, 0x5678, 48)
    );
    assert_eq!(event.detail, CompletionDetail::Event { sequence: 0x1234 });
    let ioctl = BufferCompletion::decode(&vectors["ioctlreply"]).unwrap();
    assert_eq!(
        (ioctl.kind, ioctl.id.value(), ioctl.interface, ioctl.status, ioctl.length),
        (BufferKind::IoctlResponse, 0, 2, 0, 8192)
    );
    assert_eq!(ioctl.detail, CompletionDetail::Ioctl { transaction: 0x2345, command: 262 });
    let g = CommonRing::ControlSubmit.geometry(Version::from_advertised(7).unwrap());
    let mut rows = 0;
    for line in text.lines().filter(|line| line.starts_with("cursor ")) {
        let c: Vec<i64> = line.split_whitespace().skip(1).map(|n| n.parse().unwrap()).collect();
        assert_eq!(c.len(), 8);
        let i = Indices::new(g, c[0] as u16, c[1] as u16).unwrap();
        let read = i.read_span(u16::MAX);
        let write = i.write_span(c[2] as u16);
        let nr = (read.end - read.start) / 40;
        let nw = (write.end - write.start) / 40;
        assert_eq!(i64::from(nr), c[3]);
        assert_eq!(i64::from(nw), c[4]);
        assert_eq!(i64::from(i.advance_write(nw as u16).unwrap().write()), c[5]);
        assert_eq!(if nr == 0 { -1 } else { i64::from(read.start) }, c[6]);
        assert_eq!(if nw == 0 { -1 } else { i64::from(write.start) }, c[7]);
        rows += 1;
    }
    assert_eq!(rows, 64 * 64 * 3);
    println!("PASS pinned shared/ring/post/completion layouts and {rows} C/Rust cursor vectors");
}
