use alloc::vec::Vec;
use qcom_rmtfs::{
    image::Images,
    model::Model,
    plan::{BUFFER_BYTES, Geometry},
    wire::{self, Path},
};
use wcn3990::qrtr::Address;
fn crc(b: &[u8]) -> u32 {
    let mut c = !0u32;
    for x in b {
        c ^= u32::from(*x);
        for _ in 0..8 {
            c = (c >> 1) ^ if c & 1 != 0 { 0xedb88320 } else { 0 }
        }
    }
    !c
}
fn hex(b: &str) -> Vec<u8> {
    b.as_bytes().chunks_exact(2).map(|x| u8::from_str_radix(core::str::from_utf8(x).unwrap(), 16).unwrap()).collect()
}
#[test]
fn actual_c_wire_and_ram_effects_match() {
    let paths = core::array::from_fn(|p| (0..1024).map(|i| ((i + p) % 251) as u8).collect());
    let peer = Address { node: 0, port: 9 };
    let g = Geometry::new(0x90001000).unwrap();
    let mut m = Model::new(peer, g, Images::new(paths).unwrap()).unwrap();
    let mut shared = alloc::vec![0xaa;BUFFER_BYTES];
    let v = std::fs::read_to_string(std::env::var("RMTFS_VECTORS").unwrap()).unwrap();
    let mut count = 0;
    for line in v.lines().filter(|l| !l.starts_with("Actual")) {
        let f: Vec<_> = line.split_whitespace().collect();
        assert_eq!(f.len(), 5);
        let request = hex(f[1]);
        let expected = hex(f[2]);
        if f[0] == "WRITE" {
            shared[4096..4608].fill(0x73)
        }
        let reply = if f[0] == "RFSA" {
            g.rfsa(wire::parse_rfsa(&request).unwrap()).unwrap()
        } else {
            let p = m.prepare(peer, &request, &shared).unwrap();
            let c = m.commit(p, &mut shared).unwrap();
            let b = c.bytes().to_vec();
            m.sent(c.ticket()).unwrap();
            b
        };
        assert_eq!(reply, expected, "{}", f[0]);
        assert_eq!(crc(&shared), u32::from_str_radix(f[3], 16).unwrap(), "{} shared", f[0]);
        let mut image = [0; 1024];
        m.read_image(Path::Fs1, 0, &mut image).unwrap();
        assert_eq!(crc(&image), u32::from_str_radix(f[4], 16).unwrap(), "{} image", f[0]);
        count += 1;
    }
    assert_eq!(count, 14);
}
