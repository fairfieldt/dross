extern crate std;
use super::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, vec::Vec};

// Exact readonly identity: results/continuing-work-20261107/deck-sd/identity-ticket11/.
const CSD: [u8; 16] = [0x40,0x0e,0,0x32,0xdb,0x79,0,1,0xdb,0xd3,0x7f,0x80,0x0a,0x40,0x40,0];
const CID: [u8; 16] = [3,0x53,0x44,0x53,0x48,0x36,0x34,0x47,0x80,0xee,0x72,0x9b,0x5e,1,0x85,0];
fn registers(bytes: [u8; 16]) -> [u32; 4] {
    let bits = u128::from_be_bytes(bytes) >> 8;
    core::array::from_fn(|i| (bits >> (i * 32)) as u32)
}
struct Mock {
    now: u64,
    status: u32,
    clock: u16,
    argument: u32,
    transfer: u16,
    response: [u32; 4],
    commands: Vec<(u8,u32,u16)>,
    writes: Vec<(usize,u32)>,
    word: u32,
    removed: Rc<Cell<bool>>,
    fail_command: Option<u8>,
    timeout_command: Option<u8>,
    reset_stuck: bool,
    clock_stuck: bool,
    ifcond: u32,
    voltage: bool,
    high_capacity: bool,
    csd: [u8;16],
    scr:[u8;8],block_size:u16,current_command:u8,write_enabled:bool,
    written:[u8;512],media:BTreeMap<u32,[u8;512]>,completion_stuck:bool,
    programming:u32,status_error:u32,data_crc:bool,
    control:u8,block_count:u16,remaining:u16,block_index:u32,stall_block:Option<u32>,
    read_final_stuck:bool,read_final_error:u32,remove_after_read:bool,read_crc_block:Option<u32>,
}
impl Default for Mock {
    fn default() -> Self { Self { now:0,status:0,clock:0,argument:0,transfer:0,response:[0;4],
        commands:Vec::new(),writes:Vec::new(),word:0,removed:Rc::new(Cell::new(false)),
        fail_command:None,timeout_command:None,reset_stuck:false,clock_stuck:false,
        ifcond:0x1aa,voltage:true,high_capacity:true,csd:CSD,scr:0x0245848300000000u64.to_be_bytes(),block_size:512,current_command:0,write_enabled:true,written:[0;512],media:BTreeMap::new(),completion_stuck:false,programming:0,status_error:0,data_crc:false,control:0,block_count:1,remaining:0,block_index:0,stall_block:None,read_final_stuck:false,read_final_error:0,remove_after_read:false,read_crc_block:None } }
}
impl Host for Mock {
    fn read8(&mut self, offset: usize) -> u8 {
        match offset {reg::RESET=>u8::from(self.reset_stuck),reg::CONTROL=>self.control,_=>panic!("read8 {offset:x}")}
    }
    fn read16(&mut self, offset: usize) -> u16 {
        match offset { reg::VERSION=>2,reg::CLOCK=>self.clock|if self.clock_stuck {0}else{2},_=>panic!("read16 {offset:x}") }
    }
    fn read32(&mut self, offset: usize) -> u32 {
        match offset {
            reg::PRESENT=>if self.removed.get(){0}else{reg::CARD|if self.write_enabled{reg::WRITE_ENABLED}else{0}},
            reg::CAPABILITIES=>(50<<8)|if self.voltage {1<<24}else{0},
            reg::STATUS=>self.status,
            reg::BUFFER=>{
                let value=if self.current_command==51 {u32::from_le_bytes(self.scr[self.word as usize*4..self.word as usize*4+4].try_into().unwrap())}
                    else if let Some(data)=self.media.get(&(self.argument+self.block_index)){u32::from_le_bytes(data[self.word as usize*4..self.word as usize*4+4].try_into().unwrap())}
                    else{(self.argument+self.block_index)^self.word};
                self.word+=1;
                if self.word*4==u32::from(self.block_size){
                    if self.current_command==18 && self.remaining>1 {
                        if self.read_crc_block==Some(self.block_index){self.status|=1<<21;}
                        self.remaining-=1;self.block_index+=1;self.word=0;
                        if self.stall_block!=Some(self.block_index){self.status|=reg::READ_READY;}
                    } else if self.current_command==18 {
                        if !self.read_final_stuck{self.status|=reg::DATA_DONE;}
                        self.status|=self.read_final_error;
                        if self.remove_after_read{self.removed.set(true);}
                    } else {self.status|=reg::DATA_DONE;}
                }
                value
            },
            n if (reg::RESPONSE..reg::RESPONSE+16).contains(&n)=>self.response[(n-reg::RESPONSE)/4],
            _=>panic!("read32 {offset:x}"),
        }
    }
    fn write8(&mut self, offset: usize, value: u8) {self.writes.push((offset,u32::from(value)));if offset==reg::CONTROL{self.control=value;}}
    fn write16(&mut self, offset: usize, value: u16) {
        self.writes.push((offset,u32::from(value)));
        match offset {
            reg::CLOCK=>self.clock=value,
            reg::TRANSFER=>self.transfer=value,
            reg::COMMAND=>{
                let c=(value>>8) as u8;self.current_command=c;self.block_index=0;self.commands.push((c,self.argument,self.transfer));self.response=[0;4];
                if self.timeout_command==Some(c){return;}
                self.status|=reg::CMD_DONE;
                if self.fail_command==Some(c){self.status|=1<<17;return;}
                match c {
                    0|6=>{},8=>self.response[0]=self.ifcond,55=>self.response[0]=0x20,
                    41=>self.response[0]=0x8030_0000|if self.high_capacity {1<<30}else{0},2=>self.response=registers(CID),
                    3=>self.response[0]=0x1234_0000,9=>self.response=registers(self.csd),
                    7=>self.status|=reg::DATA_DONE,16=>{assert_eq!(self.argument,512);},
                    13=>{self.response[0]=if self.programming>0{self.programming-=1;0xe00}else{0x900}|self.status_error;},
                    17|51=>{self.word=0;self.status|=reg::READ_READY;},
                    18=>{self.word=0;self.remaining=self.block_count;assert_eq!(self.transfer,0x36);self.status|=reg::READ_READY;},
                    24=>{self.word=0;assert_eq!(self.transfer,0);self.status|=reg::WRITE_READY;},
                    _=>panic!("unexpected card command {c}"),
                }
            },
            reg::BLOCK_SIZE=>self.block_size=value,reg::BLOCK_COUNT=>self.block_count=value,reg::CONTROL2=>{},
            _=>panic!("write16 {offset:x}"),
        }
    }
    fn write32(&mut self, offset: usize, value: u32) {
        self.writes.push((offset,value));
        match offset {reg::STATUS=>self.status&=!value,reg::ARGUMENT=>self.argument=value,
            reg::SIGNAL_ENABLE|reg::STATUS_ENABLE=>{},
            reg::BUFFER=>{
                assert_eq!(self.current_command,24);let i=self.word as usize*4;
                self.written[i..i+4].copy_from_slice(&value.to_le_bytes());self.word+=1;
                if self.word==128{self.media.insert(self.argument,self.written);if !self.completion_stuck{self.status|=reg::DATA_DONE;}if self.data_crc{self.status|=1<<21;}}
            },_=>panic!("write32 {offset:x}")}
    }
    fn now_ms(&self)->u64{self.now}
    fn pause(&mut self){self.now+=1;}
}

