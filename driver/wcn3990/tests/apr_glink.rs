use wcn3990::{Error, glink::{Endpoint, Event, Header, State}};
fn control(command:u16,channel:u16,value:u32)->Vec<u8>{Header{command,channel,value}.encode()}
fn remote_open(name:&[u8])->Vec<u8>{let mut b=control(2,7,name.len() as u32);b.extend_from_slice(name);b.resize((b.len()+7)&!7,0);b}
fn opened()->Endpoint{
    let mut e=Endpoint::apr_audio(1).unwrap();e.begin().unwrap();
    let out=e.receive(&control(1,1,1)).unwrap();
    let mut expected=control(2,1,14);expected.extend_from_slice(b"apr_audio_svc\0");expected.resize(24,0);
    assert_eq!(out.transmit,vec![expected]);
    assert_eq!(e.receive(&remote_open(b"IPCRTR\0")).unwrap().event,Event::OtherChannel);
    e.receive(&remote_open(b"apr_audio_svc\0")).unwrap();
    let out=e.receive(&control(4,1,0)).unwrap();assert_eq!(out.event,Event::Opened);assert_eq!(out.transmit.len(),20);
    for (n,b) in out.transmit.iter().enumerate(){assert_eq!(Header::parse(b).unwrap(),Header{command:5,channel:1,value:1});assert_eq!(&b[8..12],&512u32.to_le_bytes());assert_eq!(&b[12..],&((n+1)as u32).to_le_bytes());}
    assert_eq!(e.state(),State::Open);e
}
#[test]
fn fixed_audio_name_and_twenty_source_sized_intents(){let _=opened();}
#[test]
fn apr_bounds_and_remote_completion_are_independent_of_local_publication(){
    let mut e=opened();assert_eq!(e.send(&[0;513]),Err(Error::Length));assert_eq!(e.request_intent(513),Err(Error::Range));
    let mut intent=control(5,7,1);intent.extend_from_slice(&512u32.to_le_bytes());intent.extend_from_slice(&99u32.to_le_bytes());e.receive(&intent).unwrap();
    assert!(e.tx_drained());let out=e.send(&[0;512]).unwrap();assert_eq!(out.len(),1);assert!(!e.tx_drained());
    assert!(e.receive(&control(14,8,99)).is_err());assert!(!e.tx_drained());e.receive(&control(14,7,99)).unwrap();assert!(e.tx_drained());
}
#[test]
fn modem_default_constructor_wire_profile_is_unchanged(){
    let mut e=Endpoint::new(1).unwrap();e.begin().unwrap();let out=e.receive(&control(1,1,1)).unwrap();
    assert_eq!(out.transmit,vec![{let mut b=control(2,1,7);b.extend_from_slice(b"IPCRTR\0");b.resize(16,0);b}]);
    assert_eq!(e.receive(&remote_open(b"apr_audio_svc\0")).unwrap().event,Event::OtherChannel);
    e.receive(&remote_open(b"IPCRTR\0")).unwrap();let out=e.receive(&control(4,1,0)).unwrap();assert_eq!(out.transmit.len(),5);
    for b in out.transmit {assert_eq!(&b[8..12],&1024u32.to_le_bytes());}
}
#[test]
fn diagnostic_getters_follow_negotiation_open_and_intent_use(){
    let mut e=Endpoint::apr_audio(1).unwrap();assert_eq!(e.features(),1);assert!(!e.open_acked());e.begin().unwrap();
    e.receive(&control(0,1,0)).unwrap();assert_eq!(e.features(),0);
    let mut e=opened();assert!(e.open_acked());assert_eq!(e.free_remote_intents(),0);
    let mut intent=control(5,7,2);for id in [98u32,99]{intent.extend_from_slice(&512u32.to_le_bytes());intent.extend_from_slice(&id.to_le_bytes());}
    e.receive(&intent).unwrap();assert_eq!(e.free_remote_intents(),2);e.send(&[0;20]).unwrap();assert_eq!(e.free_remote_intents(),1);
}
