//! Ordinary RAM; no physical resource, group, GPIO, radio, DMA or IRQ handle.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use pcid::apple::link::{
    self, AccessWidth, BarSize, ChipIdentity, ClockGuard, ConfigAction, ConfigIo, Fault,
};
#[path = "../../../../src/apple/link/command.rs"]
mod command;
dross_rt::main!(main);

struct Ram {
    word: u32,
    action: ConfigAction,
    now: u64,
    stores: usize,
    expire: bool,
    fail: bool,
    bad_readback: bool,
}
impl Ram {
    fn new(action: ConfigAction) -> Self {
        Self {
            word: action.before()
                | if action.location().2 == AccessWidth::Word16 {
                    0xf9ff0000
                } else {
                    0
                },
            action,
            now: 1,
            stores: 0,
            expire: false,
            fail: false,
            bad_readback: false,
        }
    }
}
impl ConfigIo for Ram {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn read(&mut self, _: u64, _: &mut ClockGuard) -> Result<u32, Fault> {
        self.now += 1;
        Ok(unsafe { core::ptr::read_volatile(&self.word) })
    }
    fn prepare_store(&mut self, _: u64, _: &mut ClockGuard) -> Result<(), Fault> {
        self.now = if self.expire { 1000 } else { self.now + 1 };
        Ok(())
    }
    fn write(&mut self, value: u32) -> Result<(), Fault> {
        self.now += 1;
        self.stores += 1;
        // SAFETY: the CPU fixture owns this naturally aligned RAM word. The
        // exact production strh helper may touch only its lower halfword.
        unsafe {
            match self.action.location().2 {
                AccessWidth::Word16 => command::memory_enable(&mut self.word as *mut u32 as u64),
                AccessWidth::Dword32 => core::ptr::write_volatile(&mut self.word, value),
            }
        }
        if self.bad_readback {
            self.word ^= 0x10;
        }
        if self.fail {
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
    let plan = link::measured_placement([
        BarSize {
            offset: 0x10,
            mask_low: 0xffff0004,
            mask_high: u32::MAX,
            bytes: 0x10000,
        },
        BarSize {
            offset: 0x18,
            mask_low: 0xff000004,
            mask_high: u32::MAX,
            bytes: 0x1000000,
        },
    ])
    .unwrap();
    assert_eq!(
        (
            plan.bar0_bus,
            plan.bar2_bus,
            plan.bar0_cpu,
            plan.memory_window,
            plan.disabled_prefetch
        ),
        (0xc1000000, 0xc0000000, 0x6c1000000, 0xc100c000, 0x0001fff1)
    );
    for action in [
        ConfigAction::Bar2Low,
        ConfigAction::Bar2High,
        ConfigAction::Bar0Low,
        ConfigAction::Bar0High,
        ConfigAction::MemoryWindow,
        ConfigAction::DisablePrefetch,
        ConfigAction::SelectChipCommon { before: 0 },
        ConfigAction::RootMemory,
        ConfigAction::WifiMemory,
    ] {
        let mut ram = Ram::new(action);
        let record =
            link::execute_config_action(&mut ram, action, 1000, &mut ClockGuard::new()).unwrap();
        assert_eq!(record.actual & action.compare_mask(), action.written());
        assert_eq!(ram.stores, 1);
        if action.location().2 == AccessWidth::Word16 {
            assert_eq!(ram.word, 0xf9ff0002);
        }
        let mut ram = Ram::new(action);
        ram.expire = true;
        let mut clock = ClockGuard::new();
        assert_eq!(
            link::execute_config_action(&mut ram, action, 1000, &mut clock),
            Err(Fault::Deadline)
        );
        assert_eq!(ram.stores, 0);
        assert_eq!(clock.observe(50, 2000), Err(Fault::Deadline));
        let mut ram = Ram::new(action);
        ram.fail = true;
        assert_eq!(
            link::execute_config_action(&mut ram, action, 1000, &mut ClockGuard::new()),
            Err(Fault::Transport)
        );
        assert_eq!(ram.stores, 1);
        let mut ram = Ram::new(action);
        ram.bad_readback = true;
        assert_eq!(
            link::execute_config_action(&mut ram, action, 1000, &mut ClockGuard::new()),
            Err(Fault::Readback)
        );
        assert_eq!(ram.stores, 1);
    }
    println!(
        "REGISTERS CPU: actual production nine actions and native strh preserve adjacent status PASS"
    );
    for fields in 0..4096 {
        let id = ChipIdentity::parse(0x10004387 | fields << 16).unwrap();
        assert_eq!(id.revision, (fields & 15) as u8);
        assert_eq!(id.package, ((fields >> 4) & 15) as u8);
        assert_eq!(id.core_count_field, ((fields >> 8) & 15) as u8);
    }
    println!("REGISTERS CPU: PASS; RAM only, no T8112 grants, fabric, chip, DMA or stop proof");
    0
}
