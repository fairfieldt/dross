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
static RAM_OVERLAP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
mod mem {
    pub fn overlaps_ram(_: u64, _: u64) -> bool {
        crate::RAM_OVERLAP.load(std::sync::atomic::Ordering::Relaxed)
    }
}
mod devices {
    pub fn delegate_mmio_window(base: u64, size: u64) {
        crate::DELEGATED.lock().unwrap().push((base, size));
    }
}
mod resource {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Kind {
        Physical,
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
    let tree = fdt::Fdt::new(input).unwrap();
    let inventory = pcie_link_inventory::inspect(&tree).unwrap();
    assert_eq!(pcie_link_inventory::VERSION, 5);
    let expected = pcid::apple::link::WINDOWS;
    assert_eq!(inventory.windows.len(), 8);
    for (a, b) in inventory.windows.iter().zip(expected) {
        assert_eq!((a.name, a.base, a.writable), (b.name, b.base, b.writable));
    }
    let mut text = String::new();
    let mut handles = Vec::new();
    DELEGATED.lock().unwrap().clear();
    producer::resources(&tree, &mut text, &mut handles);
    assert_eq!(text, "@hardware/apple-pcie-link\n");
    assert_eq!(handles.len(), 1);
    let object::Object::Channel(channel) = &handles[0].object else {
        panic!("exact private capsule")
    };
    let message = channel.message.lock().unwrap().take().unwrap();
    let bootstrap =
        dross_rt::bootstrap::Bootstrap::parse(&message.bytes, &vec![dross_rt::Handle(0); 8]);
    assert_eq!(bootstrap.handles.len(), 8);
    assert_eq!(bootstrap.values.len(), 23);
    assert_eq!(bootstrap.value("profile"), Some(pcid::apple::link::PROFILE));
    assert_eq!(bootstrap.value_u64("version"), Some(5));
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
        assert!(pcid::apple::link::resource(&info, window));
        assert_eq!(r.size, 4096);
        for field in [0, 1, 2, 3, 5] {
            let mut bad = info;
            bad[field] ^= 1;
            assert!(!pcid::apple::link::resource(&bad, window));
        }
        if window.name.starts_with("dart") {
            assert!(!window.writable);
            assert_eq!(
                entry.rights,
                dross_abi::rights::READ
                    | dross_abi::rights::DUPLICATE
                    | dross_abi::rights::TRANSFER
            );
            let mut bad = info;
            bad[1] |= dross_abi::rights::WRITE as u64;
            assert!(!pcid::apple::link::resource(&bad, window));
        }
    }
    assert_eq!(*DELEGATED.lock().unwrap(), expected.map(|w| (w.base, 4096)));
    RAM_OVERLAP.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut denied = Vec::new();
    let mut text = String::new();
    DELEGATED.lock().unwrap().clear();
    producer::resources(&tree, &mut text, &mut denied);
    assert!(denied.is_empty() && text.is_empty() && DELEGATED.lock().unwrap().is_empty());
    RAM_OVERLAP.store(false, std::sync::atomic::Ordering::Relaxed);
}
fn refused(input: &[u8]) {
    let tree = fdt::Fdt::new(input).unwrap();
    assert!(pcie_link_inventory::inspect(&tree).is_err());
    let mut text = String::new();
    let mut handles = Vec::new();
    DELEGATED.lock().unwrap().clear();
    producer::resources(&tree, &mut text, &mut handles);
    assert!(handles.is_empty() && text.is_empty() && DELEGATED.lock().unwrap().is_empty());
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
        "PASS actual kernel FDT+grant producer/native-window coupling:8 pages,23 values,two new RO DART pages,all malformed/resource/overlap guards; host stubs only"
    );
}
