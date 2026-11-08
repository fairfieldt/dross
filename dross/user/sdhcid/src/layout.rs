//! The authorized SH64G layout. Only partition 2 is delegated to fsd.
//! CRC arithmetic follows rv-storage/src/gpt.rs; no SPI transport is reused.
use crate::{Error, Result, block::View};
pub const BLOCKS: u64 = crate::o2::BLOCKS;
pub const ESP_START: u64 = 2048;
pub const DATA_START: u64 = ESP_START + (2 << 30) / 512;
pub const DATA_END: u64 = (BLOCKS - 33) / 2048 * 2048;
pub const DATA_BLOCKS: u64 = DATA_END - DATA_START;
pub const FS_UUID: &str = "ea51d279-682c-45ac-bc9f-e19915151515";
// GPT GUIDs are stored in their on-disk byte order.
pub const DISK: [u8;16] = [0x4a,0x6b,0x60,0xf7,0x30,0x35,0x5c,0x4f,0xa5,0xd6,0x73,0xed,0x51,0x9c,0x96,0xc7];
pub const ESP: [u8;16] = [0x5e,0xc5,0x10,0xbd,0xcb,0x79,0x82,0x44,0xac,0xd2,0x1f,0xf9,0xd6,0x9b,0x9c,0x21];
pub const DATA: [u8;16] = [0xd9,0x39,0xf6,0xe5,0xf0,0xf8,0xf2,0x45,0xbc,0x1d,0x80,0x12,0xdc,0x8b,0x94,0x2a];
pub const ESP_KIND:[u8;16]=[0x28,0x73,0x2a,0xc1,0x1f,0xf8,0xd2,0x11,0xba,0x4b,0,0xa0,0xc9,0x3e,0xc9,0x3b];
pub const DATA_KIND:[u8;16]=[0xaf,0x3d,0xc6,0x0f,0x83,0x84,0x72,0x47,0x8e,0x79,0x3d,0x69,0xd8,0x47,0x7d,0xe4];
pub fn crc32(data:&[u8])->u32 {
 let mut c=!0u32;for &v in data{c^=v as u32;for _ in 0..8{c=if c&1!=0{c>>1^0xedb8_8320}else{c>>1};}}!c
}
pub fn entries()->[u8;16384] {
 let mut out=[0;16384];
 for (i,kind,guid,start,end,name) in [(0,ESP_KIND,ESP,ESP_START,DATA_START,"DROSS ESP"),(1,DATA_KIND,DATA,DATA_START,DATA_END,"DROSS DATA")] {
  let e=&mut out[i*128..(i+1)*128];e[..16].copy_from_slice(&kind);e[16..32].copy_from_slice(&guid);
  e[32..40].copy_from_slice(&start.to_le_bytes());e[40..48].copy_from_slice(&(end-1).to_le_bytes());
  for (j,c) in name.encode_utf16().enumerate(){e[56+j*2..58+j*2].copy_from_slice(&c.to_le_bytes());}
 }out
}
pub fn mbr()->[u8;512] {
 let mut m=[0;512];m[447..450].copy_from_slice(&[0,2,0]);m[450]=0xee;m[451..454].fill(0xff);
 m[454..458].copy_from_slice(&1u32.to_le_bytes());m[458..462].copy_from_slice(&((BLOCKS-1)as u32).to_le_bytes());m[510..].copy_from_slice(&[0x55,0xaa]);m
}
pub fn header(backup:bool,table_crc:u32)->[u8;512] {
 let mut h=[0;512];h[..8].copy_from_slice(b"EFI PART");h[8..12].copy_from_slice(&0x10000u32.to_le_bytes());h[12..16].copy_from_slice(&92u32.to_le_bytes());
 for (at,n) in [(24,if backup{BLOCKS-1}else{1}),(32,if backup{1}else{BLOCKS-1}),(40,34),(48,BLOCKS-34),(72,if backup{BLOCKS-33}else{2})]{h[at..at+8].copy_from_slice(&n.to_le_bytes());}
 h[56..72].copy_from_slice(&DISK);h[80..84].copy_from_slice(&128u32.to_le_bytes());h[84..88].copy_from_slice(&128u32.to_le_bytes());h[88..92].copy_from_slice(&table_crc.to_le_bytes());
 let c=crc32(&h[..92]);h[16..20].copy_from_slice(&c.to_le_bytes());h
}
/// Both table copies, all GUIDs/ranges/names/attributes and all unused entries
/// must exactly match. No valid-but-different GPT inherits a write permit.
pub fn validate(m:&[u8;512],primary:&[u8;512],table:&[u8],backup:&[u8;512],backup_table:&[u8],blocks:u64)->Result<View> {
 let expected=entries();let crc=crc32(&expected);
 if blocks!=BLOCKS || *m!=mbr() || *primary!=header(false,crc) || *backup!=header(true,crc)
  || table!=expected || backup_table!=expected{return Err(Error::Bounds);}
 View::new(blocks,Some((DATA_START,DATA_BLOCKS))).ok_or(Error::Bounds)
}
#[cfg(test)]mod tests{
 use super::*;
 #[test]fn exact_mirrored_layout_excludes_esp_and_both_gpts(){
  let e=entries();let p=header(false,crc32(&e));let b=header(true,crc32(&e));
  let v=validate(&mbr(),&p,&e,&b,&e,BLOCKS).unwrap();assert_eq!((v.start,v.blocks),(4196352,120537088));
  assert!(v.start>ESP_START && v.start+v.blocks<=BLOCKS-33);assert_eq!(crc32(b"123456789"),0xcbf43926);
 }
 #[test]fn other_media_tables_or_partitions_cannot_inherit_permit(){
  let e=entries();let p=header(false,crc32(&e));let b=header(true,crc32(&e));
  assert!(validate(&mbr(),&p,&e,&b,&e,BLOCKS-1).is_err());
  for at in [0,16,32,40,48,56,128,256,16383]{let mut bad=e;bad[at]^=1;
   let repaired=header(false,crc32(&bad));assert!(validate(&mbr(),&repaired,&bad,&b,&e,BLOCKS).is_err());
   assert!(validate(&mbr(),&p,&e,&b,&bad,BLOCKS).is_err());}
  for at in [0,8,12,16,24,32,40,48,56,72,80,84,88,511]{let mut bad=p;bad[at]^=1;assert!(validate(&mbr(),&bad,&e,&b,&e,BLOCKS).is_err());}
  let mut bad=mbr();bad[450]=0;assert!(validate(&bad,&p,&e,&b,&e,BLOCKS).is_err());
 }
}
