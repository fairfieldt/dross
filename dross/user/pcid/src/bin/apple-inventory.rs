//! Read-only native J413 PCIe inventory. No power/reset, firmware, IRQ or DMA
//! authority; even a WRITE mapping must fail before any register is read.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_abi::{io, sys as number, vm};
use dross_rt::{
    Error as NativeError, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Mapping, Memory, OwnedHandle},
    println, sys,
};
use pcid::apple::{self, Error, ReadHost};
dross_rt::main!(main);

fn info(handle: Handle) -> Result<[u64; 6], NativeError> {
    let mut words = [0; 6];
    sys::raw(
        number::OBJECT_INFO,
        [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    Ok(words)
}
struct Page {
    mapping: Mapping,
    _memory: Memory,
}
impl Page {
    fn map(name: &str, resource: OwnedHandle, base: u64) -> Result<Self, NativeError> {
        let actual = info(resource.as_handle().as_raw())?;
        if !apple::readonly_resource(&actual, base) {
            return Err(NativeError::AccessDenied);
        }
        let raw = sys::mem_physical(resource.as_handle().as_raw(), base, apple::PAGE)?;
        // SAFETY: successful MEM_PHYSICAL created a unique Memory slot.
        let memory = unsafe { Memory::from_raw(raw) };
        let derived = info(memory.as_handle().as_raw())?;
        if !apple::readonly_memory(&derived) {
            return Err(NativeError::AccessDenied);
        }
        match memory.map(0, apple::PAGE, vm::READ | vm::WRITE) {
            Err(NativeError::AccessDenied) => (),
            Err(other) => return Err(other),
            Ok(writable) => {
                drop(writable);
                return Err(NativeError::AccessDenied);
            }
        }
        let mapping = memory.map(0, apple::PAGE, vm::READ)?;
        println!(
            "apple-pcie-inventory: {name} readonly base={base:#x} bytes={} resource_rights={:#x} memory_rights={:#x}; RW map denied",
            apple::PAGE,
            actual[1],
            derived[1]
        );
        Ok(Self {
            mapping,
            _memory: memory,
        })
    }
    fn read(&self, offset: u16) -> Result<u32, Error> {
        let offset = apple::config_offset(offset)?;
        io::device_fence();
        let value = io::read32(self.mapping.address() + offset);
        io::device_fence();
        Ok(value)
    }
}
struct Host {
    port: Page,
    root: Page,
    wifi: Page,
    bluetooth: Page,
    trace: Vec<(u16, u16, u32)>,
}
impl ReadHost for Host {
    fn port32(&mut self, offset: u16) -> Result<u32, Error> {
        if ![
            apple::LINKSTS,
            apple::APPCLK,
            apple::STATUS,
            apple::RESET,
            apple::MSICFG,
            apple::MSIADDR,
        ]
        .contains(&offset)
            && !(offset >= apple::RID2SID
                && offset < apple::RID2SID + 4 * apple::RID2SID_ENTRIES as u16
                && offset & 3 == 0)
        {
            return Err(Error::Scope);
        }
        self.port.read(offset)
    }
    fn config32(&mut self, bdf: u16, offset: u16) -> Result<u32, Error> {
        apple::config_page(bdf)?;
        // Qualify every actual config transaction, including changes occurring
        // during a header/capability walk. Never retrain or retry link loss.
        if apple::PortState::read(self)?.block().is_some() {
            return Err(Error::LinkChanged);
        }
        let page = match bdf {
            apple::ROOT_BDF => &self.root,
            apple::WIFI_BDF => &self.wifi,
            apple::BT_BDF => &self.bluetooth,
            _ => return Err(Error::Scope),
        };
        let value = page.read(offset)?;
        if self.trace.len() >= 128 {
            return Err(Error::Scope);
        }
        self.trace.push((bdf, offset, value));
        Ok(value)
    }
}
fn header(name: &str, value: apple::Header) {
    if value.absent() {
        println!(
            "apple-pcie-inventory: {name} absent identity={:#010x}; command/BAR state unavailable",
            value.words[0]
        );
        return;
    }
    println!(
        "apple-pcie-inventory: {name} vendor={:#06x} device={:#06x} class={:#08x} pci_revision={:#04x} header={:#04x} command={:#06x} inherited_bme={:?}",
        value.vendor(),
        value.device(),
        value.class(),
        value.pci_revision(),
        value.header_type(),
        value.command(),
        value.bus_master_enabled()
    );
    if value.header_type() & 0x7f == 0 {
        println!(
            "apple-pcie-inventory: {name} raw_bars={:08x?}; allocation sizes unprobed",
            value.raw_bars()
        );
    }
}
fn run(boot: Handle) -> Result<i32, NativeError> {
    // SAFETY: unique runtime bootstrap owner; received objects remain untyped.
    let boot: OwnedHandle = unsafe { OwnedHandle::from_raw(boot) };
    let mut seed = owned::receive(boot.as_handle(), Deadline::from_now(Duration::from_secs(2)))?;
    if seed.handle_count() != 4 {
        return Err(NativeError::InvalidArgs);
    }
    let meta = Bootstrap::parse(seed.bytes(), &[Handle(0); 4]);
    if meta.handles.len() != 4
        || meta.value_u64("profile") != Some(apple::PROFILE)
        || meta.value_u64("version") != Some(apple::VERSION)
    {
        return Err(NativeError::InvalidArgs);
    }
    let names = ["port0", "root", "wifi", "bluetooth"];
    let bases = [
        apple::PORT_BASE,
        apple::ECAM_BASE,
        apple::config_page(apple::WIFI_BDF).unwrap(),
        apple::config_page(apple::BT_BDF).unwrap(),
    ];
    let mut pages = Vec::new();
    for (name, base) in names.into_iter().zip(bases) {
        let mut found = meta.handles.iter().enumerate().filter(|(_, v)| v.0 == name);
        let (index, _) = found.next().ok_or(NativeError::InvalidArgs)?;
        if found.next().is_some() {
            return Err(NativeError::InvalidArgs);
        }
        pages.push(Page::map(
            name,
            seed.take_handle(index).ok_or(NativeError::BadHandle)?,
            base,
        )?);
    }
    drop(seed);
    drop(boot);
    let mut pages = pages.into_iter();
    let mut host = Host {
        port: pages.next().unwrap(),
        root: pages.next().unwrap(),
        wifi: pages.next().unwrap(),
        bluetooth: pages.next().unwrap(),
        trace: Vec::new(),
    };
    println!(
        "apple-pcie-inventory: READ ONLY; no GPIO, PMGR, IRQ, DMA, BME or firmware operations"
    );
    let observed = match apple::inventory(&mut host) {
        Ok(v) => v,
        Err(error) => {
            println!("apple-pcie-inventory: UNAVAILABLE retained inherited state: {error:?}");
            for (bdf, offset, value) in host.trace {
                println!("apple-pcie-inventory: observed cfg {bdf:04x}:{offset:03x}={value:08x}");
            }
            return Ok(2);
        }
    };
    println!(
        "apple-pcie-inventory: port linksts={:#x} appclk={:#x} status={:#x} reset={:#x}",
        observed.port.link, observed.port.clock, observed.port.status, observed.port.reset
    );
    if let Some(reason) = observed.blocked {
        println!(
            "apple-pcie-inventory: UNAVAILABLE {reason:?}; downstream config not accessed; no train/reset/power fallback"
        );
        return Ok(2);
    }
    if let Some(value) = observed.root {
        header("root00:00.0", value);
        println!(
            "apple-pcie-inventory: inherited bridge buses={:#010x}",
            value.words[6]
        );
    }
    if let Some(value) = observed.wifi {
        header("wifi01:00.0", value);
    }
    if let Some(value) = observed.bluetooth {
        header("bluetooth01:00.1", value);
    }
    for cap in observed.wifi_caps {
        println!(
            "apple-pcie-inventory: wifi capability offset={:#x} id={:#x} next={:#x} raw={:#010x}",
            cap.offset, cap.id, cap.next, cap.header
        );
    }
    println!(
        "apple-pcie-inventory: inherited MSI config={:#010x} address={:#010x}; no IRQ grant",
        host.port32(apple::MSICFG)
            .map_err(|_| NativeError::InvalidArgs)?,
        host.port32(apple::MSIADDR)
            .map_err(|_| NativeError::InvalidArgs)?
    );
    let mut valid_routes = 0;
    for index in 0..apple::RID2SID_ENTRIES {
        let raw = host
            .port32(apple::RID2SID + 4 * index as u16)
            .map_err(|_| NativeError::InvalidArgs)?;
        if raw & 0x80000000 != 0 {
            valid_routes += 1;
            println!("apple-pcie-inventory: inherited RID2SID[{index}]={raw:#010x}");
        }
    }
    println!(
        "apple-pcie-inventory: inherited routes={valid_routes}; Wi-Fi+BT share DART stream0; no DMA domain granted"
    );
    println!(
        "apple-pcie-inventory: chip/OTP unavailable: no owned BAR/backplane window; no selector write or RF start"
    );
    if observed.wifi.is_some_and(|v| !v.absent()) {
        println!(
            "apple-pcie-inventory: PASS actual read-only PCI inventory; transport admission remains unavailable"
        );
        Ok(0)
    } else {
        println!(
            "apple-pcie-inventory: UNAVAILABLE Wi-Fi function absent; inherited state retained"
        );
        Ok(2)
    }
}
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(code) => code,
        Err(error) => {
            println!(
                "apple-pcie-inventory: authority/transport failure {error:?}; no MMIO mutation"
            );
            3
        }
    }
}
