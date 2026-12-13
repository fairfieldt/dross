//! Actual Server routing and actual Window::poll decoding; only transport/memory are modeled.
extern crate alloc;
extern crate self as dross_rt;

pub use dross_abi::Error;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle(pub u32);

#[allow(dead_code)]
#[path = "../src/window.rs"]
mod receiver;

/// window.rs's trace marks (src/trace.rs) are system calls, which the model has none of.
mod trace {
    pub fn app_input(_: u32, _: u32) {}
    pub fn app_present(_: u32, _: u32, _: &[oscar_desktop::canvas::Rect]) {}
}

use oscar_desktop::{
    protocol::{Input, Message, Packet, TouchPhase, TouchPoint},
    server::{BORDER, Server, TITLE_H},
};
use receiver::{Event, Window};
use std::{cell::RefCell, collections::VecDeque};

struct Transport {
    server: Server,
    incoming: VecDeque<(Vec<u8>, Vec<Handle>)>,
    surface: Vec<u8>,
}
thread_local! {
    static IO: RefCell<Transport> = RefCell::new(Transport {
        server: Server::new(1080, 2280).unwrap(), incoming: VecDeque::new(), surface: Vec::new(),
    });
}

// No Dross syscalls or device operations execute on the host. Window::open and
// Window::poll are included unchanged above; the model implements their transport only.
pub mod sys {
    use super::*;
    pub fn after_ms(ms: u64) -> u64 {
        ms * 1_000_000
    }
    pub fn channel_write(channel: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), Error> {
        assert_eq!(channel, Handle(1));
        assert!(handles.is_empty());
        let packet = Packet::decode(bytes).unwrap();
        IO.with(|io| {
            let mut io = io.borrow_mut();
            let deliveries = io.server.request(7, packet);
            for delivery in deliveries {
                assert_eq!(delivery.client, 7);
                let mut handles = Vec::new();
                if let Message::CreatedShared { width, height } = delivery.packet.message {
                    io.surface = vec![
                        0;
                        (u64::from(width) * u64::from(height) * 4).next_multiple_of(4096)
                            as usize
                    ];
                    handles.push(Handle(2));
                }
                io.incoming
                    .push_back((delivery.packet.encode().unwrap(), handles));
            }
        });
        Ok(())
    }
    pub fn channel_read(
        channel: Handle,
        bytes: &mut [u8],
        handles: &mut [Handle],
        _: u64,
    ) -> Result<(usize, usize), Error> {
        assert_eq!(channel, Handle(1));
        IO.with(|io| {
            let Some((packet, attached)) = io.borrow_mut().incoming.pop_front() else {
                return Err(Error::ShouldWait);
            };
            assert!(packet.len() <= bytes.len() && attached.len() <= handles.len());
            bytes[..packet.len()].copy_from_slice(&packet);
            handles[..attached.len()].copy_from_slice(&attached);
            Ok((packet.len(), attached.len()))
        })
    }
    pub fn mem_size(handle: Handle) -> Result<u64, Error> {
        assert_eq!(handle, Handle(2));
        IO.with(|io| Ok(io.borrow().surface.len() as u64))
    }
    pub fn vm_map(
        handle: Handle,
        offset: u64,
        len: u64,
        address: u64,
        _: u64,
    ) -> Result<u64, Error> {
        assert_eq!((handle, offset, address), (Handle(2), 0, 0));
        IO.with(|io| {
            let mut io = io.borrow_mut();
            assert_eq!(len, io.surface.len() as u64);
            Ok(io.surface.as_mut_ptr() as u64)
        })
    }
    pub fn vm_control(_: u64, _: u64, _: u64, _: u64) -> Result<u64, Error> {
        Err(Error::BadSyscall)
    }
    pub fn vm_unmap(_: u64, _: u64) -> Result<(), Error> {
        Ok(())
    }
    pub fn close(_: Handle) -> Result<(), Error> {
        Ok(())
    }
    pub fn channel_create() -> Result<(Handle, Handle), Error> {
        panic!("unexpected channel creation")
    }
    pub fn mem_create(_: u64, _: u64) -> Result<Handle, Error> {
        panic!("unexpected memory allocation")
    }
}

