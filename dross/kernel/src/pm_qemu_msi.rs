//! QEMU-only retained EDU MSI proof for the no-final-sleep-write boundary.
use crate::{ipc::Notification, irq::Interrupt, sched::WaitError, time};
use alloc::sync::Arc;

pub struct EduMsi {
    cfg: u64,
    regs: u64,
    cap: u64,
    data: u64,
    control: u16,
    old_low: u32,
    old_high: u32,
    old_data: u16,
    notification: Arc<Notification>,
    irq: Interrupt,
}
impl EduMsi {
    pub fn new(cfg: u64, regs: u64) -> Self {
        let read8 = |off| unsafe { ((cfg + off) as *const u8).read_volatile() };
        let mut cap = u64::from(read8(0x34));
        let mut found = false;
        for _ in 0..48 {
            assert!(
                (0x40..=0xfc).contains(&cap) && cap % 4 == 0,
                "EDU MSI chain"
            );
            if read8(cap) == 5 {
                found = true;
                break;
            }
            cap = u64::from(read8(cap + 1));
        }
        assert!(found, "EDU MSI capability");
        let control = unsafe { ((cfg + cap + 2) as *const u16).read_volatile() };
        assert_eq!(control & 1, 0, "unowned EDU MSI already active");
        let data = cap + if control & 0x80 != 0 { 12 } else { 8 };
        let old_low = unsafe { ((cfg + cap + 4) as *const u32).read_volatile() };
        let old_high = if control & 0x80 != 0 {
            unsafe { ((cfg + cap + 8) as *const u32).read_volatile() }
        } else {
            0
        };
        let old_data = unsafe { ((cfg + data) as *const u16).read_volatile() };
        let notification = Arc::new(Notification::new().expect("EDU MSI notification"));
        // BSP remains interrupt-disabled during the early boundary audit.
        // A real device interrupt is delivered to the retained idle AP.
        let irq = Interrupt::msi(1, notification.clone(), 1, Some(0x10)).expect("EDU MSI vector");
        unsafe {
            ((cfg + cap + 4) as *mut u32).write_volatile(irq.msi_address as u32);
            if control & 0x80 != 0 {
                ((cfg + cap + 8) as *mut u32).write_volatile((irq.msi_address >> 32) as u32);
            }
            ((cfg + data) as *mut u16).write_volatile(irq.msi_data as u16);
        }
        Self {
            cfg,
            regs,
            cap,
            data,
            control,
            old_low,
            old_high,
            old_data,
            notification,
            irq,
        }
    }
    pub fn prove(&self) {
        assert_eq!(self.notification.wait(0), Err(WaitError::TimedOut));
        unsafe {
            assert_eq!(
                ((self.cfg + self.cap + 4) as *const u32).read_volatile(),
                self.irq.msi_address as u32
            );
            assert_eq!(
                ((self.cfg + self.data) as *const u16).read_volatile(),
                self.irq.msi_data as u16
            );
            assert_eq!(((self.regs + 0x24) as *const u32).read_volatile(), 0);
            ((self.cfg + self.cap + 2) as *mut u16).write_volatile((self.control & !(7 << 4)) | 1);
            ((self.regs + 0x60) as *mut u32).write_volatile(0x5a);
        }
        let deadline = time::now_ns() + 1_000_000_000;
        loop {
            match self.notification.wait(0) {
                Ok(bits) => {
                    assert_eq!(bits, 1);
                    break;
                }
                Err(WaitError::TimedOut) => {
                    assert!(time::now_ns() < deadline, "fresh retained EDU MSI timeout")
                }
                Err(error) => panic!("EDU MSI wait {error:?}"),
            }
            core::hint::spin_loop();
        }
        unsafe {
            assert_eq!(((self.regs + 0x24) as *const u32).read_volatile(), 0x5a);
            ((self.regs + 0x64) as *mut u32).write_volatile(0x5a);
            ((self.cfg + self.cap + 2) as *mut u16).write_volatile(self.control & !1);
            assert_eq!(((self.regs + 0x24) as *const u32).read_volatile(), 0);
        }
        assert_eq!(self.notification.wait(0), Err(WaitError::TimedOut));
        crate::println!("pm-no-write: retained EDU MSI fresh delivery passed");
    }
}
impl Drop for EduMsi {
    fn drop(&mut self) {
        unsafe {
            ((self.cfg + self.cap + 2) as *mut u16).write_volatile(self.control & !1);
            ((self.cfg + self.cap + 4) as *mut u32).write_volatile(self.old_low);
            if self.control & 0x80 != 0 {
                ((self.cfg + self.cap + 8) as *mut u32).write_volatile(self.old_high);
            }
            ((self.cfg + self.data) as *mut u16).write_volatile(self.old_data);
            ((self.cfg + self.cap + 2) as *mut u16).write_volatile(self.control);
        }
    }
}
