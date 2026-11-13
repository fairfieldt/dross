use crate::rfs_request::{Path, inspect};
#[test]
fn fixed_stat_and_server_check_requests_are_cached_without_acceptance() {
    let stat = b"\0\x01/readonly/firmware/image/wlanmdsp.mbn\0octet\0rsize\x000\0tsize\x000\0seek\x000\0";
    let s = inspect(stat);
    assert_eq!((s.opcode, s.path, s.rsize, s.tsize, s.seek), (1, Path::Firmware, Some(0), Some(0), Some(0)));
    assert!(s.octet && !s.malformed);
    assert_eq!(s.options, 3);
    let s = inspect(b"\0\x01/readonly/firmware/image/wlanmdsp.mbn\0octet\0blksize\x007680\0wsize\x0016\0timeoutms\x001000\0rsize\x00100\0");
    assert_eq!((s.blksize, s.wsize, s.timeoutms, s.rsize, s.options), (Some(7680), Some(16), Some(1000), Some(100), 4));
    assert!(!s.malformed);
    let s = inspect(b"\0\x02/readwrite/server_check.txt\0octet\0tsize\x001\0");
    assert_eq!((s.opcode, s.path, s.tsize), (2, Path::ServerCheck, Some(1)));
    for (path, kind) in [
        (b"/readonly/vendor/firmware_mnt/image/wlanmdsp.mbn".as_slice(), Path::FirmwareMnt),
        (b"/readonly/vendor/firmware/wlanmdsp.mbn".as_slice(), Path::VendorFirmware),
    ] {
        let mut b = alloc::vec![0, 1];
        b.extend(path);
        b.extend(b"\0octet\0");
        assert_eq!(inspect(&b).path, kind);
    }
}
#[test]
fn untrusted_diagnostic_inputs_are_finite_and_not_freeform_output() {
    assert!(inspect(&[]).malformed);
    assert!(inspect(b"\0\x01unterminated").malformed);
    let mut b = alloc::vec![0, 1];
    b.extend(alloc::vec![b'x';4096]);
    assert!(inspect(&b).malformed);
    let s = inspect(b"\0\x01/private/path\0octet\0rsize\x000\0rsize\x001\0");
    assert_eq!(s.path, Path::Unknown);
    assert!(s.malformed);
    assert!(inspect(b"\0\x01/x\0octet\0rsize\x0018446744073709551616\0").malformed);
    assert_eq!(inspect(b"\0\x04\0\x01").opcode, 4);
}
