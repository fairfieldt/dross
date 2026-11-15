// SPDX-License-Identifier: GPL-2.0-or-later
//! Execute actual kernel inspector/descriptor producer with host object stubs.
//! Stubs test grant construction, not actual MEM_PHYSICAL or kernel IPC.
extern crate alloc;
use std::sync::Mutex;
#[macro_export]
macro_rules! println{($($t:tt)*)=>{std::println!($($t)*)}}
#[path = "../../../../../kernel/src/platform/aarch64/pcie_inventory/layout.rs"]
pub mod layout;
mod pcie_inventory {
    pub use crate::layout;
}
#[path = "../../../../../kernel/src/platform/aarch64/pcie_link_inventory.rs"]
mod pcie_link_inventory;
#[path = "../../../../../kernel/src/platform/aarch64/pcie_link.rs"]
mod producer;
static DELEGATED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static POSTED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static RAM_OVERLAP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
mod mem {
    pub fn overlaps_ram(_: u64, _: u64) -> bool {
        crate::RAM_OVERLAP.load(std::sync::atomic::Ordering::Relaxed)
    }
}
mod devices {
    // As the kernel's devices.rs: a posted window is also an MMIO window.
    pub fn delegate_posted_window(base: u64, size: u64) {
        delegate_mmio_window(base, size);
        crate::POSTED.lock().unwrap().push((base, size));
    }
    pub fn delegate_mmio_window(base: u64, size: u64) {
        crate::DELEGATED.lock().unwrap().push((base, size));
    }
}
mod memory {
    #[derive(Debug)]
    pub struct Error;
    pub struct Memory {
        pub bytes: std::sync::Mutex<Vec<u8>>,
    }
    impl Memory {
        pub fn anonymous(size: u64, _: bool, _: bool) -> Result<Memory, Error> {
            Ok(Memory {
                bytes: std::sync::Mutex::new(vec![0; size as usize]),
            })
        }
        pub fn write(&self, offset: u64, data: &[u8]) -> Result<(), Error> {
            let mut bytes = self.bytes.lock().unwrap();
            let at = offset as usize;
            bytes
                .get_mut(at..at + data.len())
                .ok_or(Error)?
                .copy_from_slice(data);
            Ok(())
        }
    }
}
mod resource {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Kind {
        Physical,
        Irq,
    }
    pub struct Resource {
        pub kind: Kind,
        pub base: u64,
        pub size: u64,
    }
}
mod object {
    pub enum Object {
        Resource(std::sync::Arc<crate::resource::Resource>),
        Channel(std::sync::Arc<crate::ipc::ChannelEnd>),
        Memory(std::sync::Arc<crate::memory::Memory>),
    }
    pub struct Entry {
        pub object: Object,
        pub rights: u32,
    }
    impl Entry {
        pub fn new(object: Object) -> Self {
            Self {
                object,
                rights: u32::MAX,
            }
        }
        pub fn with_rights(object: Object, rights: u32) -> Self {
            Self { object, rights }
        }
    }
}
mod ipc {
    pub struct Message {
        pub bytes: Vec<u8>,
        pub handles: Vec<crate::object::Entry>,
    }
    impl Message {
        pub fn new(bytes: Vec<u8>, handles: Vec<crate::object::Entry>) -> Self {
            Self { bytes, handles }
        }
    }
    pub struct ChannelEnd {
        pub message: std::sync::Arc<std::sync::Mutex<Option<Message>>>,
    }
    impl ChannelEnd {
        pub fn pair() -> (std::sync::Arc<Self>, std::sync::Arc<Self>) {
            let m = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                std::sync::Arc::new(Self { message: m.clone() }),
                std::sync::Arc::new(Self { message: m }),
            )
        }
        pub fn write(&self, message: Message) -> Result<(), ()> {
            *self.message.lock().unwrap() = Some(message);
            Ok(())
        }
    }
}
fn admitted(input: &[u8]) {
    use pcid::apple::link;
    let tree = fdt::Fdt::new(input).unwrap();
    let inventory = pcie_link_inventory::inspect(&tree).unwrap();
    assert_eq!(pcie_link_inventory::VERSION, link::VERSION);
    assert_eq!(pcie_link_inventory::VERSION, 6);
    let expected = link::WINDOWS;
    assert_eq!(inventory.windows.len(), expected.len());
    assert_eq!(inventory.windows.len(), 6);
    for (a, b) in inventory.windows.iter().zip(expected) {
        assert_eq!((a.name, a.base, a.writable), (b.name, b.base, b.writable));
    }
    // pcid's own BAR plan for the measured J413 BAR sizes; the kernel's whole-BAR Wi-Fi windows must match it.
    let placement = link::measured_placement([
        link::BarSize {
            offset: 0x10,
            mask_low: 0xffff0004,
            mask_high: u32::MAX,
            bytes: 0x10000,
        },
        link::BarSize {
            offset: 0x18,
            mask_low: 0xff000004,
            mask_high: u32::MAX,
            bytes: 0x1000000,
        },
    ])
    .unwrap();
    let cpu_offset = placement.bar0_cpu - placement.bar0_bus;
    let wifi_windows = [
        ("bar0rw", placement.bar0_cpu, 0x10000),
        ("tcm", placement.bar2_bus + cpu_offset, 0x1000000),
    ];
    assert_eq!(
        inventory.bar(pcie_link_inventory::WIFI_BAR0),
        Some((wifi_windows[0].1, wifi_windows[0].2))
    );
    assert_eq!(
        inventory.bar(pcie_link_inventory::WIFI_BAR2),
        Some((wifi_windows[1].1, wifi_windows[1].2))
    );
    let mut text = String::new();
    let mut handles = Vec::new();
    DELEGATED.lock().unwrap().clear();
    POSTED.lock().unwrap().clear();
    producer::resources(&tree, &mut text, &mut handles);
    // The link capsule, then the Bluetooth driver's own grants.
    let bt_cfg = expected.iter().find(|w| w.name == "bluetooth").unwrap().base;
    let (bt_bar2, bt_bar2_size) = inventory.bar(pcie_link_inventory::BT_BAR2).unwrap();
    let (bt_bar0, bt_bar0_size) = inventory.bar(pcie_link_inventory::BT_BAR0).unwrap();
    let bluetooth = [
        ("cfg", bt_cfg, 4096),
        ("bar2", bt_bar2, bt_bar2_size),
        ("bar0", bt_bar0, bt_bar0_size),
    ];
    let mut expected_text = String::from("@hardware/apple-pcie-link\n");
    for (name, base, size) in bluetooth {
        expected_text.push_str(&format!(
            "@resource/apple-bluetooth-{name}\napple-bluetooth-{name}-base {base}\napple-bluetooth-{name}-size {size}\n"
        ));
    }
    expected_text.push_str("@resource/apple-bluetooth-data\n");
    assert_eq!(text, expected_text);
    assert_eq!(handles.len(), 1 + bluetooth.len() + 1);
    for (entry, (_, base, size)) in handles[1..].iter().zip(bluetooth) {
        let object::Object::Resource(r) = &entry.object else {
            panic!("Bluetooth windows are Physical resources")
        };
        assert_eq!((r.kind, r.base, r.size), (resource::Kind::Physical, base, size));
    }
    let object::Object::Memory(data) = &handles[1 + bluetooth.len()].object else {
        panic!("Bluetooth loader data is a memory object")
    };
    assert_eq!(&data.bytes.lock().unwrap()[..8], b"DBTDATA1");
    let object::Object::Channel(channel) = &handles[0].object else {
        panic!("exact private capsule")
    };
    let message = channel.message.lock().unwrap().take().unwrap();
    let capsule_handles = expected.len() + wifi_windows.len() + 1;
    let bootstrap = dross_rt::bootstrap::Bootstrap::parse(
        &message.bytes,
        &vec![dross_rt::Handle(0); capsule_handles],
    );
    assert_eq!(message.handles.len(), capsule_handles);
    assert_eq!(bootstrap.handles.len(), capsule_handles);
    // As pcid's native link_descriptor: 7 header values, base/size per window, the Wi-Fi IRQ, and the
    // loader's optional wifi-mac/wifi-cal.
    let optional = bootstrap
        .values
        .iter()
        .filter(|(n, _)| n == "wifi-mac" || n == "wifi-cal")
        .count();
    assert_eq!(
        bootstrap.values.len() - optional,
        7 + 2 * expected.len() + 2 * wifi_windows.len() + 1
    );
    assert_eq!(bootstrap.value("profile"), Some(link::PROFILE));
    assert_eq!(bootstrap.value_u64("version"), Some(link::VERSION));
    for ((entry, window), name) in message
        .handles
        .iter()
        .zip(expected)
        .zip(bootstrap.handles.iter())
    {
        assert_eq!(name.0, window.name);
        let object::Object::Resource(r) = &entry.object else {
            panic!("only Physical resources")
        };
        assert_eq!(r.kind, resource::Kind::Physical);
        let info = [8, entry.rights as u64, r.size, 2, 0, r.base];
        assert!(link::resource(&info, window));
        assert_eq!(r.size, 4096);
        for field in [0, 1, 2, 3, 5] {
            let mut bad = info;
            bad[field] ^= 1;
            assert!(!link::resource(&bad, window));
        }
        // Profile 6 grants no DART page; the read-only pages are now Bluetooth config and the BAR0 ID page.
        if !window.writable {
            assert_eq!(
                entry.rights,
                dross_abi::rights::READ
                    | dross_abi::rights::DUPLICATE
                    | dross_abi::rights::TRANSFER
            );
            let mut bad = info;
            bad[1] |= dross_abi::rights::WRITE as u64;
            assert!(!link::resource(&bad, window));
        }
    }
    let read_write = dross_abi::rights::READ
        | dross_abi::rights::WRITE
        | dross_abi::rights::DUPLICATE
        | dross_abi::rights::TRANSFER;
    for (i, (name, base, size)) in wifi_windows.into_iter().enumerate() {
        let at = expected.len() + i;
        assert_eq!(bootstrap.handles[at].0, name);
        assert_eq!(bootstrap.value_u64(&format!("{name}-base")), Some(base));
        assert_eq!(bootstrap.value_u64(&format!("{name}-size")), Some(size));
        let object::Object::Resource(r) = &message.handles[at].object else {
            panic!("Wi-Fi windows are Physical resources")
        };
        assert_eq!((r.kind, r.base, r.size), (resource::Kind::Physical, base, size));
        assert_eq!(message.handles[at].rights, read_write);
    }
    let irq_at = expected.len() + wifi_windows.len();
    assert_eq!(bootstrap.handles[irq_at].0, "wifi-irq");
    assert_eq!(
        bootstrap.value_u64("wifi-irq"),
        Some(inventory.wifi_msi as u64)
    );
    assert_eq!(inventory.wifi_msi, inventory.geometry.msi.0);
    let object::Object::Resource(r) = &message.handles[irq_at].object else {
        panic!("the Wi-Fi MSI is an Irq resource")
    };
    assert_eq!(
        (r.kind, r.base, r.size),
        (resource::Kind::Irq, inventory.wifi_msi as u64, 1)
    );
    // Every page is delegated as MMIO; the Wi-Fi and Bluetooth BARs are also posted.
    let mut delegated: Vec<_> = expected.iter().map(|w| (w.base, 4096)).collect();
    delegated.extend(wifi_windows.map(|(_, base, size)| (base, size)));
    delegated.extend(bluetooth.map(|(_, base, size)| (base, size)));
    assert_eq!(*DELEGATED.lock().unwrap(), delegated);
    let mut posted: Vec<_> = wifi_windows.map(|(_, base, size)| (base, size)).into();
    posted.extend(bluetooth[1..].iter().map(|&(_, base, size)| (base, size)));
    assert_eq!(*POSTED.lock().unwrap(), posted);
    RAM_OVERLAP.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut denied = Vec::new();
    let mut text = String::new();
    DELEGATED.lock().unwrap().clear();
    POSTED.lock().unwrap().clear();
    producer::resources(&tree, &mut text, &mut denied);
    assert!(denied.is_empty() && text.is_empty() && DELEGATED.lock().unwrap().is_empty());
    assert!(POSTED.lock().unwrap().is_empty());
    RAM_OVERLAP.store(false, std::sync::atomic::Ordering::Relaxed);
}
fn refused(input: &[u8]) {
    let tree = fdt::Fdt::new(input).unwrap();
    assert!(pcie_link_inventory::inspect(&tree).is_err());
    let mut text = String::new();
    let mut handles = Vec::new();
    DELEGATED.lock().unwrap().clear();
    POSTED.lock().unwrap().clear();
    producer::resources(&tree, &mut text, &mut handles);
    assert!(handles.is_empty() && text.is_empty() && DELEGATED.lock().unwrap().is_empty());
    assert!(POSTED.lock().unwrap().is_empty());
}
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    assert_eq!(
        args.len(),
        6,
        "baseline/okay/disabled/badGP/badbase/invalid-status fixtures"
    );
    for (index, path) in args.iter().enumerate() {
        let b = std::fs::read(path).unwrap();
        if index < 2 { admitted(&b) } else { refused(&b) }
    }
    std::println!(
        "PASS actual kernel FDT+grant producer/native-window coupling:6 pages,Wi-Fi BAR0/TCM/MSI grants,Bluetooth grants,all malformed/resource/overlap guards; host stubs only"
    );
}
