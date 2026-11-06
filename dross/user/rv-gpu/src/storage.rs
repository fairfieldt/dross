//! Disposable USB stick acceptance: preserve and restore the last eight blocks.
use super::*;
pub fn acceptance(host:&mut UsbHost) {
    let (bytes,blocks)=host.storage_geometry().expect("attached USB storage");
    println!("rv-storage: USB geometry {blocks} blocks, {bytes} bytes each");
    assert_eq!(bytes,512);assert!(blocks>16);
    let mut first=alloc::vec![0;512];host.storage_read(0,&mut first).expect("USB block zero");
    println!("rv-storage: block0 CRC {:08x}, signature {:02x}{:02x}",atom::crc32(&first),first[510],first[511]);
    let start=blocks-8;
    let mut original=alloc::vec![0;4096];host.storage_read(start,&mut original).expect("save last eight USB blocks");
    let pattern:Vec<u8>=(0..4096).map(|i|(i as u8).wrapping_mul(31).wrapping_add(0x5a)).collect();
    let mut readback=alloc::vec![0;4096];
    host.storage_write(start,&pattern).expect("USB pattern write");host.storage_flush().expect("USB pattern flush");
    host.storage_read(start,&mut readback).expect("USB pattern readback");
    let correct=readback==pattern;
    host.storage_write(start,&original).expect("restore USB blocks");host.storage_flush().expect("restore flush");
    host.storage_read(start,&mut readback).expect("restored USB readback");
    assert_eq!(readback,original,"USB original data restored");assert!(correct,"USB pattern readback");
    println!("rv-storage: USB bounded read/write, flush, readback and restoration PASS");
}
