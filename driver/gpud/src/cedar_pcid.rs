//! Cedar as five's `service gpud cedar` line: the function from pcid (bootstrap `pci`), and the card brought up here
//! from reset (gpud_platform::cedar_bringup), where rv-desktop used to do it and hand over what it had made. What it
//! makes is the same `Grant` the handover carries, so the engine below doesn't know which it got.
use dross_rt::Handle;
#[cfg(target_os = "dross")]
use anyhow::{Context, Result, anyhow};
#[cfg(target_os = "dross")]
use dross_rt::{bootstrap::Bootstrap, pci::Pci, sys};
#[cfg(target_os = "dross")]
use gpud_platform::cedar_bringup::{self, Card, SCANOUT_OFFSET, VRAM_APERTURE};

/// What the Cedar engine starts from.
pub struct Grant {
    pub mmio: u64,
    pub vram_cpu: u64,
    pub vram_visible: u64,
    pub vram_gpu: u64,
    pub vram_bytes: u64,
    pub vram_resource: Handle,
    pub interrupt: Handle,
    pub dma_authority: Handle,
    pub scanout_offset: u64,
    pub scanout_bytes: u64,
    pub staging_bytes: u64,
    pub width: u32,
    pub height: u32,
    /// Scanout and staging rows, in pixels.
    pub pitch: u32,
    pub sclk_khz: u32,
    pub scanout_token: u64,
    pub splash_base: Option<u64>,
    /// When the scanout came up (sys::clock), with the boot screen on it when there is one.
    pub link_up_ns: u64,
    /// The HDMI sink's audio, if it takes 48 kHz stereo PCM: started for audiod over `@hdmi` (audiod::afmt).
    pub audio: Option<gpud_platform::atom::audio::HdmiAudio>,
}

#[cfg(target_os = "dross")]
fn mapped(memory: Handle, len: u64) -> Result<u64> {
    sys::vm_map(memory, 0, len, 0, dross_abi::vm::READ | dross_abi::vm::WRITE).map_err(|e| anyhow!("mapping: {e:?}"))
}

#[cfg(target_os = "dross")]
struct PciCard {
    device: dross_rt::pci::Device,
    mmio: u64,
    rom: u64,
    vram: u64,
    vram_visible: u64,
    splash: bool,
}
#[cfg(target_os = "dross")]
fn volatile_read(at: u64) -> u32 {
    dross_rt::io::device_fence();
    // SAFETY: inside a live device mapping made in bring_up.
    let value = unsafe { (at as *const u32).read_volatile() };
    dross_rt::io::device_fence();
    value
}
#[cfg(target_os = "dross")]
fn volatile_write(at: u64, value: u32) {
    dross_rt::io::device_fence();
    // SAFETY: as above.
    unsafe { (at as *mut u32).write_volatile(value) };
    dross_rt::io::device_fence();
}
#[cfg(target_os = "dross")]
impl Card for PciCard {
    fn config_read(&mut self, offset: u16) -> gpud_platform::Result<u32> {
        self.device.config_read(offset, 4).map_err(|e| gpud_platform::Error::Invalid(format!("PCI read {offset:#x}: {e:?}")))
    }
    fn config_write(&mut self, offset: u16, value: u32) -> gpud_platform::Result<()> {
        let width = if offset == 4 { 2 } else { 4 };
        self.device.config_write(offset, width, value).map_err(|e| gpud_platform::Error::Invalid(format!("PCI write {offset:#x}: {e:?}")))
    }
    fn register_read(&mut self, offset: u32) -> u32 { volatile_read(self.mmio + offset as u64) }
    fn register_write(&mut self, offset: u32, value: u32) { volatile_write(self.mmio + offset as u64, value) }
    fn rom_byte(&mut self, offset: usize) -> u8 {
        dross_rt::io::device_fence();
        // SAFETY: the ROM mapping is 128 KiB, which read_rom stays within.
        let byte = unsafe { ((self.rom + offset as u64) as *const u8).read_volatile() };
        dross_rt::io::device_fence();
        byte
    }
    fn vram_read(&mut self, offset: u64) -> u32 { volatile_read(self.vram + offset) }
    fn vram_write(&mut self, offset: u64, value: u32) { volatile_write(self.vram + offset, value) }
    fn initial_frame(&mut self, mode: gpud_platform::atom::display::Timing, pitch: u32, surface_bytes: u64) -> Option<u32> {
        use bootinfo::{PixelFormat, splash::{Layout, Rotation}};
        if !self.splash || SCANOUT_OFFSET + 2 * surface_bytes > self.vram_visible {
            self.splash = false;
            return None;
        }
        let layout = Layout::new(mode.width as usize, mode.height as usize, pitch as usize, surface_bytes, PixelFormat::Bgr, Rotation::Normal);
        self.splash = layout.is_some();
        let layout = layout?;
        let base = (self.vram + SCANOUT_OFFSET) as *mut u32;
        let second = (surface_bytes / 4) as usize;
        // Both surfaces are inside the live VRAM aperture and CRTC0 is
        // disabled. Order the full image before programming the registers.
        dross_rt::io::device_fence();
        layout.draw(|i, color| unsafe {
            base.add(i).write_volatile(color);
            base.add(second + i).write_volatile(color);
        });
        dross_rt::io::device_fence();
        Some(layout.background())
    }
    fn now_ns(&mut self) -> u64 { sys::clock() }
    fn sleep_us(&mut self, us: u64) { std::thread::sleep(std::time::Duration::from_micros(us)) }
    fn log(&mut self, line: &str) { eprintln!("[cedar] {line}") }
}

