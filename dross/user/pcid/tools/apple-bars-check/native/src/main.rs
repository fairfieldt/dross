//! Ordinary RAM CPU fixture; no physical resource, radio, GPIO or IRQ handle.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use pcid::apple::link::{self, BarSize, BarWord, ClockGuard, Fault, SizingIo};
dross_rt::main!(main);
struct Ram {
    now: u64,
    raw: u32,
    mask: u32,
    stores: usize,
    late_fence: bool,
    failed_store: bool,
    bad_restore: bool,
}
impl Ram {
    fn new(word: BarWord, mask: u32) -> Self {
        Self {
            now: 1,
            raw: word.original(),
            mask,
            stores: 0,
            late_fence: false,
            failed_store: false,
            bad_restore: false,
        }
    }
}
impl SizingIo for Ram {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn read(&mut self, _: u64, _: &mut ClockGuard) -> Result<u32, Fault> {
        self.now += 1;
        Ok(self.raw)
    }
    fn prepare_store(&mut self, _: u64, _: &mut ClockGuard) -> Result<(), Fault> {
        self.now = if self.late_fence { 1000 } else { self.now + 1 };
        Ok(())
    }
    fn write(&mut self, value: u32) -> Result<(), Fault> {
        self.stores += 1;
        self.now += 1;
        self.raw = if value == u32::MAX {
            self.mask
        } else {
            value ^ if self.bad_restore { 0x1000 } else { 0 }
        };
        if self.failed_store {
            Err(Fault::Transport)
        } else {
            Ok(())
        }
    }
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    assert!(b.handles.is_empty());
    let mut observations = [None; 4];
    let mut clock = ClockGuard::new();
    let mut now = 1;
    for (index, (word, mask)) in BarWord::ALL
        .into_iter()
        .zip([0xffff8004, u32::MAX, 0xffc00004, u32::MAX])
        .enumerate()
    {
        let mut ram = Ram::new(word, mask);
        ram.now = now;
        let record = link::execute_size_word(&mut ram, word, 1000, &mut clock).unwrap();
        assert_eq!(ram.raw, word.original());
        assert_eq!(ram.stores, 2);
        assert_eq!(record.mask, mask);
        now = ram.now;
        observations[index] = Some(record);
    }
    let observations = observations.map(Option::unwrap);
    assert_eq!(
        BarSize::from_words(observations[0], observations[1])
            .unwrap()
            .bytes,
        0x8000
    );
    assert_eq!(
        BarSize::from_words(observations[2], observations[3])
            .unwrap()
            .bytes,
        0x400000
    );
    println!(
        "BAR CPU: actual production four-word sizing/restore and64bit geometry PASS; RAM only"
    );
    let mut ram = Ram::new(BarWord::Bar0Low, 0xffff8004);
    ram.late_fence = true;
    let mut clock = ClockGuard::new();
    assert_eq!(
        link::execute_size_word(&mut ram, BarWord::Bar0Low, 1000, &mut clock),
        Err(Fault::Deadline)
    );
    assert_eq!(ram.stores, 0);
    assert_eq!(clock.observe(50, 2000), Err(Fault::Deadline));
    println!("BAR CPU: expired final store fence refuses first store with sticky history PASS");
    let mut ram = Ram::new(BarWord::Bar0Low, 0xffff8004);
    ram.failed_store = true;
    assert_eq!(
        link::execute_size_word(&mut ram, BarWord::Bar0Low, 1000, &mut ClockGuard::new()),
        Err(Fault::Transport)
    );
    assert_eq!(ram.stores, 1);
    assert_eq!(ram.raw, 0xffff8004);
    println!("BAR CPU: possibly effective failed probe issues no late restore/retry PASS");
    let mut ram = Ram::new(BarWord::Bar0Low, 0xffff8004);
    ram.bad_restore = true;
    assert_eq!(
        link::execute_size_word(&mut ram, BarWord::Bar0Low, 1000, &mut ClockGuard::new()),
        Err(Fault::Readback)
    );
    assert_eq!(ram.stores, 2);
    println!("BAR CPU: wrong actual restore readback refuses success PASS");
    println!(
        "BAR CPU: PASS; no physical PCI/MMIO, root-window/decode, DMA or quiescence acceptance"
    );
    0
}
