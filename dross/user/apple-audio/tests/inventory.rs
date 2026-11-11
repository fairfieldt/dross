// SPDX-License-Identifier: GPL-2.0-only
//! Exercise the production kernel gate with independent complete DTB streams.
#[path = "../../../kernel/src/platform/aarch64/pmgr_inventory.rs"]
mod power_inventory;
mod pmgr {
    pub(super) fn validate_inventory(fdt: &fdt::Fdt<'_>) -> Result<(), &'static str> {
        super::power_inventory::validate(fdt)
    }
}
#[path = "../../../kernel/src/platform/aarch64/audio_inventory.rs"]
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
    fn word(&mut self, word: u32) {
        self.structure.extend(word.to_be_bytes());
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
    fn property(&mut self, name: &str, bytes: &[u8]) {
        let at = self.strings.len() as u32;
        self.strings.extend(name.as_bytes());
        self.strings.push(0);
        self.word(3);
        self.word(bytes.len() as u32);
        self.word(at);
        self.structure.extend(bytes);
        while self.structure.len() % 4 != 0 {
            self.structure.push(0);
        }
    }
    fn cells(&mut self, name: &str, cells: &[u32]) {
        self.property(
            name,
            &cells
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect::<Vec<_>>(),
        );
    }
    fn finish(mut self) -> Vec<u8> {
        self.word(9);
        let strings_at = 56 + self.structure.len();
        let size = strings_at + self.strings.len();
        let mut result = [
            0xd00dfeed,
            size as u32,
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
        result.extend([0; 16]);
        result.extend(self.structure);
        result.extend(self.strings);
        result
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
    b.begin("clock-ref");
    b.property("compatible", b"fixed-clock\0");
    b.cells("#clock-cells", &[0]);
    b.cells(
        "clock-frequency",
        &[if change == "clock" {
            25_000_000
        } else {
            24_000_000
        }],
    );
    b.cells("phandle", &[30]);
    b.end();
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
            b.cells(
                "power-domains",
                if change == "parent" && i == 2 {
                    &[6]
                } else {
                    parents
                },
            );
        }
        b.end();
    }
    b.end();
    b.begin("pinctrl@23c100000");
    b.property("compatible", b"apple,t8112-pinctrl\0apple,pinctrl\0");
    b.cells("reg", &[2, 0x3c100000, 0, 0x100000]);
    b.property("gpio-controller", &[]);
    b.cells("#gpio-cells", &[2]);
    b.cells("apple,npins", &[213]);
    b.cells("phandle", &[20]);
    b.cells("gpio-ranges", &[20, 0, 0, 213]);
    b.cells(
        "power-domains",
        &[if change == "gpio-power" { 3 } else { 9 }],
    );
    for (name, phandle, pins) in [("i2c1-pins", 21, [113, 112]), ("i2c3-pins", 22, [54, 53])] {
        b.begin(name);
        b.cells("phandle", &[phandle]);
        b.cells(
            "pinmux",
            &[
                pins[0]
                    | (if change == "mux" && phandle == 21 {
                        2
                    } else {
                        1
                    } << 16),
                pins[1] | (1 << 16),
            ],
        );
        b.end();
    }
    b.end();
    for (i, base, group, domain) in [(1, 0x35014000, 21, 3), (3, 0x3501c000, 22, 4)] {
        b.begin(&format!("i2c@{base:x}"));
        b.property("compatible", b"apple,t8112-i2c\0apple,i2c\0");
        b.cells(
            "reg",
            &[
                2,
                base,
                0,
                if change == "extent" && i == 1 {
                    0x100000
                } else {
                    0x4000
                },
            ],
        );
        b.cells(
            "clocks",
            &[if change == "clock-args" && i == 1 {
                0
            } else {
                30
            }],
        );
        b.cells("#address-cells", &[1]);
        b.cells("#size-cells", &[0]);
        b.cells(
            "power-domains",
            &[if change == "domain" && i == 1 {
                4
            } else {
                domain
            }],
        );
        b.cells(
            "pinctrl-0",
            &[if change == "pin-group" && i == 1 {
                22
            } else {
                group
            }],
        );
        b.property(
            "pinctrl-names",
            if change == "pin-state" && i == 1 {
                b"sleep\0"
            } else {
                b"default\0"
            },
        );
        if change == "disabled" && i == 1 {
            b.property("status", b"disabled\0");
        }
        if change == "bus-rate" && i == 1 {
            b.cells("clock-frequency", &[400000]);
        }
        b.end();
    }
    b.end();
    b.end();
    b.finish()
}
#[test]
fn exact_kernel_gate_accepts_fixed_board_without_inventing_fdt_amp_nodes() {
    let bytes = fixture("");
    assert_eq!(inventory::validate(&fdt::Fdt::new(&bytes).unwrap()), Ok(()));
    assert_eq!(
        inventory::I2C_BASES,
        [apple_audio::Bus::I2c1.base(), apple_audio::Bus::I2c3.base()]
    );
    assert_eq!(inventory::PINCTRL_BASE, apple_audio::pins::BASE);
    assert_eq!(inventory::VIEW_BYTES, 4096);
    assert_eq!(inventory::PROFILE, apple_audio::PROFILE);
}
#[test]
fn wrong_board_clock_bus_extent_pin_state_and_power_have_no_inventory_authority() {
    for change in [
        "board",
        "clock",
        "clock-args",
        "extent",
        "parent",
        "gpio-power",
        "domain",
        "pin-group",
        "mux",
        "pin-state",
        "disabled",
        "bus-rate",
    ] {
        let bytes = fixture(change);
        assert!(
            inventory::validate(&fdt::Fdt::new(&bytes).unwrap()).is_err(),
            "{change}"
        );
    }
}
#[test]
fn qualification_also_checks_actual_pinned_bootstrap_dtb_when_supplied() {
    if let Some(path) = std::env::var_os("DROSS_AUDIO_TEST_DTB") {
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(inventory::validate(&fdt::Fdt::new(&bytes).unwrap()), Ok(()));
    }
}
