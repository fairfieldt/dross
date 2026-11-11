//! Host-only checks of the actual kernel parser with the pinned input DTB.
#[path = "../../../../../kernel/src/platform/aarch64/pcie_inventory/layout.rs"]
mod layout;
use fdt::Fdt;
fn changed(input: &[u8], node: &str, name: &str, at: usize, value: u8) -> Vec<u8> {
    let tree = Fdt::new(input).unwrap();
    let property = tree.find_node(node).unwrap().property(name).unwrap();
    assert!(at < property.value.len());
    let offset = property.value.as_ptr() as usize - input.as_ptr() as usize + at;
    let mut copy = input.to_vec();
    copy[offset] = value;
    copy
}
fn check(path: &str, modern: bool) {
    let input = std::fs::read(path).unwrap();
    let tree = Fdt::new(&input).unwrap();
    let admitted = layout::inspect(&tree).expect("actual pinned J413 topology");
    assert_eq!(layout::PAGE, 4096);
    assert_eq!(
        (admitted.power_domain_count, admitted.pwren_binding),
        if modern { (2, true) } else { (1, false) }
    );
    assert_eq!(
        admitted.windows.map(|w| (w.name, w.base)),
        [
            ("port0", 0x681000000),
            ("root", 0x690000000),
            ("wifi", 0x690100000),
            ("bluetooth", 0x690101000)
        ]
    );
    let host = "/soc/pcie@690000000";
    let port = "/soc/pcie@690000000/pci@0,0";
    let wifi = "/soc/pcie@690000000/pci@0,0/wifi@0,0";
    let bt = "/soc/pcie@690000000/pci@0,0/bluetooth@0,1";
    let cases = [
        ("/", "compatible", 8, b'5', layout::Error::NotJ413),
        (host, "reg", 4, 0x91, layout::Error::Registers),
        (host, "reg-names", 0, b'X', layout::Error::Registers),
        (host, "bus-range", 7, 5, layout::Error::Bus),
        (port, "bus-range", 3, 2, layout::Error::Port),
        (wifi, "compatible", 12, b'4', layout::Error::Wifi),
        (bt, "compatible", 12, b'2', layout::Error::Bluetooth),
        (host, "power-domains", 3, 0xff, layout::Error::Power),
        (port, "reset-gpios", 7, 167, layout::Error::Gpio),
        (host, "iommu-map-mask", 2, 0xfe, layout::Error::Dart),
        (host, "iommu-map", 11, 1, layout::Error::Dart),
        (host, "msi-ranges", 19, 31, layout::Error::Msi),
        (host, "ranges", 27, 1, layout::Error::Ranges),
    ];
    for (node, property, at, value, expected) in cases {
        let data = changed(&input, node, property, at, value);
        assert_eq!(
            layout::inspect(&Fdt::new(&data).unwrap()),
            Err(expected),
            "{node}:{property}[{at}]"
        );
    }
    if modern {
        let data = changed(&input, port, "pwren-gpios", 7, 14);
        assert_eq!(
            layout::inspect(&Fdt::new(&data).unwrap()),
            Err(layout::Error::Gpio)
        );
    }
    println!(
        "PASS actual kernel J413 parser: four exact readonly pages + {} malformed board/register/bus/function/power/GPIO/DART/MSI/range mutations; no hardware",
        cases.len() + usize::from(modern)
    );
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(
        args.len(),
        2,
        "explicit actual boot DTB and source-extended fixture required"
    );
    check(&args[0], false);
    check(&args[1], true);
}
