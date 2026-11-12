//! Private fixture proof over real OSCR packets. No synthetic acknowledgements.
use alloc::string::String;
use oscar_desktop::protocol::{Message, Packet};
use bootinfo::PixelFormat;
pub type Result<T> = core::result::Result<T, &'static str>;
pub const DONE: &[u8] = b"servo-window-interaction-v1";
pub const PAGE_X: u32 = 78 + 3;
pub const PAGE_Y: u32 = 42 + 24 + 88;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Initial, Key, Click, Resize, Close, Done }
pub struct Proof {
    pub phase: Phase,
    window: Option<u32>,
    requested: bool,
    size: (u32,u32),
    configure: Option<(u32,u32,u32)>,
    pending: Option<(u32,(u32,u32),bool)>,
    serial: u32,
    pub acknowledgements: u64,
    pub resize_acknowledgements: u64,
    floor: u64,
    pub title: String,
    /// The fixture page's title, or an external page's.
    pub expected: String,
    /// Only load the page, then close: for pages without the fixture's controls.
    pub load_only: bool,
    pub close_requested: bool,
    pub close_sent: bool,
    pub closed: bool,
}
impl Proof {
    pub fn new() -> Self { Self { phase:Phase::Initial,window:None,requested:false,
        size:(800,600),configure:None,pending:None,serial:1,acknowledgements:0,
        resize_acknowledgements:0,floor:0,title:String::new(),expected:String::from("Local page"),load_only:false,close_requested:false,
        close_sent:false,closed:false } }
    pub fn client(&mut self,p:&Packet,handles:usize)->Result<()> {
        if handles!=0 {return Err("fixture client transferred unexpected authority");}
        if let Message::CreateShared{width,height,..}=&p.message {
            if self.requested || p.window!=0 || p.serial!=1 || (*width,*height)!=(800,600) {
                return Err("unexpected fixture window creation");
            }
            self.requested=true;return Ok(());
        }
        if self.window!=Some(p.window) {return Err("client window identity");}
        match &p.message {
            Message::PresentShared{..}|Message::PresentConfigured{..} => {
                if self.pending.is_some() || p.serial<=self.serial {return Err("overlapping/stale present");}
                let configured=if let Message::PresentConfigured{generation}=&p.message {
                    let (expected,w,h)=self.configure.ok_or("no configure")?;
                    if *generation!=expected {return Err("configure generation");}
                    self.size=(w,h);self.configure=None;true
                }else{false};
                self.pending=Some((p.serial,self.size,configured));self.serial=p.serial;
            }
            Message::SetTitle(title)=>self.title=title.clone(),
            Message::Close=>{
                if self.phase!=Phase::Close || !self.close_requested {return Err("unscripted close");}
                self.close_sent=true;
            }
            _=>{}
        }
        Ok(())
    }
    pub fn server(&mut self,p:&Packet,handles:usize)->Result<()> {
        if let Message::CreatedShared{width,height}=&p.message {
            if !self.requested || self.window.is_some() || p.window==0 || p.serial!=1 ||
                (*width,*height)!=(800,600) || handles!=1 {return Err("created surface contract");}
            self.window=Some(p.window);return Ok(());
        }
        if self.window!=Some(p.window) {return Err("server window identity");}
        match p.message {
            Message::Configure{generation,width,height}=>{
                if handles!=1 || generation==0 || (width,height)!=(600,500) || self.phase!=Phase::Resize {
                    return Err("unscripted configure");
                }
                self.configure=Some((generation,width,height));
            }
            _ if handles!=0=>return Err("server transferred unexpected authority"),
            Message::FrameDone=>{
                let (serial,size,configured)=self.pending.ok_or("unsolicited FrameDone")?;
                if p.serial!=serial {return Err("stale FrameDone");}
                self.pending=None;self.acknowledgements+=1;
                if configured && size==(600,500) {self.resize_acknowledgements+=1;}
            }
            Message::CloseRequested=>{
                if self.phase!=Phase::Close {return Err("unscripted title-bar close");}
                self.close_requested=true;
            }
            Message::Closed=>{
                if !self.close_sent || self.pending.is_some() {return Err("close without final FrameDone");}
                self.closed=true;
            }
            _=>{}
        }
        Ok(())
    }
    pub fn ready(&self)->bool {
        if self.pending.is_some() || self.acknowledgements<=self.floor {return false;}
        match self.phase {
            Phase::Initial=>self.title==self.expected,
            Phase::Key=>self.title=="Text: a",
            Phase::Click=>self.title=="Applied",
            Phase::Resize=>self.title=="Resized" && self.resize_acknowledgements>0 && self.size==(600,500),
            _=>false,
        }
    }
    pub fn advance(&mut self)->Result<()> {
        if !self.ready() {return Err("missing DOM title/completed frame");}
        self.floor=self.acknowledgements;
        self.phase=match self.phase {Phase::Initial if self.load_only=>Phase::Close,Phase::Initial=>Phase::Key,Phase::Key=>Phase::Click,
            Phase::Click=>Phase::Resize,Phase::Resize=>Phase::Close,_=>return Err("phase")};
        Ok(())
    }
    /// The window's current width.
    pub fn width(&self)->u32 {self.size.0}
    pub fn finish(&mut self,browser_closed:bool)->Result<()> {
        if self.phase!=Phase::Close || !self.close_requested || !self.close_sent ||
            !self.closed || !browser_closed || self.pending.is_some() || (self.resize_acknowledgements==0 && !self.load_only) {
            return Err("incomplete native window retirement");
        }
        self.phase=Phase::Done;Ok(())
    }
}
#[derive(Clone,Copy)]
pub struct Display {pub width:u32,pub height:u32,pub stride:u32,pub offset:u64,pub bytes:u64,pub format:PixelFormat}
impl Display {
    pub fn validate(&self)->Result<()> {
        let end=u64::from(self.stride).checked_mul(u64::from(self.height)).and_then(|n|n.checked_mul(4))
            .and_then(|n|n.checked_add(self.offset)).ok_or("display overflow")?;
        if self.width<1024 || self.height<768 || self.width>4096 || self.height>4096 ||
            self.stride<self.width || self.stride>16384 || self.offset%4!=0 || end>self.bytes || self.bytes>128<<20 {
            return Err("display bounds");
        }
        Ok(())
    }
    pub fn pixel_offset(&self,x:u32,y:u32)->Result<usize> {
        if x>=self.width || y>=self.height {return Err("pixel bounds");}
        let offset=self.offset+(u64::from(y)*u64::from(self.stride)+u64::from(x))*4;
        if offset+4>self.bytes {return Err("pixel backing");}
        usize::try_from(offset).map_err(|_|"pixel address")
    }
    pub fn color(&self,pixel:u32,r:u8,g:u8,b:u8)->bool {
        let mask=if self.format==PixelFormat::Bgr10 {0x3fffffff}else{0xffffff};
        pixel&mask==self.format.pixel(r,g,b)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn p(serial:u32,message:Message)->Packet{Packet::new(serial,7,message)}
    fn opened()->Proof {
        let mut s=Proof::new();s.client(&Packet::new(1,0,Message::CreateShared{width:800,height:600,title:"Browser".into()}),0).unwrap();
        s.server(&p(1,Message::CreatedShared{width:800,height:600}),1).unwrap();s
    }
    fn frame(s:&mut Proof,serial:u32,title:&str){s.client(&p(serial,Message::SetTitle(title.into())),0).unwrap();s.client(&p(serial,Message::PresentShared{damage:alloc::vec![]}),0).unwrap();s.server(&p(serial,Message::FrameDone),0).unwrap();}
    #[test]fn stale_pixels_or_titles_cannot_replace_acknowledgements(){
        let mut s=opened();s.client(&p(1,Message::SetTitle("Local page".into())),0).unwrap();assert!(!s.ready());
        s.client(&p(2,Message::PresentShared{damage:alloc::vec![]}),0).unwrap();assert!(!s.ready());
        assert!(s.server(&p(1,Message::FrameDone),0).is_err());s.server(&p(2,Message::FrameDone),0).unwrap();assert!(s.ready());
        s.advance().unwrap();s.client(&p(2,Message::SetTitle("Text: a".into())),0).unwrap();assert!(!s.ready());
        assert!(s.client(&p(2,Message::PresentShared{damage:alloc::vec![]}),0).is_err());
    }
    #[test]fn complete_dom_resize_ack_and_close_order_is_required(){
        let mut s=opened();frame(&mut s,2,"Local page");s.advance().unwrap();frame(&mut s,3,"Text: a");s.advance().unwrap();
        frame(&mut s,4,"Applied");s.advance().unwrap();frame(&mut s,5,"Resized");assert!(!s.ready());
        s.server(&p(0,Message::Configure{generation:8,width:600,height:500}),1).unwrap();
        assert!(s.client(&p(6,Message::PresentConfigured{generation:7}),0).is_err());
        s.client(&p(6,Message::PresentConfigured{generation:8}),0).unwrap();assert!(!s.ready());
        s.server(&p(6,Message::FrameDone),0).unwrap();assert!(s.ready());s.advance().unwrap();assert!(s.finish(true).is_err());
        s.server(&p(0,Message::CloseRequested),0).unwrap();s.client(&p(6,Message::Close),0).unwrap();
        s.server(&p(6,Message::Closed),0).unwrap();assert!(s.finish(false).is_err());s.finish(true).unwrap();
    }
    #[test]fn expected_title_selects_the_page(){
        let mut s=opened();s.expected="HTTP page".into();frame(&mut s,2,"Local page");assert!(!s.ready());
        frame(&mut s,3,"HTTP page");assert!(s.ready());s.advance().unwrap();assert_eq!(s.phase,Phase::Key);
    }
    #[test]fn load_only_closes_after_the_page_without_resize(){
        let mut s=opened();s.expected="Example Domain".into();s.load_only=true;frame(&mut s,2,"Example Domain");
        s.advance().unwrap();assert_eq!(s.phase,Phase::Close);
        s.server(&p(2,Message::CloseRequested),0).unwrap();s.client(&p(2,Message::Close),0).unwrap();
        s.server(&p(2,Message::Closed),0).unwrap();s.finish(true).unwrap();
        let mut full=opened();frame(&mut full,2,"Local page");full.advance().unwrap();assert_eq!(full.phase,Phase::Key);
    }
    #[test]fn authority_and_wrong_window_cannot_be_relayed(){let mut s=opened();assert!(s.client(&p(2,Message::SetTitle("x".into())),1).is_err());assert!(s.server(&Packet::new(0,9,Message::FrameDone),0).is_err());assert!(s.client(&p(1,Message::Close),0).is_err());}
    #[test]fn physical_bounds_stride_offset_and_all_current_formats(){
        for format in [PixelFormat::Rgb,PixelFormat::Bgr,PixelFormat::Bgr10] {
            let d=Display{width:1024,height:768,stride:1032,offset:4096,bytes:4096+1032*768*4,format};d.validate().unwrap();
            assert_eq!(d.pixel_offset(1023,767).unwrap(),4096+(767*1032+1023)*4);assert!(d.pixel_offset(1024,0).is_err());
            assert!(d.color(format.pixel(255,0,0),255,0,0));assert!(!d.color(format.pixel(0,255,0),255,0,0));
            assert!(Display{bytes:d.bytes-1,..d}.validate().is_err());assert!(Display{offset:4097,..d}.validate().is_err());
        }
    }
}
