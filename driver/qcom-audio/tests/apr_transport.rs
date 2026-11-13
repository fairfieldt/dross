use qcom_audio::{Error, apr_transport::Link, q6core};
use wcn3990::glink::Header;
fn control(command:u16,channel:u16,value:u32)->Vec<u8>{Header{command,channel,value}.encode()}
fn flush(link:&mut Link)->Vec<u64>{
    let mut tickets=Vec::new();
    while let Some((seq,_))=link.front(){if let Some(t)=link.published(seq,7,1).unwrap(){tickets.push(t)}}tickets
}
fn data(intent:u32,packet:&[u8])->Vec<u8>{
    let mut b=control(9,7,intent);b.extend_from_slice(&(packet.len()as u32).to_le_bytes());b.extend_from_slice(&0u32.to_le_bytes());b.extend_from_slice(packet);b.resize((b.len()+7)&!7,0);b
}
fn opened(intents:bool)->Link{
    let mut l=Link::new(7,0,8_000_000).unwrap();assert!(!l.opened());flush(&mut l);
    l.receive(&control(1,1,1),7,1).unwrap();flush(&mut l);
    let mut open=control(2,7,14);open.extend_from_slice(b"apr_audio_svc\0");open.resize(24,0);
    l.receive(&open,7,1).unwrap();flush(&mut l);l.receive(&control(4,1,0),7,1).unwrap();assert!(!l.opened());flush(&mut l);assert!(l.opened());
    if intents{let mut b=control(5,7,1);b.extend_from_slice(&512u32.to_le_bytes());b.extend_from_slice(&99u32.to_le_bytes());l.receive(&b,7,1).unwrap();}l
}
fn request()->Vec<u8>{q6core::Query::new(7,1).unwrap().take_request(1).unwrap().to_vec()}
fn response()->Vec<u8>{let mut p=request();p.resize(24,0);p[0..2].copy_from_slice(&0x150u16.to_le_bytes());p[2..4].copy_from_slice(&24u16.to_le_bytes());p[5]=4;p[9]=5;p[16..20].copy_from_slice(&q6core::STATE_RESPONSE.to_le_bytes());p[20..].copy_from_slice(&1u32.to_le_bytes());p}
#[test]
fn full_glink_core_exchange_requires_real_publication_and_peer_completion(){
    let mut l=opened(true);let mut q=q6core::Query::new(7,1).unwrap();let p=q.take_request(1).unwrap();
    let ticket=l.submit(&p,7,1).unwrap();assert!(!l.drained());let (seq,frame)=l.front().unwrap();let saved=frame.to_vec();assert_eq!(&frame[16..36],&p);assert_eq!(l.front().unwrap().1,saved);
    l.receive(&data(1,&response()),7,1).unwrap();assert_eq!(l.take_packet(7,1),Err(Error::Busy));
    assert_eq!(l.published(seq,7,1),Ok(Some(ticket)));flush(&mut l);
    let p=l.take_packet(7,1).unwrap().unwrap();assert_eq!(q.response(1,&p),Ok(Some(1)));
    assert!(!l.drained(),"APR state response is not GLINK TX completion");l.receive(&control(14,7,99),7,1).unwrap();assert!(l.drained());
}
#[test]
fn intent_backpressure_retains_exact_message_and_requests_only_once(){
    let mut l=opened(false);let p=request();let ticket=l.submit(&p,7,1).unwrap();let (_,frame)=l.front().unwrap();assert_eq!(Header::parse(frame).unwrap().command,7);flush(&mut l);
    for _ in 0..10{l.pump(7,1).unwrap();assert!(l.front().is_none())}
    l.receive(&control(8,7,1),7,1).unwrap();let mut b=control(5,7,1);b.extend_from_slice(&512u32.to_le_bytes());b.extend_from_slice(&99u32.to_le_bytes());l.receive(&b,7,1).unwrap();l.pump(7,1).unwrap();assert_eq!(&l.front().unwrap().1[16..36],&p);assert_eq!(flush(&mut l),vec![ticket]);
}
#[test]
fn wrong_publication_or_partial_io_never_replays_or_reports_drain(){
    let mut l=opened(true);l.submit(&request(),7,1).unwrap();let seq=l.front().unwrap().0;
    assert_eq!(l.published(seq+1,7,1),Err(Error::Invalid));assert!(l.poisoned());assert!(!l.drained());assert!(l.front().is_none());assert_eq!(l.pump(7,1),Err(Error::Poisoned));
    let mut l=opened(true);l.submit(&request(),7,1).unwrap();l.transport_failed();assert_eq!(l.pump(7,1),Err(Error::Poisoned));assert!(!l.drained());
}
#[test]
fn stale_epoch_deadline_reversed_and_stopped_time_are_bounded(){
    assert!(Link::new(0,0,10).is_err());assert!(Link::new(7,10,10).is_err());
    let mut l=Link::new(7,0,10).unwrap();assert_eq!(l.pump(7,10),Err(Error::Timeout));
    let mut l=opened(true);assert_eq!(l.pump(8,1),Err(Error::Invalid));assert!(l.poisoned());
    let mut l=opened(true);l.pump(7,2).unwrap();assert_eq!(l.pump(7,1),Err(Error::Timeout));
    let mut l=Link::new(7,0,8_000_000).unwrap();assert_eq!(l.pump(7,5_000_000),Err(Error::Timeout));
    let mut l=opened(true);let mut expired=false;for _ in 0..1_100_000{if l.pump(7,1).is_err(){expired=true;break}}assert!(expired&&l.poisoned());
}
#[test]
fn malformed_foreign_and_reset_packets_poison_instead_of_becoming_audio_ready(){
    for (at,value) in [(2,23),(5,5),(4,6),(8,4)]{
        let mut l=opened(true);let mut p=response();p[at]=value;assert!(l.receive(&data(1,&p),7,1).is_err());assert!(l.poisoned());assert!(!l.drained());
    }
    let mut l=opened(true);let mut p=response();p[16..20].copy_from_slice(&0x130d7u32.to_le_bytes());assert_eq!(l.receive(&data(1,&p),7,1),Err(Error::Poisoned));
    let mut l=opened(true);assert!(l.receive(&control(3,7,0),7,1).is_err());assert!(l.poisoned());
}
#[test]
fn received_queue_is_bounded_and_queued_controls_do_not_forge_packet_consumption(){
    let mut l=opened(true);
    for _ in 0..20{l.receive(&data(1,&response()),7,1).unwrap();assert_eq!(l.take_packet(7,1),Err(Error::Busy));flush(&mut l);}
    assert_eq!(l.receive(&data(1,&response()),7,1),Err(Error::Busy));assert!(l.poisoned());
}
