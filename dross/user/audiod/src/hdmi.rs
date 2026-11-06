//! Read-only HDA digital topology and sink capability parsing. Enumeration does
//! not enable a pin, converter, stream or display audio packet generator.
use alloc::vec::Vec;
pub trait CodecIo { type Error; fn verb(&mut self,node:u8,verb:u16,payload:u16)->Result<u32,Self::Error>; }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Error<E> { Transport(E), Malformed, NoAudioGroup }
#[derive(Clone,Debug)]
pub struct Widget { pub node:u8,pub caps:u32,pub pcm:u32,pub formats:u32,pub pin_caps:u32,pub config:u32,pub sense:u32,pub ati_speakers:Option<u32>,pub connections:Vec<u8> }
impl Widget {
    pub fn kind(&self)->u32 {self.caps>>20&15}
    pub fn digital(&self)->bool {self.caps&(1<<9)!=0}
    pub fn pcm48_stereo16(&self)->bool {self.kind()==0 && self.digital() && self.caps&1!=0 && self.pcm&(1<<6)!=0 && self.pcm&(1<<17)!=0 && self.formats&1!=0}
}
#[derive(Clone,Debug)]
pub struct Group {pub node:u8,pub subsystem:u32,pub pcm:u32,pub formats:u32,pub widgets:Vec<Widget>}
#[derive(Clone,Debug)]
pub struct Report {pub vendor:u32,pub revision:u32,pub groups:Vec<Group>}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Route {pub pin:u8,pub converter:u8,pub path:Vec<u8>}
fn nodes<E>(raw:u32)->Result<core::ops::Range<u16>,Error<E>> {
    if raw&0xff00_ff00!=0 {return Err(Error::Malformed);}
    let start=(raw>>16&255)as u16;let end=start+(raw&255)as u16;
    if end>256 {return Err(Error::Malformed);} Ok(start..end)
}
fn call<I:CodecIo>(io:&mut I,node:u8,verb:u16,payload:u16)->Result<u32,Error<I::Error>> {io.verb(node,verb,payload).map_err(Error::Transport)}
fn parameter<I:CodecIo>(io:&mut I,node:u8,p:u16)->Result<u32,Error<I::Error>> {call(io,node,0xf00,p)}
pub fn enumerate<I:CodecIo>(io:&mut I)->Result<Report,Error<I::Error>> {
    let vendor=parameter(io,0,0)?;let revision=parameter(io,0,2)?;
    let mut report=Report{vendor,revision,groups:Vec::new()};
    for node in nodes(parameter(io,0,4)?)? {
        let node=node as u8;if parameter(io,node,5)?&255!=1 {continue;}
        let pcm=parameter(io,node,0x0a)?;let formats=parameter(io,node,0x0b)?;
        let subsystem=call(io,node,0xf20,0)?;
        let mut group=Group{node,subsystem,pcm,formats,widgets:Vec::new()};
        for n in nodes(parameter(io,node,4)?)? {
            let n=n as u8;let caps=parameter(io,n,9)?;let kind=caps>>20&15;
            let (widget_pcm,widget_formats)=if kind==0 && caps&16!=0 {(parameter(io,n,0x0a)?,parameter(io,n,0x0b)?)}else{(pcm,formats)};
            let (pin_caps,config,sense,ati_speakers)=if kind==4 {
                let p=parameter(io,n,0x0c)?;let config=call(io,n,0xf1c,0)?;
                let digital=caps&(1<<9)!=0 && p&(1<<7|1<<24)!=0;
                let sense=if p&4!=0 || digital {call(io,n,0xf09,0)?}else{0};
                // Older ATI codecs have vendor sink descriptors, not standard
                // ELD. Read the allocation without changing its selector.
                let allocation=if digital && vendor>>16==0x1002 {Some(call(io,n,0xf70,0)?)}else{None};
                (p,config,sense,allocation)
            }else{(0,0,0,None)};
            let mut connections=Vec::new();
            if caps&(1<<8)!=0 {
                let count=parameter(io,n,0x0e)?;
                if count&!255!=0 {return Err(Error::Malformed);}
                let long=count&128!=0;let count=(count&127)as usize;let per=if long{2}else{4};
                let mut raw=Vec::new();
                for at in (0..count).step_by(per) {
                    let value=call(io,n,0xf02,at as u16)?;
                    for j in 0..per.min(count-at) {raw.push(((value>>(j*if long{16}else{8}))&if long{65535}else{255})as u16);}
                }
                connections=crate::connections(&raw,long).ok_or(Error::Malformed)?;
            }
            group.widgets.push(Widget{node:n,caps,pcm:widget_pcm,formats:widget_formats,pin_caps,config,sense,ati_speakers,connections});
        }
        report.groups.push(group);
    }
    if report.groups.is_empty(){return Err(Error::NoAudioGroup);}Ok(report)
}
impl Group {
    pub fn pcm_routes(&self)->Vec<Route> {
        let mut routes=Vec::new();
        for w in &self.widgets {
            if w.kind()!=4 || !w.digital() || w.pin_caps&16==0 || w.pin_caps&(1<<7|1<<24)==0 {continue;}
            let mut path=Vec::new();
            if let Some(converter)=self.route(w.node,&mut path){routes.push(Route{pin:w.node,converter,path});}
        }
        routes
    }
    fn route(&self,node:u8,path:&mut Vec<u8>)->Option<u8> {
        if path.len()>=16 || path.contains(&node){return None;}
        let w=self.widgets.iter().find(|w|w.node==node)?;
        path.push(node);
        if w.pcm48_stereo16(){return Some(node);}
        for &next in &w.connections {if let Some(c)=self.route(next,path){return Some(c);}}
        path.pop();None
    }
}

