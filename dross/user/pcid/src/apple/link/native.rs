// SPDX-License-Identifier: GPL-2.0-or-later
//! Actual native private-channel/MMIO carrier. No ambient owner discovery.
use alloc::{format, vec::Vec};
use dross_abi::{io, rights, sys as number, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Mapping, Memory, OwnedHandle},
    println, sys,
};
use pcid::apple::{
    self, ReadHost,
    link::{self, Action, Fault, GpioState, Hardware, RadioState, Register, Window},
};
#[cfg(target_arch = "aarch64")]
#[path = "command.rs"]
mod command;
#[path = "dma_call.rs"]
pub(crate) mod dma_call;
#[path = "native_map.rs"]
mod retained_map;
#[path = "native_topology.rs"]
mod retained_topology;
#[path = "native_progress.rs"]
mod progress;
#[path = "native_wifi.rs"]
mod wifi;
#[path = "native_bluetooth.rs"]
mod bluetooth;
#[path = "chip_power.rs"]
pub(super) mod chip_power;

/// Implemented only by the real fixed AP166 client in the native binary.
pub trait PinCtrl {
    fn read_state(&mut self, deadline: u64) -> Result<GpioState, Fault>;
    fn assert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault>;
    fn deassert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault>;
}

fn info(handle: Handle) -> Result<[u64; 6], Error> {
    let mut words = [0; 6];
    sys::raw(
        number::OBJECT_INFO,
        [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    Ok(words)
}
fn channel(handle: &OwnedHandle, required: u32) -> Result<(), Error> {
    let i = info(handle.as_handle().as_raw())?;
    if i[0] != 2 || i[1] & required as u64 != required as u64 {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
fn metadata(bytes: &[u8], count: usize) -> Result<Bootstrap, Error> {
    let text = core::str::from_utf8(bytes).map_err(|_| Error::InvalidArgs)?;
    if text
        .lines()
        .any(|l| l.is_empty() || (!l.starts_with('@') && !l.contains(' ')))
    {
        return Err(Error::InvalidArgs);
    }
    let parsed = Bootstrap::parse(bytes, &alloc::vec![Handle(0); count]);
    if parsed.handles.len() != count
        || text.lines().filter(|l| l.starts_with('@')).count() != count
        || parsed
            .handles
            .iter()
            .enumerate()
            .any(|(i, a)| parsed.handles[..i].iter().any(|b| a.0 == b.0))
        || parsed
            .values
            .iter()
            .enumerate()
            .any(|(i, a)| parsed.values[..i].iter().any(|b| a.0 == b.0))
    {
        return Err(Error::InvalidArgs);
    }
    Ok(parsed)
}
pub(crate) fn dma_descriptor(bytes: &[u8], count: usize) -> Result<Bootstrap, Error> {
    // Bootstrap::parse by itself truncates unmatched attachment annotations.
    // The actual raw-message cardinality/uniqueness gate must run first.
    let meta = metadata(bytes, count)?;
    if !link::retained_map::descriptor(&meta) {
        return Err(Error::AccessDenied);
    }
    Ok(meta)
}
/// The previous run's state and handles, or None if it left no usable handoff.
fn read_handoff(channel: &OwnedHandle) -> Option<(link::wifi_handoff::Saved, Vec<OwnedHandle>)> {
    let mut bytes = alloc::vec![0u8; dross_abi::MSG_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, nh) = sys::channel_read(channel.as_handle().as_raw(), &mut bytes, &mut handles, 0).ok()?;
    // SAFETY: handles just received on this channel, owned here from now on.
    let owned: Vec<OwnedHandle> = handles[..nh].iter().map(|h| unsafe { OwnedHandle::from_raw(*h) }).collect();
    // Typed (dross_rt::service::Reader checks the count and each handle's kind and rights); else a run built
    // before typed handoffs, which wrote the state raw.
    let handoff = dross_rt::service::Handoff { bytes: bytes[..n].to_vec(), handles: handles[..nh].to_vec() };
    let mut r = dross_rt::service::Reader::new(&handoff);
    let typed = r.bytes().map(<[u8]>::to_vec).filter(|_| (0..nh).all(|_| r.handle().is_some()) && r.done());
    let saved = match typed {
        Some(state) => link::wifi_handoff::Saved::decode(&state, nh),
        None => link::wifi_handoff::Saved::decode(&bytes[..n], nh),
    };
    if saved.is_none() {
        println!("apple-pcie-link: handoff of {n} bytes and {nh} handles not understood; cold start");
    }
    Some((saved?, owned))
}
/// The previous run's hand-over: its state, the DMA domain and the DMA region.
pub(super) struct Adopted {
    pub saved: link::wifi_handoff::Saved,
    pub domain: OwnedHandle,
    pub memory: OwnedHandle,
    /// Bluetooth's DMA region, if Bluetooth was running.
    pub bluetooth: Option<OwnedHandle>,
}
fn take(seed: &mut owned::Message, meta: &Bootstrap, name: &str) -> Result<OwnedHandle, Error> {
    let at = meta
        .handles
        .iter()
        .position(|v| v.0 == name)
        .ok_or(Error::InvalidArgs)?;
    seed.take_handle(at).ok_or(Error::BadHandle)
}
fn seed_values(meta: &Bootstrap) -> bool {
    // Values carry no authority, so a word this program does not know (a new
    // `%word` on init's line) is reported and ignored; it must not stop Wi-Fi
    // (run 242: `%cpu=7` did). Words it uses must be well formed.
    meta.values.iter().all(|(name, value)| match name.as_str() {
        "program" => value == "apple-pcie-link",
        "boot-epoch" | "service-start" | "cpu" => meta.value_u64(name).is_some(),
        "mode" => value == "wifi" || link::cold_deny::mode(Some(value.as_str()), 0, 1).is_some(),
        _ => {
            println!("apple-pcie-link: ignoring unknown value {name}");
            true
        }
    })
}
fn seed_mode(meta: &Bootstrap) -> Option<link::cold_deny::Mode> {
    link::cold_deny::mode(
        meta.value("mode"),
        meta.handles.iter().filter(|v| v.0 == "dma").count(),
        meta.handles.iter().filter(|v| v.0 == "deny").count(),
    )
}
fn seed_roles(meta: &Bootstrap) -> bool {
    seed_mode(meta).is_some()
        && meta.handles.iter().all(|v| {
            matches!(
                v.0.as_str(),
                "hardware" | "dma" | "deny" | "pmgr" | "pinctrl" | "radio" | "ready" | "firmware" | "ethernet" | "store" | "services"
                    | "power-participant" | "bluetooth" | "service/stop" | "service/handoff"
            )
        })
        && ["hardware", "pmgr", "pinctrl", "radio"]
            .iter()
            .all(|name| meta.handles.iter().any(|v| v.0 == *name))
}

/// Whole-BAR windows for the Wi-Fi driver, after the six cold-link pages. The kernel derives them from the
/// device tree's PCIe ranges and the driver maps what it was granted; these are J413's values, the board check.
const WIFI_WINDOWS: [(&str, u64, u64); 2] = [("bar0rw", 0x6c1000000, 0x10000), ("tcm", 0x6c0000000, 0x1000000)];
/// J413's Wi-Fi MSI, the first vector of the tree's msi-ranges (board check; the driver binds the granted one).
const WIFI_IRQ: u32 = 793;
/// Handles in the link capsule: the cold-link pages, the Wi-Fi windows and the Wi-Fi interrupt.
const LINK_HANDLES: usize = link::WINDOWS.len() + WIFI_WINDOWS.len() + 1;
fn link_descriptor(meta: &Bootstrap) -> bool {
    meta.handles.len() == LINK_HANDLES
        && meta.values.len() - meta.values.iter().filter(|(n, _)| n == "wifi-mac" || n == "wifi-cal").count()
            == 19 + 2 * WIFI_WINDOWS.len() + 1
        && meta.handles[link::WINDOWS.len() + WIFI_WINDOWS.len()].0 == "wifi-irq"
        && meta.value_u64("wifi-irq") == Some(WIFI_IRQ as u64)
        && WIFI_WINDOWS.iter().enumerate().all(|(i, (name, base, size))| {
            meta.handles[link::WINDOWS.len() + i].0 == *name
                && meta.value_u64(&format!("{name}-base")) == Some(*base)
                && meta.value_u64(&format!("{name}-size")) == Some(*size)
        })
        && meta.value_u64("chip") == Some(0x8112)
        && meta.value("board") == Some("apple,j413")
        && meta.value("profile") == Some(link::PROFILE)
        && meta.value_u64("version") == Some(link::VERSION)
        && meta.value("radio-power-provenance") == Some("pinned-j413-source-smc13")
        && matches!(meta.value_u64("radio-power-dtb-binding"), Some(0 | 1))
        && matches!(meta.value_u64("power-domain-bindings"), Some(1 | 2))
        && link::WINDOWS.iter().enumerate().all(|(index, w)| {
            meta.handles[index].0 == w.name
                && meta.value_u64(&format!("{}-base", w.name)) == Some(w.base)
                && meta.value_u64(&format!("{}-size", w.name)) == Some(link::PAGE_BYTES)
        })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

struct MmioPage {
    view: Mapping,
    _memory: Memory,
    _resource: OwnedHandle,
}
impl MmioPage {
    fn map(resource: OwnedHandle, window: Window) -> Result<Self, Error> {
        let r = info(resource.as_handle().as_raw())?;
        if !link::resource(&r, window) {
            println!(
                "apple-pcie-link: {} Resource rejected kind={} rights={:#x} size={} subtype={} base={:#x}",
                window.name, r[0], r[1], r[2], r[3], r[5]
            );
            return Err(Error::AccessDenied);
        }
        let raw = sys::mem_physical(resource.as_handle().as_raw(), window.base, link::PAGE_BYTES)?;
        // SAFETY: successful MEM_PHYSICAL creates a unique actual Memory slot.
        let memory = unsafe { Memory::from_raw(raw) };
        let m = info(memory.as_handle().as_raw())?;
        if !link::memory(&m, window) {
            println!(
                "apple-pcie-link: {} Memory rejected kind={} rights={:#x} size={}",
                window.name, m[0], m[1], m[2]
            );
            return Err(Error::AccessDenied);
        }
        if !window.writable {
            match memory.map(0, link::PAGE_BYTES, vm::READ | vm::WRITE) {
                Err(Error::AccessDenied) => (),
                Err(other) => return Err(other),
                Ok(map) => {
                    drop(map);
                    return Err(Error::AccessDenied);
                }
            }
        }
        match memory.map(0, link::PAGE_BYTES, vm::READ | vm::EXECUTE) {
            Err(Error::AccessDenied) => (),
            Err(other) => return Err(other),
            Ok(map) => {
                drop(map);
                return Err(Error::AccessDenied);
            }
        }
        let flags = vm::READ | if window.writable { vm::WRITE } else { 0 };
        let view = memory.map(0, link::PAGE_BYTES, flags)?;
        println!(
            "apple-pcie-link: {} base={:#x} size={} resource={:#x} memory={:#x}; EXEC denied{}",
            window.name,
            window.base,
            link::PAGE_BYTES,
            r[1],
            m[1],
            if window.writable { "" } else { ", RW denied" }
        );
        Ok(Self {
            view,
            _memory: memory,
            _resource: resource,
        })
    }
    fn read(&self, offset: u16) -> Result<u32, Fault> {
        let offset = apple::config_offset(offset).map_err(|_| Fault::Hardware)?;
        io::device_fence();
        let value = io::read32(self.view.address() + offset);
        io::device_fence();
        Ok(value)
    }
    fn action(
        &self,
        action: Action,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<(), Fault> {
        let (_, offset) = action.register().location();
        struct Access<'a> {
            page: &'a MmioPage,
            offset: u16,
            before: Option<u32>,
            written: Option<u32>,
            actual: Option<u32>,
        }
        impl link::ActionIo for Access<'_> {
            fn now(&mut self) -> u64 {
                sys::clock()
            }
            fn read(&mut self) -> Result<u32, Fault> {
                let value = self.page.read(self.offset)?;
                if self.written.is_some() {
                    self.actual = Some(value);
                } else {
                    self.before = Some(value);
                }
                Ok(value)
            }
            fn prepare_store(&mut self) -> Result<(), Fault> {
                io::device_fence();
                Ok(())
            }
            fn write(&mut self, value: u32) -> Result<(), Fault> {
                self.written = Some(value);
                io::write32(self.page.view.address() + self.offset as u64, value);
                io::device_fence();
                Ok(())
            }
        }
        let mut access = Access {
            page: self,
            offset,
            before: None,
            written: None,
            actual: None,
        };
        let value = match link::execute_action(&mut access, action, deadline, clock) {
            Ok(value) => value,
            Err(fault) => {
                println!(
                    "apple-pcie-link: action={action:?} page={:?} offset={offset:#x} fault={fault:?} before={:?} store_attempt={:?} actual={:?}; retained",
                    action.register().location().0,
                    access.before,
                    access.written,
                    access.actual
                );
                return Err(fault);
            }
        };
        println!(
            "apple-pcie-link: action={action:?} page={:?} offset={offset:#x} before={:#x} write={:#x} actual={:#x} at={}",
            action.register().location().0,
            value.before,
            value.written,
            value.actual,
            value.measured_ns
        );
        Ok(())
    }
}

pub struct Seed {
    pub capsule: OwnedHandle,
    pub pmgr: OwnedHandle,
    pub pinctrl: Option<OwnedHandle>,
    pub radio: OwnedHandle,
    pub ready: Option<OwnedHandle>,
    pub dma: Option<OwnedHandle>,
    pub deny: Option<OwnedHandle>,
    pub firmware: Option<OwnedHandle>,
    pub ethernet: Option<OwnedHandle>,
    pub store: Option<OwnedHandle>,
    pub services: Option<OwnedHandle>,
    /// The channel to the Bluetooth process (`apple_bluetooth::owner`).
    pub bluetooth: Option<OwnedHandle>,
    /// powerd's suspend participant channel (quiesce/resume).
    pub power: Option<OwnedHandle>,
    /// Init's service channels: stop requests, and the previous run's handoff.
    pub service_stop: Option<OwnedHandle>,
    pub service_handoff: Option<OwnedHandle>,
    pub service_start: u64,
    pub mode: link::cold_deny::Mode,
}

/// The fixed sizing path revalidates link, identity, the fixed bus tuple and
/// disabled decoding before every BAR load or store. Each physical read shares
/// the caller's original sticky clock, including guard reads inside one call.
struct BarAccess<'a> {
    pages: &'a [MmioPage],
    word: link::BarWord,
    reads: u8,
    writes: u8,
    last_read: Option<u32>,
    last_write: Option<u32>,
}
impl BarAccess<'_> {
    fn checked_read(
        &self,
        page: usize,
        offset: u16,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<u32, Fault> {
        clock.observe(sys::clock(), deadline)?;
        let value = self.pages[page].read(offset);
        clock.observe(sys::clock(), deadline)?;
        value
    }
    fn guard(&self, deadline: u64, clock: &mut link::ClockGuard) -> Result<(), Fault> {
        for (offset, set, clear) in [
            (apple::APPCLK, 1, 0),
            (apple::STATUS, 1, 0),
            (apple::RESET, 1, 0),
            (apple::LINKSTS, 1, 4),
        ] {
            let value = self.checked_read(0, offset, deadline, clock)?;
            if value == u32::MAX || value & set != set || value & clear != 0 {
                return Err(Fault::Hardware);
            }
        }
        for (page, id) in [(2, 0x100c106b), (3, 0x443314e4), (4, 0x5f7114e4)] {
            if self.checked_read(page, 0, deadline, clock)? != id
                || self.checked_read(page, 4, deadline, clock)? & 0xffff != 0
            {
                return Err(Fault::Bar);
            }
        }
        if self.checked_read(2, 0x18, deadline, clock)? & 0x00ffffff != link::ROOT_BUS_NUMBERS {
            return Err(Fault::Bridge);
        }
        Ok(())
    }
}
impl link::SizingIo for BarAccess<'_> {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn read(&mut self, deadline: u64, clock: &mut link::ClockGuard) -> Result<u32, Fault> {
        self.guard(deadline, clock)?;
        let value = self.checked_read(3, self.word.offset(), deadline, clock)?;
        self.reads += 1;
        self.last_read = Some(value);
        Ok(value)
    }
    fn prepare_store(&mut self, deadline: u64, clock: &mut link::ClockGuard) -> Result<(), Fault> {
        self.guard(deadline, clock)?;
        io::device_fence();
        Ok(())
    }
    fn write(&mut self, value: u32) -> Result<(), Fault> {
        self.writes += 1;
        self.last_write = Some(value);
        io::write32(
            self.pages[3].view.address() + self.word.offset() as u64,
            value,
        );
        io::device_fence();
        Ok(())
    }
}

/// Only the fixed Engine actions can construct this adapter. COMMAND uses a
/// halfword store: a dword RMW would replay adjacent PCI_STATUS W1C bits.
struct ConfigAccess<'a> {
    pages: &'a [MmioPage],
    action: link::ConfigAction,
    before: Option<u32>,
    written: Option<u32>,
    actual: Option<u32>,
}
impl ConfigAccess<'_> {
    fn checked_read(
        &self,
        page: usize,
        offset: u16,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<u32, Fault> {
        clock.observe(sys::clock(), deadline)?;
        let result = self.pages[page].read(offset);
        clock.observe(sys::clock(), deadline)?;
        result
    }
    fn guard(&self, deadline: u64, clock: &mut link::ClockGuard) -> Result<(), Fault> {
        for (offset, set, clear) in [
            (apple::APPCLK, 1, 0),
            (apple::STATUS, 1, 0),
            (apple::RESET, 1, 0),
            (apple::LINKSTS, 1, 4),
        ] {
            let raw = self.checked_read(0, offset, deadline, clock)?;
            if raw == u32::MAX || raw & set != set || raw & clear != 0 {
                return Err(Fault::Hardware);
            }
        }
        let mut commands = self.action.expected_commands();
        if self.written.is_some() {
            match self.action {
                link::ConfigAction::RootMemory => commands[0] = 2,
                link::ConfigAction::WifiMemory => commands[1] = 2,
                _ => (),
            }
        }
        for ((page, id), command) in [(2, 0x100c106b), (3, 0x443314e4), (4, 0x5f7114e4)]
            .into_iter()
            .zip(commands)
        {
            if self.checked_read(page, 0, deadline, clock)? != id
                || self.checked_read(page, 4, deadline, clock)? & 0xffff != command as u32
            {
                return Err(Fault::Config);
            }
        }
        if self.checked_read(2, 0x18, deadline, clock)? & 0xffffff != link::ROOT_BUS_NUMBERS {
            return Err(Fault::Bridge);
        }
        Ok(())
    }
    fn page(&self) -> usize {
        match self.action.location().0 {
            apple::ROOT_BDF => 2,
            apple::WIFI_BDF => 3,
            _ => unreachable!(),
        }
    }
}
impl link::ConfigIo for ConfigAccess<'_> {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn read(&mut self, deadline: u64, clock: &mut link::ClockGuard) -> Result<u32, Fault> {
        self.guard(deadline, clock)?;
        let result = self.checked_read(self.page(), self.action.location().1, deadline, clock)?;
        if self.written.is_some() {
            self.actual = Some(result);
        } else {
            self.before = Some(result);
        }
        Ok(result)
    }
    fn prepare_store(&mut self, deadline: u64, clock: &mut link::ClockGuard) -> Result<(), Fault> {
        self.guard(deadline, clock)?;
        io::device_fence();
        Ok(())
    }
    fn write(&mut self, value: u32) -> Result<(), Fault> {
        if value != self.action.written() {
            return Err(Fault::Config);
        }
        self.written = Some(value);
        let address = self.pages[self.page()].view.address() + self.action.location().1 as u64;
        match self.action.location().2 {
            link::AccessWidth::Dword32 => io::write32(address, value),
            link::AccessWidth::Word16 => {
                // SAFETY: this private adapter admits only root/WiFi COMMAND
                // offset4, a naturally aligned device page and fixed value2.
                #[cfg(target_arch = "aarch64")]
                unsafe {
                    command::memory_enable(address);
                }
                #[cfg(not(target_arch = "aarch64"))]
                return Err(Fault::Unsupported);
            }
        }
        io::device_fence();
        Ok(())
    }
}
impl Seed {
    pub fn receive(boot: Handle) -> Result<Self, Error> {
        // SAFETY: runtime transfers the unique bootstrap handle to main.
        let boot: OwnedHandle = unsafe { OwnedHandle::from_raw(boot) };
        let mut seed =
            owned::receive(boot.as_handle(), Deadline::from_now(Duration::from_secs(2)))?;
        if !matches!(seed.handle_count(), 5..=14) {
            return Err(Error::InvalidArgs);
        }
        let meta = metadata(seed.bytes(), seed.handle_count())?;
        if !seed_values(&meta) || !seed_roles(&meta) {
            return Err(Error::InvalidArgs);
        }
        let out = Self {
            capsule: take(&mut seed, &meta, "hardware")?,
            pmgr: take(&mut seed, &meta, "pmgr")?,
            pinctrl: Some(take(&mut seed, &meta, "pinctrl")?),
            radio: take(&mut seed, &meta, "radio")?,
            ready: if meta.handles.iter().any(|v| v.0 == "ready") {
                Some(take(&mut seed, &meta, "ready")?)
            } else {
                None
            },
            dma: if meta.handle("dma").is_some() {
                Some(take(&mut seed, &meta, "dma")?)
            } else {
                None
            },
            deny: if meta.handle("deny").is_some() {
                Some(take(&mut seed, &meta, "deny")?)
            } else {
                None
            },
            firmware: if meta.handle("firmware").is_some() {
                Some(take(&mut seed, &meta, "firmware")?)
            } else {
                None
            },
            ethernet: if meta.handle("ethernet").is_some() {
                Some(take(&mut seed, &meta, "ethernet")?)
            } else {
                None
            },
            store: if meta.handle("store").is_some() {
                Some(take(&mut seed, &meta, "store")?)
            } else {
                None
            },
            services: if meta.handle("services").is_some() {
                Some(take(&mut seed, &meta, "services")?)
            } else {
                None
            },
            bluetooth: if meta.handle("bluetooth").is_some() {
                Some(take(&mut seed, &meta, "bluetooth")?)
            } else {
                None
            },
            power: if meta.handle("power-participant").is_some() {
                Some(take(&mut seed, &meta, "power-participant")?)
            } else {
                None
            },
            service_stop: if meta.handle("service/stop").is_some() {
                Some(take(&mut seed, &meta, "service/stop")?)
            } else {
                None
            },
            service_handoff: if meta.handle("service/handoff").is_some() {
                Some(take(&mut seed, &meta, "service/handoff")?)
            } else {
                None
            },
            service_start: meta.value_u64("service-start").unwrap_or(1),
            mode: seed_mode(&meta).unwrap(),
        };
        for c in [
            &out.capsule,
            &out.pmgr,
            out.pinctrl.as_ref().unwrap(),
            &out.radio,
        ] {
            channel(c, rights::READ | rights::WRITE | rights::WAIT)?;
        }
        if let Some(c) = &out.ready {
            channel(c, rights::WRITE)?;
        }
        if let Some(c) = &out.power {
            channel(c, rights::READ | rights::WRITE | rights::WAIT)?;
        }
        if let Some(dma) = &out.dma {
            if info(dma.as_handle().as_raw())?[..2] != [2, rights::ALL as u64] {
                return Err(Error::AccessDenied);
            }
        }
        if let Some(deny) = &out.deny {
            if !link::cold_deny::authority(&info(deny.as_handle().as_raw())?) {
                return Err(Error::AccessDenied);
            }
        }
        Ok(out)
    }
}

