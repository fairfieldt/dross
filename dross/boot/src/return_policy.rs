//! Bounded, opt-in BootNext transaction. This module has no firmware dependencies.
extern crate alloc;
use alloc::vec::Vec;

pub const MAGIC: &[u8; 8] = b"DRSRP001";
pub const MAX_OPTION: usize = 16 * 1024;
pub const OPTION_ATTRIBUTES: u32 = 7; // NV | boot-service | runtime
pub const CURRENT_ATTRIBUTES: u32 = 6; // boot-service | runtime

#[derive(Debug, PartialEq, Eq)]
pub enum Error { Malformed, Read, Current, Option, ExistingNext, Write, Readback }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable { pub attributes: u32, pub data: Vec<u8> }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key { Current, Next, Option(u16) }
pub trait Variables {
    fn get(&mut self, key: Key) -> Result<Option<Variable>, Error>;
    // Deliberately no general-purpose write or delete capability.
    fn set_next(&mut self, number: u16) -> Result<(), Error>;
}
#[derive(Debug)]
pub struct Policy<'a> {
    pub token: &'a [u8], pub current: u16, pub target: u16,
    pub current_option: &'a [u8], pub target_option: &'a [u8],
}

fn u16le(b: &[u8]) -> u16 { u16::from_le_bytes(b[..2].try_into().unwrap()) }
fn u32le(b: &[u8]) -> u32 { u32::from_le_bytes(b[..4].try_into().unwrap()) }

/// EFI_LOAD_OPTION with a terminated description, bounded device path and final End Entire node.
fn load_option(raw: &[u8]) -> bool {
    if raw.len() < 16 || raw.len() > MAX_OPTION || u32le(raw) != OPTION_ATTRIBUTES { return false; }
    let b = &raw[4..];
    if u32le(b) & 1 == 0 { return false; }
    let path_len = u16le(&b[4..]) as usize;
    let mut at = 6;
    loop {
        if at + 2 > b.len() { return false; }
        let word = u16le(&b[at..]); at += 2;
        if word == 0 { break; }
    }
    let Some(end) = at.checked_add(path_len).filter(|&end| end <= b.len()) else { return false; };
    if path_len < 4 { return false; }
    while at < end {
        if at + 4 > end { return false; }
        let size = u16le(&b[at+2..]) as usize;
        if size < 4 || at + size > end { return false; }
        if b[at] == 0x7f {
            if b[at+1] == 0xff { return size == 4 && at + size == end; }
            if b[at+1] != 1 || size != 4 { return false; }
        }
        at += size;
    }
    false
}

