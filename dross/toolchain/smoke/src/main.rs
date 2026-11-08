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
    use std::{
        fs,
        io::{Read, Seek, SeekFrom, Write},
    };
    fs::create_dir("made").unwrap();
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open("made/first")
        .unwrap();
    let data: Vec<u8> = (0..200_000).map(|n| (n ^ (n >> 8)) as u8).collect();
    file.write_all(&data).unwrap();
    file.sync_all().unwrap();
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
    fs::rename("made/second", "made/third").unwrap();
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
    fs::remove_file("made/third").unwrap();
    drop(copy);
    drop(file);
    fs::remove_file("made/first").unwrap();
    fs::remove_dir("made").unwrap();
    println!(
        "std-smoke: filesystem read, write, seek, shared cursor, truncate, copy, rename, list, confinement passed"
    );
}
unsafe extern "C" {
    fn dross_abi_float(a: f64, b: i32, c: f64) -> f64;
}
fn main() {
    if dross_host::has_console() {
        use std::io::Write;
        std::io::stdout().write_all(b"BIN\xff\0END").unwrap();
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