#[test]
fn observed_sh64g_r2_and_capacity_match_independent_linux_identity() {
    assert_eq!(long_response(registers(CSD)),CSD);
    assert_eq!(long_response(registers(CID)),CID);
    assert_eq!(capacity(&CSD),Ok(124_735_488));
    assert_eq!(capacity(&[0;16]),Err(Error::Unsupported));
    let mut max=CSD;max[7]=63;max[8]=255;max[9]=255;
    assert_eq!(capacity(&max),Ok(1u64<<32));
}
#[test]
fn encoded_divisor_never_exceeds_requested_clock() {
    for version in [1,2,3] {for base in [25_000_000,50_000_000,200_000_000] {
        for requested in [400_000,25_000_000] {
            if let Ok((encoded,actual))=divisor(version,base,requested) {
                assert!(actual<=requested);assert_eq!(encoded&0x003f,0);
            } else {assert_eq!((version,base,requested),(1,200_000_000,400_000));}
        }
    }}
    assert_eq!(divisor(2,0,400_000),Err(Error::Unsupported));
    assert_eq!(divisor(0,50_000_000,400_000),Err(Error::Unsupported));
}
#[test]
fn full_read_only_pio_path_has_no_dma_or_media_write_commands() {
    let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();
    assert_eq!(id,Identity{cid:CID,csd:CSD,blocks:124_735_488,rca:0x1234,block_addressed:true});
    for lba in [0,1,id.blocks-1] {
        let mut block=[0;512];c.read_block(lba,&mut block).unwrap();
        for (i,b) in block.chunks_exact(4).enumerate(){assert_eq!(u32::from_le_bytes(b.try_into().unwrap()),lba as u32^i as u32);}
    }
    assert!(c.host().commands.iter().all(|&(cmd,_,_)|[0,2,3,7,8,9,13,17,41,55].contains(&cmd)));
    assert!(c.host().commands.iter().filter(|&&(cmd,_,_)|cmd==17).all(|&(_,_,mode)|mode==0x10));
    assert!(c.host().writes.iter().filter(|&&(r,_)|r==reg::SIGNAL_ENABLE).all(|&(_,v)|v==0));
    c.stop().unwrap();assert_eq!(c.read_block(0,&mut [0;512]),Err(Error::Failed));
}
#[test]
fn bounds_rejection_does_not_issue_a_command_or_poison_ready_card() {
    let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();let n=c.host().writes.len();
    assert_eq!(c.read_block(id.blocks,&mut [0;512]),Err(Error::Bounds));
    assert_eq!(c.read_block(u64::MAX,&mut [0;512]),Err(Error::Bounds));
    assert_eq!(c.host().writes.len(),n);c.read_block(0,&mut [0;512]).unwrap();
}
#[test]
fn multi_block_reads_use_bounded_batches_auto_stop_and_exact_sector_order() {
    let mut c=Controller::new(Mock::default());c.initialize().unwrap();
    let before=c.host.commands.len();let mut bytes=std::vec![0;129*512];
    c.read_range(20,&mut bytes).unwrap();
    assert_eq!(&c.host.commands[before..],&[(18,20,0x36),(17,148,0x10)]);
    for (block,data) in bytes.chunks_exact(512).enumerate(){
        for (word,bytes) in data.chunks_exact(4).enumerate(){
            assert_eq!(u32::from_le_bytes(bytes.try_into().unwrap()),(20+block as u32)^word as u32);
        }
    }
    assert!(c.host.writes.iter().any(|&(r,v)|r==reg::BLOCK_COUNT&&v==128));
    assert!(!c.host.writes.iter().any(|&(r,_)|r==reg::BUFFER));
}
#[test]
fn multi_block_bounds_are_atomic_and_transfer_failures_poison_without_retry() {
    let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();let n=c.host.commands.len();
    assert_eq!(c.read_range(id.blocks-1,&mut [0;1024]),Err(Error::Bounds));
    assert_eq!(c.read_range(0,&mut [0;513]),Err(Error::Bounds));
    assert_eq!(c.host.commands.len(),n);
    for case in 0..3 {
        let mut m=Mock::default();match case {0=>m.fail_command=Some(18),1=>m.timeout_command=Some(18),_=>m.stall_block=Some(1)}
        let mut c=Controller::new(m);c.initialize().unwrap();let before=c.host.commands.len();
        let result=c.read_range(20,&mut [0;2048]);assert!(result.is_err());assert!(c.host.now<=1_020);
        assert_eq!(c.host.commands[before..].iter().filter(|x|x.0==18).count(),1);
        let n=c.host.commands.len();assert_eq!(c.read_block(20,&mut [0;512]),Err(Error::Failed));assert_eq!(c.stop(),Err(Error::Failed));assert_eq!(c.host.commands.len(),n);
    }
}
#[test]
fn multi_block_final_completion_auto_cmd_crc_and_removal_fail_closed() {
    for case in 0..4 {
        let mut m=Mock::default();
        let expected=match case {
            0=>{m.read_final_stuck=true;Error::Timeout},
            1=>{m.read_final_error=1<<24;Error::Controller(reg::DATA_DONE|1<<24)},
            2=>{m.remove_after_read=true;Error::NoCard},
            _=>{m.read_crc_block=Some(0);Error::Controller(reg::READ_READY|1<<21)},
        };
        let mut c=Controller::new(m);c.initialize().unwrap();let before=c.host.commands.len();
        assert_eq!(c.read_range(20,&mut [0;1024]),Err(expected));assert!(c.host.now<=1_020);
        assert_eq!(c.host.commands[before..].iter().filter(|x|x.0==18).count(),1);
        let n=c.host.writes.len();assert_eq!(c.read_block(20,&mut [0;512]),Err(Error::Failed));assert_eq!(c.stop(),Err(Error::Failed));assert_eq!(c.host.writes.len(),n);
    }
}
#[test]
fn four_bit_width_requires_valid_scr_and_successful_card_then_host_selection() {
    let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();c.host.control=1;
    c.allow_writes(&id,100,2).unwrap();assert_eq!(c.host.control,3);
    let width=c.host.commands.iter().position(|x|x.0==6).unwrap();assert_eq!(c.host.commands[width],(6,2,0));assert_eq!(c.host.commands[width-1],(55,u32::from(id.rca)<<16,0));
    let mut m=Mock::default();m.fail_command=Some(6);let mut c=Controller::new(m);let id=c.initialize().unwrap();
    assert!(c.allow_writes(&id,100,2).is_err());assert_eq!(c.host.control,0);let n=c.host.commands.len();assert_eq!(c.write_block(100,&[0;512]),Err(Error::Failed));assert_eq!(c.host.commands.len(),n);
    let mut m=Mock::default();m.scr[1]&=!4;let mut c=Controller::new(m);let id=c.initialize().unwrap();assert_eq!(c.allow_writes(&id,100,2),Err(Error::ReadOnly));assert!(!c.host.commands.iter().any(|x|x.0==6));
}
#[test]
fn crc_error_poison_retains_owner_and_never_retries() {
    let mut m=Mock::default();m.fail_command=Some(17);let mut c=Controller::new(m);c.initialize().unwrap();
    assert!(matches!(c.read_block(0,&mut [0;512]),Err(Error::Controller(_))));let n=c.host().writes.len();
    assert_eq!(c.read_block(0,&mut [0;512]),Err(Error::Failed));assert_eq!(c.stop(),Err(Error::Failed));
    assert_eq!(c.host().writes.len(),n);
}
#[test]
fn command_timeout_reset_timeout_and_clock_timeout_are_bounded() {
    for case in 0..3 {
        let mut m=Mock::default();match case {0=>m.timeout_command=Some(0),1=>m.reset_stuck=true,_=>m.clock_stuck=true}
        let mut c=Controller::new(m);assert_eq!(c.initialize(),Err(Error::Timeout));assert!(c.host().now<=600);
        assert_eq!(c.initialize(),Err(Error::Failed));
    }
}
#[test]
fn no_card_or_unsupported_voltage_never_programs_controller() {
    let m=Mock::default();m.removed.set(true);let mut c=Controller::new(m);
    assert_eq!(c.initialize(),Err(Error::NoCard));assert!(c.host().writes.is_empty());
    let mut m=Mock::default();m.voltage=false;let mut c=Controller::new(m);
    assert_eq!(c.initialize(),Err(Error::Unsupported));assert!(c.host().writes.is_empty());
}
#[test]
fn removal_and_bad_ifcond_refuse_without_a_media_write() {
    let m=Mock::default();let remove=m.removed.clone();let mut c=Controller::new(m);c.initialize().unwrap();
    remove.set(true);assert_eq!(c.read_block(0,&mut [0;512]),Err(Error::NoCard));assert_eq!(c.stop(),Err(Error::Failed));
    let mut m=Mock::default();m.ifcond=0x1ab;let mut c=Controller::new(m);assert_eq!(c.initialize(),Err(Error::Unsupported));
    assert_eq!(c.host().commands.iter().map(|c|c.0).collect::<Vec<_>>(),[0,8]);
}