pub struct Native<P> {
    pages: Vec<MmioPage>,
    _capsule: OwnedHandle,
    pmgr: apple_pmgr::client::Client,
    radio: apple_smc::radio::Client,
    pins: P,
    ready: Option<OwnedHandle>,
    dma: Option<dma_call::Caller<dma_call::Syscalls>>,
    _dma_capsule: Option<OwnedHandle>,
    deny: Option<link::cold_deny::Caller<link::cold_deny::Syscalls>>,
    mode: link::cold_deny::Mode,
    firmware: Option<OwnedHandle>,
    ethernet: Option<OwnedHandle>,
    store: Option<OwnedHandle>,
    services: Option<OwnedHandle>,
    power: Option<OwnedHandle>,
    service_stop: Option<OwnedHandle>,
    /// A later run of the service: its clients' endpoints are the previous run's.
    resumed: bool,
    /// What the previous run handed over; the cold path has already run this boot.
    adopted: Option<Adopted>,
    wifi_windows: Vec<OwnedHandle>,
    wifi_irq: Option<OwnedHandle>,
    bluetooth: Option<OwnedHandle>,
    /// Loader MAC and calibration from the device tree, if present.
    wifi_mac: Option<[u8; 6]>,
    wifi_cal: Option<Vec<u8>>,
    trace: Vec<(u16, u16, u32)>,
    seen_registers: u16,
}
impl<P: PinCtrl> Native<P> {
    pub fn new(seed: Seed, pins: P) -> Result<Self, Error> {
        let Seed {
            capsule,
            pmgr,
            pinctrl,
            radio,
            ready,
            dma,
            deny,
            firmware,
            ethernet,
            store,
            services,
            bluetooth,
            power,
            service_stop,
            service_handoff,
            service_start,
            mode,
        } = seed;
        let resumed = service_start > 1;
        // Require the caller to move the checked endpoint into the real fixed
        // pinctrl Client before supplying P; no duplicate raw owner or alias.
        if pinctrl.is_some() {
            return Err(Error::InvalidArgs);
        }
        let new_pmgr = |pmgr: OwnedHandle| -> Result<apple_pmgr::client::Client, Error> {
            let raw = pmgr.as_handle().as_raw();
            let client = if resumed { apple_pmgr::client::Client::resumed(raw) } else { apple_pmgr::client::Client::new(raw) }?;
            let _ = pmgr.into_raw();
            Ok(client)
        };
        let new_radio = |radio: OwnedHandle| -> Result<apple_smc::radio::Client, Error> {
            let raw = radio.as_handle().as_raw();
            let client = if resumed { apple_smc::radio::Client::resumed(raw) } else { apple_smc::radio::Client::new(raw) }?;
            let _ = radio.into_raw();
            Ok(client)
        };
        // A later run with a handoff takes the previous run's SoC side; the capsules were read once.
        if let Some((saved, handles)) = service_handoff.as_ref().and_then(read_handoff) {
            let mut handles = handles.into_iter();
            let mut next = || handles.next().ok_or(Error::BadHandle);
            let mut pages = Vec::new();
            for w in link::WINDOWS {
                pages.push(MmioPage::map(next()?, w)?);
            }
            let wifi_windows = alloc::vec![next()?, next()?];
            let wifi_irq = Some(next()?);
            let domain = next()?;
            let memory = next()?;
            let bluetooth_region = handles.next();
            println!(
                "apple-pcie-link: run {service_start}: adopting the previous run's link (RID2SID slot {}, chip off {})",
                saved.state.slot, saved.state.off
            );
            return Ok(Self {
                pages,
                _capsule: capsule,
                pmgr: new_pmgr(pmgr)?,
                radio: new_radio(radio)?,
                pins,
                ready,
                dma: None,
                _dma_capsule: dma,
                deny: None,
                mode,
                firmware,
                ethernet,
                store,
                services,
                bluetooth,
                power,
                service_stop,
                resumed,
                wifi_mac: saved.mac,
                wifi_cal: saved.cal.clone(),
                adopted: Some(Adopted { saved, domain, memory, bluetooth: bluetooth_region }),
                wifi_windows,
                wifi_irq,
                trace: Vec::new(),
                seen_registers: 0,
            });
        }
        let mut message = owned::receive(
            capsule.as_handle(),
            Deadline::from_now(Duration::from_secs(2)),
        )?;
        if message.handle_count() != LINK_HANDLES {
            return Err(Error::InvalidArgs);
        }
        let meta = metadata(message.bytes(), message.handle_count())?;
        if !link_descriptor(&meta) {
            return Err(Error::InvalidArgs);
        }
        let (dma_capsule, dma, deny) = match (mode, dma, deny) {
            (link::cold_deny::Mode::RetainedMap | link::cold_deny::Mode::Wifi, Some(capsule), None) => {
                let authority = retained_map::receive_dma(&capsule)?;
                (
                    Some(capsule),
                    Some(dma_call::Caller::new(
                        authority,
                        dma_call::Syscalls::default(),
                    )?),
                    None,
                )
            }
            (link::cold_deny::Mode::ColdDeny | link::cold_deny::Mode::ColdDenyProgress | link::cold_deny::Mode::ColdTopology | link::cold_deny::Mode::ColdTopologyProgress | link::cold_deny::Mode::ColdPassive1 | link::cold_deny::Mode::ColdPassive1Progress, None, Some(factory)) => (
                None,
                None,
                Some(link::cold_deny::Caller::new(
                    factory,
                    link::cold_deny::Syscalls,
                )?),
            ),
            _ => return Err(Error::AccessDenied),
        };
        let mut pages = Vec::new();
        for w in link::WINDOWS {
            if meta.value_u64(&format!("{}-base", w.name)) != Some(w.base)
                || meta.value_u64(&format!("{}-size", w.name)) != Some(link::PAGE_BYTES)
            {
                return Err(Error::InvalidArgs);
            }
            pages.push(MmioPage::map(take(&mut message, &meta, w.name)?, w)?);
        }
        let mut wifi_windows = Vec::new();
        for (name, _, _) in WIFI_WINDOWS {
            wifi_windows.push(take(&mut message, &meta, name)?);
        }
        let wifi_irq = Some(take(&mut message, &meta, "wifi-irq")?);
        println!(
            "apple-pcie-link: radio PWREN DT binding={} power domains={}; pinned J413 source profile, no synthesized DT binding",
            meta.value_u64("radio-power-dtb-binding").unwrap(),
            meta.value_u64("power-domain-bindings").unwrap()
        );
        let pmgr_client = new_pmgr(pmgr)?;
        let radio_client = new_radio(radio)?;
        Ok(Self {
            pages,
            _capsule: capsule,
            pmgr: pmgr_client,
            radio: radio_client,
            pins,
            ready,
            dma,
            _dma_capsule: dma_capsule,
            deny,
            mode,
            firmware,
            ethernet,
            store,
            services,
            power,
            service_stop,
            resumed,
            adopted: None,
            wifi_windows,
            wifi_irq,
            bluetooth,
            wifi_mac: meta.value("wifi-mac").and_then(unhex).and_then(|v| v.try_into().ok()),
            wifi_cal: meta.value("wifi-cal").and_then(unhex),
            trace: {
                let mut trace = Vec::new();
                trace.try_reserve_exact(1024).map_err(|_| Error::NoMemory)?;
                trace
            },
            seen_registers: 0,
        })
    }
    pub fn mode(&self) -> link::cold_deny::Mode { self.mode }
    /// A later run that took over a running link: skip the cold path.
    pub fn adopted(&self) -> bool { self.adopted.is_some() }
    /// A later run of the service this boot (`service-start` above 1).
    pub fn restarted(&self) -> bool { self.resumed }
    /// The cold path assigns the root port's windows itself and admits only their reset values (registers.rs
    /// `identify_inner`: memory 0, prefetch 0x00010001, COMMAND 0). A run before this one set them, and Bluetooth
    /// widened the memory window (run 280: c300c000), so a restart puts them back first. Returns what it changed.
    pub fn reset_root_windows(&self) -> Option<[u32; 3]> {
        let (port, root) = (self.pages[0].view.address(), self.pages[2].view.address());
        let ready = |o: u64| { let v = io::read32(port + o); v != u32::MAX && v & 1 != 0 };
        if !(ready(0x800) && ready(0x804) && ready(0x814)) {
            return None;
        }
        let before = [io::read32(root + 4) & 0xffff, io::read32(root + 0x20), io::read32(root + 0x24)];
        if before[0] != 0 { io::write32(root + 4, 0); }
        if before[1] != 0 { io::write32(root + 0x20, 0); }
        if before[2] != 0x0001_0001 { io::write32(root + 0x24, 0x0001_0001); }
        io::device_fence();
        Some(before)
    }
    /// Where the kernel's DMA group stands (abi pcie_dependent GROUP_STATE); None without a SocDma grant, the
    /// kernel's error if the query fails (an older kernel, or a wrong syscall number: #283's 156 clash).
    pub fn dma_group_state(&self) -> Option<Result<u64, Error>> {
        let authority = self.dma.as_ref()?.authority()?.as_handle().as_raw();
        Some(sys::raw(number::PCIE_DEPENDENT, [authority.0 as u64, dross_abi::pcie_dependent::GROUP_STATE, 0, 0, 0, 0]))
    }
    pub fn cold_mode(&self) -> bool { self.mode.cold() }
    pub fn cold_topology_mode(&self)->bool { self.mode.topology() }
    pub fn cold_passive1_mode(&self)->bool { self.mode.passive1() }
    /// Header, sequence trace, fresh audit and failed sample are cached only.
    pub fn print_cold_passive_evidence(&mut self){
        let Some(owner)=&mut self.deny else{return};
        println!("apple-pcie-link: cold passive1 cached phase={:?}",owner.info(4));
        let events=owner.passive_word(1).unwrap_or(0).min(512);
        let audit=owner.passive_word(2).unwrap_or(0).min(1024);
        for index in (0..17).chain(32..32+events).chain(0x2000..0x2000+events)
            .chain(1024..1024+audit).chain(0x10000..=0x10005){
            println!("apple-pcie-link: cold passive1 cached index={index} word={:?}",owner.passive_word(index));
        }
    }
    /// Every request here is cached; printing never checks time or hardware.
    pub fn print_cold_topology_evidence(&mut self){
        let Some(owner)=&mut self.deny else{return};
        println!("apple-pcie-link: cold topology cached phase={:?}",owner.info(4));
        let raw=owner.topology_word(2).unwrap_or(0).min(1024);
        let audit=owner.topology_word(3).unwrap_or(0).min(1024);
        for index in (0..14+raw+audit).chain(0x10000..=0x10005){
            println!("apple-pcie-link: cold topology cached index={index} word={:?}",owner.topology_word(index));
        }
    }
    pub fn print_cold_evidence(&mut self) {
        let Some(owner) = &mut self.deny else { return };
        for index in 0..9 {
            println!(
                "apple-pcie-link: cold cached info {index}={:?}",
                owner.info(index)
            );
        }
        for which in 0..2 {
            let count = owner.info(6 + which).unwrap_or(0).min(4300);
            for index in 0..count {
                println!(
                    "apple-pcie-link: cold cached snapshot={which} index={index} word={:?}",
                    owner.word(which, index)
                );
            }
        }
        for index in 0..45 {
            println!(
                "apple-pcie-link: cold cached fault {index}={:?}",
                owner.fault(index)
            );
        }
    }
    fn page(&self, register: Register) -> &MmioPage {
        &self.pages[match register.location().0 {
            link::Page::Port => 0,
            link::Page::Phy => 1,
            link::Page::Root => 2,
        }]
    }
    pub fn print_trace(&self) {
        for &(bdf, offset, value) in &self.trace {
            println!("apple-pcie-link: observed cfg {bdf:04x}:{offset:03x}={value:08x}");
        }
    }
    pub fn ready(&self) -> Result<(), Error> {
        if let Some(c) = &self.ready {
            sys::channel_write(c.as_handle().as_raw(), b"ready", &[])?;
        }
        Ok(())
    }
}

