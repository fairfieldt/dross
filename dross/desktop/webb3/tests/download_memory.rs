//! What saving a file costs in memory, measured, however large the file and however slow the disk. It's a test binary of its
//! own so that nothing else allocates while it counts.
use oscar_http::host::HostNetwork;
use oscar_webb3::{
    Net, News, Request,
    files::{DiskError, Download, SaveDisk, SaveFile, Stamp},
    http::Client,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    sync::{Arc, mpsc::channel},
    thread,
    time::{Duration, Instant},
};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(live, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(at, layout) }
    }
}
#[global_allocator]
static COUNTING: Counting = Counting;

/// The most a download may hold, whatever the size of the file: pieces waiting to be written, and what the connection reads with.
const MOST: usize = 512 << 10;

/// Writes nowhere, and takes this long about it.
struct Nowhere {
    written: Arc<AtomicU64>,
    each: Duration,
}
impl SaveDisk for Nowhere {
    fn stamp(&mut self, _: &str) -> Result<Option<Stamp>, DiskError> {
        Ok(None)
    }
    fn create(&mut self, _: &str) -> Result<Box<dyn SaveFile>, DiskError> {
        Ok(Box::new(Nowhere { written: self.written.clone(), each: self.each }))
    }
    fn rename(&mut self, _: &str, _: &str) -> Result<(), DiskError> {
        Ok(())
    }
    fn remove(&mut self, _: &str) {}
    fn sync(&mut self) -> Result<(), DiskError> {
        Ok(())
    }
}
impl SaveFile for Nowhere {
    fn write(&mut self, _: u64, bytes: &[u8]) -> Result<(), DiskError> {
        if !self.each.is_zero() {
            thread::sleep(self.each);
        }
        self.written.fetch_add(bytes.len() as u64, Relaxed);
        Ok(())
    }
    fn sync(&mut self) -> Result<(), DiskError> {
        Ok(())
    }
}

/// A server that sends `size` bytes from one small piece, as fast as it's let. Its head and its events cost a little.
fn serve(size: u64) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    thread::spawn(move || {
        let piece = vec![7u8; 16 << 10];
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let mut head = [0u8; 2048];
            let count = socket.read(&mut head).unwrap_or(0);
            if !head[..count].starts_with(b"GET /api/files") {
                // The event stream, which has nothing to say.
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
                thread::spawn(move || {
                    let mut unread = [0u8; 16];
                    let _ = socket.read(&mut unread);
                });
                continue;
            }
            let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n").as_bytes());
            let mut left = size;
            while left > 0 {
                let count = left.min(piece.len() as u64) as usize;
                if socket.write_all(&piece[..count]).is_err() {
                    return;
                }
                left -= count as u64;
            }
        }
    });
    address
}

/// What's allocated at the most while saving a file of this size to this disk, past what was there when it started.
fn peak_of(size: u64, each: Duration, limit: Duration) -> usize {
    let (tell, news) = channel();
    let client = Client { connector: HostNetwork, address: serve(size), key: "k".into() };
    let mut net = Net::start(client, move |item| {
        let _ = tell.send(item);
    });
    let written = Arc::new(AtomicU64::new(0));
    net.set_save_disk(Box::new(Nowhere { written: written.clone(), each }));
    thread::sleep(Duration::from_millis(50));
    let download = Download { id: 1, source: "/api/files/f/content".into(), target: "a".into(), bytes: Some(size), sha256: None, replace: false };
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    net.request(Request::Download(Box::new(download)));
    let started = Instant::now();
    loop {
        match news.recv_timeout(limit.saturating_sub(started.elapsed())) {
            Ok(News::Downloaded(_)) => {
                assert_eq!(written.load(Relaxed), size);
                break;
            }
            Ok(News::DownloadFailed { problem, .. }) => panic!("{problem:?}"),
            Ok(_) => {}
            // A disk this slow doesn't finish, which is the point of it.
            Err(_) => {
                assert!(written.load(Relaxed) > 0, "nothing was written");
                break;
            }
        }
    }
    let peak = PEAK.load(Relaxed) - before;
    eprintln!("{} MiB by way of {each:?} a write: {} written in {:?}, peak {} KiB", size >> 20, written.load(Relaxed) >> 20, started.elapsed(), peak >> 10);
    peak
}

#[test]
fn a_file_much_larger_than_memory_allows_stays_in_a_small_bound() {
    // Much larger than what a body may be held at, 32 MiB.
    let peak = peak_of(256 << 20, Duration::ZERO, Duration::from_secs(120));
    assert!(peak <= MOST, "{} KiB", peak >> 10);
    // A disk that can't keep up holds up the server, and doesn't fill memory instead.
    let peak = peak_of(1 << 40, Duration::from_millis(5), Duration::from_secs(3));
    assert!(peak <= MOST, "{} KiB", peak >> 10);
}