impl<'a> Policy<'a> {
    /// Header: magic, 16-byte nonzero nonce, current/target u16, two raw efivar lengths u32.
    /// Raw efivars include their four-byte Linux attributes prefix. No trailing bytes.
    pub fn parse(b: &'a [u8]) -> Result<Self, Error> {
        if b.len() < 36 || &b[..8] != MAGIC || b[8..24].iter().all(|&v| v == 0) { return Err(Error::Malformed); }
        let current = u16le(&b[24..]); let target = u16le(&b[26..]);
        let a = u32le(&b[28..]) as usize; let z = u32le(&b[32..]) as usize;
        if current == target || a > MAX_OPTION || z > MAX_OPTION || 36 + a + z != b.len() { return Err(Error::Malformed); }
        let current_option = &b[36..36+a]; let target_option = &b[36+a..];
        if !load_option(current_option) || !load_option(target_option) { return Err(Error::Malformed); }
        Ok(Self { token: &b[8..24], current, target, current_option, target_option })
    }
    pub fn arm(&self, vars: &mut impl Variables) -> Result<(), Error> {
        let current = vars.get(Key::Current)?.ok_or(Error::Current)?;
        if current.attributes != CURRENT_ATTRIBUTES || current.data != self.current.to_le_bytes() { return Err(Error::Current); }
        for (number, expected) in [(self.current, self.current_option), (self.target, self.target_option)] {
            let actual = vars.get(Key::Option(number))?.ok_or(Error::Option)?;
            if actual.attributes != OPTION_ATTRIBUTES || actual.data != expected[4..] { return Err(Error::Option); }
        }
        // Even the desired value is unowned if it existed before this transaction.
        if vars.get(Key::Next)?.is_some() { return Err(Error::ExistingNext); }
        vars.set_next(self.target)?;
        let actual = vars.get(Key::Next)?.ok_or(Error::Readback)?;
        if actual.attributes != OPTION_ATTRIBUTES || actual.data != self.target.to_le_bytes() { return Err(Error::Readback); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    fn option() -> Vec<u8> { vec![7,0,0,0, 1,0,0,0, 4,0, 0,0, 0x7f,0xff,4,0] }
    fn policy() -> Vec<u8> {
        let mut b = MAGIC.to_vec(); b.extend([1;16]); b.extend(0xd032u16.to_le_bytes()); b.extend(0u16.to_le_bytes());
        b.extend((option().len() as u32).to_le_bytes()); b.extend((option().len() as u32).to_le_bytes());
        b.extend(option()); b.extend(option()); b
    }
    struct Mock { values: Vec<(Key, Variable)>, writes: Vec<u16>, corrupt: bool }
    impl Mock {
        fn good() -> Self { Self { values: vec![(Key::Current,Variable{attributes:6,data:0xd032u16.to_le_bytes().to_vec()}),
            (Key::Option(0xd032),Variable{attributes:7,data:option()[4..].to_vec()}),
            (Key::Option(0),Variable{attributes:7,data:option()[4..].to_vec()})],writes:vec![],corrupt:false } }
    }
    impl Variables for Mock {
        fn get(&mut self,k:Key)->Result<Option<Variable>,Error>{Ok(self.values.iter().find(|(key,_)|*key==k).map(|(_,v)|v.clone()))}
        fn set_next(&mut self,n:u16)->Result<(),Error>{self.writes.push(n);self.values.push((Key::Next,Variable{attributes:if self.corrupt{6}else{7},data:n.to_le_bytes().to_vec()}));Ok(())}
    }
    #[test] fn arms_only_two_byte_owned_next() { let b=policy(); let mut m=Mock::good(); Policy::parse(&b).unwrap().arm(&mut m).unwrap(); assert_eq!(m.writes,vec![0]); }
    #[test] fn every_truncation_and_trailing_byte_rejected() { let b=policy(); for end in 0..b.len(){assert!(Policy::parse(&b[..end]).is_err());} let mut b=b;b.push(0);assert!(Policy::parse(&b).is_err()); }
    #[test] fn unowned_next_including_desired_rejected_without_write() { let b=policy();for n in [0u16,0xd032,0xffff]{let mut m=Mock::good();m.values.push((Key::Next,Variable{attributes:7,data:n.to_le_bytes().to_vec()}));assert_eq!(Policy::parse(&b).unwrap().arm(&mut m),Err(Error::ExistingNext));assert!(m.writes.is_empty());} }
    #[test] fn wrong_current_missing_changed_options_or_attributes_never_write() { let b=policy();for i in 0..3 {for mode in 0..3 {let mut m=Mock::good(); match mode{0=>{m.values.remove(i);},1=>m.values[i].1.data[0]^=1,_=>m.values[i].1.attributes^=1};assert!(Policy::parse(&b).unwrap().arm(&mut m).is_err());assert!(m.writes.is_empty());}} }
    #[test] fn malformed_policy_rejected() {let b=policy();for i in [0,28,32,36,44,46,48,49,50] {let mut b=b.clone();b[i]^=0xff;assert!(Policy::parse(&b).is_err(),"byte {i}");} }
    #[test] fn readback_failure_does_not_claim_success_or_delete() {let b=policy();let mut m=Mock::good();m.corrupt=true;assert_eq!(Policy::parse(&b).unwrap().arm(&mut m),Err(Error::Readback));assert_eq!(m.writes,vec![0]);}
}
