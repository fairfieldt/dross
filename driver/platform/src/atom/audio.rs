//! Cedar/DCE4 finite stereo HDMI audio setup. Register facts follow AMD's
//! MIT-licensed Radeon evergreen_hdmi.c/evergreend.h/radeon_audio.c. No kernel
//! driver source is compiled here. The caller serializes display MMIO and stops
//! HDA before restoring this context or dropping shared PCI bridge ownership.
use super::{display::{Connector,Timing,integer_pixel_pll},execute::{Hardware,Plan},Image,invalid};
use crate::{Error,Result};
use alloc::vec::Vec;
const OFFSETS:[u32;6]=[0,0xc00,0x9800,0xa400,0xb000,0xbc00];
const INFO:u32=0x7044;
const PACKET:u32=0x712c;
const HOTPLUG:u32=0x5e78;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Status{pub hdmi:u32,pub afmt:u32,pub packet_control:u32,pub hotplug:u32}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Acr{pub n:u32,pub cts:u32}
fn gcd(mut a:u64,mut b:u64)->u64{while b!=0{let r=a%b;a=b;b=r;}a}
/// Exact HDMI clock-regeneration ratio: Fs=TMDS*N/(128*CTS).
pub fn acr(clock_khz:u32,rate:u32)->Result<Acr>{
    if !(25000..=165000).contains(&clock_khz) || !matches!(rate,32000|44100|48000){return Err(invalid("Cedar audio clock/rate"));}
    let numerator=128*rate as u64;let denominator=clock_khz as u64*1000;
    let divisor=gcd(numerator,denominator);let n=numerator/divisor;let cts=denominator/divisor;
    let multiple=(numerator/1000).div_ceil(n);let n=n*multiple;let cts=cts*multiple;
    if n==0 || n>0xfffff || cts==0 || cts>0xfffff{return Err(invalid("HDMI ACR field range"));}Ok(Acr{n:n as u32,cts:cts as u32})
}
fn read(hw:&mut impl Hardware,byte:u32)->Result<u32>{hw.read(byte/4)}
fn write(hw:&mut impl Hardware,byte:u32,value:u32)->Result<()>{hw.write(byte/4,value)}
fn update(hw:&mut impl Hardware,byte:u32,clear:u32,set:u32)->Result<()>{let old=read(hw,byte)?;write(hw,byte,(old&!clear)|set)}
fn sink_pcm48(bytes:&[u8])->Result<()> {
    if bytes.len()!=128 || bytes[0]!=2 || bytes[1]!=3 || bytes.iter().fold(0u8,|s,&v|s.wrapping_add(v))!=0{return Err(invalid("validated CTA revision3 required"));}
    let end=bytes[2]as usize;if end!=0 && !(4..=127).contains(&end){return Err(invalid("CTA data boundary"));}
    let mut supported=bytes[3]&0x40!=0;let mut at=4;
    while at<end {
        let h=bytes[at];at+=1;let n=(h&31)as usize;if at+n>end{return Err(invalid("CTA data block range"));}
        if h>>5==1 {
            if n%3!=0{return Err(invalid("CTA audio descriptors"));}
            for sad in bytes[at..at+n].chunks_exact(3){if sad[0]>>3&15==1 && sad[0]&7>=1 && sad[1]&4!=0 && sad[2]&1!=0{supported=true;}}
        }
        at+=n;
    }
    if !supported{return Err(Error::Unsupported("sink does not advertise stereo16 PCM48".into()));}Ok(())
}
fn avi(width:u16,height:u16)->[u32;4]{
    // RGB, full quantization, no CEA VIC for this PC timing. Picture aspect is
    // specified only when exact; bars and active-format flags remain absent.
    let mut frame=[0u8;14];
    frame[2]=if width as u32*3==height as u32*4{0x10}else if width as u32*9==height as u32*16{0x20}else{0};
    frame[3]=8;
    frame[0]=0u8.wrapping_sub(frame.iter().fold(0x82u8.wrapping_add(2).wrapping_add(13),|sum,&b|sum.wrapping_add(b)));
    [u32::from_le_bytes(frame[0..4].try_into().unwrap()),u32::from_le_bytes(frame[4..8].try_into().unwrap()),
        u32::from_le_bytes(frame[8..12].try_into().unwrap()),frame[12]as u32|(frame[13]as u32)<<8|2<<24]
}
#[derive(Clone)]
struct Mode{dig:u8,clock_khz:u32,width:u16,height:u16,params:[[u32;16];3]}
impl Mode{
    fn new(image:&Image<'_>,connector:&Connector,timing:Timing)->Result<Self>{
        if !connector.hdmi() || !(2500..=16500).contains(&timing.clock_10khz) || timing.width<64 || timing.width>1920 || timing.height<64 || timing.height>1200{return Err(invalid("Cedar HDMI timing"));}
        let transmitter=match connector.encoder&255{0x1e=>0,0x20=>1,0x21=>2,_=>return Err(invalid("Cedar UNIPHY encoder"))};
        let link=match connector.encoder>>8&7{1=>0,2=>1,_=>return Err(invalid("Cedar UNIPHY link"))};let dig=transmitter*2+link;
        let pll=integer_pixel_pll(image,timing.clock_10khz)?;
        let mut params=[[0;16];3];
        params[0][0]=(timing.clock_10khz as u32)<<16;
        params[0][1]=pll.feedback as u32|(pll.post as u32)<<16|(pll.reference as u32)<<24;
        params[0][2]=((connector.encoder as u32&255)<<8)|(2<<16);
        params[1][0]=([3,9,10,11,12,13][dig as usize]<<8)|(2<<16);
        params[2][0]=timing.clock_10khz as u32|((dig as u32)<<20)|(15<<24);
        params[2][1]=2|(4<<8)|(2<<16);
        let mode=Self{dig,clock_khz:timing.clock_10khz as u32*10,width:timing.width,height:timing.height,params};
        mode.plans(image)?;Ok(mode)
    }
    fn plans<'a>(&self,image:&'a Image<'a>)->Result<Vec<Plan<'a>>>{
        let mut plans=Vec::new();
        for(index,format,revision)in[(12,1,5),(42,1,2),(4,1,2)]{
            let command=image.command(index)?.ok_or_else(||invalid("HDMI mode command missing"))?;
            if(command.table.format,command.table.revision)!=(format,revision){return Err(invalid("HDMI mode command ABI"));}
            let plan=Plan::compile(image,index)?;plan.validate_parameters(16)?;plans.push(plan);
        }
        Ok(plans)
    }
    fn set(&self,image:&Image<'_>,hw:&mut impl Hardware,hdmi:bool)->Result<()>{
        let plans=self.plans(image)?;let mut params=self.params;
        let mode=if hdmi{3}else{2};
        params[0][2]=(params[0][2]&!0xff0000)|(mode<<16);
        params[1][0]=(params[1][0]&!0xff0000)|(mode<<16);
        params[2][1]=(params[2][1]&!255)|mode;
        for(plan,p)in plans.iter().zip(params.iter_mut()){plan.execute(hw,p)?;}Ok(())
    }
}
struct Afmt{offset:u32,saved:Vec<(u32,u32)>}
impl Afmt{
    fn capture(hw:&mut impl Hardware,mode:&Mode)->Result<Self>{
        let offset=*OFFSETS.get(mode.dig as usize).ok_or_else(||invalid("DCE4 AFMT index"))?;
        let mut registers=Vec::new();
        // Capture gates first so restoration installs payload/clocks before
        // enabling any previously active packet generator.
        registers.extend_from_slice(&[INFO+offset,PACKET+offset,HOTPLUG,0x7058+offset]);
        registers.extend_from_slice(&[0x5ac,0x5b0,0x5b4,0x5bc,0x5f78,0x5fe8]);
        for reg in (0x5f84..=0x5fb8).step_by(4){registers.push(reg);}
        for reg in [0x7030,0x7038,0x703c,0x7040,0x7048,0x705c,0x7084,0x7088,0x708c,0x7090,
            0x70dc,0x70e0,0x70e4,0x70e8,0x70ec,0x70f0,0x70fc,0x7100,0x7104,0x7108,0x7120,0x7134]{registers.push(reg+offset);}
        let mut saved=Vec::new();saved.try_reserve_exact(registers.len()).map_err(|_|Error::Exhausted("AFMT snapshot".into()))?;
        for reg in registers{saved.push((reg,read(hw,reg)?));}Ok(Self{offset,saved})
    }
    fn program(&self,hw:&mut impl Hardware,mode:&Mode,cta:&[u8;128])->Result<()>{
        let o=self.offset;
        update(hw,0x7058+o,0,1)?;
        update(hw,PACKET+o,1,0)?;write(hw,INFO+o,0)?;
        let ratio=mode.clock_khz/24000;
        let(phase,ratio)=if ratio>=8{(192000,3)}else if ratio>=4{(96000,2)}else if ratio>=2{(48000,1)}else{(24000,0)};
        update(hw,0x5bc,15,ratio)?;write(hw,0x5ac,0)?;write(hw,0x5b0,phase)?;write(hw,0x5b4,mode.clock_khz)?;
        for(rate,base)in[(32000,0x70dc),(44100,0x70e4),(48000,0x70ec)]{let a=acr(mode.clock_khz,rate)?;write(hw,base+o,a.cts<<12)?;write(hw,base+4+o,a.n)?;}
        write(hw,0x703c+o,1<<8|1<<12)?;
        write(hw,0x7040+o,1|1<<4|1<<5)?;
        update(hw,0x7030+o,1<<24|3<<28,0)?;
        // 16-bit PCM,48kHz, left/right channel numbers1/2. Use the explicit
        // AFMT channel-status registers rather than inherited firmware values.
        write(hw,0x7104+o,1<<20|2<<24)?;write(hw,0x7108+o,2<<20|0xd2)?;write(hw,0x7120+o,0x876543)?;
        write(hw,0x705c+o,1<<4|3<<8)?;write(hw,0x7038+o,1<<4|3<<16)?;
        let frames=avi(mode.width,mode.height);for(i,value)in frames.into_iter().enumerate(){write(hw,0x7084+o+i as u32*4,value)?;}
        update(hw,0x7048+o,0x3f3f,2|2<<8)?;
        // Audio InfoFrame: checksum70, CC=1(two channels), all remaining fields
        // refer to the stream header; channel allocation0 is stereo FL/FR.
        write(hw,0x70fc+o,0x170)?;write(hw,0x7100+o,0)?;write(hw,0x7134+o,1<<6|1<<7)?;
        update(hw,0x5f78,1<<17|0x7f,1<<16|5)?;
        for reg in (0x5f84..=0x5fb8).step_by(4){write(hw,reg,0)?;}
        // A Basic Audio flag guarantees32/44.1/48kHz16-bit stereo. Otherwise
        // advertise just the verified48kHz profile used by this finite stream.
        let rates=if cta[3]&0x40!=0{7}else{4};write(hw,0x5f84,1|rates<<8|1<<16|rates<<24)?;
        write(hw,0x5fe8,0xffff)?;update(hw,HOTPLUG,0,1<<31|1<<24)?;
        // This finite backend polls HDA and has no GPU IH consumer. Linux
        // evergreen_irq_set enables these bits only for registered IRQ users.
        update(hw,PACKET+o,1<<12|1<<24|1<<27|1<<28,1<<11|1<<26|1)?;
        write(hw,INFO+o,0x33)?;update(hw,0x7058+o,1,0)?;
        if read(hw,PACKET+o)?&1==0 || read(hw,INFO+o)?&0x33!=0x33 || read(hw,HOTPLUG)?&(1<<31|1<<24)!=(1<<31|1<<24){return Err(invalid("AFMT enable readback"));}Ok(())
    }
    fn quiesce(&self,hw:&mut impl Hardware)->Result<()>{
        let mut error=None;
        if let Err(e)=update(hw,PACKET+self.offset,1|1<<27|1<<28,0){error=Some(e);}
        if let Err(e)=write(hw,INFO+self.offset,0){if error.is_none(){error=Some(e);}}
        match error{Some(e)=>Err(e),None=>Ok(())}
    }
    fn restore(&self,hw:&mut impl Hardware)->Result<()>{
        let mut error=self.quiesce(hw).err();
        for &(reg,value)in self.saved.iter().rev(){if let Err(e)=write(hw,reg,value){if error.is_none(){error=Some(e);}}}
        match error{Some(e)=>Err(e),None=>Ok(())}
    }
}
pub struct HdmiAudio{rom:Vec<u8>,vendor:u16,device:u16,mode:Mode,cta:[u8;128],afmt:Option<Afmt>,mode_active:bool}
impl HdmiAudio{
    /// Construct/preflight only. Caller supplies the validated active Cedar
    /// CRTC0 connector/timing and serializes its display register authority.
    pub fn new(rom:&[u8],vendor:u16,device:u16,connector:&Connector,timing:Timing,cta:&[u8])->Result<Self>{
        if (vendor,device)!=(0x1002,0x68f9){return Err(invalid("Cedar HDMI identity"));}sink_pcm48(cta)?;
        let image=Image::parse(rom,vendor,device)?;let mode=Mode::new(&image,connector,timing)?;
        let length=rom[2]as usize*512;
        let mut owned=Vec::new();owned.try_reserve_exact(length).map_err(|_|Error::Exhausted("HDMI ROM snapshot".into()))?;owned.extend_from_slice(&rom[..length]);
        Ok(Self{rom:owned,vendor,device,mode,cta:cta.try_into().unwrap(),afmt:None,mode_active:false})
    }
    pub fn cta(&self)->[u8;128]{self.cta}
    pub fn dig(&self)->u8{self.mode.dig}
    pub fn clock_khz(&self)->u32{self.mode.clock_khz}
    pub fn active(&self)->bool{self.afmt.is_some() || self.mode_active}
    /// A failure retains rollback state. Stop HDA and prove its BME off before
    /// calling stop; retrying start is rejected until cleanup succeeds.
    pub fn start(&mut self,hw:&mut impl Hardware)->Result<()>{
        if self.active(){return Err(invalid("HDMI audio already active"));}
        self.afmt=Some(Afmt::capture(hw,&self.mode)?);self.mode_active=true;
        let result=(||{self.afmt.as_ref().unwrap().quiesce(hw)?;let image=Image::parse(&self.rom,self.vendor,self.device)?;self.mode.set(&image,hw,true)?;self.afmt.as_ref().unwrap().program(hw,&self.mode,&self.cta)})();
        // HDA may still own live CORB/RIRB DMA here. Gate GPU packets only;
        // the caller must stop HDA and prove BME off before restoring mode.
        // Keep the complete snapshot even when this gating attempt fails.
        if let Err(e)=result{self.afmt.as_ref().unwrap().quiesce(hw)?;return Err(e);}Ok(())
    }
    /// Call after HDA RUN is stopped and its device BME is disabled. Every
    /// snapshot restore is attempted even when one register operation fails.
    pub fn stop(&mut self,hw:&mut impl Hardware)->Result<()>{
        let mut result=Ok(());
        // Gate packets before changing encoder/PLL mode. ATOM restoration may
        // itself write HDMI registers, so the saved MMIO image must be last.
        if let Some(afmt)=&self.afmt{if let Err(e)=afmt.quiesce(hw){result=Err(e);}}
        if self.mode_active{
            let restored=(||{let image=Image::parse(&self.rom,self.vendor,self.device)?;self.mode.set(&image,hw,false)})();
            if let Err(e)=restored{if result.is_ok(){result=Err(e);}}
        }
        if let Some(afmt)=&self.afmt{if let Err(e)=afmt.restore(hw){if result.is_ok(){result=Err(e);}}}
        // Treat mode and MMIO as one rollback transaction. A partial failure
        // retains both for a complete retry, including the final saved gates.
        if result.is_ok(){self.afmt=None;self.mode_active=false;}
        result
    }
    pub fn status(&self,hw:&mut impl Hardware)->Result<Status>{
        let o=OFFSETS[self.mode.dig as usize];Ok(Status{hdmi:read(hw,0x7034+o)?,afmt:read(hw,0x7128+o)?,packet_control:read(hw,PACKET+o)?,hotplug:read(hw,HOTPLUG)?})
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    use alloc::collections::BTreeMap;
    struct Mock{regs:BTreeMap<u32,u32>,writes:Vec<(u32,u32)>,fail:Option<u32>}
    impl Hardware for Mock{
        fn read(&mut self,r:u32)->Result<u32>{Ok(*self.regs.get(&(r*4)).unwrap_or(&0))}
        fn write(&mut self,r:u32,v:u32)->Result<()>{let r=r*4;self.writes.push((r,v));if self.fail==Some(r){self.fail=None;return Err(invalid("test MMIO failure"));}self.regs.insert(r,v);Ok(())}
        fn now_ns(&mut self)->u64{0}
        fn delay_us(&mut self,_:u32)->Result<()>{Ok(())}
    }
    fn mock()->Mock{Mock{regs:[(0x5ac,0x1234),(HOTPLUG,0x123),(0x11444,0)].into_iter().collect(),writes:Vec::new(),fail:None}}
    fn mode()->Mode{Mode{dig:3,clock_khz:162000,width:1600,height:1200,params:[[0;16];3]}}
    fn cta()->[u8;128]{let mut c=[0;128];c[..10].copy_from_slice(&[2,3,10,0x40,0x65,3,0x0c,0,0,0]);c[127]=0x3d;c}
    #[test]fn measured_cta_basic_audio_without_sads_is_a_valid_pcm_sink(){assert!(sink_pcm48(&cta()).is_ok());let mut c=cta();c[3]=0;c[127]=0x7d;assert!(sink_pcm48(&c).is_err());}
    #[test]fn exact_acr_and_dto_ratios_cover_the_live_162mhz_mode(){
        assert_eq!(acr(162000,48000).unwrap(),Acr{n:6144,cts:162000});
        for rate in [32000,44100,48000]{let a=acr(162000,rate).unwrap();assert_eq!(162000000u64*a.n as u64,128*rate as u64*a.cts as u64);}
        assert!(acr(0,48000).is_err());assert!(acr(162000,96000).is_err());
    }
    #[test]fn avi_and_audio_infoframe_checksums_are_valid(){
        let words=avi(1600,1200);let bytes:Vec<_>=words.into_iter().flat_map(u32::to_le_bytes).collect();
        assert_eq!(bytes[..14].iter().fold(0x91u8,|s,&v|s.wrapping_add(v)),0);assert_eq!(bytes[15],2);
        assert_eq!(0x84u8.wrapping_add(1).wrapping_add(10).wrapping_add(0x70).wrapping_add(1),0);
    }
    #[test]fn dig3_programs_its_own_afmt_and_all_snapshot_registers_restore(){
        let mut hw=mock();let state=Afmt::capture(&mut hw,&mode()).unwrap();let saved=state.saved.clone();
        state.program(&mut hw,&mode(),&cta()).unwrap();
        assert_eq!(hw.regs[&0x11444],0x33);assert_eq!(hw.regs[&0x1152c]&1,1);assert_eq!(hw.regs[&0x5f84],0x07010701);
        assert_eq!(hw.regs[&0x5b0],96000);assert_eq!(hw.regs[&0x5b4],162000);assert_eq!(hw.regs[&0x5bc]&15,2);
        assert_eq!(hw.regs[&0x114ec],162000<<12);assert_eq!(hw.regs[&0x114f0],6144);
        assert!(!hw.writes.iter().any(|&(r,_)|r==0x7044 || r==0x712c));
        state.restore(&mut hw).unwrap();for(r,v)in saved{assert_eq!(hw.regs[&r],v,"register {r:x}");}
    }
    #[test]fn failed_restore_still_attempts_every_snapshot_entry(){
        let mut hw=mock();let state=Afmt::capture(&mut hw,&mode()).unwrap();state.program(&mut hw,&mode(),&cta()).unwrap();
        hw.fail=Some(0x5b4);let before=hw.writes.len();assert!(state.restore(&mut hw).is_err());
        assert_eq!(hw.writes.len()-before,state.saved.len()+2);
        state.restore(&mut hw).unwrap();for&(r,v)in &state.saved{assert_eq!(hw.regs[&r],v);}
    }
    fn rollback_rom()->Vec<u8>{
        let mut rom=super::super::tests::fixture();
        fn put(rom:&mut[u8],at:usize,value:u16){rom[at..at+2].copy_from_slice(&value.to_le_bytes());}
        put(&mut rom,0x11e,0x500);put(&mut rom,0x500,4+43*2);
        // A valid synthetic mode graph deliberately writes an AFMT register
        // at the end. This checks coupled rollback, not this card's bytecode.
        for(index,table,revision,register,value)in[
            (12,0x600,5,0x8800u32,12u32),
            (42,0x640,2,0x8804,42),
            (4,0x680,2,INFO+0xa400,0xbaad0004),
        ]{
            let mut code=alloc::vec![1,5];code.extend(((register/4) as u16).to_le_bytes());
            code.extend(value.to_le_bytes());code.push(91);
            put(&mut rom,0x504+index*2,table as u16);
            put(&mut rom,table,(6+code.len())as u16);rom[table+2]=1;rom[table+3]=revision;
            rom[table+6..table+6+code.len()].copy_from_slice(&code);
        }
        super::super::tests::sum(&mut rom);rom
    }
    fn pending_audio(hw:&mut Mock)->HdmiAudio{
        let mode=mode();let afmt=Afmt::capture(hw,&mode).unwrap();
        afmt.program(hw,&mode,&cta()).unwrap();
        HdmiAudio{rom:rollback_rom(),vendor:0x1002,device:0x68f9,mode,cta:cta(),afmt:Some(afmt),mode_active:true}
    }
    #[test]fn final_snapshot_follows_all_dvi_atom_commands(){
        let mut hw=mock();let mut audio=pending_audio(&mut hw);
        let saved=audio.afmt.as_ref().unwrap().saved.clone();
        audio.stop(&mut hw).unwrap();assert!(!audio.active());
        let mode_write=hw.writes.iter().rposition(|&(r,v)|r==INFO+0xa400&&v==0xbaad0004).unwrap();
        let final_write=hw.writes.iter().rposition(|&(r,v)|r==INFO+0xa400&&v==0).unwrap();
        assert!(mode_write<final_write);
        for(r,v)in saved{assert_eq!(hw.regs[&r],v,"register {r:x}");}
    }
    #[test]fn failed_dvi_keeps_complete_snapshot_and_retry_restores_everything(){
        let mut hw=mock();let mut audio=pending_audio(&mut hw);
        let saved=audio.afmt.as_ref().unwrap().saved.clone();hw.fail=Some(0x8804);
        assert!(audio.stop(&mut hw).is_err());assert!(audio.mode_active&&audio.afmt.is_some());
        for&(r,v)in &saved{assert_eq!(hw.regs[&r],v,"register {r:x}");}
        audio.stop(&mut hw).unwrap();assert!(!audio.active());
        for(r,v)in saved{assert_eq!(hw.regs[&r],v,"register {r:x}");}
    }
    #[test]fn failed_snapshot_keeps_mode_and_snapshot_for_complete_retry(){
        let mut hw=mock();let mut audio=pending_audio(&mut hw);
        let saved=audio.afmt.as_ref().unwrap().saved.clone();hw.fail=Some(0x5b4);
        assert!(audio.stop(&mut hw).is_err());assert!(audio.mode_active&&audio.afmt.is_some());
        audio.stop(&mut hw).unwrap();assert!(!audio.active());
        assert_eq!(hw.writes.iter().filter(|&&(r,_)|r==0x8800).count(),2);
        for(r,v)in saved{assert_eq!(hw.regs[&r],v,"register {r:x}");}
    }
    #[test]fn finite_polled_audio_disables_gpu_afmt_interrupts_and_restores_them(){
        let mut hw=mock();let packet=PACKET+0xa400;
        hw.regs.insert(packet,1<<27|1<<28);let afmt=Afmt::capture(&mut hw,&mode()).unwrap();
        afmt.program(&mut hw,&mode(),&cta()).unwrap();assert_eq!(hw.regs[&packet]&(1<<27|1<<28),0);
        afmt.restore(&mut hw).unwrap();assert_eq!(hw.regs[&packet]&(1<<27|1<<28),1<<27|1<<28);
    }
    #[test]fn rejects_non_cedar_before_parsing_rom_or_programming_io(){
        let connector=Connector{object:0x310c,device:8,encoder:0x2220,i2c:None,hpd:None};
        let timing=Timing{clock_10khz:16200,width:1600,height:1200,hblank:560,vblank:50,hfront:64,hsync:192,vfront:1,vsync:3,negative_hsync:false,negative_vsync:false};
        assert!(matches!(HdmiAudio::new(&[],0x1002,0x679a,&connector,timing,&cta()),Err(Error::Invalid(reason)) if reason=="Cedar HDMI identity"));
    }

    #[test]fn failed_start_gates_packets_without_restoring_dvi_before_hda_stop(){
        let mut hw=mock();let mut audio=HdmiAudio{rom:rollback_rom(),vendor:0x1002,device:0x68f9,mode:mode(),cta:cta(),afmt:None,mode_active:false};
        hw.fail=Some(0x5b4);assert!(audio.start(&mut hw).is_err());
        assert!(audio.mode_active&&audio.afmt.is_some());
        assert_eq!(hw.writes.iter().filter(|&&(r,_)|r==0x8800).count(),1,"setup failure must not run DVI rollback while HDA may be active");
        assert_eq!(hw.regs[&(PACKET+0xa400)]&(1|1<<27|1<<28),0);
        assert_eq!(hw.regs[&(INFO+0xa400)],0);
        // The owner has now stopped HDA RUN and disabled HDA device BME.
        let saved=audio.afmt.as_ref().unwrap().saved.clone();audio.stop(&mut hw).unwrap();
        assert!(!audio.active());for(r,v)in saved{assert_eq!(hw.regs[&r],v,"register {r:x}");}
    }

}
