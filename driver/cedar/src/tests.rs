extern crate std;
use super::*;
use alloc::{collections::BTreeMap, rc::Rc};
use core::cell::RefCell;
const BASE: u64 = 0xf_0000_0000;
const RING: usize = 0;
const WB: usize = 16384;
const SRC: usize = 32768;
const DST: usize = 49152;
const IH: usize = 131072;
struct Device {
    memory: Box<[u32]>,
    registers: BTreeMap<u32, u32>,
    stalls: bool,
    delays: u32,
    commits: u32,
    tlb_ok: bool,
    traps: u32,
    interrupt_waits: u32,
    rlc_words: u32,
}
impl Device {
    fn new() -> Self {
        Self {
            memory: vec![0; 1024 * 1024 / 4].into_boxed_slice(),
            registers: BTreeMap::new(),
            stalls: false,
            delays: 0,
            commits: 0,
            tlb_ok: true,
            traps: 0,
            interrupt_waits: 0,
            rlc_words: 0,
        }
    }
    fn word(&self, offset: usize) -> u32 {
        unsafe { self.memory.as_ptr().add(offset / 4).read_volatile() }
    }
    fn put(&mut self, offset: usize, v: u32) {
        unsafe {
            self.memory.as_mut_ptr().add(offset / 4).write_volatile(v);
        }
    }
    fn next(&self, ptr: &mut u32) -> u32 {
        let v = self.word(RING + *ptr as usize * 4);
        *ptr = (*ptr + 1) & 4095;
        v
    }
    fn address(&self, low: u32, high: u32) -> usize {
        let mut address = ((high as u64) << 32) | low as u64;
        if (HOST_APERTURE..HOST_APERTURE + 16384).contains(&address) {
            assert_eq!(self.registers.get(&0x1410).copied().unwrap_or(0) & 1, 1);
            let offset = (address - HOST_APERTURE) as usize;
            let table = 65536 + offset / 4096 * 8;
            let entry = ((self.word(table + 4) as u64) << 32) | self.word(table) as u64;
            assert_eq!(entry & 0xfff, 0x67);
            address = BASE + 524288 + (entry & !0xfff) - 0x90000000 + (offset as u64 & 4095);
        }
        assert!(address >= BASE && address < BASE + self.memory.len() as u64 * 4, "address {address:#x}");
        (address - BASE) as usize
    }
    // Packet-level emulator validates the imported C's command ABI and high
    // address handling, not engine hardware behavior or measured performance.
    fn execute(&mut self, wptr: u32) {
        let mut p = self.registers.get(&0xd008).copied().unwrap_or(0) / 4;
        while p != wptr {
            let header = self.next(&mut p);
            let n = header & 0xfffff;
            match header >> 28 {
                2 => {
                    let lo = self.next(&mut p);
                    let hi = self.next(&mut p);
                    let at = self.address(lo, hi);
                    for i in 0..n {
                        let v = self.next(&mut p);
                        self.put(at + i as usize * 4, v);
                    }
                }
                3 => {
                    let dst = self.next(&mut p);
                    let src = self.next(&mut p);
                    let dh = self.next(&mut p);
                    let sh = self.next(&mut p);
                    let src = self.address(src, sh);
                    let dst = self.address(dst, dh);
                    for i in 0..n as usize {
                        self.put(dst + i * 4, self.word(src + i * 4));
                    }
                }
                6 => {
                    let lo = self.next(&mut p);
                    let hi = self.next(&mut p);
                    let v = self.next(&mut p);
                    self.put(self.address(lo, hi), v);
                }
                7 => {
                    if self.registers.get(&0xd02c).copied().unwrap_or(0) & 1 != 0 {
                        let wptr = self.registers.get(&0x3e0c).copied().unwrap_or(0);
                        self.put(IH + wptr as usize, 224);
                        self.registers.insert(0x3e0c, (wptr + 16) & 0xffff);
                        self.traps += 1;
                    }
                }
                9 => {
                    let reg = self.next(&mut p);
                    let value = self.next(&mut p);
                    assert_eq!(reg, (0xf << 16) | (0x5480 >> 2));
                    assert_eq!(value, 1);
                }
                15 => {}
                other => panic!("unsupported packet {other:x}"),
            }
        }
        self.registers.insert(0xd008, p * 4);
        self.registers.insert(0xd034, 1);
        self.commits += 1;
    }
}
#[derive(Clone)]
struct Mock(Rc<RefCell<Device>>);
impl Io for Mock {
    fn read(&mut self, r: u32) -> u32 {
        self.0.borrow().registers.get(&r).copied().unwrap_or(if r == 0xd034 { 1 } else { 0 })
    }
    fn write(&mut self, r: u32, v: u32) {
        let mut d = self.0.borrow_mut();
        d.registers.insert(r, v);
        if r == 0x3f30 {
            d.rlc_words += 1;
        }
        if r == 0x1470 && v == 1 && d.tlb_ok {
            d.registers.insert(r, 0x10);
        }
        if r == 0xd00c && d.registers.get(&0xd000).copied().unwrap_or(0) & 1 != 0 && !d.stalls {
            d.execute(v / 4);
        }
    }
    fn delay_us(&mut self, us: u32) {
        self.0.borrow_mut().delays += us;
    }
    fn barrier(&mut self) {}
    fn wait_interrupt(&mut self, us: u32) -> u32 {
        let mut d = self.0.borrow_mut();
        d.interrupt_waits += 1;
        if d.registers.get(&0x3e08) != d.registers.get(&0x3e0c) { 1 } else { d.delays += us; us }
    }
}
fn start(device: &Rc<RefCell<Device>>) -> Result<Engine<Mock>, Error> {
    let p = device.borrow_mut().memory.as_mut_ptr();
    unsafe {
        Engine::start(
            Mock(device.clone()),
            Memory {
                ring: NonNull::new_unchecked(p),
                ring_gpu: BASE,
                writeback: NonNull::new_unchecked(p.add(WB / 4)),
                writeback_gpu: BASE + WB as u64,
                vram_start: BASE,
                vram_end: BASE + 1024 * 1024,
            },
            50,
        )
    }
}
#[test]
fn upstream_ring_fence_copy_and_wrap() {
    let d = Rc::new(RefCell::new(Device::new()));
    let mut e = start(&d).unwrap();
    assert_eq!(d.borrow().word(WB + 4), 0xdeadbeef);
    for iteration in 0..600u32 {
        for i in 0..1024 {
            d.borrow_mut().put(SRC + i * 4, iteration ^ i as u32 ^ 0x12345678);
        }
        e.copy_pages(BASE + SRC as u64, BASE + DST as u64, 1).unwrap();
        for i in 0..1024 {
            assert_eq!(d.borrow().word(DST + i * 4), iteration ^ i as u32 ^ 0x12345678);
        }
    }
    e.stop().unwrap();
    assert_eq!(d.borrow().registers[&0xd000] & 1, 0);
    assert_eq!(d.borrow().word(WB + 16), 600);
    assert_eq!(d.borrow().commits, 601);
}
#[test]
fn rejects_host_reserved_overlap_and_unbounded_submissions_before_commit() {
    let d = Rc::new(RefCell::new(Device::new()));
    let mut e = start(&d).unwrap();
    for (src, dst, pages) in [
        (0, BASE + DST as u64, 1),
        (BASE, BASE + DST as u64, 1),
        (BASE + WB as u64, BASE + DST as u64, 1),
        (BASE + SRC as u64, BASE + SRC as u64, 1),
        (BASE + SRC as u64 + 4, BASE + DST as u64, 1),
        (BASE + SRC as u64, BASE + DST as u64, 0),
        (BASE + SRC as u64, BASE + DST as u64, 257),
        (u64::MAX - 4095, BASE + DST as u64, 1),
    ] {
        assert_eq!(e.copy_pages(src, dst, pages), Err(Error(-22)));
    }
    assert_eq!(d.borrow().commits, 1);
}
#[test]
fn timeout_stops_ring_and_poison_prevents_retry() {
    let d = Rc::new(RefCell::new(Device::new()));
    let mut e = start(&d).unwrap();
    d.borrow_mut().stalls = true;
    assert_eq!(e.copy_pages(BASE + SRC as u64, BASE + DST as u64, 1), Err(Error(-110)));
    assert_eq!(d.borrow().delays, 50);
    assert_eq!(d.borrow().registers[&0xd000] & 1, 0);
    assert_eq!(e.copy_pages(BASE + SRC as u64, BASE + DST as u64, 1), Err(Error(-5)));
}
#[test]
fn failed_ring_test_is_bounded_and_existing_owner_is_preserved() {
    let d = Rc::new(RefCell::new(Device::new()));
    d.borrow_mut().stalls = true;
    assert!(matches!(start(&d), Err(Error(-22))));
    assert_eq!(d.borrow().delays, 50);
    assert_eq!(d.borrow().registers[&0xd000] & 1, 0);
    d.borrow_mut().registers.insert(0xd000, 0x1235);
    assert!(matches!(start(&d), Err(Error(-16))));
    assert_eq!(d.borrow().registers[&0xd000], 0x1235);
}