/// CTA audio support from one complete 128-byte EDID extension. A missing CTA
/// block or zero audio descriptors is distinct from unavailable/unread EDID.
#[derive(Clone,Copy,Debug,Default,Eq,PartialEq)]
pub struct Sink {pub basic_audio:bool,pub pcm48_stereo16:bool,pub audio_descriptors:u8,pub speakers:u8}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum EdidError {Length,Checksum,NotCta,Revision,Bounds}
pub fn cta(bytes:&[u8])->Result<Sink,EdidError> {
    if bytes.len()!=128{return Err(EdidError::Length);}
    if bytes.iter().fold(0u8,|sum,&b|sum.wrapping_add(b))!=0{return Err(EdidError::Checksum);}
    if bytes[0]!=2{return Err(EdidError::NotCta);}
    if bytes[1]!=3{return Err(EdidError::Revision);}
    let end=bytes[2]as usize;
    if end!=0 && !(4..=127).contains(&end){return Err(EdidError::Bounds);}
    let mut sink=Sink{basic_audio:bytes[3]&0x40!=0,..Sink::default()};
    // CTA Basic Audio guarantees two-channel16-bit LPCM at32/44.1/48kHz.
    sink.pcm48_stereo16=sink.basic_audio;
    let mut at=4;
    while at<end {
        let header=bytes[at];at+=1;let len=(header&31)as usize;
        if at+len>end{return Err(EdidError::Bounds);}
        match header>>5 {
            1=>{
                if len%3!=0{return Err(EdidError::Bounds);}
                for sad in bytes[at..at+len].chunks_exact(3){
                    sink.audio_descriptors=sink.audio_descriptors.checked_add(1).ok_or(EdidError::Bounds)?;
                    if sad[0]>>3&15==1 && sad[0]&7>=1 && sad[1]&4!=0 && sad[2]&1!=0 {sink.pcm48_stereo16=true;}
                }
            },
            4 if len>=1=>sink.speakers=bytes[at],
            _=>{},
        }
        at+=len;
    }
    Ok(sink)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::BTreeMap;
    struct Mock {values:BTreeMap<(u8,u16,u16),u32>,writes:usize}
    impl CodecIo for Mock {type Error=();fn verb(&mut self,n:u8,v:u16,p:u16)->Result<u32,()> {if v<0xf00{self.writes+=1;}self.values.get(&(n,v,p)).copied().ok_or(())}}
    fn topology()->Mock {
        let values=[((0,0xf00,0),0x1002aa01),((0,0xf00,2),0x100100),((0,0xf00,4),0x10001),
            ((1,0xf00,5),1),((1,0xf00,0x0a),1<<6|1<<17),((1,0xf00,0x0b),1),((1,0xf20,0),0x10020000),((1,0xf00,4),0x20002),
            ((2,0xf00,9),1<<9|1),((3,0xf00,9),4<<20|1<<9|1<<8),((3,0xf00,0x0c),1<<7|16|4),((3,0xf1c,0),0x18560010),
            ((3,0xf09,0),0x80000000),((3,0xf70,0),0),((3,0xf00,0x0e),1),((3,0xf02,0),2)];
        Mock{values:values.into_iter().collect(),writes:0}
    }
    #[test]
    fn ati_read_only_discovery_inherits_group_pcm_and_does_not_invent_eld(){
        let mut io=topology();let r=enumerate(&mut io).unwrap();assert_eq!(r.vendor,0x1002aa01);assert_eq!(io.writes,0);
        let routes=r.groups[0].pcm_routes();assert_eq!(routes,[Route{pin:3,converter:2,path:std::vec![3,2]}]);
        assert_eq!(r.groups[0].widgets[1].ati_speakers,Some(0));
    }
    #[test]
    fn invalid_node_ranges_and_cyclic_routes_are_bounded(){
        let mut io=topology();io.values.insert((1,0xf00,4),0xff0002);assert!(matches!(enumerate(&mut io),Err(Error::Malformed)));
        let mut io=topology();io.values.insert((3,0xf02,0),3);let r=enumerate(&mut io).unwrap();assert!(r.groups[0].pcm_routes().is_empty());
    }
    fn extension(data:&[u8],basic:bool)->[u8;128]{
        let mut b=[0;128];b[0]=2;b[1]=3;b[2]=(4+data.len())as u8;b[3]=if basic{0x40}else{0};b[4..4+data.len()].copy_from_slice(data);
        b[127]=0u8.wrapping_sub(b.iter().fold(0u8,|a,&v|a.wrapping_add(v)));b
    }
    #[test]
    fn cta_sad_and_basic_audio_prove_only_supported_pcm(){
        let s=cta(&extension(&[0x23,0x09,0x04,0x01,0x81,1],false)).unwrap();assert!(s.pcm48_stereo16);assert_eq!(s.audio_descriptors,1);assert_eq!(s.speakers,1);
        assert!(cta(&extension(&[],true)).unwrap().pcm48_stereo16);
        assert!(!cta(&extension(&[0x23,0x09,0x02,0x01],false)).unwrap().pcm48_stereo16);
        assert!(!cta(&extension(&[],false)).unwrap().pcm48_stereo16);
    }
    #[test]
    fn captured_sink_basic_audio_without_sads_supports_stereo_pcm48(){
        let mut b=[0;128];b[..10].copy_from_slice(&[2,3,10,0x40,0x65,3,0x0c,0,0,0]);b[127]=0x3d;
        let sink=cta(&b).unwrap();assert!(sink.basic_audio && sink.pcm48_stereo16);assert_eq!(sink.audio_descriptors,0);
    }
    #[test]
    fn corrupt_or_truncated_cta_never_yields_sink_capabilities(){
        let mut b=extension(&[0x23,0x09,0x04,0x01],false);b[4]^=1;assert_eq!(cta(&b),Err(EdidError::Checksum));
        assert_eq!(cta(&extension(&[0x24,0x09,0x04,0x01],false)),Err(EdidError::Bounds));
        assert_eq!(cta(&extension(&[0x22,0x09,0x04],false)),Err(EdidError::Bounds));
        assert_eq!(cta(&[0;127]),Err(EdidError::Length));
    }
}
