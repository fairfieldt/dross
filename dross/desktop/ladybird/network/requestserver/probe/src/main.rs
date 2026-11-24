extern crate dross_host;
use dross_rt::{
    abi::{rights, vm},
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{Channel, Memory, Message, OwnedHandle},
};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
};
use {
    libcrypto_rust as _, libregex_rust as _, libtextcodec_rust as _, libunicode_rust as _,
    liburl_rust as _,
};
unsafe extern "C" {
    fn ladybird_network_certificates(
        good: *mut *const u8,
        good_size: *mut usize,
        wrong: *mut *const u8,
        wrong_size: *mut usize,
    ) -> i32;
    fn ladybird_network_certificates_free();
    fn ladybird_network_https_server(socket: i32, accepted: bool) -> i32;
    fn ladybird_request_probe_open(control: u32, persistent_cache: bool) -> *mut std::ffi::c_void;
    fn ladybird_request_probe_fetch(
        session: *mut std::ffi::c_void,
        port: u16,
        tls: bool,
        rejected: bool,
        size: usize,
    ) -> i32;
    fn ladybird_request_probe_close(session: *mut std::ffi::c_void);
}
fn take(boot: &mut Bootstrap, name: &str) -> OwnedHandle {
    let i = boot
        .handles
        .iter()
        .position(|(n, _)| n == name)
        .expect(name);
    unsafe { OwnedHandle::from_raw(boot.handles.swap_remove(i).1) }
}
fn grant(message: &mut Message, name: &str, handle: OwnedHandle) {
    message
        .try_extend_bytes(format!("@{name}\n").as_bytes())
        .unwrap();
    message.try_push_handle(handle).unwrap();
}
fn certificates(bytes: &[u8]) -> Memory {
    let size = bytes.len().div_ceil(4096) * 4096;
    let memory = Memory::create(size as u64, 0).unwrap();
    let mapping = memory.map(0, size as u64, vm::READ | vm::WRITE).unwrap();
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), mapping.as_mut_ptr().unwrap(), bytes.len());
    }
    mapping.unmap().unwrap();
    memory
        .try_duplicate(rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER)
        .unwrap()
}
fn run(mut boot: Bootstrap) {
    let image = take(&mut boot, "request-image").try_into_memory().unwrap();
    let epoch = boot.value("boot-epoch").unwrap().to_owned();
    let (mut good, mut wrong) = (std::ptr::null(), std::ptr::null());
    let (mut good_size, mut wrong_size) = (0, 0);
    assert_eq!(
        unsafe {
            ladybird_network_certificates(&mut good, &mut good_size, &mut wrong, &mut wrong_size)
        },
        0
    );
    let persistent_cache = dross_host::has_files();
    if persistent_cache {
        std::fs::create_dir_all("/cache/tmp").unwrap();
    }
    let mut cached_port = None;
    for iteration in 0..2 {
        let roots = if iteration == 0 {
            unsafe { std::slice::from_raw_parts(good, good_size) }
        } else {
            unsafe { std::slice::from_raw_parts(wrong, wrong_size) }
        };
        let roots = certificates(roots);
        assert!(
            roots
                .map(0, roots.size().unwrap(), vm::READ | vm::WRITE)
                .is_err()
        );
        let (control, child_control) = Channel::pair().unwrap();
        let mut message = Message::try_from_bytes(
            format!(
                "program RequestServer\nboot-epoch {epoch}\narg --cache-path\narg /not-delegated\narg --http-disk-cache-mode\narg {}\nladybird-ca-roots-size {}\n",
                if persistent_cache { "enabled" } else { "disabled" },
                if iteration == 0 {
                    good_size
                } else {
                    wrong_size
                }
            )
            .as_bytes(),
        )
        .unwrap();
        grant(
            &mut message,
            "ladybird-control",
            child_control.into_untyped(),
        );
        grant(&mut message, "ladybird-ca-roots", roots.into_untyped());
        grant(
            &mut message,
            "network-tcp",
            take(
                &mut boot,
                if iteration == 0 {
                    "worker-connect"
                } else {
                    "worker-network"
                },
            ),
        );
        if persistent_cache {
            message
                .try_extend_bytes(b"ladybird-cache-root /\n")
                .unwrap();
            let files = dross_host::files(Deadline::from_now(Duration::from_secs(5)))
                .unwrap()
                .open_directory_endpoint("cache", true, Deadline::from_now(Duration::from_secs(5)))
                .unwrap();
            grant(&mut message, "files", files);
        }
        // The no-files run proves HTTPS obtains its roots from native Memory.
        let child = launch::spawn(
            image.as_handle(),
            "Ladybird RequestServer",
            message,
            Default::default(),
        )
        .unwrap();
        let session =
            unsafe { ladybird_request_probe_open(control.into_raw().0, persistent_cache) };
        assert!(!session.is_null(), "RequestServer connection");
        for tls in [false, true] {
            if persistent_cache && !tls && iteration == 1 {
                // The origin is closed and the first worker has exited. Only a
                // persisted cache entry can satisfy this identical URL now.
                assert_eq!(
                    unsafe {
                        ladybird_request_probe_fetch(
                            session,
                            cached_port.unwrap(),
                            false,
                            false,
                            262144,
                        )
                    },
                    0,
                    "persistent cache after worker restart"
                );
                println!(
                    "ladybird-request: persistent cache served 256 KiB with origin stopped after worker restart"
                );
                continue;
            }
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            if persistent_cache && !tls {
                cached_port = Some(port);
            }
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                if tls {
                    let socket = ladybird_native_core::adopt_tcp_stream(stream).unwrap();
                    unsafe { ladybird_network_https_server(socket.as_raw(), iteration == 0) }
                } else {
                    let mut request = Vec::new();
                    loop {
                        let mut buffer = [0; 512];
                        let n = stream.read(&mut buffer).unwrap();
                        assert_ne!(n, 0);
                        request.extend_from_slice(&buffer[..n]);
                        if request.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                        assert!(request.len() < 8192);
                    }
                    let body: Vec<_> = (0..262144).map(|i| (i % 251) as u8).collect();
                    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: max-age=3600\r\n\r\n", body.len()).as_bytes()).unwrap();
                    stream.write_all(&body).unwrap();
                    0
                }
            });
            assert_eq!(
                unsafe {
                    ladybird_request_probe_fetch(
                        session,
                        port,
                        tls,
                        tls && iteration != 0,
                        if tls { 11 } else { 262144 },
                    )
                },
                0,
                "fetch iteration={iteration} TLS={tls}"
            );
            assert_eq!(server.join().unwrap(), 0);
        }
        unsafe {
            ladybird_request_probe_close(session);
        }
        assert_eq!(
            child
                .wait_until(Deadline::from_now(Duration::from_secs(5)))
                .unwrap(),
            0
        );
        println!(
            "ladybird-request: worker {iteration} streamed HTTP, checked TLS trust and shut down"
        );
    }
    unsafe {
        ladybird_network_certificates_free();
    }
    for (_, handle) in boot.handles {
        let _ = dross_rt::sys::close(handle);
    }
}
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    dross_sqlite::initialize_ephemeral().unwrap();
    let boot = dross_host::take_bootstrap().unwrap();
    std::thread::Builder::new()
        .name("RequestServer client".into())
        .stack_size(8 << 20)
        .spawn(move || run(boot))
        .unwrap()
        .join()
        .unwrap();
    println!(
        "ladybird-request: original service HTTP, HTTPS, trust rejection, streaming and restart passed"
    );
    dross_c_runtime::finish();
}
