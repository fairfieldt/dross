//! Strict first-qualification policy for the observed Deck Seabird1/new SH64G.
//! Sequence reviewed against Linuxv6.12 sdhci-pci-o2micro.c. Reference and scope:
//! results/continuing-work-20261107/deck-sd/O2-SOURCE-REVIEW.md.
//! No vendor PCI writes: only an already-compatible200MHz/OPE configuration
//! may proceed. The only vendor MMIO transition is bounded PLL reset/force.
use crate::{Error, Host, Identity, Result, reg};
pub const CID:[u8;16]=[3,0x53,0x44,0x53,0x48,0x36,0x34,0x47,0x80,0xee,0x72,0x9b,0x5e,1,0x85,0];
pub const CSD:[u8;16]=[0x40,0x0e,0,0x32,0xdb,0x79,0,1,0xdb,0xd3,0x7f,0x80,0x0a,0x40,0x40,0];
pub const BLOCKS:u64=124_735_488;
pub const LBAS:[u64;5]=[0,1,2048,BLOCKS/2,BLOCKS-1];
pub const PLL:usize=0x1cc;
pub fn controller(bdf:u16,vendor:u16,device:u16,class:u32,revision:u8,subsystem:u32,bars:&[(u64,u64,u32);6])->bool {
    bdf==0x0200 && vendor==0x1217 && device==0x8621 && class==0x080501 && revision==1 && subsystem==0x17761e44
        && bars[0]==(0x80501000,0x1000,0) && bars[1]==(0x80500000,0x800,0)
        && bars[2..].iter().all(|b|b.1==0)
}
pub fn clock_configuration(pll:u32,source:u32,caps:u32,version:u16)->bool {
    // Linux58aeb562 switches back to OPE by clearing DLL-select only, leaving
    // its fixed phase9 behind. Accept that exact inherited state and zero;
    // other phases and every DLL-selected state remain unsupported.
    // Primary source and raw hardware: results/deck-sd-clock-20261108/CLOCK-REVIEW.md.
    let mode=source&((1<<16)|(15<<20));
    pll>>16==0x2510 && matches!(mode,0|0x0090_0000)
        && (caps>>8)&255==200 && caps&(1<<24)!=0 && version as u8==3
}
pub fn card(id:&Identity)->bool {id.cid==CID && id.csd==CSD && id.blocks==BLOCKS && id.block_addressed}
/// Reproduce only the standard Seabird internal PLL/card-detect sequence.
/// No tuning, DLL selection, preset use,1.8V/UHS, ADMA or media write.
pub fn prepare_clock(h:&mut impl Host)->Result<()> {
    let old=h.read32(PLL);
    if old==u32::MAX || old&((1<<12)|(1<<18))!=0{return Err(Error::Unsupported);}
    h.write32(PLL,old|(1<<12));
    // At least1us; this interface deliberately rounds up to1ms.
    let until=h.now_ms().saturating_add(1);
    while h.now_ms()<until{h.pause();}
    h.write32(PLL,old&!(1<<12));
    h.write32(PLL,(old&!(1<<12))|(1<<18));
    let result=(||{
        let until=h.now_ms().saturating_add(20);
        while h.read32(PLL)&(1<<14)==0 {
            if h.now_ms()>=until{return Err(Error::Timeout);}
            h.pause();
        }
        let until=h.now_ms().saturating_add(50);
        loop {
            let state=h.read32(reg::PRESENT);
            if state==u32::MAX{return Err(Error::Unsupported);}
            if (state>>16)&1==(state>>18)&1 {
                return if state&reg::CARD!=0{Ok(())}else{Err(Error::NoCard)};
            }
            if h.now_ms()>=until{return Err(Error::Timeout);}
            h.pause();
        }
    })();
    // Force-active must be cleared on success and all bounded failures.
    let now=h.read32(PLL);
    if now==u32::MAX{return Err(Error::Unsupported);}
    h.write32(PLL,now&!(1<<18));
    result
}
