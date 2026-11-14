//! Keep served log reads and timed futex waits active during native reclamation.
//! This follows ethd's netlog loop without requiring a physical NIC.
use std::{io::Read, sync::mpsc, time::{Duration, Instant}};

fn main() {
    // A fixed footprint once warm: the selftest soak beside this checks that free memory returns exactly to its
    // baseline, so this program must not allocate or free per record. A Vec per record and an unbounded channel's
    // blocks let the C library give a page back to the system at some later moment, which read as one page more
    // free than the baseline (results/apple-m2/landing-checks-2019/voyage-scratch-land-r7, results/soak-log-reader).
    // The bounded channel's slots are allocated once; records travel by value.
    let (sender, receiver) = mpsc::sync_channel::<(usize, [u8; 8192])>(16);
    std::thread::spawn(move || {
        let mut log = std::fs::File::open("/dev/kmsg").expect("kernel log");
        let mut buffer = [0u8; 8192];
        loop {
            let length = log.read(&mut buffer).expect("read kernel log");
            assert_ne!(length, 0, "kernel log closed");
            sender.send((length, buffer)).expect("log receiver");
        }
    });
    let mut batch = Vec::with_capacity(4096);
    let mut records = 0u64;
    let mut ready = false;
    let mut heartbeat = Instant::now();
    loop {
        let first = receiver.recv_timeout(Duration::from_millis(20));
        assert!(!matches!(first, Err(mpsc::RecvTimeoutError::Disconnected)));
        for (length, buffer) in first.into_iter().chain(receiver.try_iter()) {
            let record = &buffer[..length];
            records += 1;
            if batch.len() + record.len() + 1 > 1400 { batch.clear(); }
            batch.extend_from_slice(&record[..record.len().min(1400)]);
            batch.push(b'\n');
        }
        batch.clear();
        if records != 0 && (!ready || heartbeat.elapsed() >= Duration::from_secs(1)) {
            if !ready { println!("ready"); ready = true; }
            // Warm this exact fixed-size write before the churn baseline.
            println!("active records={records:020}");
            heartbeat = Instant::now();
        }
    }
}