impl<P: PinCtrl> Hardware for Native<P> {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn wait_until(&mut self, deadline: u64) -> Result<(), Fault> {
        dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(deadline));
        Ok(())
    }
    fn read(&mut self, r: Register) -> Result<u32, Fault> {
        let value = self.page(r).read(r.location().1)?;
        let bit = 1u16 << (r as u16);
        if self.seen_registers & bit == 0 {
            self.seen_registers |= bit;
            println!("apple-pcie-link: observed {r:?}={value:#x}");
        }
        if value == u32::MAX {
            return Err(Fault::Unsupported);
        }
        Ok(value)
    }
    fn route(&mut self, index: usize) -> Result<u32, Fault> {
        if index >= apple::RID2SID_ENTRIES {
            return Err(Fault::Hardware);
        }
        let raw = self.pages[0].read(apple::RID2SID + (index * 4) as u16)?;
        if raw & (1 << 31) != 0 {
            println!("apple-pcie-link: inherited RID2SID[{index}]={raw:#x}; no route write");
        }
        Ok(raw)
    }
    fn write(
        &mut self,
        action: Action,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<(), Fault> {
        self.page(action.register()).action(action, deadline, clock)
    }
    fn gpio_state(&mut self, deadline: u64) -> Result<GpioState, Fault> {
        self.pins.read_state(deadline)
    }
    fn radio_state(&mut self, deadline: u64) -> Result<RadioState, Fault> {
        let value = self.radio.read_state(deadline).map_err(|e| {
            println!("apple-pcie-link: SMC ReadState {e:?}");
            Fault::Transport
        })?;
        println!(
            "apple-pcie-link: SMC preflight mode={:#x} latch={} sampled={}..{} (no physical voltage proof)",
            value.raw_mode, value.raw_level, value.started_ns, value.finished_ns
        );
        Ok(RadioState {
            output: value.output(),
            high: value.high(),
        })
    }
    fn ensure_pcie_on(&mut self, deadline: u64) -> Result<(), Fault> {
        link::cold_progress::note(link::cold_progress::Stage::PmgrEnsureRequest, 0, 0);
        let result = self.pmgr.ensure_on(apple_pmgr::Domain::PcieGp, deadline);
        link::cold_progress::note(link::cold_progress::Stage::PmgrEnsureReturn, 0,
            if result.is_ok() { 1 } else { 2 });
        let value = result.map_err(|e| {
                println!("apple-pcie-link: PMGR EnsureOn {e:?}");
                Fault::Transport
            })?;
        println!(
            "apple-pcie-link: PMGR PcieGp actual={:#x} measured_ns={}",
            value.raw, value.measured_ns
        );
        Ok(())
    }
    fn assert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault> {
        self.pins.assert_reset(deadline)
    }
    fn ensure_radio_on(&mut self, deadline: u64) -> Result<RadioState, Fault> {
        let value = self.radio.ensure_on(deadline).map_err(|e| {
            println!("apple-pcie-link: SMC EnsureOn {e:?}");
            Fault::Transport
        })?;
        println!(
            "apple-pcie-link: SMC actual mode={:#x} latch={} sampled={}..{} (no physical voltage proof)",
            value.raw_mode, value.raw_level, value.started_ns, value.finished_ns
        );
        Ok(RadioState {
            output: value.output(),
            high: value.high(),
        })
    }
    fn deassert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault> {
        self.pins.deassert_reset(deadline)
    }
    fn ensure_radio_off(&mut self, deadline: u64) -> Result<RadioState, Fault> {
        let value = self.radio.ensure_off(deadline).map_err(|e| {
            println!("apple-pcie-link: SMC EnsureOff {e:?}");
            Fault::Transport
        })?;
        println!("apple-pcie-link: SMC off mode={:#x} latch={}", value.raw_mode, value.raw_level);
        Ok(RadioState { output: value.output(), high: value.high() })
    }
}
impl<P: PinCtrl> ReadHost for Native<P> {
    fn port32(&mut self, offset: u16) -> Result<u32, apple::Error> {
        if ![apple::APPCLK, apple::STATUS, apple::RESET, apple::LINKSTS].contains(&offset) {
            return Err(apple::Error::Scope);
        }
        self.pages[0].read(offset).map_err(|_| apple::Error::Read)
    }
    fn config32(&mut self, bdf: u16, offset: u16) -> Result<u32, apple::Error> {
        let index = match bdf {
            apple::ROOT_BDF => 2,
            apple::WIFI_BDF => 3,
            apple::BT_BDF => 4,
            _ => return Err(apple::Error::Scope),
        };
        apple::config_offset(offset)?;
        if self.trace.len() >= 1024 {
            return Err(apple::Error::Scope);
        }
        if apple::PortState::read(self)?.block().is_some() {
            return Err(apple::Error::LinkChanged);
        }
        let value = self.pages[index]
            .read(offset)
            .map_err(|_| apple::Error::Read)?;
        self.trace.push((bdf, offset, value));
        Ok(value)
    }
}