fn frame(time: u64, points: &[(u32, i32, i32)], cancel: bool) -> Input {
    let mut contacts = [TouchPoint::default(); 16];
    for (dst, &(id, x, y)) in contacts.iter_mut().zip(points) {
        *dst = TouchPoint { id, x, y };
    }
    Input::TouchFrame {
        device: 1,
        time,
        count: points.len() as u8,
        contacts,
        cancel,
    }
}

fn route(input: Input, client: &mut Window) -> Vec<Input> {
    // Decode the trusted seat's actual wire packet before the real Server sees it.
    let packet =
        Packet::decode(&Packet::new(0, 0, Message::Input(input)).encode().unwrap()).unwrap();
    let Message::Input(input) = packet.message else {
        panic!("seat packet")
    };
    IO.with(|io| {
        let mut io = io.borrow_mut();
        for delivery in io.server.input(input) {
            assert_eq!(delivery.client, 7);
            io.incoming
                .push_back((delivery.packet.encode().unwrap(), Vec::new()));
        }
    });
    let mut events = Vec::new();
    loop {
        match client.poll(0) {
            Ok(Some(Event::Input(input))) => events.push(input),
            Ok(Some(_)) | Ok(None) => {}
            Err(Error::ShouldWait) => return events,
            Err(e) => panic!("actual Window::poll: {e:?}"),
        }
    }
}

#[test]
fn complete_frames_reach_real_client_as_pointer_transitions_and_cancel() {
    IO.with(|io| io.borrow_mut().server.set_input_service(99, true));
    let mut client = Window::open(Handle(1), 300, 400, "Touch test").unwrap();
    let (x, y) = IO.with(|io| {
        let io = io.borrow();
        let id = io.server.focused().unwrap();
        let (x, y, _, _) = io.server.window_rect(id).unwrap();
        (x + BORDER as i32 + 30, y + TITLE_H as i32 + 40)
    });
    assert!(
        route(frame(1, &[], false), &mut client).is_empty(),
        "empty seed does not synthesize input"
    );
    assert_eq!(
        route(frame(2, &[(4, x, y)], false), &mut client),
        [Input::Pointer {
            x: 30,
            y: 40,
            down: true
        }]
    );
    assert!(
        route(frame(3, &[(4, x, y)], false), &mut client).is_empty(),
        "identical complete frame is not a new move"
    );
    assert_eq!(
        route(frame(4, &[(4, x + 8, y + 9)], false), &mut client),
        [Input::Pointer {
            x: 38,
            y: 49,
            down: true
        }]
    );
    assert_eq!(
        route(frame(5, &[], false), &mut client),
        [Input::Pointer {
            x: 38,
            y: 49,
            down: false
        }]
    );
    assert!(
        route(frame(6, &[], false), &mut client).is_empty(),
        "repeated empty frame is not another release"
    );

    assert_eq!(
        route(frame(7, &[(8, x, y)], false), &mut client),
        [Input::Pointer {
            x: 30,
            y: 40,
            down: true
        }]
    );
    assert_eq!(
        route(frame(8, &[], true), &mut client),
        [Input::Touch {
            device: 1,
            id: 8,
            x,
            y,
            phase: TouchPhase::Cancel,
            time: 8
        }],
        "cancel preserves its kind, never becomes a pointer release/click"
    );
    assert!(
        route(frame(9, &[], true), &mut client).is_empty(),
        "second cancel has no captured contact"
    );
    assert_eq!(
        route(frame(10, &[(9, x, y)], false), &mut client),
        [Input::Pointer {
            x: 30,
            y: 40,
            down: true
        }],
        "cancel cleared the previous primary/capture"
    );
    assert_eq!(
        route(frame(11, &[], false), &mut client),
        [Input::Pointer {
            x: 30,
            y: 40,
            down: false
        }]
    );
}
