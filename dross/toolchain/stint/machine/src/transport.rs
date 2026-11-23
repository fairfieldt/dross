//! Poll socket readiness below TLS, so buffered TLS and WebSocket frames are always drained.
//! A 100 ms event-loop tick can expire while idle; it must not cancel an in-flight netd read.
use dross_rt::{
    abi::event,
    deadline::{Deadline, Duration},
    owned::EventQueue,
    sys,
};
use std::{
    cell::Cell,
    io::{self, Read, Write},
    net::TcpStream,
    os::dross::net::SocketExt,
    rc::Rc,
};

pub struct Transport {
    queue: EventQueue,
    subscription: u64,
    rearm: bool,
    tick: Rc<Cell<u64>>,
    tcp: TcpStream,
}
impl Transport {
    pub fn new(tcp: TcpStream) -> io::Result<(Self, Rc<Cell<u64>>)> {
        let queue = EventQueue::create(1).map_err(native_error)?;
        let mask = event::SOCKET_READABLE
            | event::SOCKET_ERROR
            | event::SOCKET_HANGUP
            | event::PEER_CLOSED;
        let subscription = tcp.subscribe_readiness(queue.as_handle().as_raw().0, mask, 1)?;
        let tick = Rc::new(Cell::new(10_000));
        Ok((
            Self {
                queue,
                subscription,
                rearm: false,
                tick: tick.clone(),
                tcp,
            },
            tick,
        ))
    }
}
fn native_error(e: dross_rt::Error) -> io::Error {
    match e {
        dross_rt::Error::TimedOut => io::ErrorKind::TimedOut.into(),
        _ => io::Error::other(format!("socket readiness: {e:?}")),
    }
}
impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut events = [event::Event::default()];
        let rearm = if std::mem::take(&mut self.rearm) {
            std::slice::from_ref(&self.subscription)
        } else {
            &[]
        };
        let deadline = Deadline::from_now(Duration::from_millis(self.tick.get()));
        sys::event_wait(
            self.queue.as_handle().as_raw(),
            rearm,
            &mut events,
            deadline.as_monotonic_ns(),
        )
        .map_err(native_error)?;
        self.rearm = true;
        self.tcp.read(buf)
    }
}
impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}
