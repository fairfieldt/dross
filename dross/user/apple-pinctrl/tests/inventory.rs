// SPDX-License-Identifier: GPL-2.0-only
//! The real kernel inventory gate, exercised by independent DTB byte streams.
#[path = "../../../kernel/src/platform/aarch64/pmgr_inventory.rs"]
mod power_inventory;
mod pmgr {
    pub(super) fn validate_inventory(fdt: &fdt::Fdt<'_>) -> Result<(), &'static str> {
        super::power_inventory::validate(fdt)
    }
}
#[path = "../../../kernel/src/platform/aarch64/pinctrl_inventory.rs"]
mod inventory;
struct Tree {
    structure: Vec<u8>,
    strings: Vec<u8>,
}
impl Tree {
    fn new() -> Self {
        Self {
            structure: Vec::new(),
            strings: Vec::new(),
        }
    }
    fn word(&mut self, v: u32) {
        self.structure.extend(v.to_be_bytes());
    }
    fn begin(&mut self, name: &str) {
        self.word(1);
        self.structure.extend(name.as_bytes());
        self.structure.push(0);
        while self.structure.len() % 4 != 0 {
            self.structure.push(0);
        }
    }
    fn end(&mut self) {
        self.word(2);
    }
    fn property(&mut self, name: &str, value: &[u8]) {
        let offset = self.strings.len() as u32;
        self.strings.extend(name.as_bytes());
        self.strings.push(0);
        self.word(3);
        self.word(value.len() as u32);
        self.word(offset);
        self.structure.extend(value);
        while self.structure.len() % 4 != 0 {
            self.structure.push(0);
        }
    }
    fn cells(&mut self, name: &str, value: &[u32]) {
        self.property(
            name,
            &value
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect::<Vec<_>>(),
        );
    }
    fn finish(mut self) -> Vec<u8> {
        self.word(9);
        let strings_at = 56 + self.structure.len();
        let length = strings_at + self.strings.len();
        let mut bytes = [
            0xd00dfeed,
            length as u32,
            56,
            strings_at as u32,
            40,
            17,
            16,
            0,
            self.strings.len() as u32,
            self.structure.len() as u32,
        ]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect::<Vec<_>>();
        bytes.extend([0; 16]);
        bytes.extend(self.structure);
        bytes.extend(self.strings);
        bytes
    }
}
fn fixture(change: &str) -> Vec<u8> {
    let mut b = Tree::new();
    b.begin("");
    b.property(
        "compatible",
        if change == "board" {
            b"apple,j415\0apple,t8112\0"
        } else {
            b"apple,j413\0apple,t8112\0"
        },
    );
    b.cells("#address-cells", &[2]);
    b.cells("#size-cells", &[2]);
    b.begin("soc");
    b.cells("#address-cells", &[2]);
    b.cells("#size-cells", &[2]);
    b.property("ranges", &[]);
    b.begin("power-management@23b700000");
    b.property("compatible", b"apple,t8112-pmgr\0apple,pmgr\0");
    b.cells("reg", &[2, 0x3b700000, 0, 0x14000]);
    b.cells("#address-cells", &[1]);
    b.cells("#size-cells", &[1]);
    let nodes: [(&str, u32, &[u32], bool); 9] = [
        ("sio_busif", 0x1b0, &[], false),
        ("sio", 0x1b8, &[1], true),
        ("i2c1", 0x1e8, &[2], false),
        ("i2c3", 0x1f8, &[2], false),
        ("pcie_ref", 0x198, &[], false),
        ("imx", 0x1a8, &[], true),
        ("apcie", 0x348, &[6, 5], false),
        ("apcie_gp", 0x400, &[7], true),
        ("gpio", 0x120, &[], false),
    ];
    for (i, (label, offset, parents, always)) in nodes.into_iter().enumerate() {
        b.begin(&format!("power-controller@{offset:x}"));
        b.property(
            "compatible",
            b"apple,t8112-pmgr-pwrstate\0apple,pmgr-pwrstate\0",
        );
        b.property("label", format!("{label}\0").as_bytes());
        b.cells("reg", &[offset, 4]);
        b.cells("#power-domain-cells", &[0]);
        b.cells("#reset-cells", &[0]);
        b.cells("phandle", &[i as u32 + 1]);
        if always {
            b.property("apple,always-on", &[]);
        }
        if !parents.is_empty() {
            b.cells("power-domains", parents);
        }
        b.end();
    }
    b.end();
    b.begin("pinctrl@23c100000");
    b.property("compatible", b"apple,t8112-pinctrl\0apple,pinctrl\0");
    b.cells(
        "reg",
        &[
            2,
            if change == "bank-base" {
                0x3c101000
            } else {
                0x3c100000
            },
            0,
            if change == "bank-size" {
                4096
            } else {
                0x100000
            },
        ],
    );
    b.cells("phandle", &[20]);
    b.property("gpio-controller", &[]);
    b.cells("#gpio-cells", &[if change == "gpio-cells" { 3 } else { 2 }]);
    b.cells("apple,npins", &[if change == "npins" { 212 } else { 213 }]);
    b.cells(
        "gpio-ranges",
        &[20, 0, 0, if change == "range" { 214 } else { 213 }],
    );
    b.cells("power-domains", &[if change == "power" { 3 } else { 9 }]);
    if change == "disabled" {
        b.property("status", b"disabled\0");
    }
    b.end();
    b.begin("smc-gpio");
    b.property("compatible", b"apple,smc-gpio\0");
    b.cells("#gpio-cells", &[2]);
    b.cells("phandle", &[30]);
    b.end();
    b.begin("pcie@690000000");
    b.property("compatible", b"apple,t8112-pcie\0apple,pcie\0");
    b.cells("#address-cells", &[3]);
    b.cells("#size-cells", &[2]);
    b.begin("pci@0,0");
    b.cells("reg", &[0, 0, 0, 0, 0]);
    b.cells(
        "reset-gpios",
        &[
            if change == "reset-owner" { 30 } else { 20 },
            if change == "pin" { 88 } else { 166 },
            if change == "polarity" { 0 } else { 1 },
        ],
    );
    if change == "pwren" || change == "bad-pwren" {
        b.cells(
            "pwren-gpios",
            &[30, if change == "bad-pwren" { 12 } else { 13 }, 0],
        );
    }
    b.end();
    b.end();
    b.end();
    b.end();
    b.finish()
}
#[test]
fn exact_bank_and_reset_tuple_admit_only_fixed166_and_preserve_legacy_pwren_absence() {
    let b = fixture("");
    let got = inventory::validate(&fdt::Fdt::new(&b).unwrap()).unwrap();
    assert!(!got.pwren_binding);
    assert_eq!(inventory::BASE, apple_pinctrl::BASE);
    assert_eq!(inventory::VIEW_BYTES, apple_pinctrl::VIEW_BYTES);
    assert_eq!(inventory::PIN, apple_pinctrl::PIN as u32);
    assert_eq!(inventory::PROFILE, apple_pinctrl::PROFILE);
    let b = fixture("pwren");
    assert!(
        inventory::validate(&fdt::Fdt::new(&b).unwrap())
            .unwrap()
            .pwren_binding
    );
}
#[test]
fn wrong_board_bank_power_pin_polarity_and_pwren_receive_no_authority() {
    for change in [
        "board",
        "bank-base",
        "bank-size",
        "gpio-cells",
        "npins",
        "range",
        "power",
        "disabled",
        "reset-owner",
        "pin",
        "polarity",
        "bad-pwren",
    ] {
        let b = fixture(change);
        assert!(
            inventory::validate(&fdt::Fdt::new(&b).unwrap()).is_err(),
            "{change}"
        );
    }
}
#[test]
fn qualification_checks_actual_pinned_bootstrap_dtb_when_supplied() {
    if let Some(path) = std::env::var_os("DROSS_PINCTRL_TEST_DTB") {
        let b = std::fs::read(path).unwrap();
        let got = inventory::validate(&fdt::Fdt::new(&b).unwrap()).unwrap();
        assert!(
            !got.pwren_binding,
            "current legacy cohort must not acquire a synthesized PWREN binding"
        );
    }
}