impl<P: PinCtrl> link::BarHardware for Native<P> {
    fn size_word(
        &mut self,
        word: link::BarWord,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<link::WordSize, Fault> {
        let mut access = BarAccess {
            pages: &self.pages,
            word,
            reads: 0,
            writes: 0,
            last_read: None,
            last_write: None,
        };
        match link::execute_size_word(&mut access, word, deadline, clock) {
            Ok(value) => {
                println!(
                    "apple-pcie-link: size {word:?} wifi offset={:#x} original={:#x} mask={:#x} restored={:#x} sample={}..{}; no assignment/decode enable",
                    word.offset(),
                    value.original,
                    value.mask,
                    value.restored,
                    value.started_ns,
                    value.finished_ns
                );
                Ok(value)
            }
            Err(fault) => {
                println!(
                    "apple-pcie-link: size {word:?} wifi offset={:#x} fault={fault:?} reads={} stores={} last_read={:?} last_store={:?}; retained, no late restore/retry",
                    word.offset(),
                    access.reads,
                    access.writes,
                    access.last_read,
                    access.last_write
                );
                Err(fault)
            }
        }
    }
}

impl<P: PinCtrl> link::RegisterHardware for Native<P> {
    fn configure(
        &mut self,
        action: link::ConfigAction,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<(), Fault> {
        let mut access = ConfigAccess {
            pages: &self.pages,
            action,
            before: None,
            written: None,
            actual: None,
        };
        let result = link::execute_config_action(&mut access, action, deadline, clock);
        match result {
            Ok(value) => {
                println!(
                    "apple-pcie-link: config {action:?} bdf={:#x} offset={:#x} width={:?} before={:#x} write={:#x} actual={:#x} at={}; BME off",
                    action.location().0,
                    action.location().1,
                    action.location().2,
                    value.before,
                    value.written,
                    value.actual,
                    value.measured_ns
                );
                Ok(())
            }
            Err(fault) => {
                println!(
                    "apple-pcie-link: config {action:?} fault={fault:?} before={:?} store_attempt={:?} actual={:?}; retained, no rollback/retry",
                    access.before, access.written, access.actual
                );
                Err(fault)
            }
        }
    }
    fn chip_id(&mut self, deadline: u64, clock: &mut link::ClockGuard) -> Result<u32, Fault> {
        let access = ConfigAccess {
            pages: &self.pages,
            action: link::ConfigAction::WifiMemory,
            before: None,
            written: Some(2),
            actual: None,
        };
        access.guard(deadline, clock)?;
        // A mapping is not proof of placement. Recheck every assigned word,
        // root window and the fixed backplane selector before the sole load.
        for (page, offset, expected) in [
            (2, 0x20, 0xc100c000),
            (2, 0x24, 0x0001fff1),
            (2, 0x28, 0),
            (2, 0x2c, 0),
            (3, 0x10, 0xc1000004),
            (3, 0x14, 0),
            (3, 0x18, 0xc0000004),
            (3, 0x1c, 0),
            (3, 0x80, 0x18000000),
        ] {
            if access.checked_read(page, offset, deadline, clock)? != expected {
                return Err(Fault::Config);
            }
        }
        // No BAR2 page is granted. This is precisely BAR0+0: ChipCommon's
        // chipid after fixed 0x18000000 enumeration-window selection.
        clock.observe(sys::clock(), deadline)?;
        let raw = self.pages[5].read(0);
        let measured_ns = clock.observe(sys::clock(), deadline)?;
        let raw = raw?;
        println!(
            "apple-pcie-link: BAR0 RO chipid cpu={:#x} offset=0 raw={raw:#010x} at={measured_ns}",
            link::WINDOWS[5].base
        );
        Ok(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptor_parser_rejects_ambiguous_or_unmatched_capabilities() {
        let good = metadata(b"@hardware\n@pmgr\n@pinctrl\n@radio\n", 4).unwrap();
        assert_eq!(good.handles.len(), 4);
        for (bytes, count) in [
            (&b"@hardware\n@pmgr\n@pinctrl\n@radio\n@extra\n"[..], 4),
            (&b"@hardware\n@pmgr\n@pinctrl\n@radio\n"[..], 5),
            (&b"@hardware\n@pmgr\n@pinctrl\n@radio\n@radio\n"[..], 5),
            (&b"@port\nprofile one\nprofile two\n"[..], 1),
            (&b"@port\ninvalid-line\n"[..], 1),
            (&b"@port\n\xff\n"[..], 1),
            (&b"@port\n\n"[..], 1),
        ] {
            assert!(metadata(bytes, count).is_err());
        }
    }
    #[test]
    fn source_profile_text_is_distinct_from_radio_power_dtb_evidence() {
        let mut text = alloc::string::String::from(
            "chip 33042\nboard apple,j413\nprofile j413-pcie-cold-link-v6\nversion 6\nradio-power-provenance pinned-j413-source-smc13\nradio-power-dtb-binding 0\npower-domain-bindings 1\n",
        );
        for w in link::WINDOWS {
            text.push_str(&format!(
                "@{}\n{}-base {}\n{}-size {}\n",
                w.name,
                w.name,
                w.base,
                w.name,
                link::PAGE_BYTES
            ));
        }
        // The Wi-Fi windows and MSI the kernel derives from the tree, at J413's values (the board check).
        for (name, base, size) in WIFI_WINDOWS {
            text.push_str(&format!("@{name}\n{name}-base {base}\n{name}-size {size}\n"));
        }
        text.push_str(&format!("@wifi-irq\nwifi-irq {WIFI_IRQ}\n"));
        for (old, wrong) in [
            ("j413-pcie-cold-link-v6", "j413-pcie-cold-link-v5"),
            ("version 6", "version 5"),
            ("chip 33042", "chip 33041"),
            ("apple,j413", "apple,j415"),
            ("radio-power-dtb-binding 0", "radio-power-dtb-binding 2"),
            ("power-domain-bindings 1", "power-domain-bindings 0"),
            // A tree whose PCIe ranges or msi-ranges differ from J413's is refused, not followed.
            ("wifi-irq 793", "wifi-irq 794"),
            ("tcm-base 28991029248", "tcm-base 28974252032"),
            ("bar0rw-size 65536", "bar0rw-size 32768"),
        ] {
            assert!(text.contains(old), "{old}");
            let changed = text.replace(old, wrong);
            assert!(!link_descriptor(&metadata(changed.as_bytes(), LINK_HANDLES).unwrap()));
        }
        let extra = format!("{text}@dart0\ndart0-base 27934064640\ndart0-size 4096\n");
        assert!(!link_descriptor(&metadata(extra.as_bytes(), LINK_HANDLES + 1).unwrap()));
        for window in link::WINDOWS {
            let changed = text.replace(
                &format!("{}-size 4096", window.name),
                &format!("{}-size 8192", window.name),
            );
            assert!(!link_descriptor(&metadata(changed.as_bytes(), LINK_HANDLES).unwrap()));
        }
        let meta = metadata(text.as_bytes(), LINK_HANDLES).unwrap();
        assert_eq!(meta.values.len(), 19 + 2 * WIFI_WINDOWS.len() + 1);
        assert!(link_descriptor(&meta));
        assert_eq!(meta.value("profile"), Some(link::PROFILE));
        assert_eq!(meta.value_u64("version"), Some(link::VERSION));
        assert_eq!(meta.value_u64("radio-power-dtb-binding"), Some(0));
        assert_eq!(meta.value_u64("power-domain-bindings"), Some(1));
        for w in link::WINDOWS {
            assert_eq!(meta.value_u64(&format!("{}-base", w.name)), Some(w.base));
            assert_eq!(
                meta.value_u64(&format!("{}-size", w.name)),
                Some(link::PAGE_BYTES)
            );
        }
    }
    #[test]
    fn established_init_bootstrap_metadata_never_becomes_driver_authority() {
        let handles = "@hardware\n@pmgr\n@pinctrl\n@radio\n";
        let actual_init = format!("{handles}boot-epoch 1794383907\nprogram apple-pcie-link\n");
        assert!(seed_values(&metadata(actual_init.as_bytes(), 4).unwrap()));
        for values in [
            "program another-driver\n",
            "boot-epoch not-a-number\n",
            "service-start x\n",
            "cpu seven\n",
            "mode force\n",
        ] {
            let input = format!("{handles}{values}");
            assert!(!seed_values(&metadata(input.as_bytes(), 4).unwrap()));
        }
        // Words it does not use carry no authority and do not stop the start.
        for values in ["pin 166\n", "profile forged\n", "arg force\n", "cpu 7\n"] {
            let input = format!("{handles}program apple-pcie-link\n{values}");
            assert!(seed_values(&metadata(input.as_bytes(), 4).unwrap()));
        }
        assert!(
            metadata(
                format!("{handles}program apple-pcie-link\nprogram forged\n").as_bytes(),
                4
            )
            .is_err()
        );
    }
    #[test]
    fn explicit_cold_mode_requires_factory_and_refuses_dma_or_duplicate_authority() {
        let text = "@hardware\n@deny\n@pmgr\n@pinctrl\n@radio\nmode cold-deny\nprogram apple-pcie-link\nboot-epoch 1\n";
        let topology=text.replace("cold-deny","cold-topology");
        let tm=metadata(topology.as_bytes(),5).unwrap();
        assert!(seed_values(&tm));assert!(seed_roles(&tm));
        assert_eq!(seed_mode(&tm),Some(link::cold_deny::Mode::ColdTopology));
        assert!(!seed_roles(&metadata(topology.replace("@deny\n","@dma\n").as_bytes(),5).unwrap()));
        assert!(!seed_roles(&metadata(format!("{topology}@dma\n").as_bytes(),6).unwrap()));
        assert!(metadata(format!("{topology}@deny\n").as_bytes(),6).is_err());
        let topology_progress=text.replace("cold-deny","cold-topology-progress");
        let tm=metadata(topology_progress.as_bytes(),5).unwrap();
        assert!(seed_values(&tm));assert!(seed_roles(&tm));
        assert_eq!(seed_mode(&tm),Some(link::cold_deny::Mode::ColdTopologyProgress));
        assert!(!seed_roles(&metadata(topology_progress.replace("@deny\n","@dma\n").as_bytes(),5).unwrap()));
        assert!(!seed_roles(&metadata(format!("{topology_progress}@dma\n").as_bytes(),6).unwrap()));
        assert!(metadata(format!("{topology_progress}@deny\n").as_bytes(),6).is_err());
        let passive=text.replace("cold-deny","cold-passive1");
        let pm=metadata(passive.as_bytes(),5).unwrap();
        assert!(seed_values(&pm));assert!(seed_roles(&pm));
        assert_eq!(seed_mode(&pm),Some(link::cold_deny::Mode::ColdPassive1));
        assert!(!seed_roles(&metadata(passive.replace("@deny\n","@dma\n").as_bytes(),5).unwrap()));
        assert!(!seed_roles(&metadata(format!("{passive}@dma\n").as_bytes(),6).unwrap()));
        assert!(metadata(format!("{passive}@deny\n").as_bytes(),6).is_err());
        let diagnostic=text.replace("cold-deny","cold-passive1-progress");
        let dm=metadata(diagnostic.as_bytes(),5).unwrap();
        assert!(seed_values(&dm));assert!(seed_roles(&dm));
        assert_eq!(seed_mode(&dm),Some(link::cold_deny::Mode::ColdPassive1Progress));
        assert!(!seed_roles(&metadata(diagnostic.replace("@deny\n","@dma\n").as_bytes(),5).unwrap()));
        assert!(!seed_roles(&metadata(format!("{diagnostic}@dma\n").as_bytes(),6).unwrap()));
        assert!(metadata(format!("{diagnostic}@deny\n").as_bytes(),6).is_err());
        let deny_progress=text.replace("cold-deny","cold-deny-progress");
        let dm=metadata(deny_progress.as_bytes(),5).unwrap();
        assert!(seed_values(&dm));assert!(seed_roles(&dm));
        assert_eq!(seed_mode(&dm),Some(link::cold_deny::Mode::ColdDenyProgress));
        assert!(!seed_roles(&metadata(deny_progress.replace("@deny\n","@dma\n").as_bytes(),5).unwrap()));
        assert!(!seed_roles(&metadata(format!("{deny_progress}@dma\n").as_bytes(),6).unwrap()));
        assert!(metadata(format!("{deny_progress}@deny\n").as_bytes(),6).is_err());
        let m = metadata(text.as_bytes(), 5).unwrap();
        assert!(seed_values(&m));
        assert!(seed_roles(&m));
        assert_eq!(seed_mode(&m), Some(link::cold_deny::Mode::ColdDeny));
        for bad in [
            text.replace("mode cold-deny\n", ""),
            text.replace("@deny\n", "@dma\n"),
            text.replace("cold-deny", "force"),
        ] {
            let m = metadata(bad.as_bytes(), 5).unwrap();
            assert!(!seed_values(&m) || !seed_roles(&m));
        }
        assert!(!seed_roles(
            &metadata(format!("{text}@dma\n").as_bytes(), 6).unwrap()
        ));
        assert!(metadata(format!("{text}@deny\n").as_bytes(), 6).is_err());
    }
    #[test]
    fn fixed_dma_role_never_substitutes_mechanism_owners_or_accepts_old_collectors() {
        let owners = "@hardware\n@dma\n@pmgr\n@pinctrl\n@radio\n";
        for extra in ["", "@ready\n"] {
            let text = format!("{owners}{extra}");
            assert!(seed_roles(
                &metadata(text.as_bytes(), text.lines().count()).unwrap()
            ));
        }
        for missing in ["hardware", "dma", "pmgr", "pinctrl", "radio"] {
            let text = owners.replace(&format!("@{missing}\n"), "");
            assert!(!seed_roles(&metadata(text.as_bytes(), 4).unwrap()));
        }
        for extra in [
            "@snapshot\n",
            "@dart-snapshot\n",
            "@irq\n",
            "@resource/dma\n",
        ] {
            let text = format!("{owners}{extra}");
            assert!(!seed_roles(&metadata(text.as_bytes(), 6).unwrap()));
        }
    }
}

impl<P: PinCtrl> link::cold_deny::Hardware for Native<P> {
    fn cold_now(&mut self) -> u64 {
        sys::clock()
    }
    fn begin(&mut self, deadline: u64,floor:u64) -> Result<u64, Error> {
        self.deny
            .as_mut()
            .ok_or(Error::AccessDenied)?
            .begin(deadline,floor)
    }
    fn check(&mut self) -> Result<u64, Error> {
        self.deny.as_mut().ok_or(Error::AccessDenied)?.check()
    }
    fn topology(&mut self,deadline:u64,floor:u64)->Result<u64,Error>{
        if !self.cold_topology_mode(){return Err(Error::AccessDenied)}
        self.deny.as_mut().ok_or(Error::AccessDenied)?.topology(floor,deadline)
    }
    fn passive1(&mut self,deadline:u64,floor:u64)->Result<u64,Error>{
        if !self.cold_passive1_mode(){return Err(Error::AccessDenied)}
        self.deny.as_mut().ok_or(Error::AccessDenied)?.passive1(floor,deadline)
    }
}
