//! Actual native CPU authority transport control, never a GPU implementation.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, Error, bootstrap::Bootstrap, println, sys, abi::{rights,vm},
    deadline::{Deadline,Duration}, owned::{Channel,Message}, fault::dispatch::{self,Packet}};
use oscar_native_supervisor::take_channel;
dross_rt::main!(main);
fn deadline() -> Deadline { Deadline::from_now(Duration::from_secs(5)) }
fn run(mut b:Bootstrap)->Result<(),Error> {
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
    assert_eq!(b.handles.len(),4);
    assert!(b.handles.iter().all(|(k,_)|matches!(k.as_str(),"native-fault"|"app-control"|"gpu"|"asset/tls-roots")));
    assert_eq!(b.value("arg"),Some("--hardware"));
    let fault=take_channel(&mut b,"native-fault")?;
    dispatch::send(&fault,Packet::hello(dispatch::HELLO))?;
    assert_eq!(dispatch::receive(&fault,deadline())?,Packet::hello(dispatch::READY));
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
    let index=b.handles.iter().position(|(k,_)|k=="asset/tls-roots").unwrap();
    let memory=b.handles.swap_remove(index).1;
    assert!(sys::mem_size(memory)?>0);
    assert!(matches!(sys::vm_map(memory,0,4096,0,vm::READ|vm::WRITE),Err(Error::AccessDenied)));
    assert!(matches!(sys::vm_map(memory,0,4096,0,vm::READ|vm::EXECUTE),Err(Error::AccessDenied)));
    assert!(matches!(sys::dup(memory,rights::ALL),Err(Error::AccessDenied)));
    sys::close(memory)?;
    println!("servo-authority: supervised child has only renderer, RO asset and private controls PASS");
    Ok(())
}
fn main(handle:Handle)->i32 {
    let b=Bootstrap::read(handle).unwrap();sys::close(handle).unwrap();
    match run(b) {Ok(())=>0,Err(e)=>{println!("servo-authority: failed {e:?}");1}}
}