#[test]
fn upstream_gart_maps_only_the_explicit_coherent_buffer() {
    let d = Rc::new(RefCell::new(Device::new()));
    let mut e = start(&d).unwrap();
    let table = unsafe { NonNull::new_unchecked(d.borrow_mut().memory.as_mut_ptr().add(65536 / 4).cast::<u64>()) };
    unsafe { e.map_coherent_host(table, BASE + 65536, 0x90000000, 16384) }.unwrap();
    for i in 0..1024 {
        d.borrow_mut().put(524288 + i * 4, 0xe17ac390 ^ i as u32);
    }
    e.copy_pages(HOST_APERTURE, BASE + DST as u64, 1).unwrap();
    for i in 0..1024 {
        assert_eq!(d.borrow().word(DST + i * 4), 0xe17ac390 ^ i as u32);
    }
    e.copy_pages(BASE + DST as u64, HOST_APERTURE + 4096, 1).unwrap();
    for i in 0..1024 {
        assert_eq!(d.borrow().word(524288 + 4096 + i * 4), 0xe17ac390 ^ i as u32);
    }
    assert_eq!(e.copy_pages(HOST_APERTURE + 16384, BASE + DST as u64, 1), Err(Error(-22)));
    assert_eq!(e.copy_pages(BASE + 65536, BASE + DST as u64, 1), Err(Error(-22)));
    assert_eq!(unsafe { e.map_coherent_host(table, BASE + 65536, 0x90000000, 16384) }, Err(Error(-22)));
    e.stop().unwrap();
    assert_eq!(d.borrow().registers[&0x1410], 0);
}
#[test]
fn upstream_gart_timeout_disables_translation_and_ring() {
    let d = Rc::new(RefCell::new(Device::new()));
    let mut e = start(&d).unwrap();
    d.borrow_mut().tlb_ok = false;
    let table = unsafe { NonNull::new_unchecked(d.borrow_mut().memory.as_mut_ptr().add(65536 / 4).cast::<u64>()) };
    assert_eq!(unsafe { e.map_coherent_host(table, BASE + 65536, 0x90000000, 16384) }, Err(Error(-110)));
    assert_eq!(d.borrow().delays, 50);
    assert_eq!(d.borrow().registers[&0x1410], 0);
    assert_eq!(d.borrow().registers[&0xd000] & 1, 0);
}

