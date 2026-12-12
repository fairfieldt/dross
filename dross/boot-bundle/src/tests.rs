extern crate std;
use super::*;
use std::vec::Vec;

/// A DROSSRV1-shaped bundle of `pages` pages.
fn bundle(pages: usize) -> Vec<u8> {
    let mut b = Vec::from(&PLAIN[..]);
    b.resize(pages * 4096, 0);
    for (i, byte) in b.iter_mut().enumerate().skip(4096) {
        *byte = (i * 7 % 251) as u8;
    }
    b
}

/// The deflated form, as rv64/pack.py --deflate writes it, with the header's lengths given.
fn wrap(size: u64, stream: &[u8], stream_len: u64) -> Vec<u8> {
    let mut out = Vec::from(&DEFLATED[..]);
    out.extend(size.to_le_bytes());
    out.extend(stream_len.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(stream);
    out.resize(out.len().next_multiple_of(4096), 0);
    out
}

fn deflated(plain: &[u8]) -> Vec<u8> {
    let stream = miniz_oxide::deflate::compress_to_vec_zlib(plain, 9);
    wrap(plain.len() as u64, &stream, stream.len() as u64)
}

fn unpack(packed: &[u8]) -> Result<Vec<u8>, Error> {
    let Form::Deflated { size, stream } = form(packed)? else { panic!("plain") };
    let mut out = std::vec![0xa5; size];
    inflate(stream, &mut out).map(|()| out)
}

#[test]
fn a_plain_bundle_is_used_as_it_is() {
    assert_eq!(form(&bundle(2)), Ok(Form::Plain));
}

#[test]
fn a_deflated_bundle_unpacks_to_the_bundle() {
    let plain = bundle(40);
    let packed = deflated(&plain);
    assert!(packed.len() < plain.len());
    assert_eq!(unpack(&packed).unwrap(), plain);
}

#[test]
fn pythons_zlib_stream_unpacks() {
    // rv64/pack.py's compressor: zlib.compress(b'DROSSRV1' + (1).to_bytes(8, 'little') + bytes(4080)
    // + b'init payload' * 100, 9), the bundle padded to 8192 bytes.
    const STREAM: &str = "78daedd4b1098030000041b3892bb883bd90807d204d20a8858ddb67875441eeaa9fe0f778a414cf2d2c000000c05fd5abbeeb93bf76e7a2b5d633b7630300c0b80e21bbdcad";
    let stream: Vec<u8> = (0..STREAM.len()).step_by(2).map(|i| u8::from_str_radix(&STREAM[i..i + 2], 16).unwrap()).collect();
    let out = unpack(&wrap(8192, &stream, stream.len() as u64)).unwrap();
    assert_eq!(&out[..8], PLAIN);
    assert_eq!(&out[4096..4096 + 24], b"init payloadinit payload");
    assert!(out[4096 + 1200..].iter().all(|&b| b == 0));
}

#[test]
fn damage_anywhere_in_the_stream_is_refused() {
    let plain = bundle(8);
    let packed = deflated(&plain);
    let stream_len = u64::from_le_bytes(packed[16..24].try_into().unwrap()) as usize;
    for at in [HEADER + 2, HEADER + stream_len / 2, HEADER + stream_len - 1] {
        let mut bad = packed.clone();
        bad[at] ^= 0x10;
        assert!(unpack(&bad).is_err(), "a flipped bit at {at} unpacked");
    }
    // The last four bytes are the Adler-32 alone.
    let mut bad = packed.clone();
    bad[HEADER + stream_len - 2] ^= 1;
    assert_eq!(unpack(&bad), Err(Error::Corrupt(TINFLStatus::Adler32Mismatch)));
}

#[test]
fn a_cut_stream_is_short() {
    let plain = bundle(8);
    let stream = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 9);
    let cut = &stream[..stream.len() / 2];
    assert!(matches!(unpack(&wrap(plain.len() as u64, cut, cut.len() as u64)), Err(Error::Short { .. })));
}

#[test]
fn the_header_length_must_match_the_stream() {
    let plain = bundle(8);
    let stream = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 9);
    let n = stream.len() as u64;
    assert_eq!(unpack(&wrap(4096 * 9, &stream, n)), Err(Error::Short { got: 4096 * 8, want: 4096 * 9 }));
    assert_eq!(unpack(&wrap(4096 * 7, &stream, n)), Err(Error::Long(4096 * 7)));
}