#[test]
fn small_sdsc_qemu_profile_uses_byte_addressing_and_cmd16() {
    let mut m=Mock::default();m.high_capacity=false;m.csd=[0;16];
    m.csd[5]=9;m.csd[7]=255;m.csd[8]=0xc0;m.csd[9]=2;m.csd[10]=0x80;
    let mut c=Controller::new(m);let id=c.initialize().unwrap();
    assert_eq!(id.blocks,131_072);assert!(!id.block_addressed);
    assert!(c.host().commands.iter().any(|&(cmd,arg,_)|cmd==16&&arg==512));
    c.read_block(3,&mut [0;512]).unwrap();assert_eq!(c.host().commands.last().unwrap().1,3*512);
}

#[test]
fn strict_o2_controller_card_and_clock_policy_rejects_mismatches() {
    let bars=[(0x80501000,0x1000,0),(0x80500000,0x800,0),(0,0,0),(0,0,0),(0,0,0),(0,0,0)];
    assert!(o2::controller(0x200,0x1217,0x8621,0x080501,1,0x17761e44,&bars));
    for (b,v,d,c,r,s) in [(0x201,0x1217,0x8621,0x080501,1,0x17761e44),(0x200,0x1b36,7,0x080501,1,0x17761e44),(0x200,0x1217,0x8621,0x080500,1,0x17761e44),(0x200,0x1217,0x8621,0x080501,2,0x17761e44),(0x200,0x1217,0x8621,0x080501,1,0)] {
        assert!(!o2::controller(b,v,d,c,r,s,&bars));
    }
    for n in 0..6 {let mut bad=bars;bad[n].1^=0x100;assert!(!o2::controller(0x200,0x1217,0x8621,0x080501,1,0x17761e44,&bad));}
    let caps=(200<<8)|(1<<24);assert!(o2::clock_configuration(0x25100000,0,caps,3));
    for (p,s,c,v) in [(0x2c280000,0,caps,3),(0x25100000,1<<16,caps,3),(0x25100000,1<<20,caps,3),(0x25100000,0,caps^1<<24,3),(0x25100000,0,caps,2)] {assert!(!o2::clock_configuration(p,s,c,v));}
    let id=Identity{cid:CID,csd:CSD,blocks:124735488,rca:0xaaaa,block_addressed:true};assert!(o2::card(&id));
    let mut bad=id;bad.cid[3]^=1;assert!(!o2::card(&bad));
    let mut bad=id;bad.csd[7]^=1;assert!(!o2::card(&bad));
    let mut bad=id;bad.blocks-=1;assert!(!o2::card(&bad));
    let mut bad=id;bad.block_addressed=false;assert!(!o2::card(&bad));
}
struct ClockMock{now:u64,pll:u32,present:u32,locked:bool,writes:Vec<(usize,u32)>}
impl Host for ClockMock {
 fn now_ms(&self)->u64{self.now} fn pause(&mut self){self.now+=1;}
 fn read8(&mut self,_:usize)->u8{panic!()} fn read16(&mut self,_:usize)->u16{panic!()}
 fn write8(&mut self,_:usize,_:u8){panic!()} fn write16(&mut self,_:usize,_:u16){panic!()}
 fn read32(&mut self,r:usize)->u32{match r{o2::PLL=>self.pll|if self.locked{1<<14}else{0},reg::PRESENT=>self.present,_=>panic!()}}
 fn write32(&mut self,r:usize,v:u32){assert_eq!(r,o2::PLL);self.writes.push((r,v));self.pll=v;}
}
#[test]
fn o2_pll_sequence_is_bounded_and_clears_force_on_success_and_failure() {
 for (locked,present,result) in [(true,(1<<16)|(1<<18),Ok(())),(false,(1<<16)|(1<<18),Err(Error::Timeout)),(true,1<<16,Err(Error::Timeout)),(true,0,Err(Error::NoCard))] {
  let mut h=ClockMock{now:0,pll:0x80,present,locked,writes:Vec::new()};assert_eq!(o2::prepare_clock(&mut h),result);
  assert_eq!(h.pll&((1<<12)|(1<<18)),0);assert!(h.now<=51);assert_eq!(h.writes.len(),4);
  assert!(h.writes.iter().all(|&(r,v)|r==o2::PLL&&(v&!((1<<12)|(1<<14)|(1<<18)))==0x80));
 }
 let mut h=ClockMock{now:0,pll:1<<18,present:0,locked:true,writes:Vec::new()};assert_eq!(o2::prepare_clock(&mut h),Err(Error::Unsupported));assert!(h.writes.is_empty());
}

