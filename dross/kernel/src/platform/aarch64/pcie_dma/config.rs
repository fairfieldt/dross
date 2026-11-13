// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded read-only whole-bus inventory. No caller-supplied RID or write API.
//! PCI fields: Aurora fc0a0695 include/uapi/linux/pci_regs.h.
use alloc::vec::Vec;
use dross_abi::Error;

pub const ROOT: u16 = 0;
pub const WIFI: u16 = 0x100;
pub const BLUETOOTH: u16 = 0x101;
const MAX_WORDS: usize = 4096;

pub trait Read {
    /// The native adapter performs fresh power/link/clock guards around loads.
    fn config32(&mut self, rid: u16, offset: u16) -> Result<u32, Error>;
    fn refused(&mut self,_rid:u16,_offset:u16,_expected:u32,_mask:u32,_observed:u32){}
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Word { pub rid: u16, pub offset: u16, pub value: u32 }
#[derive(Debug, PartialEq, Eq)]
pub struct Manifest { pub words: Vec<Word> }
struct Recorder<'a, R> { io: &'a mut R, words: Vec<Word> }
impl<R: Read> Recorder<'_, R> {
    fn read(&mut self, rid: u16, offset: u16) -> Result<u32, Error> {
        if offset > 0xffc || offset % 4 != 0 || self.words.len() == MAX_WORDS {
            return Err(Error::NotSupported);
        }
        let value = self.io.config32(rid, offset)?;
        self.words.push(Word { rid, offset, value });
        Ok(value)
    }
    fn busy(&mut self,rid:u16,offset:u16,expected:u32,mask:u32,observed:u32)->Error{self.io.refused(rid,offset,expected,mask,observed);Error::Busy}
    fn header(&mut self, rid: u16, id: u32) -> Result<[u32; 16], Error> {
        let mut words = [0; 16];
        for (i, word) in words.iter_mut().enumerate() { *word = self.read(rid, i as u16 * 4)?; }
        if words[0]!=id{return Err(self.busy(rid,0,id,u32::MAX,words[0]))}
        let expected_command = if rid == BLUETOOTH { 0 } else { 2 };
        if words[1]&0xffff!=expected_command{return Err(self.busy(rid,4,expected_command,0xffff,words[1]))}
        let kind = (words[3] >> 16) & 0x7f;
        if kind != u32::from(rid == ROOT) { return Err(Error::NotSupported); }
        if rid == ROOT && (words[6] & 0xff_ffff != 0x010100
            || words[8] != 0xc100c000 || words[9] != 0x1fff1
            || words[10] != 0 || words[11] != 0) {
            for(i,expected,mask)in[(6,0x010100,0xff_ffff),(8,0xc100c000,u32::MAX),(9,0x1fff1,u32::MAX),(10,0,u32::MAX),(11,0,u32::MAX)]{if words[i]&mask!=expected{return Err(self.busy(rid,i as u16*4,expected,mask,words[i]))}}
            return Err(Error::Busy);
        }
        if rid == WIFI && (words[4..8] != [0xc1000004, 0, 0xc0000004, 0]) {
            for(i,expected)in[0xc1000004,0,0xc0000004,0].into_iter().enumerate(){if words[4+i]!=expected{return Err(self.busy(rid,16+i as u16*4,expected,u32::MAX,words[4+i]))}}
            return Err(Error::Busy);
        }
        Ok(words)
    }
    fn conventional(&mut self, rid: u16, h: &[u32; 16]) -> Result<(), Error> {
        let mut at = (h[13] & 0xff) as u16;
        if h[1] & (0x10 << 16) == 0 {
            return Err(Error::NotSupported);
        }
        let mut seen = [false; 64];
        let mut known = 0u8;
        let mut express = false;
        for _ in 0..48 {
            if at == 0 { return if express { Ok(()) } else { Err(Error::NotSupported) }; }
            if !(0x40..=0xfc).contains(&at) || at % 4 != 0 || seen[at as usize / 4] {
                return Err(Error::NotSupported);
            }
            seen[at as usize / 4] = true;
            let value = self.read(rid, at)?;
            let id = value as u8;
            if id == 0 || id == 0xff { return Err(Error::NotSupported); }
            let control = (value >> 16) as u16;
            let bit = match id { 5 => 1, 0x10 => 2, 0x11 => 4, _ => 0 };
            if bit != 0 && known & bit != 0 { return Err(Error::NotSupported); }
            known |= bit;
            let extent=match id {
                5=>if control&0x100!=0 {if control&0x80!=0{24}else{20}}else if control&0x80!=0{14}else{10},
                0x11=>12,
                0x10=>if rid==ROOT{44}else{4},
                _=>4,
            };
            let end=(at as usize+extent).div_ceil(4);
            if end>64{return Err(Error::NotSupported)}
            for occupied in &mut seen[at as usize/4+1..end]{if *occupied{return Err(Error::NotSupported)}*occupied=true;}
            if id==0x10 {
                if rid!=ROOT&&(!(1..=2).contains(&(control&15))||control>>4&15!=0){return Err(Error::NotSupported)}
                express=true;
            }
            if id==5&&control&1!=0{return Err(self.busy(rid,at,0,1<<16,value))}
            if id==0x11&&control&0x8000!=0{return Err(self.busy(rid,at,0,1<<31,value))}
            if id == 0x10 && rid == ROOT {
                // The fixed initial profile requires a v2 root port, so ARI
                // forwarding can actually be observed, not guessed absent.
                if control & 15 != 2 || control >> 4 & 15 != 4 || at > 0xd4 {
                    return Err(Error::NotSupported);
                }
                let found=self.read(rid,at+0x28)?;if found&0x20!=0{return Err(self.busy(rid,at+0x28,0,0x20,found))}
                express = true;
            }
            at = (value >> 8) as u8 as u16;
        }
        if at == 0 && (express) { Ok(()) } else { Err(Error::NotSupported) }
    }
    fn extended(&mut self, rid: u16) -> Result<(), Error> {
        let mut seen = [false; 960];
        let mut known = 0u8;
        let mut at = 0x100u16;
        for n in 0..960 {
            if at < 0x100 || at > 0xffc || at % 4 != 0 { return Err(Error::NotSupported); }
            let slot = (at as usize - 0x100) / 4;
            if seen[slot] { return Err(Error::NotSupported); }
            seen[slot] = true;
            let value = self.read(rid, at)?;
            if value == 0 { return if n == 0 { Ok(()) } else { Err(Error::NotSupported) }; }
            if value == u32::MAX || value & 0xffff == 0 || value >> 16 & 15 == 0 {
                return Err(Error::NotSupported);
            }
            let id = value as u16;
            let extent=match id{0xe|0xf|0x1b=>8,0x10=>64,0x13=>16,_=>4};
            let end=(at as usize+extent).div_ceil(4);
            if end>1024{return Err(Error::NotSupported)}
            for occupied in &mut seen[slot+1..end-64]{if *occupied{return Err(Error::NotSupported)}*occupied=true;}
            let bit = match id { 0xe => 1, 0xf => 2, 0x10 => 4, 0x13 => 8, 0x1b => 16, _ => 0 };
            if bit != 0 && known & bit != 0 { return Err(Error::NotSupported); }
            known |= bit;
            let read = |this: &mut Self, offset: u16| -> Result<u32, Error> {
                let offset = at.checked_add(offset).filter(|v| *v <= 0xffc).ok_or(Error::NotSupported)?;
                this.read(rid, offset)
            };
            match id {
                0xe=>{let found=read(self,4)?;if found>>16&0x73!=0{return Err(self.busy(rid,at+4,0,0x73<<16,found))}}
                0xf=>{let found=read(self,4)?;if found&0x8000_0000!=0{return Err(self.busy(rid,at+4,0,0x8000_0000,found))}}
                0x10 => {
                    let found=read(self,8)?;if found&0x1f!=0{return Err(self.busy(rid,at+8,0,0x1f,found))}
                    let found=read(self,0x10)?;if found&0xffff!=0{return Err(self.busy(rid,at+0x10,0,0xffff,found))}
                }
                0x11 => return Err(Error::NotSupported), // MR-IOV has no initial profile.
                0x13=>{let found=read(self,4)?;if found&3!=0{return Err(self.busy(rid,at+4,0,3,found))}}
                0x1b=>{let found=read(self,4)?;if found>>16&7!=0{return Err(self.busy(rid,at+4,0,7<<16,found))}}
                _ => {}
            }
            let next = (value >> 20) as u16;
            if next == 0 { return Ok(()); }
            at = next;
        }
        Err(Error::NotSupported)
    }
}
/// One initial read-only discovery pass, before any baseline is captured.
/// Unknown ECAM probes may set sticky bridge status (actual49 interval).
/// Do not prime later manifests: that could hide a post-baseline status clear.
pub fn discover(io:&mut impl Read)->Result<(),Error>{
    for rid in WIFI..=0x1ff{
        let expected=match rid{WIFI=>0x443314e4,BLUETOOTH=>0x5f7114e4,_=>u32::MAX};
        let observed=io.config32(rid,0)?;
        if observed!=expected{io.refused(rid,0,expected,u32::MAX,observed);return Err(Error::NotSupported)}
    }
    Ok(())
}

pub fn inspect(io: &mut impl Read) -> Result<Manifest, Error> {
    let mut r = Recorder { io, words: Vec::new() };
    r.words.try_reserve_exact(MAX_WORDS).map_err(|_| Error::NoMemory)?;
    let root = r.header(ROOT, 0x100c106b)?;
    r.conventional(ROOT, &root)?;
    r.extended(ROOT)?;
    let mut multifunction = false;
    for rid in WIFI..=0x1ff {
        let id = r.read(rid, 0)?;
        if rid != WIFI && rid != BLUETOOTH {
            // Only a guarded all-ones absent ID is admitted. A zero/unknown
            // function is not normalized into absence or a narrower group.
            if id != u32::MAX { return Err(Error::NotSupported); }
            continue;
        }
        if id != if rid == WIFI { 0x443314e4 } else { 0x5f7114e4 } {
            return Err(Error::NotSupported);
        }
        let h = r.header(rid, id)?;
        if rid == WIFI { multifunction = h[3] & (1 << 23) != 0; }
        r.conventional(rid, &h)?;
        r.extended(rid)?;
    }
    if !multifunction { return Err(Error::NotSupported); }
    Ok(Manifest { words: r.words })
}
