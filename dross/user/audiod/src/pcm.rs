//! Finite HDA PCM layout shared by analogue and HDMI hosts. Output BCIS proves
//! FIFO fetch, so completion requires LPIB past the clip plus a silent drain.
use alloc::vec::Vec;
pub const SAMPLE_BYTES:usize=(crate::MAX_FRAMES*crate::FRAME_BYTES)as usize;
pub const SILENCE_BYTES:usize=SAMPLE_BYTES;
pub const DRAIN_BYTES:usize=19_200;
pub const FORMAT:u16=0x11;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Descriptor{pub address:u64,pub bytes:u32,pub interrupt:bool}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Layout{pub descriptors:[Descriptor;3],pub cycle_bytes:u32,pub drain_end:u32}
pub fn layout(samples:u64,frames:u32)->Option<Layout>{
    if frames==0 || frames>crate::MAX_FRAMES{return None;}
    samples.checked_add((SAMPLE_BYTES+SILENCE_BYTES)as u64)?;
    let length=frames.checked_mul(crate::FRAME_BYTES)?;
    let silence=samples+SAMPLE_BYTES as u64;
    Some(Layout{descriptors:[Descriptor{address:samples,bytes:length,interrupt:true},
        Descriptor{address:silence,bytes:DRAIN_BYTES as u32,interrupt:true},
        Descriptor{address:silence+DRAIN_BYTES as u64,bytes:(SILENCE_BYTES-DRAIN_BYTES)as u32,interrupt:false}],
        cycle_bytes:length+SILENCE_BYTES as u32,drain_end:length+DRAIN_BYTES as u32})
}
/// A bounded low-amplitude two-channel test signal, for native capture acceptance. Generating samples never enables or claims an output.
pub fn tone(frames:u32)->Option<Vec<u8>>{
    if frames==0 || frames>crate::MAX_FRAMES{return None;}
    const SINE:[i16;32]=[0,293,574,833,1061,1247,1386,1471,1500,1471,1386,1247,1061,833,574,293,0,-293,-574,-833,-1061,-1247,-1386,-1471,-1500,-1471,-1386,-1247,-1061,-833,-574,-293];
    let mut data=Vec::new();data.try_reserve_exact(frames as usize*4).ok()?;
    let(mut left,mut right)=(0u32,0u32);
    for frame in 0..frames{
        // At most256/32768(-42dBFS), with10ms fades. One explicit acceptance
        // boot calls this once for12000frames; no playback loop is installed.
        let fade=frame.min(frames-1-frame).min(480)as i32;
        let scale=|sample:i16|((sample as i32*256*fade)/(1500*480))as i16;
        data.extend_from_slice(&scale(SINE[(left>>27)as usize]).to_le_bytes());
        data.extend_from_slice(&scale(SINE[(right>>27)as usize]).to_le_bytes());
        left=left.wrapping_add(((440u64<<32)/48_000)as u32);right=right.wrapping_add(((660u64<<32)/48_000)as u32);
    }
    Some(data)
}
/// A sample-exact capture check at peak 128/32768: the right channel counts
/// frames modulo 256 and the left is a 16-bit LFSR's low byte, so any lost,
/// repeated or altered frame is locatable. results/rv64-audio-20261106/audit.py
pub fn audit(frames:u32)->Option<Vec<u8>>{
    if frames==0 || frames>crate::MAX_FRAMES{return None;}
    let mut data=Vec::new();data.try_reserve_exact(frames as usize*4).ok()?;
    let mut lfsr=0xace1u16;
    for frame in 0..frames{
        lfsr=(lfsr>>1)^(if lfsr&1!=0{0xb400}else{0});
        data.extend_from_slice(&((lfsr as u8 as i8) as i16).to_le_bytes());
        data.extend_from_slice(&(((frame&255)as i16)-128).to_le_bytes());
    }
    Some(data)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn audit_signal_is_bounded_and_locates_frames(){
        let b=audit(1024).unwrap();assert_eq!(b.len(),4096);
        for sample in b.chunks_exact(2){assert!(i16::from_le_bytes(sample.try_into().unwrap()).unsigned_abs()<=128);}
        assert_eq!(i16::from_le_bytes([b[2],b[3]]),-128);assert_eq!(i16::from_le_bytes([b[1022],b[1023]]),127);
        assert_ne!(b[..4],b[1024..1028]);assert!(audit(0).is_none());assert!(audit(48001).is_none());
    }
    #[test]fn finite_layout_has_a_silent_drain_and_uninterrupted_guard(){
        let l=layout(0x100000,12000).unwrap();assert_eq!(l.cycle_bytes,240000);assert_eq!(l.drain_end,67200);
        assert_eq!(l.descriptors[1].address,0x100000+192000);assert_eq!(l.descriptors[2].bytes,172800);
        assert!(!l.descriptors[2].interrupt);assert_eq!(l.descriptors.iter().map(|d|d.bytes).sum::<u32>(),l.cycle_bytes);
    }
    #[test]fn no_invalid_size_or_address_can_describe_dma(){
        assert!(layout(0x100000,0).is_none());assert!(layout(0x100000,48001).is_none());assert!(layout(u64::MAX-4096,12000).is_none());
    }
    #[test]fn tone_is_bounded_stereo16_with_low_amplitude(){
        let b=tone(12000).unwrap();assert_eq!(b.len(),48000);
        for sample in b.chunks_exact(2){assert!(i16::from_le_bytes(sample.try_into().unwrap()).unsigned_abs()<=256);}
        assert_eq!(&b[..4],&[0;4]);assert_eq!(&b[b.len()-4..],&[0;4]);
        assert!(tone(48001).is_none());assert!(tone(0).is_none());
    }
}