/// Finds Cedar through pcid, brings it up and routes its MSI: the engine's grant.
#[cfg(target_os = "dross")]
pub fn bring_up(boot: &Bootstrap) -> Result<Grant> {
    let pci = Pci::with_timeout(boot.handle("pci").context("pcid connection")?, 5000);
    let bdf = pci.find(0x1002, 0x68f9, 0).map_err(|e| anyhow!("no Cedar 1002:68f9: {e:?}"))?;
    let device = pci.open(bdf).map_err(|e| anyhow!("opening Cedar: {e:?}"))?;
    let (vram_bar, mmio_bar) = (device.info.bars[0], device.info.bars[2]);
    eprintln!("[cedar] {:04x}: VRAM BAR {:#x}+{:#x}, registers {:#x}+{:#x}", bdf, vram_bar.phys, vram_bar.size, mmio_bar.phys, mmio_bar.size);
    let command = device.config_read(4, 2).map_err(|e| anyhow!("command: {e:?}"))?;
    // Memory decoding; bus mastering stays off until the engine has its rings.
    device.config_write(4, 2, (command | 2) & !4).map_err(|e| anyhow!("memory decoding: {e:?}"))?;
    let mmio_memory = device.map_bar(2).map_err(|e| anyhow!("register BAR: {e:?}"))?.mem;
    let mmio = mapped(mmio_memory, gpud_platform::cedar::REGISTER_BYTES)?;
    let rom = mapped(device.rom().map_err(|e| anyhow!("ROM: {e:?}"))?, 128 << 10)?;
    let vram_resource = device.bar_grant(0).map_err(|e| anyhow!("VRAM grant: {e:?}"))?;
    let vram_visible = vram_bar.size.min(VRAM_APERTURE);
    let vram = mapped(sys::mem_physical(vram_resource, vram_bar.phys, vram_visible).map_err(|e| anyhow!("VRAM: {e:?}"))?, vram_visible)?;
    let splash = boot.handle("scanout").is_some() && boot.handle("present").is_none()
        && oscar_scanout::boot::BootLog::source(boot).is_some();
    let mut card = PciCard { device, mmio, rom, vram, vram_visible, splash };
    let lit = cedar_bringup::bring_up(&mut card).map_err(|e| anyhow!("Cedar bring-up: {e}"))?;
    let link_up_ns = sys::clock();
    let image = gpud_platform::atom::Image::parse(&lit.rom, 0x1002, 0x68f9).map_err(|e| anyhow!("ROM: {e}"))?;
    let sclk_khz = gpud_platform::cedar::read_clocks(&image, &mut Clocks(&mut card)).map_or(0, |c| c.engine_10khz * 10);
    let notification = sys::notify_create().map_err(|e| anyhow!("notification: {e:?}"))?;
    // Cedar's one MSI through the host's receiver; the engine waits on the notification.
    card.device.enable_msi(notification, 1).map_err(|e| anyhow!("MSI: {e:?}"))?;
    card.device.enable().map_err(|e| anyhow!("bus mastering: {e:?}"))?;
    let mut token = [0u8; 8];
    sys::random(&mut token).map_err(|e| anyhow!("scanout token: {e:?}"))?;
    // The function stays open for the process's life: pcid releases it when this run ends.
    std::mem::forget(card.device);
    Ok(Grant {
        mmio, vram_cpu: vram_bar.phys, vram_visible, vram_gpu: lit.vram_gpu, vram_bytes: lit.vram_bytes, vram_resource,
        interrupt: notification,
        dma_authority: boot.handle("resource/dma-physical").context("physical DMA grant")?,
        scanout_offset: SCANOUT_OFFSET, scanout_bytes: lit.surface_bytes, staging_bytes: lit.surface_bytes,
        width: lit.mode.width as u32, height: lit.mode.height as u32, pitch: lit.pitch, sclk_khz,
        scanout_token: u64::from_le_bytes(token),
        splash_base: card.splash.then_some(vram + SCANOUT_OFFSET),
        link_up_ns,
        audio: lit.audio,
    })
}

#[cfg(target_os = "dross")]
struct Clocks<'a>(&'a mut PciCard);
#[cfg(target_os = "dross")]
impl gpud_platform::atom::execute::Hardware for Clocks<'_> {
    fn read(&mut self, register: u32) -> gpud_platform::Result<u32> { Ok(self.0.register_read(register * 4)) }
    fn write(&mut self, _: u32, _: u32) -> gpud_platform::Result<()> {
        Err(gpud_platform::Error::Unsupported("read-only clock query".into()))
    }
    fn delay_us(&mut self, _: u32) -> gpud_platform::Result<()> {
        Err(gpud_platform::Error::Unsupported("read-only clock query".into()))
    }
    fn now_ns(&mut self) -> u64 { sys::clock() }
}
