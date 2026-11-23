//! Actual native CPU authority transport control, never a GPU implementation.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, Error, bootstrap::Bootstrap, println, sys, abi::{rights,vm},
    deadline::{Deadline,Duration}, owned::{Channel,Message}, fault::dispatch::{self,Packet}};
use oscar_native_supervisor::take_channel;
dross_rt::main!(main);
fn deadline() -> Deadline { Deadline::from_now(Duration::from_secs(5)) }
fn window_exchange(endpoint: Channel) -> Result<(), Error> {
    endpoint.try_send(Message::try_from_bytes(b"window-only")?).unwrap();
    let mut reply = endpoint.receive(deadline())?;
    assert_eq!(reply.bytes(), b"window-transport");
    let retired = reply.take_handle(0).unwrap();
    sys::channel_progress(retired.as_handle().as_raw())?;
    let retired = unsafe { Channel::from_raw(retired.into_raw()) };
    drop(endpoint);
    assert_eq!(retired.receive(deadline())?.bytes(), b"window-retired");
    Ok(())
}

fn run(mut b:Bootstrap)->Result<(),Error> {
    if b.value("role")==Some("window") {
        let window=take_channel(&mut b,"window")?;
        assert_eq!(window.receive(deadline())?.bytes(),b"window-only");
        let (retired_server,retired_client)=Channel::pair()?;
        let mut reply=Message::try_from_bytes(b"window-transport")?;
        reply.try_push_handle(retired_client.into_untyped()).unwrap();
        window.try_send(reply).unwrap();
        assert!(matches!(window.receive(deadline()),Err(Error::PeerClosed)));
        retired_server.try_send(Message::try_from_bytes(b"window-retired")?).unwrap();
        println!("servo-authority: final window peer closure before child exit PASS");
        return Ok(());
    }
    if b.value("role")==Some("factory") {
        let factory=take_channel(&mut b,"factory")?;
        let ready=take_channel(&mut b,"ready")?;
        ready.try_send(Message::try_from_bytes(b"ready")?).unwrap();
        let request=factory.receive(deadline())?;
        assert_eq!(request.bytes(), &[11,0,0,0,0,0,0,0]);
        assert_eq!(request.remaining_handles(),0);
        let (server,client)=Channel::pair()?;
        let mut reply=Message::try_from_bytes(&[0;8])?;
        reply.try_push_handle(client.into_untyped()).unwrap();
        factory.try_send(reply).unwrap();
        let request=server.receive(deadline())?;
        assert_eq!(request.bytes(),b"renderer-only");
        assert_eq!(request.remaining_handles(),0);
        let (retired_server,retired_client)=Channel::pair()?;
        let mut response=Message::try_from_bytes(b"cpu-transport")?;
        response.try_push_handle(retired_client.into_untyped()).unwrap();
        server.try_send(response).unwrap();
        // The child holds its process alive waiting for this separate ACK.
        // Thus an original renderer retained across supervise() cannot pass.
        assert!(matches!(server.receive(deadline()),Err(Error::PeerClosed)));
        retired_server.try_send(Message::try_from_bytes(b"renderer-retired")?).unwrap();
        println!("servo-authority: final renderer peer closure before child exit PASS");
        assert!(matches!(factory.receive(Deadline::IMMEDIATE),Err(Error::ShouldWait)|Err(Error::TimedOut)));
        println!("servo-authority: one CONNECT and restricted renderer transport PASS (CPU only)");
        return Ok(());
    }
    if b.value("role") == Some("reconnect-factory") {
        let factory = take_channel(&mut b, "factory")?;
        take_channel(&mut b, "ready")?.try_send(Message::try_from_bytes(b"ready")?).unwrap();
        for message in [b"first".as_slice(), b"second".as_slice()] {
            let request = factory.receive(deadline())?;
            assert_eq!(request.bytes(), &[11, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(request.remaining_handles(), 0);
            let (server, client) = Channel::pair()?;
            let mut reply = Message::try_from_bytes(&[0; 8])?;
            reply.try_push_handle(client.into_untyped()).unwrap();
            factory.try_send(reply).unwrap();
            assert_eq!(server.receive(deadline())?.bytes(), message);
            // Closing the server endpoint models the provider retiring its current renderer.
        }
        println!("servo-authority: two CONNECT requests served distinct renderer peers PASS");
        return Ok(());
    }
    if let Some(at) = b.handles.iter().position(|(key, _)| key == "vulkan-driver") {
        let (_, driver) = b.handles.swap_remove(at);
        assert!(sys::mem_size(driver)? >= 4096);
        assert!(matches!(sys::vm_map(driver, 0, 4096, 0, vm::READ | vm::WRITE), Err(Error::AccessDenied)));
        sys::close(driver)?;
        println!("servo-authority: read-only Vulkan driver granted PASS");
    }
    if b.value("program") == Some("oscar-native-renderer") {
        use dross_rt::protocol::gpu;
        assert_eq!(b.value("gpu-backend"), Some("vulkan"));
        assert!(b.value("gpu-bus").is_none() && b.value("LD_PRELOAD").is_none());
        let renderer = take_channel(&mut b, "gpu")?;
        renderer.try_send(Message::try_from_bytes(b"first")?).unwrap();
        assert!(matches!(renderer.receive(deadline()), Err(Error::PeerClosed)));
        let factory = take_channel(&mut b, gpu::FACTORY)?;
        let raw = gpu::connect(factory.as_handle().as_raw())?;
        sys::channel_progress(raw)?;
        // SAFETY: CONNECT returned an owned slot and channel_progress proved its type.
        let second = unsafe { Channel::from_raw(raw) };
        second.try_send(Message::try_from_bytes(b"second")?).unwrap();
        assert!(matches!(second.receive(deadline()), Err(Error::PeerClosed)));
        let endpoint = take_channel(&mut b, "window")?;
        window_exchange(endpoint)?;
        println!("servo-authority: native app reconnected after renderer loss PASS");
        return Ok(());
    }
    let window=b.value("arg")==Some("--window-fixture");
    assert_eq!(b.handles.len(),if window {7}else{4});
    assert!(b.handles.iter().all(|(k,_)|matches!(k.as_str(),"native-fault"|"app-control"|"gpu"|"asset/tls-roots") ||
        (window && matches!(k.as_str(),"window"|"font/noto-sans"|"font/noto-sans-bold"))));
    assert_eq!(b.value("arg"),Some(if window {"--window-fixture"}else{"--hardware"}));
    let fault=take_channel(&mut b,"native-fault")?;
    dispatch::send(&fault,Packet::hello(dispatch::HELLO))?;
    assert_eq!(dispatch::receive(&fault,deadline())?,Packet::hello(dispatch::READY));
    if window {
        window_exchange(take_channel(&mut b, "window")?)?;
    }
    let gpu=take_channel(&mut b,"gpu")?;
    // HANDLE_DUP intersects requested rights; it does not reject a superset.
    // Duplication cannot turn the received Channel into a Memory/resource.
    let duplicate=sys::dup(gpu.as_handle().as_raw(),rights::ALL)?;
    assert!(sys::mem_size(duplicate).is_err());
    sys::close(duplicate)?;
    gpu.try_send(Message::try_from_bytes(b"renderer-only")?).unwrap();
    let mut response=gpu.receive(deadline())?;
    assert_eq!(response.bytes(),b"cpu-transport");
    assert_eq!(response.remaining_handles(),1);
    let retired=response.take_handle(0).ok_or(Error::BadHandle)?;
    sys::channel_progress(retired.as_handle().as_raw())?;
    let retired=unsafe { Channel::from_raw(retired.into_raw()) };
    drop(gpu);
    assert_eq!(retired.receive(deadline())?.bytes(),b"renderer-retired");
    let roles:&[&str]=if window {&["asset/tls-roots","font/noto-sans","font/noto-sans-bold"]}
                                else {&["asset/tls-roots"]};
    for role in roles {
        let index=b.handles.iter().position(|(k,_)|k==role).unwrap();
        let memory=b.handles.swap_remove(index).1;
        let key=if *role=="asset/tls-roots" {"asset-bytes/tls-roots"}else if *role=="font/noto-sans" {"font-bytes/noto-sans"}else{"font-bytes/noto-sans-bold"};
        let declared=b.value(key).unwrap().parse::<u64>().unwrap();
        let span=declared.next_multiple_of(4096);
        assert_eq!(sys::mem_size(memory)?,span,"extra asset container pages escaped");
        let at=sys::vm_map(memory,0,span,0,vm::READ)?;
        for offset in declared..span {
            assert_eq!(unsafe{core::ptr::read_volatile((at as *const u8).add(offset as usize))},0,"asset padding leaked container bytes");
        }
        sys::vm_unmap(at,span)?;
        assert!(matches!(sys::vm_map(memory,0,4096,0,vm::READ|vm::WRITE),Err(Error::AccessDenied)));
        assert!(matches!(sys::vm_map(memory,0,4096,0,vm::READ|vm::EXECUTE),Err(Error::AccessDenied)));
        assert!(matches!(sys::dup(memory,rights::ALL),Err(Error::AccessDenied)));
        sys::close(memory)?;
    }
    if window {println!("servo-authority: font and CA snapshots are bounded, RO and non-duplicable PASS");}
    println!("servo-authority: supervised child has only renderer, RO asset and private controls PASS");
    Ok(())
}
fn main(handle:Handle)->i32 {
    let b=Bootstrap::read(handle).unwrap();sys::close(handle).unwrap();
    match run(b) {Ok(())=>0,Err(e)=>{println!("servo-authority: failed {e:?}");1}}
}
