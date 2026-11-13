//! Sole-owner common native setup for fixed scratch qualification/service.
use dross_rt::{bootstrap::Bootstrap, println, sys};
use ufsd::{
    hci::Hci,
    native::{sdm845_dma, Buffer, CpuWindow, Registers},
    probe::{scratch::ScratchDisk, Probe, CONTROL_BYTES},
    Error,
};
pub struct Disk {
    inner: ScratchDisk<Registers, Buffer, CpuWindow>,
    _domain: dross_rt::pci::DmaSpace,
}
impl core::ops::Deref for Disk {
    type Target = ScratchDisk<Registers, Buffer, CpuWindow>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
impl core::ops::DerefMut for Disk {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}
pub fn retain() -> ! {
    println!("scratch: uncertain custody retained until finite reset");
    loop {
        sys::yield_now()
    }
}
pub fn open(boot: &Bootstrap) -> Result<Disk, Error> {
    for key in ["lun", "partition", "block-start", "block-count", "writable"] {
        if boot.value(key).is_some() {
            return Err(Error::Refused(ufsd::Refusal::NotConfigured));
        }
    }
    let regs = Registers::sdm845(boot).map_err(|_| Error::NotRunning)?;
    let mut space = sdm845_dma(boot).map_err(|_| Error::BadMemory)?;
    let control = Buffer::new(&mut space, CONTROL_BYTES).map_err(|_| Error::BadMemory)?;
    let mut p = match Probe::attach(Hci::new(regs), control) {
        Ok(p) => p,
        Err(e) => {
            println!("scratch: attach {e:?}");
            retain()
        }
    };
    if let Err(e) = p.identify_lun0() {
        if p.finish().is_err() {
            retain()
        }
        return Err(e);
    }
    let window = match CpuWindow::new() {
        Ok(w) => w,
        Err(_) => {
            if p.finish().is_err() {
                retain()
            }
            return Err(Error::BadMemory);
        }
    };
    match ScratchDisk::open(p, window) {
        Ok(d) => Ok(Disk {
            inner: d,
            _domain: space,
        }),
        Err((mut p, e)) => {
            if p.finish().is_err() {
                retain()
            }
            Err(e)
        }
    }
    // Keep the sole DmaSpace object beside the controller and its actual lease.
}
