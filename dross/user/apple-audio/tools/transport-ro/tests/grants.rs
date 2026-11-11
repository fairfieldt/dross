// SPDX-License-Identifier: GPL-2.0-only
//! Actual kernel resources() over RAM-only stubs, coupled to independent DTBs.
extern crate alloc;
use alloc::{string::String, sync::Arc, vec::Vec};
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
#[path = "../../../../../kernel/src/platform/aarch64/pmgr_inventory.rs"]
mod power_inventory;
mod pmgr {
    pub(super) fn validate_inventory(t: &fdt::Fdt<'_>) -> Result<(), &'static str> {
        super::power_inventory::validate(t)
    }
}
#[path = "../../../../../kernel/src/platform/aarch64/audio_transport.rs"]
mod bridge;
mod memory {
    #[derive(Debug)]
    pub struct Memory {
        pub base: u64,
        pub bytes: u64,
    }
    impl Memory {
        pub fn device(base: u64, bytes: u64) -> Self {
            Self { base, bytes }
        }
    }
}
mod object {
    use super::*;
    #[derive(Clone)]
    pub enum Object {
        Memory(Arc<memory::Memory>),
        Channel(Arc<ipc::ChannelEnd>),
    }
    #[derive(Clone)]
    pub struct Entry {
        pub object: Object,
        pub rights: u32,
    }
    impl Entry {
        pub fn with_rights(object: Object, rights: u32) -> Self {
            Self { object, rights }
        }
    }
}
mod ipc {
    use super::*;
    pub struct Message {
        pub bytes: Vec<u8>,
        pub grants: Vec<object::Entry>,
    }
    impl Message {
        pub fn new(bytes: Vec<u8>, grants: Vec<object::Entry>) -> Self {
            Self { bytes, grants }
        }
    }
    pub struct ChannelEnd {
        pub message: Mutex<Option<Message>>,
    }
    impl ChannelEnd {
        pub fn pair() -> (Arc<Self>, Arc<Self>) {
            let c = Arc::new(Self {
                message: Mutex::new(None),
            });
            (c.clone(), c)
        }
        pub fn write(&self, m: Message) -> Result<(), ()> {
            *self.message.lock().unwrap() = Some(m);
            Ok(())
        }
    }
}
static RAM_OVERLAP: AtomicU64 = AtomicU64::new(0);
mod mem {
    pub fn overlaps_ram(base: u64, _: u64) -> bool {
        base == super::RAM_OVERLAP.load(super::Ordering::Relaxed)
    }
}
static DELEGATED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
mod devices {
    pub fn delegate_mmio_window(base: u64, bytes: u64) {
        super::DELEGATED.lock().unwrap().push((base, bytes));
    }
}
struct Tree {
    nodes: Vec<u8>,
    names: Vec<u8>,
}
impl Tree {
    fn u32(&mut self, v: u32) {
        self.nodes.extend(v.to_be_bytes())
    }
    fn align(&mut self) {
        while self.nodes.len() % 4 != 0 {
            self.nodes.push(0)
        }
    }
    fn copy(
        &mut self,
        n: fdt::node::FdtNode<'_, '_>,
        parent: &str,
        change: Option<(&str, &str, Option<&[u8]>)>,
    ) {
        let path = if n.name.is_empty() {
            String::new()
        } else {
            format!("{parent}/{}", n.name)
        };
        self.u32(1);
        self.nodes.extend(n.name.as_bytes());
        self.nodes.push(0);
        self.align();
        for p in n.properties() {
            let value = if change.is_some_and(|(node, key, _)| node == path && key == p.name) {
                change.unwrap().2
            } else {
                Some(p.value)
            };
            if let Some(v) = value {
                self.property(p.name, v)
            }
        }
        if let Some((node, key, Some(v))) = change {
            if node == path && !n.properties().any(|p| p.name == key) {
                self.property(key, v)
            }
        }
        for child in n.children() {
            self.copy(child, &path, change)
        }
        self.u32(2)
    }
    fn property(&mut self, key: &str, v: &[u8]) {
        let off = self.names.len() as u32;
        self.names.extend(key.as_bytes());
        self.names.push(0);
        self.u32(3);
        self.u32(v.len() as u32);
        self.u32(off);
        self.nodes.extend(v);
        self.align()
    }
    fn finish(mut self) -> Vec<u8> {
        self.u32(9);
        let strings = 56 + self.nodes.len();
        let size = strings + self.names.len();
        let mut out = Vec::new();
        for v in [
            0xd00dfeed,
            size as u32,
            56,
            strings as u32,
            40,
            17,
            16,
            0,
            self.names.len() as u32,
            self.nodes.len() as u32,
        ] {
            out.extend(v.to_be_bytes())
        }
        out.extend([0; 16]);
        out.extend(self.nodes);
        out.extend(self.names);
        out
    }
}
fn cells(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_be_bytes()).collect()
}
fn altered(original: &[u8], node: &str, key: &str, value: Option<&[u8]>) -> Vec<u8> {
    let f = fdt::Fdt::new(original).unwrap();
    assert!(f.find_node(node).is_some(), "mutation node absent: {node}");
    let mut t = Tree {
        nodes: Vec::new(),
        names: Vec::new(),
    };
    t.copy(
        f.find_node("/").unwrap(),
        "",
        Some((if node == "/" { "" } else { node }, key, value)),
    );
    let bytes = t.finish();
    let check = fdt::Fdt::new(&bytes).unwrap();
    assert_eq!(
        check
            .find_node(node)
            .unwrap()
            .property(key)
            .map(|p| p.value),
        value,
        "mutation must take effect: {node} {key}"
    );
    bytes
}
fn emit(bytes: &[u8]) -> (String, Vec<object::Entry>) {
    DELEGATED.lock().unwrap().clear();
    let f = fdt::Fdt::new(bytes).unwrap();
    let (mut text, mut handles) = (String::new(), Vec::new());
    bridge::resources(&f, &mut text, &mut handles);
    (text, handles)
}
#[test]
fn actual_kernel_bridge_couples_every_grant_to_exact_geometry_and_parent_bindings() {
    let original = std::fs::read(std::env::var("AUDIO_TRANSPORT_DTB").unwrap()).unwrap();
    let (text, handles) = emit(&original);
    assert_eq!(text, "@hardware/apple-audio-transport-ro\n");
    assert_eq!(handles.len(), 1);
    assert_eq!(handles[0].rights, dross_abi::rights::ALL);
    let object::Object::Channel(channel) = &handles[0].object else {
        panic!("descriptor must be a channel")
    };
    let message = channel.message.lock().unwrap().take().unwrap();
    assert_eq!(message.grants.len(), 20);
    let metadata = String::from_utf8(message.bytes).unwrap();
    assert!(metadata.contains("profile j413-audio-transport-ro-067c-v1\n"));
    for (g, w) in message
        .grants
        .iter()
        .zip(apple_audio_transport_ro::inventory::WINDOWS)
    {
        assert_eq!(g.rights, apple_audio_transport_ro::inventory::RIGHTS);
        let object::Object::Memory(m) = &g.object else {
            panic!("no Physical/DMA/IRQ grants")
        };
        assert_eq!((m.base, m.bytes), (w.base, 4096));
        assert!(metadata.contains(&format!(
            "@{}\n{}-base {}\n{}-size 4096\n",
            w.name, w.name, w.base, w.name
        )));
        assert!(!(0x238210000..0x238215000).contains(&w.base));
    }
    let mut bad = Vec::new();
    bad.push(altered(
        &original,
        "/",
        "compatible",
        Some(b"apple,j415\0apple,t8112\0"),
    ));
    bad.push(altered(&original, "/soc", "ranges", None));
    for (node, key, value) in [
        (
            "/soc/dma-controller@238200000",
            "reg",
            cells(&[2, 0x38200000, 0, 0x14000]),
        ),
        (
            "/soc/dma-controller@238200000",
            "dma-channels",
            cells(&[32]),
        ),
        ("/soc/dma-controller@238200000", "#dma-cells", cells(&[2])),
        ("/soc/dma-controller@238200000", "iommus", cells(&[0x37, 0])),
        ("/soc/dma-controller@238200000", "resets", cells(&[0x38])),
        (
            "/soc/iommu@235004000",
            "reg",
            cells(&[2, 0x35004000, 0, 0x100000]),
        ),
        ("/soc/iommu@235004000", "#iommu-cells", cells(&[0])),
        ("/soc/iommu@235004000", "power-domains", cells(&[0x39])),
        (
            "/soc/i2s@238400000",
            "reg",
            cells(&[2, 0x38400000, 0, 0x18000, 2, 0x38300000, 0, 0x34000]),
        ),
        ("/soc/i2s@238400000", "clocks", cells(&[0x3a, 0])),
        ("/soc/i2s@238400000", "dmas", cells(&[0x41, 11])),
        ("/soc/i2s@238400000", "power-domains", cells(&[0x39])),
        (
            "/soc/clock-controller@23b044000",
            "reg",
            cells(&[2, 0x3b044000, 0, 0x10000]),
        ),
        ("/clock-ref-nco", "clock-frequency", cells(&[24_000_000])),
        (
            "/soc/power-management@23b700000/power-controller@2a8",
            "power-domains",
            cells(&[0x39, 0x47]),
        ),
        (
            "/soc/power-management@23b700000/power-controller@1c0",
            "power-domains",
            cells(&[0x46, 0x48, 0x47, 0x39]),
        ),
        (
            "/soc/power-management@23b700000/power-controller@2c0",
            "apple,externally-clocked",
            Vec::new(),
        ),
        (
            "/soc/power-management@23b700000/power-controller@2b0",
            "reg",
            cells(&[0x2b8, 4]),
        ),
        ("/soc/clock-controller@23b044000", "phandle", cells(&[0x37])),
    ] {
        bad.push(altered(&original, node, key, Some(&value)));
    }
    bad.push(altered(
        &original,
        "/soc/i2s@238400000",
        "dma-names",
        Some(b"rx2b\0"),
    ));
    bad.push(altered(
        &original,
        "/soc/dma-controller@238200000",
        "status",
        Some(b"disabled\0"),
    ));
    for node in [
        "/soc/dma-controller@238200000",
        "/soc/power-management@23b700000/power-controller@2c0",
        "/soc/pinctrl@23c100000",
        "/clock-ref-nco",
        "/soc/i2c@235014000",
        "/soc",
        "/",
    ] {
        bad.push(altered(&original, node, "status", Some(&[0xff, 0])));
    }
    assert_eq!(bad.len(), 30);
    for (case, bytes) in bad.into_iter().enumerate() {
        let (text, handles) = emit(&bytes);
        assert!(text.is_empty(), "negative case {case} admitted");
        assert!(handles.is_empty());
        assert!(DELEGATED.lock().unwrap().is_empty());
    }
    for w in apple_audio_transport_ro::inventory::WINDOWS {
        RAM_OVERLAP.store(w.base, Ordering::Relaxed);
        let (text, handles) = emit(&original);
        assert!(text.is_empty() && handles.is_empty());
        assert!(DELEGATED.lock().unwrap().is_empty());
    }
    RAM_OVERLAP.store(0, Ordering::Relaxed);
}
