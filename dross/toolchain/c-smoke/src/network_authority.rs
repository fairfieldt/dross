//! Native std/Mio dependency boundary: no factory means no network authority.
use std::{io::ErrorKind, net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket}, time::Duration};
fn main() {
    dross_c_runtime::link();
    assert!(!dross_host::has_network() && !dross_host::has_tcp() && !dross_host::has_resolver());
    let target: SocketAddr = "127.0.0.1:1".parse().unwrap();
    assert_eq!(TcpStream::connect_timeout(&target, Duration::from_millis(50)).unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(TcpListener::bind("127.0.0.1:0").unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(UdpSocket::bind("127.0.0.1:0").unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(("closure.invalid",80).to_socket_addrs().err().unwrap().kind(), ErrorKind::PermissionDenied);
    println!("native-network-authority: TCP/UDP/DNS denied without explicit factories PASS");
    dross_c_runtime::finish();
}
