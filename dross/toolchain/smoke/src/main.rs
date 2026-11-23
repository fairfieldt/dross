use std::{
    cell::Cell,
    collections::HashMap,
    sync::{
        Arc, Barrier, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
extern crate dross_host;
mod pipes;
mod process;
thread_local! { static LOCAL: Cell<usize> = const { Cell::new(0) }; }
static DROPPED: AtomicUsize = AtomicUsize::new(0);
struct OnDrop;
impl Drop for OnDrop {
    fn drop(&mut self) {
        DROPPED.fetch_add(1, Ordering::SeqCst);
    }
}
thread_local! { static DTOR: OnDrop = const { OnDrop }; }
fn files() {
    assert_eq!(std::fs::metadata("").unwrap_err().kind(), std::io::ErrorKind::NotFound);
    use std::{
        fs,
        io::{Read, Seek, SeekFrom, Write},
    };
    // The fixture seeds this unindexed directory through mke2fs, like a packed
    // source tree. Moving it must update '..' and its directory-block checksum.
    fs::rename("seeded/from/child", "seeded/to/child").unwrap();
    assert_eq!(
        fs::read("seeded/to/child/payload").unwrap(),
        b"moved directory\n"
    );
    assert!(!fs::exists("seeded/from/child").unwrap());
    fs::create_dir("made").unwrap();
    {
        let mut a = fs::OpenOptions::new()
            .create_new(true)
            .append(true)
            .open("made/log")
            .unwrap();
        let mut b = fs::OpenOptions::new()
            .append(true)
            .open("made/log")
            .unwrap();
        a.write_all(b"one").unwrap();
        b.write_all(b"two").unwrap();
        a.rewind().unwrap();
        a.write_all(b"three").unwrap();
        assert_eq!(a.stream_position().unwrap(), 11);
        assert_eq!(b.stream_position().unwrap(), 6);
        assert_eq!(fs::read("made/log").unwrap(), b"onetwothree");
    }
    fs::remove_file("made/log").unwrap();
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open("made/first")
        .unwrap();
    {
        let independent = fs::File::open("made/first").unwrap();
        file.lock().unwrap();
        assert!(matches!(
            independent.try_lock_shared(),
            Err(fs::TryLockError::WouldBlock)
        ));
        file.try_clone().unwrap().unlock().unwrap();
        independent.lock_shared().unwrap();
        file.try_lock_shared().unwrap();
        assert!(matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
        drop(independent);
        file.try_lock().unwrap();
        file.unlock().unwrap();
    }
    let data: Vec<u8> = (0..200_000).map(|n| (n ^ (n >> 8)) as u8).collect();
    file.write_all(&data).unwrap();
    file.sync_all().unwrap();
    let accessed = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_123);
    let modified = accessed + Duration::from_secs(42);
    file.set_times(
        fs::FileTimes::new()
            .set_accessed(accessed)
            .set_modified(modified),
    )
    .unwrap();
    assert_eq!(file.metadata().unwrap().accessed().unwrap(), accessed);
    assert_eq!(
        fs::metadata("made/first").unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(file.metadata().unwrap().len(), data.len() as u64);
    file.seek(SeekFrom::Start(60000)).unwrap();
    let mut copy = file.try_clone().unwrap();
    let mut piece = [0; 128];
    copy.read_exact(&mut piece).unwrap();
    assert_eq!(&piece, &data[60000..60128]);
    assert_eq!(file.stream_position().unwrap(), 60128);
    assert!(file.seek(SeekFrom::Start(0)).is_ok());
    let mut all = Vec::new();
    file.read_to_end(&mut all).unwrap();
    assert_eq!(all, data);
    file.set_len(100).unwrap();
    assert_eq!(fs::read("made/first").unwrap(), &data[..100]);
    assert_eq!(fs::copy("made/first", "made/second").unwrap(), 100);
    assert!(fs::copy("made/first", "made/first").is_err());
    assert_eq!(fs::read("made/first").unwrap(), &data[..100]);
    fs::hard_link("made/second", "made/third").unwrap();
    assert_eq!(
        fs::hard_link("made/second", "made/third")
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert!(fs::copy("made/second", "made/third").is_err());
    fs::remove_file("made/second").unwrap();
    assert_eq!(fs::read("made/third").unwrap(), &data[..100]);
    let names: Vec<_> = fs::read_dir("made")
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 2);
    assert!(
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open("made/first")
            .is_err()
    );
    assert_eq!(
        fs::read("../secret").unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs::read("escape").unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs::read_link("escape").unwrap(),
        std::path::Path::new("/secret")
    );
    assert!(fs::symlink_metadata("escape").unwrap().is_symlink());
    assert_eq!(
        fs::read_link("made/first").unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert!(fs::symlink_metadata("escape/child").is_err());
    {
        use std::io::ErrorKind;
        use std::os::dross::fs::symlink;
        symlink("../escape", "made/link").unwrap();
        let times = fs::FileTimes::new().set_modified(modified);
        fs::set_times("made", times).unwrap();
        assert_eq!(fs::metadata("made").unwrap().modified().unwrap(), modified);
        fs::set_times_nofollow("made/link", times).unwrap();
        assert_eq!(fs::symlink_metadata("made/link").unwrap().modified().unwrap(), modified);
        assert_eq!(fs::set_times("made/link", times).unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(
            fs::read_link("made/link").unwrap(),
            std::path::Path::new("../escape")
        );
        assert_eq!(
            fs::read("made/link").unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            symlink("missing", "made/link").unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(
            symlink("missing", "../new").unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            symlink("missing", "escape/new").unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            fs::remove_dir("made/link").unwrap_err().kind(),
            ErrorKind::NotADirectory
        );
        assert_eq!(
            fs::remove_dir("made/first").unwrap_err().kind(),
            ErrorKind::NotADirectory
        );
        assert_eq!(
            fs::remove_file("made").unwrap_err().kind(),
            ErrorKind::IsADirectory
        );
        assert_eq!(
            fs::remove_file("escape/new").unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        fs::remove_file("made/link").unwrap();
        assert!(fs::symlink_metadata("made/link").is_err());
        assert!(fs::symlink_metadata("escape").unwrap().is_symlink());
    }
    fs::remove_file("made/third").unwrap();
    drop(copy);
    drop(file);
    fs::remove_file("made/first").unwrap();
    fs::create_dir_all("made/nested/leaf").unwrap();
    fs::remove_dir_all("made").unwrap();
    assert!(!fs::exists("made").unwrap());
    println!(
        "std-smoke: filesystem read, write, seek, shared cursor, truncate, copy, rename, list, confinement passed"
    );
}
unsafe extern "C" {
    fn dross_abi_float(a: f64, b: i32, c: f64) -> f64;
}
fn udp() {
    use std::{io::ErrorKind, net::UdpSocket};
    if !dross_host::has_network() {
        assert_eq!(
            UdpSocket::bind("127.0.0.1:0").unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        return;
    }
    let a = UdpSocket::bind("127.0.0.1:0").unwrap();
    assert!(a.try_clone().unwrap().take_error().unwrap().is_none());
    let clone = a.try_clone().unwrap();
    assert!(!a.broadcast().unwrap());
    a.set_broadcast(true).unwrap();
    assert!(clone.broadcast().unwrap());
    a.set_multicast_loop_v4(false).unwrap();
    assert!(!clone.multicast_loop_v4().unwrap());
    a.set_multicast_ttl_v4(7).unwrap();
    assert_eq!(clone.multicast_ttl_v4().unwrap(), 7);
    a.set_ttl(42).unwrap();
    assert_eq!(a.try_clone().unwrap().ttl().unwrap(), 42);
    assert_eq!(a.set_ttl(256).unwrap_err().kind(), ErrorKind::InvalidInput);
    let b = UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a_addr = a.local_addr().unwrap();
    let b_addr = b.local_addr().unwrap();
    assert_ne!(a_addr.port(), 0);
    assert_ne!(a_addr, b_addr);
    assert_eq!(
        UdpSocket::bind(a_addr).unwrap_err().kind(),
        ErrorKind::AddrInUse
    );
    assert_eq!(a.peer_addr().unwrap_err().kind(), ErrorKind::NotConnected);
    assert_eq!(
        a.send(b"unconnected").unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    assert_eq!(
        a.set_read_timeout(Some(Duration::ZERO)).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        a.set_write_timeout(Some(Duration::ZERO))
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(a.set_ttl(0).unwrap_err().kind(), ErrorKind::InvalidInput);
    let clone = a.try_clone().unwrap();
    clone.set_nonblocking(true).unwrap();
    let mut bytes = [0; 32];
    assert_eq!(
        a.recv_from(&mut bytes).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    a.set_nonblocking(false).unwrap();
    clone
        .set_read_timeout(Some(Duration::from_millis(40)))
        .unwrap();
    assert_eq!(a.read_timeout().unwrap(), Some(Duration::from_millis(40)));
    let start = Instant::now();
    assert_eq!(
        a.recv_from(&mut bytes).unwrap_err().kind(),
        ErrorKind::TimedOut
    );
    assert!(start.elapsed() >= Duration::from_millis(30));
    a.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    b.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    assert_eq!(b.send_to(b"abcdef", a_addr).unwrap(), 6);
    assert_eq!(a.peek_from(&mut bytes[..2]).unwrap(), (2, b_addr));
    assert_eq!(&bytes[..2], b"ab");
    assert_eq!(clone.peek_from(&mut bytes).unwrap(), (6, b_addr));
    assert_eq!(&bytes[..6], b"abcdef");
    assert_eq!(a.recv_from(&mut bytes[..3]).unwrap(), (3, b_addr));
    assert_eq!(&bytes[..3], b"abc");
    // Empty UDP packets are data and must be consumed, including by zero-length reads.
    assert_eq!(b.send_to(&[], a_addr).unwrap(), 0);
    assert_eq!(a.peek_from(&mut []).unwrap(), (0, b_addr));
    assert_eq!(clone.recv_from(&mut bytes).unwrap(), (0, b_addr));
    a.connect(b_addr).unwrap();
    b.connect(a_addr).unwrap();
    assert_eq!(clone.peer_addr().unwrap(), b_addr);
    let other = UdpSocket::bind("127.0.0.1:0").unwrap();
    other.send_to(b"wrong peer", a_addr).unwrap();
    b.send(b"right peer").unwrap();
    assert_eq!(a.recv(&mut bytes).unwrap(), 10);
    assert_eq!(&bytes[..10], b"right peer");
    // A blocking receive must leave the socket's RPC lock available to senders.
    let receiver = thread::spawn(move || {
        let mut bytes = [0; 32];
        let n = clone.recv(&mut bytes).unwrap();
        assert_eq!(&bytes[..n], b"pong");
    });
    thread::sleep(Duration::from_millis(20));
    a.set_nonblocking(true).unwrap();
    assert_eq!(
        a.recv(&mut bytes).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    a.set_nonblocking(false).unwrap();
    a.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
    assert_eq!(a.recv(&mut bytes).unwrap_err().kind(), ErrorKind::TimedOut);
    assert_eq!(a.send(b"ping").unwrap(), 4);
    assert_eq!(b.recv(&mut bytes).unwrap(), 4);
    assert_eq!(&bytes[..4], b"ping");
    b.send(b"pong").unwrap();
    receiver.join().unwrap();
    // Exercise observer cancellation/recreation and description cleanup.
    for _ in 0..12 {
        a.set_read_timeout(Some(Duration::from_millis(2))).unwrap();
        assert_eq!(a.recv(&mut bytes).unwrap_err().kind(), ErrorKind::TimedOut);
    }
    assert!(a.send_to(&vec![0; 65536], b_addr).is_err());
    let large: Vec<u8> = (0..1400).map(|n| (n ^ (n >> 8)) as u8).collect();
    b.send(&large).unwrap();
    let mut received = vec![0; large.len()];
    a.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    assert_eq!(a.recv(&mut received).unwrap(), large.len());
    assert_eq!(received, large);
    println!(
        "std-smoke: native UDP bind, clones, timeout, peek, truncation, empty datagram, peer filter, concurrent send/receive and 1400-byte payload passed"
    );
}
fn main() {
    process::child();
    unsafe extern "C" { fn dross_std_errno_location() -> *mut i32; }
    unsafe { *dross_std_errno_location() = 2; }
    thread::spawn(|| {
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(0));
        unsafe { *dross_std_errno_location() = 4; }
        assert_eq!(std::io::Error::last_os_error().kind(), std::io::ErrorKind::Interrupted);
    }).join().unwrap();
    assert_eq!(std::io::Error::last_os_error().kind(), std::io::ErrorKind::NotFound);
    assert!(std::process::id() > 0);
    if dross_host::has_console() {
        use std::io::Write;
        std::io::stdout().write_all(b"BIN\xff\0END").unwrap();
    }
    let tick = Duration::from_nanos(1);
    let before_epoch = std::time::UNIX_EPOCH - tick;
    assert_eq!(before_epoch + tick, std::time::UNIX_EPOCH);
    assert_eq!(before_epoch.duration_since(std::time::UNIX_EPOCH).unwrap_err().duration(), tick);
    thread::Builder::new().stack_size(128 * 1024 + 1)
        .spawn(|| ()).unwrap().join().unwrap();
    assert_eq!(
        thread::Builder::new().stack_size(17 << 20).spawn(|| ()).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    pipes::check();
    udp();
    if dross_host::has_wall_clock() {
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let monotonic = Instant::now();
        thread::sleep(Duration::from_millis(3));
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            - before;
        assert!(before.as_secs() > 1_600_000_000);
        assert!(elapsed >= Duration::from_millis(2));
        assert!(elapsed.abs_diff(monotonic.elapsed()) < Duration::from_millis(50));
        println!("std-smoke: boot-anchored wall clock passed");
    }
    assert_eq!(unsafe { dross_abi_float(2.0, 3, 0.25) }, 6.25);
    // Exercise both the direct large-allocation path and over-aligned arenas.
    let layout = std::alloc::Layout::from_size_align(3 << 20, 8192).unwrap();
    unsafe {
        let block = std::alloc::alloc_zeroed(layout);
        assert!(!block.is_null());
        assert_eq!(block as usize % 8192, 0);
        let bytes = std::slice::from_raw_parts_mut(block, layout.size());
        assert!(bytes.iter().all(|byte| *byte == 0));
        bytes.fill(0xa5);
        std::alloc::dealloc(block, layout);
    }
    let large = vec![0x5a_u8; 2 << 20];
    assert!(large.iter().all(|byte| *byte == 0x5a));
    drop(large);
    let number = std::hint::black_box(2.0_f64);
    assert!((number.sqrt() * number.sqrt() - 2.0).abs() < 1e-12);
    assert!((number.sin().powi(2) + number.cos().powi(2) - 1.0).abs() < 1e-12);
    assert_eq!(std::env::consts::OS, "dross");
    let args: Vec<_> = std::env::args().collect();
    assert!(!args.is_empty());
    unsafe {
        std::env::set_var("DROSS_STD_TEST", "native");
    }
    assert_eq!(std::env::var("DROSS_STD_TEST").unwrap(), "native");
    assert!(std::env::vars().any(|(key, value)| key == "DROSS_STD_TEST" && value == "native"));
    unsafe {
        std::env::remove_var("DROSS_STD_TEST");
    }
    assert!(std::env::var("DROSS_STD_TEST").is_err());
    if dross_host::has_files() {
        files();
        process::check();
    } else {
        assert_eq!(
            std::fs::read("unavailable").unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
    let before = Instant::now();
    let mut map = HashMap::new();
    for n in 0..4096 {
        map.insert(n, format!("value {n}"));
    }
    assert_eq!(map[&100], "value 100");
    LOCAL.set(777);
    let barrier = Arc::new(Barrier::new(5));
    let total = Arc::new(Mutex::new(0));
    let mut threads = Vec::new();
    for n in 1..=4 {
        let (barrier, total) = (barrier.clone(), total.clone());
        threads.push(thread::spawn(move || {
            assert_eq!(LOCAL.get(), 0);
            LOCAL.set(n);
            DTOR.with(|_| {});
            barrier.wait();
            for _ in 0..1000 {
                *total.lock().unwrap() += 1;
                thread::yield_now();
            }
            assert_eq!(LOCAL.get(), n);
            n * 2
        }));
    }
    barrier.wait();
    for (n, thread) in threads.into_iter().enumerate() {
        assert_eq!(thread.join().unwrap(), (n + 1) * 2);
    }
    assert_eq!(*total.lock().unwrap(), 4000);
    assert_eq!(DROPPED.load(Ordering::SeqCst), 4);
    assert_eq!(LOCAL.get(), 777);
    let once = Arc::new(std::sync::OnceLock::new());
    let (tx, rx) = std::sync::mpsc::channel();
    let worker_once = once.clone();
    thread::spawn(move || {
        let value = worker_once.get_or_init(|| 42);
        tx.send(*value).unwrap();
    });
    assert_eq!(rx.recv().unwrap(), 42);
    assert_eq!(once.get(), Some(&42));
    let rw = std::sync::RwLock::new(1);
    *rw.write().unwrap() += 1;
    assert_eq!(*rw.read().unwrap(), 2);
    // More sequential threads than the runtime's simultaneous TLS row limit.
    for n in 0..150 {
        thread::spawn(move || {
            LOCAL.set(n);
            assert_eq!(LOCAL.get(), n);
        })
        .join()
        .unwrap();
    }
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let clone = pair.clone();
    let child = thread::spawn(move || {
        thread::sleep(Duration::from_millis(10));
        *clone.0.lock().unwrap() = true;
        clone.1.notify_one();
    });
    let mut ready = pair.0.lock().unwrap();
    while !*ready {
        ready = pair.1.wait(ready).unwrap();
    }
    drop(ready);
    child.join().unwrap();
    let (_guard, timeout) = pair
        .1
        .wait_timeout(pair.0.lock().unwrap(), Duration::from_millis(5))
        .unwrap();
    assert!(timeout.timed_out());
    assert!(before.elapsed() >= Duration::from_millis(15));
    println!(
        "std-smoke: allocation, hashing, threads, TLS destructors, mutex, barrier, condvar, timeout, clock passed"
    );
}
