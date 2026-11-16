//! Bounded SDHCI PIO core; writes require an explicit identity/range permit. The PCI adapter and vendor qualification
//! are separate: passing a generic controller test does not qualify O2Micro.
#![no_std]
#[cfg(feature="native")]
extern crate alloc;

pub mod reg {
    pub const BLOCK_SIZE: usize = 0x04;
    pub const BLOCK_COUNT: usize = 0x06;
    pub const ARGUMENT: usize = 0x08;
    pub const TRANSFER: usize = 0x0c;
    pub const COMMAND: usize = 0x0e;
    pub const RESPONSE: usize = 0x10;
    pub const BUFFER: usize = 0x20;
    pub const PRESENT: usize = 0x24;
    pub const CONTROL: usize = 0x28;
    pub const POWER: usize = 0x29;
    pub const CLOCK: usize = 0x2c;
    pub const TIMEOUT: usize = 0x2e;
    pub const RESET: usize = 0x2f;
    pub const STATUS: usize = 0x30;
    pub const STATUS_ENABLE: usize = 0x34;
    pub const SIGNAL_ENABLE: usize = 0x38;
    pub const CONTROL2: usize = 0x3e;
    pub const CAPABILITIES: usize = 0x40;
    pub const VERSION: usize = 0xfe;
    pub const CARD: u32 = 1 << 16;
    pub const CMD_DONE: u32 = 1;
    pub const DATA_DONE: u32 = 2;
    pub const READ_READY: u32 = 1 << 5;
    pub const WRITE_READY: u32 = 1 << 4;
    pub const WRITE_ENABLED: u32 = 1 << 19;
    pub const REMOVED: u32 = 1 << 7;
    pub const ERROR: u32 = 0x0fff_8000;
}

pub trait Host {
    fn read8(&mut self, offset: usize) -> u8;
    fn read16(&mut self, offset: usize) -> u16;
    fn read32(&mut self, offset: usize) -> u32;
    fn write8(&mut self, offset: usize, value: u8);
    fn write16(&mut self, offset: usize, value: u16);
    fn write32(&mut self, offset: usize, value: u32);
    fn now_ms(&self) -> u64;
    fn pause(&mut self);
    /// Controller-specific internal-clock sequencing, before card clock enable.
    fn prepare_clock(&mut self) -> Result<()> { Ok(()) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NoCard,
    Unsupported,
    Timeout,
    Controller(u32),
    Card(u32),
    Bounds,
    ReadOnly,
    Failed,
}
pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub cid: [u8; 16],
    pub csd: [u8; 16],
    pub blocks: u64,
    pub rca: u16,
    pub block_addressed: bool,
}