#[test]
fn pio_write_is_opt_in_identity_and_range_bounded_and_synchronous() {
 let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();let bytes=core::array::from_fn(|i|(i as u8)^0x91);
 let before=c.host.commands.len();assert_eq!(c.write_block(100,&bytes),Err(Error::ReadOnly));assert_eq!(c.host.commands.len(),before);
 let mut wrong=id;wrong.cid[1]^=1;assert_eq!(c.allow_writes(&wrong,100,2),Err(Error::Bounds));assert_eq!(c.host.commands.len(),before);
 assert_eq!(c.allow_writes(&id,100,2).unwrap(),0x0245848300000000u64.to_be_bytes());
 let before=c.host.commands.len();for l in [99,102,u64::MAX]{assert!(c.write_block(l,&bytes).is_err());}assert_eq!(c.host.commands.len(),before);
 c.host.programming=3;c.write_block(100,&bytes).unwrap();assert!(c.host.now>=3);
 let mut read=[0;512];c.read_block(100,&mut read).unwrap();assert_eq!(read,bytes);c.flush().unwrap();c.stop().unwrap();
 assert_eq!(c.write_block(100,&bytes),Err(Error::Failed));
 assert_eq!(c.host.commands.iter().filter(|x|x.0==24).count(),1);
 assert!(c.host.commands.iter().all(|x|[0,6,8,55,41,2,3,9,7,13,16,17,24,51].contains(&x.0)));
}
#[test]
fn write_cache_and_protection_policy_is_discovered_and_fails_closed() {
 assert!(no_extension_cache(&0x0245848300000000u64.to_be_bytes()));
 assert!(!no_extension_cache(&0x0245848700000000u64.to_be_bytes()));assert!(!no_extension_cache(&[0xff;8]));
 for cache in [true,false] {
  let mut m=Mock::default();if cache{m.scr=0x0245848700000000u64.to_be_bytes();}else{m.csd[14]|=0x10;}
  let mut c=Controller::new(m);let id=c.initialize().unwrap();assert_eq!(c.allow_writes(&id,10,2),Err(Error::ReadOnly));
  assert_eq!(c.write_block(10,&[0;512]),Err(Error::ReadOnly));assert!(!c.host.commands.iter().any(|x|x.0==24));
 }
 let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();c.allow_writes(&id,10,2).unwrap();c.host.write_enabled=false;
 assert_eq!(c.write_block(10,&[0;512]),Err(Error::ReadOnly));assert!(!c.host.commands.iter().any(|x|x.0==24));
}
#[test]
fn uncertain_write_and_programming_errors_poison_without_retry_or_poweroff() {
 for failure in 0..5 {
  let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();c.allow_writes(&id,10,2).unwrap();
  if failure==0{c.host.fail_command=Some(24);}else if failure==1{c.host.completion_stuck=true;}else if failure==2{c.host.status_error=1<<26;}else if failure==3{c.host.programming=u32::MAX;}else{c.host.data_crc=true;}
  let before_writes=c.host.writes.len();
  assert!(c.write_block(10,&[0xaa;512]).is_err());let calls=c.host.commands.len();
  assert_eq!(c.write_block(10,&[0xbb;512]),Err(Error::Failed));assert_eq!(c.flush(),Err(Error::Failed));assert_eq!(c.stop(),Err(Error::Failed));assert_eq!(calls,c.host.commands.len());
  assert_eq!(c.host.commands.iter().filter(|x|x.0==24).count(),1);
  assert!(!c.host.writes[before_writes..].iter().any(|&(r,v)|r==reg::POWER&&v==0));
 }
}
#[test]
fn removal_latched_across_reinsertion_blocks_write_before_command_and_generation_cannot_resume() {
 let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();c.allow_writes(&id,10,2).unwrap();
 // Card is physically present again but removal latch records the session break.
 c.host.status|=reg::REMOVED;let before=c.host.commands.len();
 assert_eq!(c.write_block(10,&[0;512]),Err(Error::NoCard));assert_eq!(c.host.commands.len(),before);
 c.host.status&=!reg::REMOVED;assert_eq!(c.write_block(10,&[0;512]),Err(Error::Failed));assert_eq!(c.initialize(),Err(Error::Failed));
}