#[test]
fn interrupt_fences_consume_dma_traps() {
    let d = Rc::new(RefCell::new(Device::new()));
    let mut e = start(&d).unwrap();
    let ih = unsafe { NonNull::new_unchecked(d.borrow_mut().memory.as_mut_ptr().add(IH / 4)) };
    unsafe { e.start_interrupts(ih, BASE + IH as u64) }.unwrap();
    assert_eq!(d.borrow().rlc_words, 768, "CEDAR_rlc.bin loads whole");
    assert_eq!(d.borrow().registers[&0x3e04] as u64, (BASE + IH as u64) >> 8);
    assert_eq!(d.borrow().registers[&0xd02c] & 1, 1, "DMA trap enabled");
    for _ in 0..40 {
        e.copy_pages(BASE + SRC as u64, BASE + DST as u64, 1).unwrap();
    }
    assert_eq!(d.borrow().traps, 40);
    let counts = e.interrupt_counts();
    assert_eq!(counts[0], 40);
    assert_eq!(counts[1] + counts[2] + counts[3], 0);
    assert_eq!(d.borrow().registers[&0x3e08], d.borrow().registers[&0x3e0c], "rptr caught up");
    e.stop().unwrap();
    assert_eq!(d.borrow().registers[&0x3e00] & 1, 0, "IH ring disabled");
    assert_eq!(d.borrow().registers[&0xd02c] & 1, 0, "trap disabled");
}
#[test]
fn interrupt_wait_that_never_fires_is_bounded_and_poisons() {
    let d = Rc::new(RefCell::new(Device::new()));
    let mut e = start(&d).unwrap();
    let ih = unsafe { NonNull::new_unchecked(d.borrow_mut().memory.as_mut_ptr().add(IH / 4)) };
    unsafe { e.start_interrupts(ih, BASE + IH as u64) }.unwrap();
    d.borrow_mut().stalls = true;
    assert_eq!(e.copy_pages(BASE + SRC as u64, BASE + DST as u64, 1), Err(Error(-110)));
    assert_eq!(e.copy_pages(BASE + SRC as u64, BASE + DST as u64, 1), Err(Error(-5)));
}