#[test]
fn bytes_after_the_stream_are_refused() {
    let plain = bundle(2);
    let mut stream = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 9);
    stream.extend([1, 2, 3]);
    assert!(matches!(unpack(&wrap(8192, &stream, stream.len() as u64)), Err(Error::Trailing { .. })));
}

#[test]
fn it_must_unpack_to_a_plain_bundle() {
    let mut plain = bundle(2);
    plain[..8].copy_from_slice(DEFLATED);
    assert_eq!(unpack(&deflated(&plain)), Err(Error::Inner));
}

#[test]
fn headers_are_checked_before_anything_unpacks() {
    let stream = miniz_oxide::deflate::compress_to_vec_zlib(&bundle(1), 9);
    let n = stream.len() as u64;
    for size in [0, 4095, 4097, MAX_BUNDLE + 4096] {
        assert_eq!(form(&wrap(size, &stream, n)), Err(Error::Size(size)));
    }
    let packed = wrap(4096, &stream, n);
    let available = (packed.len() - HEADER) as u64;
    assert_eq!(form(&wrap(4096, &stream, available + 1)), Err(Error::Stream { stream: available + 1, available }));
    assert_eq!(form(&wrap(4096, &stream, 0)), Err(Error::Stream { stream: 0, available }));
    let mut reserved = packed.clone();
    reserved[24] = 1;
    assert_eq!(form(&reserved), Err(Error::Header));
    assert_eq!(form(&packed[..20]), Err(Error::Header));
    assert_eq!(form(b"DROSSRV2"), Err(Error::Magic));
    assert_eq!(form(b"DROSS"), Err(Error::Magic));
}

/// A bundle with these modules, each a page of its index, as rv64/pack.py lays one out.
fn packed(names: &[&str]) -> Vec<u8> {
    let mut b = Vec::from(&PLAIN[..]);
    b.extend((names.len() as u64).to_le_bytes());
    for (index, name) in names.iter().enumerate() {
        let mut entry = [0u8; 80];
        entry[..name.len()].copy_from_slice(name.as_bytes());
        entry[64..72].copy_from_slice(&(4096 * (index as u64 + 1)).to_le_bytes());
        entry[72..80].copy_from_slice(&100u64.to_le_bytes());
        b.extend(entry);
    }
    b.resize(4096 * (names.len() + 1), 0);
    for index in 0..names.len() {
        b[4096 * (index + 1)] = index as u8 + 1;
    }
    b
}

#[test]
fn a_directory_lists_its_modules_in_order() {
    use directory::{Directory, Module};
    let bundle = packed(&["init", "entropy.seed", "oscar-session_2"]);
    let directory = Directory::parse(&bundle).unwrap();
    assert_eq!(directory.iter().map(|m| m.name).collect::<Vec<_>>(), ["init", "entropy.seed", "oscar-session_2"]);
    assert_eq!(directory.find("entropy.seed"), Some(Module { name: "entropy.seed", offset: 8192, size: 100 }));
    assert_eq!(directory.find("missing"), None);
    assert_eq!(Directory::parse(&packed(&[])).unwrap().iter().count(), 0);
}

#[test]
fn a_damaged_directory_is_refused() {
    use directory::{Directory, DirectoryError};
    let refused = |bundle: &[u8]| Directory::parse(bundle).err();
    let good = packed(&["init", "second"]);
    assert_eq!(refused(&good[..4095]), Some(DirectoryError::Magic));
    let mut bad = good.clone();
    bad[0] = b'X';
    assert_eq!(refused(&bad), Some(DirectoryError::Magic));
    let mut bad = good.clone();
    bad[8] = 49;
    assert_eq!(refused(&bad), Some(DirectoryError::Count(49)));
    assert_eq!(refused(&packed(&["init", "init"])), Some(DirectoryError::Duplicate(1)));
    assert_eq!(refused(&packed(&["init", "a/b"])), Some(DirectoryError::Name(1)));
    assert_eq!(refused(&packed(&[""])), Some(DirectoryError::Name(0)));
    // A name with no terminator in its 64 bytes.
    let mut bad = good.clone();
    bad[16..80].fill(b'a');
    assert_eq!(refused(&bad), Some(DirectoryError::Name(0)));
    for (field, value) in [(64, 0u64), (64, 4097), (64, 3 * 4096), (72, 0), (72, 2 * 4096 + 1), (72, u64::MAX)] {
        let mut bad = good.clone();
        bad[16 + 80 + field..16 + 80 + field + 8].copy_from_slice(&value.to_le_bytes());
        assert_eq!(refused(&bad), Some(DirectoryError::Range(1)), "field {field} value {value}");
    }
}
