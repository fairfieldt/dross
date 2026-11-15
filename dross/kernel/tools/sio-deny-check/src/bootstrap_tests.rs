// Exact bootstrap resources() over ordinary RAM and strict FDT mutations.
use crate::{object::Object, sio::bootstrap};
use alloc::{string::String, vec::Vec};
use dross_abi::{rights, sio_admac_deny as abi};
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

fn emit(bytes: &[u8]) -> (String, Vec<crate::object::Entry>) {
    let f = fdt::Fdt::new(bytes).unwrap();
    let (mut text, mut handles) = (String::new(), Vec::new());
    bootstrap::resources(&f, &mut text, &mut handles);
    (text, handles)
}
#[test]
fn actual_bootstrap_rejects_coupled_bindings_then_emits_one_narrow_deny_resource() {
    // The pinned J413 tree (sha256 b1ad35f2...): SIO_DENY_DTB as check.py passes it, else the checked-in fixture.
    let path = std::env::var("SIO_DENY_DTB")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../pcie-retained-check/fixtures/t8112-j413.dtb").into());
    let original = std::fs::read(&path).unwrap_or_else(|e| panic!("bootstrap DTB fixture {path}: {e}"));
    let t = fdt::Fdt::new(&original).unwrap();
    // Ordinary legacy USB and MTP grants remain usable with both reservations.
    let (usb_text, usb_grants)=crate::legacy_devices::usb(&t);
    assert!(!usb_text.is_empty());assert!(!usb_grants.is_empty());
    assert_eq!(usb_grants.len()%3,0);
    for grants in usb_grants.chunks_exact(3) {
        let [Object::Resource(mmio),Object::Resource(irq),Object::Resource(dma)] = [&grants[0].object,&grants[1].object,&grants[2].object] else {panic!("USB grants")};
        assert_eq!(mmio.kind,crate::resource::Kind::Physical);assert_eq!(mmio.size,0x10000);
        assert_eq!(irq.kind,crate::resource::Kind::Irq);assert_eq!(irq.size,1);
        assert_eq!(dma.kind,crate::resource::Kind::SocDma);assert_eq!(dma.size,1);
        assert!(crate::dart_groups::lookup(dma.base).is_ok());
    }
    let pcie_conflicts=[(0x681008000,0,111),(0x681008000,15,111),(0x681007000,0,111),(0x68100b000,0,111),(0x300000000,0,781),(0x300000000,0,782),(0x300000000,0,793),(0x300000000,0,824)];
    for (base,sid,irq) in pcie_conflicts {
        let n=crate::dart_groups::GROUPS.lock().groups.len();
        crate::dart_groups::register_asc(0,(base,sid),irq).unwrap();
        assert!(!crate::dart_groups::pcie_available(&crate::j413_pcie()));assert!(!crate::dart_groups::reserve_pcie(&crate::j413_pcie()));
        crate::dart_groups::GROUPS.lock().groups.truncate(n);
    }
    assert!(crate::dart_groups::reserve_pcie(&crate::j413_pcie()));
    for (base,sid,irq) in pcie_conflicts {
        assert!(crate::dart_groups::register_asc(0,(base,sid),irq).is_err());
        assert!(crate::dart_groups::register(0,0,None,[(base,sid),(0x400000000,0)],irq).is_err());
    }
    // Actual mtp_resources -> register_asc path, with the exact reviewed DT mutation.
    let sio=t.find_node("/soc/iommu@235004000").unwrap();
    let phandle=u32::from_be_bytes(sio.property("phandle").unwrap().value.try_into().unwrap());
    let mtp=t.find_compatible(&["apple,t8112-mtp"]).unwrap();
    let mtp_path=format!("/soc/{}",mtp.name);
    let mutated=altered(&original,&mtp_path,"iommus",Some(&cells(&[phandle,2])));
    let changed=fdt::Fdt::new(&mutated).unwrap();
    assert!(!crate::legacy_devices::mtp(&changed).1.is_empty());
    assert_eq!(crate::dart_groups::GROUPS.lock().groups.last().unwrap().streams,[(0x235004000,2)]);
    assert!(!crate::sio::admitted(&changed),"MTP -> SIO SID2 must exclude deny admission");
    assert!(emit(&mutated).1.is_empty());
    assert!(!crate::dart_groups::reserve_sio());
    crate::dart_groups::GROUPS.lock().groups.pop();
    // A different SID or overlapping aperture is still a conflicting writer.
    for (base,sid,irq) in [(0x235004000,15,111),(0x235003000,0,111),(0x235007000,0,111),(0x200000000,0,769),(0x200000000,0,760)] {
        crate::dart_groups::register_asc(0,(base,sid),irq).unwrap();
        assert!(!crate::sio::admitted(&t));
        assert!(!crate::dart_groups::reserve_sio());
        crate::dart_groups::GROUPS.lock().groups.pop();
    }
    // Ordinary MTP registration remains admitted.
    assert!(!crate::legacy_devices::mtp(&t).1.is_empty());
    assert!(crate::sio::admitted(&t));
    let mut bad = Vec::new();
    for path in [
        "/",
        "/soc",
        "/soc/iommu@235004000",
        "/soc/dma-controller@238200000",
        "/soc/pinctrl@23c100000",
        "/soc/clock-controller@23b044000",
        "/soc/mca@238400000",
    ] {
        // Discover exact DT node names by base when the descriptive spelling varies.
        let path = if t.find_node(path).is_some() {
            path.to_string()
        } else {
            let base = path.split('@').nth(1).unwrap();
            let n = t
                .find_node("/soc")
                .unwrap()
                .children()
                .find(|n| n.name.ends_with(base))
                .expect(path);
            format!("/soc/{}", n.name)
        };
        for value in [b"disabled\0".as_slice(), b"\xff\0"] {
            bad.push(altered(&original, &path, "status", Some(value)));
        }
    }
    let find = |base: u64| {
        let n = t
            .find_node("/soc")
            .unwrap()
            .children()
            .find(|n| {
                n.reg().is_some_and(|mut r| {
                    r.next().is_some_and(|r| r.starting_address as u64 == base)
                })
            })
            .unwrap();
        format!("/soc/{}", n.name)
    };
    let dart = find(0x235004000);
    let admac = find(0x238200000);
    let power = find(0x23b700000);
    for (path, key, value) in [
        (&dart, "interrupts", cells(&[0, 768, 4])),
        (&dart, "#iommu-cells", cells(&[2])),
        (&dart, "power-domains", cells(&[0])),
        (&dart, "reg", cells(&[2, 0x35004000, 0, 0x8000])),
        (&admac, "dma-channels", cells(&[23])),
        (&admac, "iommus", cells(&[1, 3])),
        (
            &admac,
            "interrupts-extended",
            cells(&[0, 1, 0, 761, 4, 0, 0]),
        ),
    ] {
        bad.push(altered(&original, path, key, Some(&value)));
    }
    let pmgr = t.find_node(&power).unwrap();
    for node in pmgr.children().filter(|n| {
        n.property("label")
            .and_then(|p| p.as_str())
            .is_some_and(|s| {
                [
                    "gpio",
                    "sio_busif",
                    "sio",
                    "spi_p",
                    "uart_p",
                    "audio_p",
                    "dpa0",
                    "sio_cpu",
                    "sio_adma",
                ]
                .contains(&s)
            })
    }) {
        let path = format!("{power}/{}", node.name);
        bad.push(altered(&original, &path, "status", Some(b"\xff\0")));
        bad.push(altered(
            &original,
            &path,
            "power-domains",
            Some(&cells(&[0])),
        ));
    }
    for value in [vec![], vec![0, 0, 0], vec![0, 0, 0, 0], vec![0; 8]] {
        bad.push(altered(&original, &dart, "phandle", Some(&value)));
        bad.push(altered(&original, &dart, "linux,phandle", Some(&value)));
    }
    let admac_id = t
        .find_node(&admac)
        .unwrap()
        .property("phandle")
        .unwrap()
        .value;
    bad.push(altered(&original, &dart, "phandle", Some(admac_id)));
    for (i, bytes) in bad.iter().enumerate() {
        let (text, handles) = emit(bytes);
        assert!(
            text.is_empty() && handles.is_empty(),
            "negative case {i} admitted"
        );
    }
    assert_eq!(
        crate::REGISTERED.load(core::sync::atomic::Ordering::SeqCst),
        0
    );
    for (base, len) in [
        (0x235004000, 0x4000),
        (0x23b700000, 4096),
        (0x23c100000, 4096),
        (0x238200000, 4096),
    ] {
        *crate::OVERLAP.lock() = Some((base, len));
        assert!(emit(&original).1.is_empty());
    }
    *crate::OVERLAP.lock() = None;
    let (text, handles) = emit(&original);
    assert_eq!(text, "@hardware/apple-sio-admac-deny\n");
    assert_eq!(handles.len(), 1);
    assert_eq!(
        handles[0].rights,
        rights::READ | rights::WAIT | rights::TRANSFER
    );
    let Object::Channel(ch) = &handles[0].object else {
        panic!("channel")
    };
    let message = ch.take();
    assert_eq!(message.handles.len(), 1);
    let grant = &message.handles[0];
    assert_eq!(
        grant.rights,
        rights::READ | rights::WRITE | rights::TRANSFER
    );
    let Object::Resource(r) = &grant.object else {
        panic!("no raw Memory/Physical/DMA/IRQ grants")
    };
    assert_eq!(r.kind, crate::resource::Kind::SioAdmacDeny);
    assert_eq!((r.base, r.size), (abi::SCOPE, 1));
    assert_eq!(
        r.sub(abi::SCOPE, 1).err(),
        Some(dross_abi::Error::AccessDenied)
    );
    assert_eq!(
        crate::REGISTERED.load(core::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(emit(&original).1.is_empty(), "one descriptor per boot");
    let count=crate::dart_groups::GROUPS.lock().groups.len();
    assert!(crate::legacy_devices::mtp(&changed).1.is_empty(),"later MTP registration must not escape reservation");
    for (base,sid,irq) in [(0x235004000,2,769),(0x235004000,15,111),(0x235003000,0,111),(0x235007000,0,111),(0x200000000,0,769),(0x200000000,0,760)] {
        assert_eq!(crate::dart_groups::register_asc(0,(base,sid),irq),Err(crate::Error::AccessDenied));
        assert!(crate::dart_groups::register(0,0,None,[(base,sid),(0x300000000,0)],irq).is_err());
    }
    assert_eq!(crate::dart_groups::GROUPS.lock().groups.len(),count);
    assert!(!crate::legacy_devices::mtp(&t).1.is_empty());
    assert_eq!(crate::legacy_devices::usb(&t).0,usb_text);
    assert_eq!(crate::legacy_devices::usb(&t).1.len(),usb_grants.len());
    let id=crate::dart_groups::register_asc(0,(0x300000000,0),111).unwrap();
    assert!(crate::dart_groups::lookup(id).is_ok());

    assert!(
        std::str::from_utf8(&message.data)
            .unwrap()
            .contains("profile j413-sio-sid2-deny-v1\n")
    );
}
