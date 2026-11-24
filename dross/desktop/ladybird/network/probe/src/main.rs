extern crate dross_host;
use std::{
    io::{Read, Write},
    net::{TcpListener, UdpSocket},
    time::{Duration, Instant},
};
unsafe extern "C" {
    fn ladybird_network_certificates(
        good: *mut *const u8,
        good_size: *mut usize,
        wrong: *mut *const u8,
        wrong_size: *mut usize,
    ) -> i32;
    fn ladybird_network_certificates_free();
    fn ladybird_network_tls_server(id: i32, accepted: bool) -> i32;
    fn ladybird_network_tls_client(port: u16, mode: i32) -> i32;
    fn ladybird_network_curl(port: u16, mode: i32) -> i32;
    fn ladybird_network_https_server(id: i32, accepted: bool) -> i32;
    fn ladybird_network_curl_wake() -> i32;
    fn ladybird_network_core_echo(port: u16) -> i32;
    fn ladybird_dross_socket_wait(id: i32, write: bool, timeout: i32) -> i32;
    fn ladybird_dross_socket_close(id: i32) -> i32;
}
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut bytes = [0; 6];
        stream.read_exact(&mut bytes).unwrap();
        stream.write_all(&bytes).unwrap();
    });
    assert_eq!(unsafe { ladybird_network_core_echo(port) }, 0);
    server.join().unwrap();
    println!("ladybird-network: native TCP, resolver and Core socket notifier passed");
    let (mut good, mut wrong) = (core::ptr::null(), core::ptr::null());
    let (mut good_size, mut wrong_size) = (0, 0);
    assert_eq!(
        unsafe {
            ladybird_network_certificates(&mut good, &mut good_size, &mut wrong, &mut wrong_size)
        },
        0
    );
    std::fs::write("/test-ca.pem", unsafe {
        core::slice::from_raw_parts(good, good_size)
    })
    .unwrap();
    std::fs::write("/wrong-ca.pem", unsafe {
        core::slice::from_raw_parts(wrong, wrong_size)
    })
    .unwrap();
    for mode in 0..3 {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let socket = ladybird_native_core::adopt_tcp_stream(stream).unwrap();
            unsafe { ladybird_network_tls_server(socket.as_raw(), mode == 0) }
        });
        assert_eq!(
            unsafe { ladybird_network_tls_client(port, mode) },
            0,
            "TLS mode {mode}"
        );
        assert_eq!(server.join().unwrap(), 0, "TLS server mode {mode}");
    }
    for mode in 0..3 {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            if mode == 0 {
                let mut request = [0; 4096];
                let mut used = 0;
                loop {
                    let n = stream.read(&mut request[used..]).unwrap();
                    assert!(n > 0);
                    used += n;
                    if request[..used].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nnative-curl").unwrap();
                0
            } else {
                let socket = ladybird_native_core::adopt_tcp_stream(stream).unwrap();
                unsafe { ladybird_network_https_server(socket.as_raw(), mode == 1) }
            }
        });
        assert_eq!(
            unsafe { ladybird_network_curl(port, mode) },
            0,
            "curl mode {mode}"
        );
        assert_eq!(server.join().unwrap(), 0, "curl server mode {mode}");
    }
    assert_eq!(unsafe { ladybird_network_curl_wake() }, 0);
    println!(
        "ladybird-network: original curl HTTP, verified HTTPS, rejected trust and concurrent wake passed"
    );
    unsafe {
        ladybird_network_certificates_free();
    }
    println!(
        "ladybird-network: original LibTLS verified TLS, hostname rejection and untrusted-chain rejection passed"
    );
    // A waiting socket holds a description reference. Explicit close must wake
    // it even though dropping the last Arc is deferred until the waiter exits.
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (_peer, _) = listener.accept().unwrap();
    let id = ladybird_native_core::adopt_tcp_stream(client)
        .unwrap()
        .into_raw();
    let waiter = std::thread::spawn(move || unsafe { ladybird_dross_socket_wait(id, false, -1) });
    std::thread::sleep(Duration::from_millis(20));
    let now = Instant::now();
    assert_eq!(unsafe { ladybird_dross_socket_close(id) }, 0);
    let result = waiter.join().unwrap();
    assert!(result < 0 || result == 1);
    assert!(now.elapsed() < Duration::from_secs(1));
    let udp = UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let peer = UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    udp.send_to(b"datagram", peer.local_addr().unwrap())
        .unwrap();
    let mut bytes = [0; 8];
    assert_eq!(peer.recv(&mut bytes).unwrap(), 8);
    assert_eq!(&bytes, b"datagram");
    dross_c_runtime::finish();
    println!("ladybird-network: native socket and verified TLS acceptance passed");
}
