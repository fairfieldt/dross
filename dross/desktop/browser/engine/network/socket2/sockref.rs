use crate::Socket;
use std::fmt;
use std::marker::PhantomData;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::ops::Deref;

/// A lifetime-bound reference to a typed native std socket.
/// It does not copy, close or expose the socket's private capability slot.
pub struct SockRef<'socket> {
    socket: Socket,
    lifetime: PhantomData<&'socket Socket>,
}
impl Deref for SockRef<'_> {
    type Target = Socket;
    fn deref(&self) -> &Socket {
        &self.socket
    }
}
impl<'socket> From<&'socket TcpStream> for SockRef<'socket> {
    fn from(socket: &'socket TcpStream) -> Self {
        // SAFETY: PhantomData ties this private borrowed variant to socket;
        // dereferencing SockRef cannot move its Socket value out of the borrow.
        Self {
            socket: unsafe { Socket::borrow_tcp(socket) },
            lifetime: PhantomData,
        }
    }
}
impl<'socket> From<&'socket TcpListener> for SockRef<'socket> {
    fn from(socket: &'socket TcpListener) -> Self {
        // SAFETY: the holder's lifetime bounds every use of the typed pointer.
        Self {
            socket: unsafe { Socket::borrow_listener(socket) },
            lifetime: PhantomData,
        }
    }
}
impl<'socket> From<&'socket UdpSocket> for SockRef<'socket> {
    fn from(socket: &'socket UdpSocket) -> Self {
        // SAFETY: the holder's lifetime bounds every use of the typed pointer.
        Self {
            socket: unsafe { Socket::borrow_udp(socket) },
            lifetime: PhantomData,
        }
    }
}
impl<'socket> From<&'socket Socket> for SockRef<'socket> {
    fn from(socket: &'socket Socket) -> Self {
        // SAFETY: any nested borrowed variant remains bounded by this borrow.
        Self {
            socket: unsafe { Socket::borrow_socket(socket) },
            lifetime: PhantomData,
        }
    }
}
impl fmt::Debug for SockRef<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.socket.fmt(formatter)
    }
}
