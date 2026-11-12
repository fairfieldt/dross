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
    assert_eq!(e.receive(&control(14,8,99)).unwrap().event,Event::OtherChannel);assert!(!e.tx_drained());e.receive(&control(14,7,99)).unwrap();assert!(e.tx_drained());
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
fn intents(channel:u16,pairs:&[(u32,u32)])->Vec<u8>{let mut b=control(5,channel,pairs.len() as u32);for &(size,id) in pairs{b.extend_from_slice(&size.to_le_bytes());b.extend_from_slice(&id.to_le_bytes());}b}
/// adsp-apr-1: the ADSP announced more than 64 intents on apr_audio_svc, one
/// per command. Linux qcom_glink_handle_intent stores what it can and logs the
/// rest; it never closes the edge.
#[test]
fn apr_keeps_64_remote_intents_and_ignores_more_duplicates_and_unusable_ones(){
    let mut e=opened();
    for id in 0..64u32{let out=e.receive(&intents(7,&[(512,100+id)])).unwrap();assert!(out.transmit.is_empty());}
    assert_eq!((e.free_remote_intents(),e.ignored_intents()),(64,0));
    e.send(&[0;20]).unwrap();
    for id in 64..70u32{e.receive(&intents(7,&[(512,100+id)])).unwrap();}
    assert_eq!((e.free_remote_intents(),e.ignored_intents()),(63,6));
    e.receive(&control(14,7,100)).unwrap();assert_eq!(e.free_remote_intents(),64);
    let mut e=opened();
    e.receive(&intents(7,&[(512,1),(512,1),(0,2),(70_000,3),(16,4)])).unwrap();
    assert_eq!((e.free_remote_intents(),e.ignored_intents()),(2,3));
    // One INTENT command with more than 64 pairs, as Linux accepts.
    let many:Vec<(u32,u32)>=(0..100).map(|n|(512,500+n)).collect();
    let mut e=opened();e.receive(&intents(7,&many)).unwrap();assert_eq!((e.free_remote_intents(),e.ignored_intents()),(64,36));
    assert_eq!(wcn3990::glink::wire_size(&intents(7,&many)[..16]),Err(Error::Length),"modem size limit unchanged");
}
/// Linux drops commands for channels it has no endpoint on; the ADSP opens
/// five channels besides apr_audio_svc.
#[test]
fn apr_drops_commands_for_channels_it_does_not_serve(){
    let mut e=opened();
    let mut data=control(9,22,1);data.extend_from_slice(&8u32.to_le_bytes());data.extend_from_slice(&0u32.to_le_bytes());data.extend_from_slice(&[0xab;8]);
    for frame in [intents(20,&[(1024,7)]),control(15,21,3),data,control(14,20,1),control(6,20,1),control(7,21,64),control(8,22,1),control(3,23,0),control(11,9,0)]{
        let out=e.receive(&frame).unwrap();assert_eq!(out.event,Event::OtherChannel);assert!(out.transmit.is_empty());
    }
    assert_eq!((e.foreign_commands(),e.free_remote_intents(),e.state()),(9,0,State::Open));
    // Its own channel stays strict: an unknown intent completion is still an error.
    assert!(e.receive(&control(14,7,1)).is_err());
    // Intents may come before both opens finish, as Linux stores them.
    let mut e=Endpoint::apr_audio(1).unwrap();e.begin().unwrap();e.receive(&control(1,1,1)).unwrap();
    e.receive(&remote_open(b"apr_audio_svc\0")).unwrap();e.receive(&intents(7,&[(512,9)])).unwrap();
    assert_eq!(e.free_remote_intents(),1);e.receive(&control(4,1,0)).unwrap();assert_eq!(e.state(),State::Open);
}
/// The modem profile, proven on the phone (wlfw-qmi-2), keeps every strict check.
#[test]
fn modem_profile_still_refuses_extra_and_foreign_intents(){
    let open=||{let mut e=Endpoint::new(1).unwrap();e.begin().unwrap();e.receive(&control(1,1,1)).unwrap();e.receive(&remote_open(b"IPCRTR\0")).unwrap();e.receive(&control(4,1,0)).unwrap();e};
    let mut e=open();for id in 0..64u32{e.receive(&intents(7,&[(1024,id)])).unwrap();}
    assert_eq!(e.receive(&intents(7,&[(1024,64)])).err(),Some(Error::Range));
    let mut e=open();assert_eq!(e.receive(&intents(8,&[(1024,1)])).err(),Some(Error::Correlation));
    let mut e=open();assert_eq!(e.receive(&intents(7,&[(1024,1),(1024,1)])).err(),Some(Error::Range));
    let mut e=open();assert_eq!(e.receive(&control(14,8,1)).err(),Some(Error::Correlation));
    let many:Vec<(u32,u32)>=(0..65).map(|n|(1024,n)).collect();
    let mut e=open();assert_eq!(e.receive(&intents(7,&many)).err(),Some(Error::Length));
    assert_eq!((e.ignored_intents(),e.foreign_commands()),(0,0));
}
