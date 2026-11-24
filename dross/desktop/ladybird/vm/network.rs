//! Private HTTP/TLS fixture using only the delegated native network service.
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{
        directory::{Client, ENDPOINT_RIGHTS, Rule},
        schema::{PROTOCOL_NETWORK, PROTOCOL_RESOLVER},
    },
};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
unsafe extern "C" {
    fn ladybird_vm_tls_initialize(roots: *mut *const u8, length: *mut usize) -> i32;
    fn ladybird_vm_tls_serve(
        stream: *mut std::ffi::c_void,
        response: *const u8,
        length: usize,
        download: *const u8,
        download_length: usize,
    ) -> i32;
    fn ladybird_vm_tls_finish();
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_vm_read(
    stream: *mut std::ffi::c_void,
    bytes: *mut u8,
    length: i32,
) -> i32 {
    if length <= 0 {
        return 0;
    }
    let stream = unsafe { &mut *stream.cast::<TcpStream>() };
    stream
        .read(unsafe { std::slice::from_raw_parts_mut(bytes, length as usize) })
        .map_or(-1, |n| n as i32)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_vm_write(
    stream: *mut std::ffi::c_void,
    bytes: *const u8,
    length: i32,
) -> i32 {
    if length <= 0 {
        return 0;
    }
    let stream = unsafe { &mut *stream.cast::<TcpStream>() };
    stream
        .write(unsafe { std::slice::from_raw_parts(bytes, length as usize) })
        .map_or(-1, |n| n as i32)
}
// Both listeners use these routes; favicon and unknown paths are 404.
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_vm_request_route(bytes: *const u8, length: usize) -> u32 {
    let request = unsafe { std::slice::from_raw_parts(bytes, length) };
    let Some(end) = request.windows(2).position(|v| v == b"\r\n") else {
        return 0;
    };
    match &request[..end] {
        b"GET /page HTTP/1.1" | b"GET /page HTTP/1.0" => 1,
        b"GET /download HTTP/1.1" | b"GET /download HTTP/1.0" => 2,
        _ => 0,
    }
}
pub const DOWNLOAD_SIZE: usize = 256 * 1024;
fn download_response() -> Vec<u8> {
    let mut response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"ladybird-download.bin\"\r\nContent-Length: {DOWNLOAD_SIZE}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n").into_bytes();
    response.extend((0..DOWNLOAD_SIZE).map(|index| (index % 251) as u8));
    response
}
const NOT_FOUND: &[u8] =
    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

fn graphics_report(request: &[u8]) -> Option<String> {
    let line = request.split(|byte| *byte == b'\r').next()?;
    let encoded = line.strip_prefix(b"GET /graphics-report?")?.split(|byte| *byte == b' ').next()?;
    if encoded.len() > 12_000 { return None; }
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut index = 0;
    while index < encoded.len() {
        if encoded[index] == b'%' {
            let digits = std::str::from_utf8(encoded.get(index+1..index+3)?).ok()?;
            decoded.push(u8::from_str_radix(digits,16).ok()?);
            index += 3;
        } else {
            decoded.push(encoded[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

pub struct Fixture {
    directory: Client,
    stop: Arc<AtomicBool>,
    workers: Vec<std::thread::JoinHandle<()>>,
    accepted: [Arc<AtomicUsize>; 2],
    downloads: [Arc<AtomicUsize>; 2],
    graphics_reports: Arc<Mutex<Vec<String>>>,
    ports: [u16; 2],
    pub roots: Vec<u8>,
}
impl Fixture {
    pub fn new(directory: OwnedHandle, ethernet: OwnedHandle, html: &'static str) -> Self {
        let ether_raw = ethernet.into_raw();
        std::thread::spawn(move || {
            let ether = unsafe { OwnedHandle::from_raw(ether_raw) };
            loop {
                match dross_rt::owned::receive(ether.as_handle(), Deadline::FOREVER) {
                    Ok(message) => assert_eq!(message.handle_count(), 0),
                    Err(dross_rt::Error::PeerClosed) => break,
                    Err(error) => panic!("private network adapter: {error:?}"),
                }
            }
        });
        let mut roots = std::ptr::null();
        let mut size = 0;
        assert_eq!(
            unsafe { ladybird_vm_tls_initialize(&mut roots, &mut size) },
            0
        );
        let roots = unsafe { std::slice::from_raw_parts(roots, size) }.to_vec();
        let stop = Arc::new(AtomicBool::new(false));
        let accepted = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
        let downloads = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
        let graphics_reports = Arc::new(Mutex::new(Vec::new()));
        let mut ports = [0; 2];
        let mut workers = Vec::new();
        for index in 0..2 {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            ports[index] = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = stop.clone();
            let count = accepted[index].clone();
            let download_count = downloads[index].clone();
            let reports = graphics_reports.clone();
            workers.push(std::thread::spawn(move || {
                let download = download_response();
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: max-age=3600\r\nConnection: close\r\n\r\n{html}", html.len());
                while !stop.load(Ordering::Acquire) {
                    let (mut stream, _) = match listener.accept() {
                        Ok(value) => value,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                            continue;
                        },
                        Err(error) => panic!("private HTTP accept: {error}"),
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
                    stream.set_write_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
                    if index == 1 {
                        let result = unsafe { ladybird_vm_tls_serve((&mut stream as *mut TcpStream).cast(), response.as_ptr(), response.len(), download.as_ptr(), download.len()) };
                        // Browsers may cancel speculative requests before sending headers.
                        if result == 3 { download_count.fetch_add(1, Ordering::Release); continue; }
                        if result != 0 { continue; }
                    } else {
                        let mut request = Vec::new();
                        loop {
                            let mut bytes = [0; 1024];
                            let n = stream.read(&mut bytes).unwrap();
                            if n == 0 { break; }
                            request.extend_from_slice(&bytes[..n]);
                            assert!(request.len() <= 16384);
                            if request.windows(4).any(|v| v == b"\r\n\r\n") { break; }
                        }
                        if !request.windows(4).any(|v| v == b"\r\n\r\n") { continue; }
                        if let Some(report) = graphics_report(&request) {
                            let mut reports = reports.lock().unwrap();
                            assert!(reports.len() < 32, "bounded graphics reports");
                            println!("ladybird-graphics-report: {report}");
                            reports.push(report);
                            drop(reports);
                            stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n").unwrap();
                            continue;
                        }
                        match unsafe { ladybird_vm_request_route(request.as_ptr(), request.len()) } {
                            1 => stream.write_all(response.as_bytes()).unwrap(),
                            2 => {
                                stream.write_all(&download).unwrap();
                                download_count.fetch_add(1, Ordering::Release);
                                continue;
                            }
                            _ => { stream.write_all(NOT_FOUND).unwrap(); continue; }
                        }
                    }
                    count.fetch_add(1, Ordering::Release);
                }
            }));
        }
        Self {
            directory: Client::new(directory),
            stop,
            workers,
            accepted,
            downloads,
            graphics_reports,
            ports,
            roots,
        }
    }
    pub fn url(&self, tls: bool) -> String {
        format!(
            "{}://fixture.test:{}/page",
            if tls { "https" } else { "http" },
            self.ports[usize::from(tls)]
        )
    }
    pub fn download_url(&self, tls: bool) -> String {
        format!(
            "{}://fixture.test:{}/download",
            if tls { "https" } else { "http" },
            self.ports[usize::from(tls)]
        )
    }
    pub fn graphics_report_url(&self) -> String {
        format!("http://fixture.test:{}/graphics-report", self.ports[0])
    }
    pub fn graphics_reports(&self) -> Vec<String> {
        self.graphics_reports.lock().unwrap().clone()
    }
    pub fn verify_downloads(&self, tls: bool) {
        assert!(
            self.downloads[usize::from(tls)].load(Ordering::Acquire) > 0,
            "download must use the real RequestServer network path"
        );
    }
    pub fn browser_resolver(&mut self) -> OwnedHandle {
        self.directory
            .connect(
                "net/resolve",
                PROTOCOL_RESOLVER,
                ENDPOINT_RIGHTS,
                Deadline::from_now(Duration::from_secs(5)),
            )
            .unwrap()
            .endpoint
    }
    pub fn browser_services(&mut self) -> OwnedHandle {
        let rules = ["net/connect", "net/datagram", "net/resolve"]
            .into_iter()
            .map(|name| Rule {
                name: name.into(),
                protocol: if name == "net/resolve" {
                    PROTOCOL_RESOLVER
                } else {
                    PROTOCOL_NETWORK
                },
                rights: ENDPOINT_RIGHTS,
            })
            .collect::<Vec<_>>();
        self.directory
            .delegate(&rules, Deadline::from_now(Duration::from_secs(5)))
            .unwrap()
            .into_endpoint()
            .unwrap()
    }
    pub fn verify_requests(&self, tls: bool) {
        assert!(
            self.accepted[usize::from(tls)].load(Ordering::Acquire) > 0,
            "page must have crossed the real RequestServer network path"
        );
    }
    pub fn finish(mut self) {
        self.stop.store(true, Ordering::Release);
        for worker in self.workers.drain(..) {
            worker.join().unwrap();
        }
        unsafe {
            ladybird_vm_tls_finish();
        }
    }
}
