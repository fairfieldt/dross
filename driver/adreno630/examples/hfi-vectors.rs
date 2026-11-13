//! CPU wire fixture only: no device is present or acknowledged.
use adreno630::hfi::{self, Hfi, Io};
use qcom_platform::adreno::Level;
struct Memory {
    words: [u32; 4096],
    time: u64,
}
impl Io for Memory {
    fn words(&self) -> usize {
        4096
    }
    fn read(&mut self, w: usize) -> u32 {
        self.words[w]
    }
    fn write(&mut self, w: usize, v: u32) {
        self.words[w] = v;
    }
    fn publish(&mut self) {}
    fn acquire(&mut self) {}
    fn doorbell(&mut self) {}
    fn now_ns(&mut self) -> u64 {
        self.time += 1;
        self.time
    }
    fn pause(&mut self) {}
}
fn emit(words: &[u32]) {
    use std::io::Write;
    for w in words {
        std::io::stdout().write_all(&w.to_le_bytes()).unwrap();
    }
}
fn main() {
    let mut m = Memory { words: [0; 4096], time: 0 };
    Hfi::init(&mut m, 0x60010000).unwrap();
    emit(&m.words);
    let levels = [Level { vote: 0, khz: 0 }, Level { vote: 0x400101, khz: 257000 }];
    let gmu = [Level { vote: 0, khz: 0 }, Level { vote: 0x300101, khz: 200000 }];
    let messages = vec![
        (0, vec![0, 0x60020000, 16384, 1]),
        (1, vec![(1 << 28) | (1 << 19) | (1 << 17)]),
        (4, hfi::performance_table(&levels, &gmu).unwrap().to_vec()),
        (3, hfi::bandwidth_table().to_vec()),
        (5, vec![]),
    ];
    for (id, payload) in messages {
        let mut h = Hfi::init(&mut m, 0x60010000).unwrap();
        assert_eq!(h.request(&mut m, id, &payload, &mut [], 1), Err(hfi::Error::Timeout));
        emit(&m.words[1024..1024 + payload.len() + 1]);
    }
}
