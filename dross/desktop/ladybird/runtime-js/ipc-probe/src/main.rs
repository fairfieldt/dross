extern crate dross_host;
use std::{sync::Arc, time::{Duration, Instant}};
use dross_rt::{sys, Handle};
use ladybird_dross_platform::{OwnedHandle, Memory, lifeline};
use libipc_rust::{Attachment, transport_native::TransportNative};
fn pair() -> (TransportNative,TransportNative) {
    let (a,b) = TransportNative::create_paired().unwrap(); (a,TransportNative::new(b).unwrap())
}
fn payload_and_lifetime() {
    let (a,b) = pair();
    for size in [0,1,65512,65513,2*1024*1024] {
        let bytes: Vec<_> = (0..size).map(|n| (n ^ n >> 8) as u8).collect();
        a.post_message(bytes.clone(), vec![]).unwrap(); b.post_message(bytes.clone(), vec![]).unwrap();
        assert_eq!(a.receive().unwrap().bytes(), bytes); assert_eq!(b.receive().unwrap().bytes(), bytes);
    }
    let memory = Memory::from_handle(Memory::copy_readonly(b"immutable payload").unwrap()).unwrap();
    assert!(memory.map(true).is_err(), "received memory has no write authority");
    assert_eq!(&memory.map(false).unwrap().bytes()[..17], b"immutable payload");
    let (token,monitor) = lifeline().unwrap();
    let attachments = (0..16000).map(|_| Attachment::from_handle(token.try_clone().unwrap())).collect();
    drop(token); a.post_message(vec![7;70000], attachments).unwrap();
    let message = b.receive().unwrap(); assert_eq!(message.bytes(), vec![7;70000]);
    assert_eq!(message.attachments.len(),16000); assert!(!monitor.peer_closed().unwrap());
    drop(message); assert!(monitor.peer_closed().unwrap());
    println!("ladybird-ipc: bidirectional inline/shared-memory payloads and 16000 capabilities passed");
}
fn concurrent_order_and_eof() {
    let (a,b) = pair(); let a = Arc::new(a); let mut producers = Vec::new();
    for producer in 0..4u32 {
        let a = a.clone(); producers.push(std::thread::spawn(move || {
            for sequence in 0..300u32 {
                let mut bytes=producer.to_le_bytes().to_vec(); bytes.extend(sequence.to_le_bytes());
                a.post_message_wait(bytes, vec![]).unwrap();
            }
        }));
    }
    let mut next = [0u32;4];
    for _ in 0..1200 {
        let message=b.receive().unwrap(); let bytes=message.bytes();
        let producer=u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let sequence=u32::from_le_bytes(bytes[4..].try_into().unwrap());
        assert_eq!(sequence,next[producer]); next[producer]+=1;
    }
    for producer in producers { producer.join().unwrap(); }
    a.post_message(vec![99],vec![]).unwrap(); a.close_after_sending_all_pending_messages();
    assert!(!b.incoming_eof(), "the final queued message must precede consumer EOF");
    assert_eq!(b.receive().unwrap().bytes(),[99]); assert!(b.receive().is_none());
    assert!(b.incoming_eof());
    println!("ladybird-ipc: concurrent ordering, bounded backpressure and EOF drain passed");
}
fn malformed_partial_and_transfer() {
    let (a,b)=sys::channel_create().unwrap();
    let receiver=TransportNative::new(unsafe { OwnedHandle::from_raw(b.0 as i32) }).unwrap();
    let (token,monitor)=lifeline().unwrap(); let mut frame=Vec::new();
    for word in [u32::from_le_bytes(*b"LBNC"),1,0,8,2,0] { frame.extend(word.to_le_bytes()); }
    sys::channel_write(a,&frame,&[Handle(token.into_raw() as u32)]).unwrap(); sys::close(a).unwrap();
    assert!(receiver.receive().is_none());
    assert!(monitor.peer_closed().unwrap(),"truncated message releases every received capability");
    let (a,b)=pair(); a.post_message(vec![1],vec![]).unwrap(); b.wait_until_readable(None);
    let handle=b.release_for_transfer().unwrap(); assert_eq!(b.try_receive().unwrap().bytes(),[1]);
    let adopted=TransportNative::new(handle).unwrap();
    a.post_message(vec![2],vec![]).unwrap(); assert_eq!(adopted.receive().unwrap().bytes(),[2]);
    println!("ladybird-ipc: truncated-message cleanup and live channel handoff passed");
}
fn cancellation() {
    let (a,b)=pair(); let a=Arc::new(a); let sender=a.clone();
    let producer=std::thread::spawn(move || {
        for _ in 0..10000 { if sender.post_message_wait(vec![0;4096],vec![]).is_err() { return; } }
        panic!("receiver without consumer must eventually apply backpressure");
    });
    std::thread::sleep(Duration::from_millis(100));
    let start=Instant::now(); a.close(); producer.join().unwrap(); b.close();
    assert!(start.elapsed()<Duration::from_secs(2));
    println!("ladybird-ipc: blocked IO cancellation passed");
    let (a,b)=pair(); let a=Arc::new(a);
    let closers:Vec<_>=(0..4).map(|_| { let a=a.clone(); std::thread::spawn(move||a.close()) }).collect();
    for closer in closers { closer.join().unwrap(); }
    assert!(b.receive().is_none());
    println!("ladybird-ipc: concurrent close joins IO before releasing capabilities passed");
}
fn barrier_and_interruption() {
    let (a,b)=pair();
    for i in 0..128u32 { a.post_message(i.to_le_bytes().to_vec(),vec![]).unwrap(); }
    a.flush(); let mut next=0u32;
    b.synchronize(|m| { assert_eq!(m.bytes(),next.to_le_bytes()); next+=1; });
    assert_eq!(next,128);
    let b=Arc::new(b); let reader=b.clone();
    let wait=std::thread::spawn(move || reader.wait_until_readable(None));
    std::thread::sleep(Duration::from_millis(10)); b.interrupt_wait_until_readable(); wait.join().unwrap();
    println!("ladybird-ipc: receive barrier and interrupted wait passed");
}
fn main() {
    dross_c_runtime::link();
    payload_and_lifetime(); concurrent_order_and_eof(); malformed_partial_and_transfer(); cancellation(); barrier_and_interruption();
    dross_c_runtime::finish(); println!("ladybird-ipc: native capability transport acceptance passed");
}
