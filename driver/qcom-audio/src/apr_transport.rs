// SPDX-License-Identifier: GPL-2.0-only
//! Bounded APR audio messages over the shared GLINK v1 engine. Pure protocol,
//! never a host2, DSP, IRQ, clock, service, DMA or watchdog ownership proof.
//! A native adapter must retain the actual Running session, SAME original
//! guard, host2/Lock3 scope and masked IRQs, including after any partial effect.
use crate::{Error, Result, apr};
use alloc::{collections::VecDeque, vec::Vec};
use wcn3990::glink::{Endpoint, Event, State};

const FRAMES: usize = 64;
const RECEIVED: usize = 20;
/// Backstop on checked calls if the clock stalls; the deadline is the real bound.
const POLLS: u32 = 1 << 20;
const OPEN_US: u64 = 5_000_000; // R11 APR_OPEN_TIMEOUT_MS, clipped to actual owner.

struct Frame { sequence: u64, bytes: Vec<u8>, ticket: Option<u64> }
struct Message { ticket: u64, bytes: Vec<u8> }
pub struct Link {
    endpoint: Endpoint,
    epoch: u64,
    deadline: u64,
    open_deadline: u64,
    last: u64,
    polls: u32,
    next_sequence: u64,
    next_ticket: u64,
    frames: VecDeque<Frame>,
    received: VecDeque<Vec<u8>>,
    waiting: Option<Message>,
    poisoned: bool,
}
impl Link {
    /// Epoch/deadline are pure model values. The native owner verifies its
    /// actual original guard before AND after each real FIFO/doorbell access.
    pub fn new(epoch: u64, now_us: u64, outer_deadline_us: u64) -> Result<Self> {
        if epoch == 0 || outer_deadline_us <= now_us { return Err(Error::Invalid); }
        let mut frames=VecDeque::new();frames.try_reserve_exact(FRAMES).map_err(|_|Error::Busy)?;
        let mut received=VecDeque::new();received.try_reserve_exact(RECEIVED).map_err(|_|Error::Busy)?;
        let mut link=Self {
            endpoint:Endpoint::apr_audio(1).map_err(|_|Error::Invalid)?,epoch,deadline:outer_deadline_us,
            open_deadline:now_us.saturating_add(OPEN_US).min(outer_deadline_us),last:now_us,polls:0,
            next_sequence:1,next_ticket:1,frames,received,waiting:None,poisoned:false,
        };
        let version=link.endpoint.begin().map_err(|_|Error::Invalid)?;
        link.enqueue(alloc::vec![version],None)?;
        Ok(link)
    }
    fn fail<T>(&mut self,error:Error)->Result<T>{self.poisoned=true;Err(error)}
    fn check(&mut self,epoch:u64,now:u64)->Result<()> {
        if self.poisoned {return Err(Error::Poisoned)}
        if epoch!=self.epoch{return self.fail(Error::Invalid)}
        if now<self.last || now>=self.deadline || self.polls==POLLS
            || self.endpoint.state()!=State::Open && now>=self.open_deadline {return self.fail(Error::Timeout)}
        self.last=now;self.polls+=1;Ok(())
    }
    fn enqueue(&mut self,frames:Vec<Vec<u8>>,ticket:Option<u64>)->Result<()> {
        if frames.is_empty() || frames.len()>FRAMES-self.frames.len()
            || frames.iter().any(|b|b.is_empty() || b.len()>528) {return self.fail(Error::Busy)}
        let count=frames.len();
        for (i,bytes) in frames.into_iter().enumerate(){
            let sequence=self.next_sequence;
            self.next_sequence=match sequence.checked_add(1){Some(n)=>n,None=>return self.fail(Error::Invalid)};
            self.frames.push_back(Frame{sequence,bytes,ticket:if i+1==count{ticket}else{None}});
        }
        Ok(())
    }
    /// Borrow one immutable whole frame. Keep it at the front across FIFO
    /// backpressure; do not acknowledge a partial or merely queued publication.
    pub fn front(&self)->Option<(u64,&[u8])>{
        if self.poisoned{return None}
        self.frames.front().map(|f|(f.sequence,f.bytes.as_slice()))
    }
    /// Only the actual successful whole FIFO publication retires this frame.
    /// A ticket means all command fragments were published, NOT peer RX_DONE,
    /// an APR response, DSP consumption, DMA completion or permission to free.
    pub fn published(&mut self,sequence:u64,epoch:u64,now:u64)->Result<Option<u64>>{
        self.check(epoch,now)?;
        if self.frames.front().is_none_or(|f|f.sequence!=sequence){return self.fail(Error::Invalid)}
        Ok(self.frames.pop_front().unwrap().ticket)
    }
    /// Admission requires the channel handshake AND all locally queued control
    /// frames published. Actual remote intent availability is tested by send.
    pub fn opened(&self)->bool{!self.poisoned&&self.endpoint.state()==State::Open&&self.frames.is_empty()}
    /// `submit` would accept a message now.
    pub fn can_submit(&self)->bool{self.opened()&&self.waiting.is_none()}
    /// Move the outer deadline later, for further commands on an open channel.
    /// Never earlier, never on a poisoned link.
    pub fn extend_deadline(&mut self,deadline:u64)->Result<()>{
        if self.poisoned{return Err(Error::Poisoned)}
        if deadline<self.deadline{return Err(Error::Invalid)}
        self.deadline=deadline;Ok(())
    }
    fn validate(packet:&[u8],incoming:bool)->Result<()> {
        let h=apr::Header::parse(packet)?;
        let (source,destination)=if incoming{(4,5)}else{(5,4)};
        if h.source_domain!=source || h.destination_domain!=destination
            || h.source_service!=h.destination_service || ![3,4,7,8].contains(&h.source_service)
            || incoming && h.message_type>1 || !incoming && h.message_type<2 {return Err(Error::Malformed)}
        if incoming && h.opcode==0x130d7{return Err(Error::Poisoned)}
        Ok(())
    }
    /// One bounded complete APR message. The actual native entry point, rather
    /// than this pure model, selects permitted operations and retains owners.
    pub fn submit(&mut self,packet:&[u8],epoch:u64,now:u64)->Result<u64>{
        self.check(epoch,now)?;
        if !self.opened() || self.waiting.is_some(){return Err(Error::Busy)}
        Self::validate(packet,false)?;
        let mut bytes=Vec::new();bytes.try_reserve_exact(packet.len()).map_err(|_|Error::Busy)?;
        bytes.extend_from_slice(packet);
        let ticket=self.next_ticket;self.next_ticket=ticket.checked_add(1).ok_or(Error::Invalid)?;
        self.waiting=Some(Message{ticket,bytes});
        self.pump(epoch,now)?;Ok(ticket)
    }
    pub fn pump(&mut self,epoch:u64,now:u64)->Result<()> {
        self.check(epoch,now)?;
        if !self.frames.is_empty(){return Ok(())}
        let Some(message)=self.waiting.as_ref()else{return Ok(())};
        match self.endpoint.send(&message.bytes){
            Ok(frames)=>{let ticket=self.waiting.take().unwrap().ticket;self.enqueue(frames,Some(ticket))},
            Err(wcn3990::Error::Busy)=>{
                match self.endpoint.request_intent(message.bytes.len()){
                    Ok(frame)=>self.enqueue(alloc::vec![frame],None),
                    Err(wcn3990::Error::Busy)=>Ok(()),
                    Err(_)=>self.fail(Error::Poisoned),
                }
            },
            Err(_)=>self.fail(Error::Poisoned),
        }
    }
    /// The platform peeks one complete frame, calls this once, then consumes it
    /// only on success. No partial parser input or unexpected edge is adopted.
    pub fn receive(&mut self,frame:&[u8],epoch:u64,now:u64)->Result<()> {
        self.check(epoch,now)?;
        if frame.len()>528{return self.fail(Error::Malformed)}
        let effects=match self.endpoint.receive(frame){Ok(e)=>e,Err(_)=>return self.fail(Error::Poisoned)};
        if !effects.transmit.is_empty(){self.enqueue(effects.transmit,None)?}
        match effects.event{
            Event::Packet(packet)=>{
                if let Err(e)=Self::validate(&packet,true){return self.fail(e)}
                if self.received.len()==RECEIVED{return self.fail(Error::Busy)}
                self.received.push_back(packet);
            },
            Event::Closed=>return self.fail(Error::Poisoned),
            _=>{},
        }
        Ok(())
    }
    pub fn take_packet(&mut self,epoch:u64,now:u64)->Result<Option<Vec<u8>>>{
        self.check(epoch,now)?;
        if !self.frames.is_empty() || self.waiting.is_some(){return Err(Error::Busy)}
        Ok(self.received.pop_front())
    }
    /// All queues AND actual matching remote command6/14 completions drained.
    /// This remains a protocol observation, never a hardware teardown receipt.
    pub fn drained(&self)->bool{
        !self.poisoned&&self.frames.is_empty()&&self.received.is_empty()&&self.waiting.is_none()&&self.endpoint.tx_drained()
    }
    /// A real write/read/doorbell error after issue is sticky. No rollback,
    /// retry, retransmission, owner release or watchdog renewal follows it.
    pub fn transport_failed(&mut self){self.poisoned=true;}
    pub fn poisoned(&self)->bool{self.poisoned}
    /// Read-only protocol state for diagnostics.
    pub fn endpoint(&self)->&Endpoint{&self.endpoint}
}