#[test]
fn batch_bounds_are_validated_before_any_prefix_write() {
 let mut c=Controller::new(Mock::default());let id=c.initialize().unwrap();c.allow_writes(&id,100,2).unwrap();let before=c.host.commands.len();
 for (lba,data) in [(101,&[0u8;1024][..]),(100,&[0u8;513][..]),(u64::MAX,&[0u8;512][..])] {assert!(c.write_range(lba,data).is_err());}
 assert_eq!(c.host.commands.len(),before);
 c.write_range(100,&[0x3c;1024]).unwrap();let mut b=[0;1024];c.read_range(100,&mut b).unwrap();assert_eq!(b,[0x3c;1024]);
}

#[test]
fn inherited_ope_phase9_retains_the_standard_base_clock_and_rejects_dll() {
    // Actual diag4 registers, before reset or the first SD command.
    let (pll,caps,version)=(0x2510_2259,0x25f8_c8bf,0x0603);
    for phase in 0..16 {
        assert_eq!(o2::clock_configuration(pll,phase<<20,caps,version),matches!(phase,0|9));
        assert!(!o2::clock_configuration(pll,(phase<<20)|(1<<16),caps,version));
    }
    for source in [0,0x0090_0000] {
        for wrong_pll in [0,0x2c28_2259,u32::MAX] {assert!(!o2::clock_configuration(wrong_pll,source,caps,version));}
        for wrong_caps in [0,(caps&!0xff00)|(199<<8),caps&!(1<<24),u32::MAX] {assert!(!o2::clock_configuration(pll,source,wrong_caps,version));}
        for wrong_version in [0,1,2,4,u16::MAX] {assert!(!o2::clock_configuration(pll,source,caps,wrong_version));}
    }
    assert_eq!(divisor(version as u8,200_000_000,400_000),Ok((0xfa00,400_000)));
    assert_eq!(divisor(version as u8,200_000_000,25_000_000),Ok((0x0400,25_000_000)));
}