/// SDHCI omits the R2 CRC byte and exposes four low-word-first registers.
pub fn long_response(r: [u32; 4]) -> [u8; 16] {
    let words = [r[3] << 8 | r[2] >> 24, r[2] << 8 | r[1] >> 24,
        r[1] << 8 | r[0] >> 24, r[0] << 8];
    let mut out = [0; 16];
    for (i, w) in words.into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

/// Reuse the existing RV SD geometry arithmetic. Native SDHCI's response
/// transport differs; CSD v1 permits a small fully materialized QEMU card.
pub fn capacity(csd: &[u8; 16]) -> Result<u64> {
    match csd[0] >> 6 {
        1 => {
            let size = ((csd[7] as u64 & 0x3f) << 16) | (csd[8] as u64) << 8 | csd[9] as u64;
            Ok((size + 1) * 1024)
        }
        0 => {
            let len = csd[5] & 15;
            if !(9..=11).contains(&len) { return Err(Error::Unsupported); }
            let size = ((csd[6] as u64 & 3) << 10) | (csd[7] as u64) << 2 | (csd[8] as u64 >> 6);
            let mult = ((csd[9] & 3) << 1) | (csd[10] >> 7);
            Ok((size + 1) << (mult + 2 + len - 9))
        }
        _ => Err(Error::Unsupported),
    }
}

/// Return the encoded divisor and actual clock, never exceeding the request.
pub fn divisor(version: u8, base_hz: u32, maximum_hz: u32) -> Result<(u16, u32)> {
    if base_hz == 0 || maximum_hz == 0 || !(1..=3).contains(&version) {
        return Err(Error::Unsupported);
    }
    if base_hz <= maximum_hz { return Ok((0, base_hz)); }
    let required = base_hz.div_ceil(maximum_hz);
    let full = if version == 1 { required.checked_next_power_of_two().ok_or(Error::Unsupported)? }
        else { required + (required & 1) };
    if full > if version == 1 { 256 } else { 2046 } { return Err(Error::Unsupported); }
    let half = full / 2;
    Ok((((half & 255) << 8 | (half & 0x300) >> 2) as u16, base_hz / full))
}

enum State { New, Ready(Identity), Failed }
pub struct Controller<H> { host: H, state: State, version: u8, base_hz: u32, writes: Option<(u64,u64)>, last: u8 }
impl<H: Host> Controller<H> {
    pub fn new(host: H) -> Self { Self { host, state: State::New, version: 0, base_hz: 0, writes: None, last: 0 } }
    /// The index of the last command sent, to say which one an error came from.
    pub fn last_command(&self) -> u8 { self.last }
    pub fn host(&self) -> &H { &self.host }
    fn card_present(&mut self) -> Result<()> {
        let state = self.host.read32(reg::PRESENT);
        if state == u32::MAX { return Err(Error::Unsupported); }
        if state&reg::CARD==0{return Err(Error::NoCard);}
        if matches!(self.state,State::Ready(_)) {
            let status=self.host.read32(reg::STATUS);
            if status&reg::REMOVED!=0{return Err(Error::NoCard);}
            if status&reg::ERROR!=0{return Err(Error::Controller(status));}
        }
        Ok(())
    }
    fn deadline(&self, ms: u64) -> u64 { self.host.now_ms().saturating_add(ms) }
    fn wait_status(&mut self, wanted: u32, end: u64) -> Result<()> {
        loop {
            self.card_present()?;
            let s = self.host.read32(reg::STATUS);
            if s & reg::REMOVED != 0 { return Err(Error::NoCard); }
            if s & reg::ERROR != 0 { return Err(Error::Controller(s)); }
            if s & wanted == wanted { self.host.write32(reg::STATUS, wanted); return Ok(()); }
            if self.host.now_ms() >= end { return Err(Error::Timeout); }
            self.host.pause();
        }
    }
    fn clock(&mut self, maximum: u32) -> Result<()> {
        let (div, _) = divisor(self.version, self.base_hz, maximum)?;
        self.host.write16(reg::CLOCK, 0);
        self.host.write16(reg::CLOCK, div | 1);
        self.host.prepare_clock()?;
        let end = self.deadline(100);
        while self.host.read16(reg::CLOCK) & 2 == 0 {
            if self.host.now_ms() >= end { return Err(Error::Timeout); }
            self.host.pause();
        }
        self.host.write16(reg::CLOCK, div | 5);
        Ok(())
    }
    // Private transport: no arbitrary command submission is exposed.
    fn command(&mut self, index: u8, arg: u32, response: u16, transfer: Option<u16>) -> Result<[u32; 4]> {
        self.last = index;
        let end = self.deadline(500);
        while self.host.read32(reg::PRESENT) & 3 != 0 {
            self.card_present()?;
            if self.host.now_ms() >= end { return Err(Error::Timeout); }
            self.host.pause();
        }
        self.card_present()?;
        self.host.write32(reg::STATUS, reg::CMD_DONE | reg::DATA_DONE | reg::READ_READY | reg::WRITE_READY | reg::ERROR);
        // O2 and standard hosts must not inherit an old transfer mode.
        self.host.write16(reg::TRANSFER, transfer.unwrap_or(0));
        self.host.write32(reg::ARGUMENT, arg);
        self.host.write16(reg::COMMAND, (u16::from(index) << 8) | response | if transfer.is_some() { 0x20 } else { 0 });
        self.wait_status(reg::CMD_DONE, end)?;
        let r = core::array::from_fn(|i| self.host.read32(reg::RESPONSE + i * 4));
        if response & 3 == 3 { self.wait_status(reg::DATA_DONE, end)?; }
        Ok(r)
    }
    fn initialize_inner(&mut self) -> Result<Identity> {
        self.card_present()?;
        let caps = self.host.read32(reg::CAPABILITIES);
        self.version = self.host.read16(reg::VERSION) as u8;
        self.base_hz = ((caps >> 8) & 255).checked_mul(1_000_000).ok_or(Error::Unsupported)?;
        if caps == u32::MAX || caps & (1 << 24) == 0 { return Err(Error::Unsupported); }
        divisor(self.version, self.base_hz, 400_000)?;
        self.host.write8(reg::RESET, 1);
        let end = self.deadline(100);
        while self.host.read8(reg::RESET) != 0 {
            if self.host.now_ms() >= end { return Err(Error::Timeout); }
            self.host.pause();
        }
        self.host.write32(reg::SIGNAL_ENABLE, 0); // polled; no IRQ or DMA ownership
        self.host.write32(reg::STATUS_ENABLE, reg::CMD_DONE | reg::DATA_DONE | reg::READ_READY | reg::WRITE_READY | reg::REMOVED | reg::ERROR);
        self.host.write8(reg::CONTROL, 0); // one-bit, default-speed PIO
        if self.version >= 2 { self.host.write16(reg::CONTROL2, 0); }
        self.host.write8(reg::POWER, 0);
        self.host.write8(reg::POWER, 0x0e); // 3.3V, then power on
        self.host.write8(reg::POWER, 0x0f);
        self.host.write8(reg::TIMEOUT, 0x0e);
        self.clock(400_000)?;
        let until = self.deadline(8); // power settling and initial idle clocks
        while self.host.now_ms() < until { self.host.pause(); }
        self.command(0, 0, 0, None)?;
        if self.command(8, 0x1aa, 0x1a, None)?[0] != 0x1aa { return Err(Error::Unsupported); }
        let until = self.deadline(1_000);
        let block_addressed = loop {
            let app = self.command(55, 0, 0x1a, None)?[0];
            if app & 0xfdff_e008 != 0 || app & 0x20 == 0 { return Err(Error::Card(app)); }
            let ocr = self.command(41, 0x40ff_8000, 2, None)?[0];
            if ocr & (1 << 31) != 0 {
                break ocr & (1 << 30) != 0;
            }
            if self.host.now_ms() >= until { return Err(Error::Timeout); }
            self.host.pause();
        };
        let cid = long_response(self.command(2, 0, 9, None)?);
        let r6 = self.command(3, 0, 0x1a, None)?[0];
        let rca = (r6 >> 16) as u16;
        if rca == 0 || r6 & 0xe000 != 0 { return Err(Error::Card(r6)); }
        let csd = long_response(self.command(9, u32::from(rca) << 16, 9, None)?);
        if csd[0] >> 6 != u8::from(block_addressed) { return Err(Error::Unsupported); }
        let blocks = capacity(&csd)?;
        if !block_addressed && blocks > 1 << 23 { return Err(Error::Unsupported); }
        let selected = self.command(7, u32::from(rca) << 16, 0x1b, None)?[0];
        if selected & 0xfdff_e008 != 0 { return Err(Error::Card(selected)); }
        let status = self.command(13, u32::from(rca) << 16, 0x1a, None)?[0];
        if status & 0xfdff_e008 != 0 || status & 0x1f00 != 0x0900 { return Err(Error::Card(status)); }
        if !block_addressed {
            let status = self.command(16, 512, 0x1a, None)?[0];
            if status & 0xfdff_e008 != 0 { return Err(Error::Card(status)); }
        }
        self.clock(25_000_000)?;
        Ok(Identity { cid, csd, blocks, rca, block_addressed })
    }
    pub fn initialize(&mut self) -> Result<Identity> {
        if !matches!(self.state, State::New) { return Err(Error::Failed); }
        match self.initialize_inner() {
            Ok(id) => { self.state = State::Ready(id); Ok(id) }
            Err(e) => { self.state = State::Failed; Err(e) }
        }
    }
    fn read_inner(&mut self, lba: u32, out: &mut [u8; 512]) -> Result<()> {
        self.read_transfer(lba, out)
    }
    fn read_transfer(&mut self, address: u32, out: &mut [u8]) -> Result<()> {
        let count = out.len() / 512;
        if count == 0 || count > 128 || !out.len().is_multiple_of(512) { return Err(Error::Bounds); }
        let end = self.deadline(1_000);
        self.host.write16(reg::BLOCK_SIZE, 512);
        self.host.write16(reg::BLOCK_COUNT, count as u16);
        // Multi-block uses block count and Auto CMD12, without DMA.
        let (command, mode) = if count == 1 { (17, 0x10) } else { (18, 0x36) };
        let status = self.command(command, address, 0x1a, Some(mode))?[0];
        if status & 0xfdff_e008 != 0 { return Err(Error::Card(status)); }
        for block in out.chunks_exact_mut(512) {
            self.wait_status(reg::READ_READY, end)?;
            for word in block.chunks_exact_mut(4) {
                word.copy_from_slice(&self.host.read32(reg::BUFFER).to_le_bytes());
            }
        }
        self.wait_status(reg::DATA_DONE, end)
    }
    pub fn read_block(&mut self, lba: u64, out: &mut [u8; 512]) -> Result<()> {
        let State::Ready(id) = self.state else { return Err(Error::Failed); };
        if lba >= id.blocks || lba > u64::from(u32::MAX) { return Err(Error::Bounds); }
        let address = if id.block_addressed { lba } else { lba.checked_mul(512).ok_or(Error::Bounds)? };
        let address = u32::try_from(address).map_err(|_| Error::Bounds)?;
        let result = self.read_inner(address, out);
        if result.is_err() { self.state = State::Failed; }
        result
    }
    fn address(&self,lba:u64)->Result<u32> {
        let State::Ready(id)=self.state else{return Err(Error::Failed)};
        if lba>=id.blocks{return Err(Error::Bounds);}
        u32::try_from(if id.block_addressed{lba}else{lba.checked_mul(512).ok_or(Error::Bounds)?}).map_err(|_|Error::Bounds)
    }
    fn scr_inner(&mut self,rca:u16)->Result<[u8;8]> {
        let app=self.command(55,u32::from(rca)<<16,0x1a,None)?[0];
        if app&0xfdff_e008!=0 || app&0x20==0{return Err(Error::Card(app));}
        self.host.write16(reg::BLOCK_SIZE,8);self.host.write16(reg::BLOCK_COUNT,1);
        let status=self.command(51,0,0x1a,Some(0x10))?[0];
        if status&0xfdff_e008!=0{return Err(Error::Card(status));}
        self.wait_status(reg::READ_READY,self.deadline(500))?;
        let mut scr=[0;8];
        for b in scr.chunks_exact_mut(4){b.copy_from_slice(&self.host.read32(reg::BUFFER).to_le_bytes());}
        self.wait_status(reg::DATA_DONE,self.deadline(500))?;Ok(scr)
    }
    /// Owner must separately prove the selected partition/layout. Exact current
    /// identity and range are then fixed for this instance; no reinit/reinsert.
    /// Optional SD-cache cards are refused until their extended flush protocol
    /// is implemented. CMD13 is not misrepresented as that protocol.
    pub fn allow_writes(&mut self,expected:&Identity,start:u64,count:u64)->Result<[u8;8]> {
        let State::Ready(id)=self.state else{return Err(Error::Failed)};
        if &id!=expected || count==0 || start.checked_add(count).is_none_or(|e|e>id.blocks){return Err(Error::Bounds);}
        if self.writes.is_some(){return Err(Error::ReadOnly);}
        let scr=match self.scr_inner(id.rca){Ok(x)=>x,Err(e)=>{self.state=State::Failed;return Err(e)}};
        if !no_extension_cache(&scr) || id.csd[14]&0x30!=0 || ((u16::from(id.csd[4])<<4)|(u16::from(id.csd[5])>>4))&(1<<4)==0{return Err(Error::ReadOnly);}
        let wide = (|| {
            // The validated SCR advertises four-bit support. Change the card
            // before the host; the qualified 25 MHz clock stays unchanged.
            let app=self.command(55,u32::from(id.rca)<<16,0x1a,None)?[0];
            if app&0xfdff_e008!=0 || app&0x20==0{return Err(Error::Card(app));}
            let status=self.command(6,2,0x1a,None)?[0];
            if status&0xfdff_e008!=0{return Err(Error::Card(status));}
            let control=self.host.read8(reg::CONTROL);
            self.host.write8(reg::CONTROL,control|2);
            if self.host.read8(reg::CONTROL)&2==0{return Err(Error::Unsupported);}
            Ok(())
        })();
        if let Err(error)=wide {self.state=State::Failed;return Err(error);}
        self.writes=Some((start,count));Ok(scr)
    }
    fn ready(&mut self,rca:u16,end:u64)->Result<()> {
        loop {
            let s=self.command(13,u32::from(rca)<<16,0x1a,None)?[0];
            if s&0xfdff_e008!=0{return Err(Error::Card(s));}
            if s&0x1f00==0x0900{return Ok(());}
            // Only transfer/programming/receive are meaningful here.
            if ![4,6,7].contains(&((s>>9)&15)){return Err(Error::Card(s));}
            if self.host.now_ms()>=end{return Err(Error::Timeout);}
            self.host.pause();
        }
    }
    pub fn blocks(&self)->u64 {if let State::Ready(id)=self.state{id.blocks}else{0}}
    pub fn check(&mut self)->Result<()> {
        if !matches!(self.state,State::Ready(_)){return Err(Error::Failed);}
        let result=self.card_present();
        if result.is_err(){self.state=State::Failed;self.writes=None;}result
    }
    pub fn write_range(&mut self,lba:u64,data:&[u8])->Result<()> {
        if data.is_empty() || !data.len().is_multiple_of(512){return Err(Error::Bounds);}
        let State::Ready(id)=self.state else{return Err(Error::Failed)};
        let blocks=(data.len()/512) as u64;let end=lba.checked_add(blocks).ok_or(Error::Bounds)?;
        if end>id.blocks{return Err(Error::Bounds);}
        let (start,count)=self.writes.ok_or(Error::ReadOnly)?;
        if lba<start || end>start+count{return Err(Error::ReadOnly);}
        for (i,b) in data.as_chunks::<512>().0.iter().enumerate(){self.write_block(lba+i as u64,b)?;}Ok(())
    }
    pub fn read_range(&mut self,lba:u64,data:&mut[u8])->Result<()> {
        if data.is_empty() || !data.len().is_multiple_of(512){return Err(Error::Bounds);}
        let State::Ready(id)=self.state else{return Err(Error::Failed)};
        if lba.checked_add((data.len()/512) as u64).is_none_or(|e|e>id.blocks){return Err(Error::Bounds);}
        for (i,chunk) in data.chunks_mut(64<<10).enumerate(){
            let address=self.address(lba+i as u64*128)?;
            if let Err(error)=self.read_transfer(address,chunk){self.state=State::Failed;return Err(error);}
        }
        Ok(())
    }
    fn write_inner(&mut self,address:u32,data:&[u8;512],rca:u16)->Result<()> {
        self.card_present()?;
        if self.host.read32(reg::PRESENT)&reg::WRITE_ENABLED==0{return Err(Error::ReadOnly);}
        self.host.write16(reg::BLOCK_SIZE,512);self.host.write16(reg::BLOCK_COUNT,1);
        let s=self.command(24,address,0x1a,Some(0))?[0];
        if s&0xfdff_e008!=0{return Err(Error::Card(s));}
        self.wait_status(reg::WRITE_READY,self.deadline(500))?;
        for word in data.chunks_exact(4) {
            self.card_present()?;
            let status=self.host.read32(reg::STATUS);
            if status&reg::ERROR!=0{return Err(Error::Controller(status));}
            self.host.write32(reg::BUFFER,u32::from_le_bytes(word.try_into().unwrap()));
        }
        self.wait_status(reg::DATA_DONE,self.deadline(3_000))?;
        self.ready(rca,self.deadline(1_000))
    }
    /// No retry after an issued command, even if only some data was accepted.
    pub fn write_block(&mut self,lba:u64,data:&[u8;512])->Result<()> {
        let address=self.address(lba)?;
        let State::Ready(id)=self.state else{return Err(Error::Failed)};
        let (start,count)=self.writes.ok_or(Error::ReadOnly)?;
        if lba<start || lba>=start+count{return Err(Error::ReadOnly);}
        let result=self.write_inner(address,data,id.rca);
        if result.is_err(){self.state=State::Failed;self.writes=None;}result
    }
    /// Synchronous writes already wait for transfer completion and READY/TRAN.
    /// This ordered barrier rechecks card status; optional cache was excluded
    /// before any write permit. It is not a physical power-loss guarantee.
    pub fn flush(&mut self)->Result<()> {
        let State::Ready(id)=self.state else{return Err(Error::Failed)};
        let result=self.ready(id.rca,self.deadline(1_000));
        if result.is_err(){self.state=State::Failed;self.writes=None;}result
    }
    /// Successful PIO has no DMA backing. Recheck programming completion before
    /// disabling clocks/power; a failed barrier retains the owner.
    /// Failed commands retain their owner until separately reviewed reset.
    pub fn stop(&mut self) -> Result<()> {
        if !matches!(self.state, State::Ready(_)) { return Err(Error::Failed); }
        self.flush()?;
        if self.host.read32(reg::PRESENT) & 3 != 0 { self.state = State::Failed; return Err(Error::Failed); }
        self.host.write32(reg::SIGNAL_ENABLE, 0);
        self.host.write32(reg::STATUS_ENABLE, 0);
        self.host.write16(reg::CLOCK, 0);
        self.host.write8(reg::POWER, 0);
        self.state = State::Failed; // cannot submit again after stop
        Ok(())
    }
}

/// SCR structure/version/bus-width validity and absence of CMD48 extensions.
/// This is discovered on the card, not inferred from a product name.
pub fn no_extension_cache(scr:&[u8;8])->bool {
    let bits=u64::from_be_bytes(*scr);let version=(bits>>56)&15;
    let spec3=version==2 && bits&(1<<47)!=0;let raw_spec4=bits&(1<<42)!=0;
    bits>>60==0 && version<=2 && (bits>>48)&5==5
        && (!raw_spec4 || spec3) && bits&(1<<34)==0
}
pub mod o2;
pub mod block;
#[cfg(feature="native")]
pub mod service;

#[cfg(test)]
mod tests;
pub mod layout;
#[cfg(feature="native")]
pub mod native;
