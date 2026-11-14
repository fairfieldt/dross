//! Exercise the kernel's actual inventory validator against independent DTB
//! byte streams, including wrong parents, overlapping identities and extents.
#[path = "../../../kernel/src/platform/aarch64/pmgr_inventory.rs"]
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
        let mut bytes = [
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
        bytes.extend([0; 16]);
        bytes.extend(self.structure);
        bytes.extend(self.strings);
        bytes
    }
}

fn tree(change: &str) -> Vec<u8> {
    // This literal is deliberately separate from the owner's shared topology.
    let nodes: [(&str, u32, &[u32], bool); 15] = [
        ("sio_busif", 0x1b0, &[], false),
        ("sio", 0x1b8, &[1], true),
        ("i2c1", 0x1e8, &[2], false),
        ("i2c3", 0x1f8, &[2], false),
        ("pcie_ref", 0x198, &[], false),
        ("imx", 0x1a8, &[], true),
        ("apcie", 0x348, &[6, 5], false),
        ("apcie_gp", 0x400, &[7], true),
        ("gpio", 0x120, &[], false),
        ("spi_p", 0x208, &[2], false),
        ("audio_p", 0x218, &[2], false),
        ("sio_adma", 0x2a8, &[10, 11], false),
        ("mca1", 0x2c8, &[12, 11], false),
        ("mca2", 0x2d0, &[12, 11], false),
        ("mca0", 0x2c0, &[12, 11], false),
    ];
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
    b.cells(
        "reg",
        &[
            2,
            if change == "base" {
                0x3b701000
            } else {
                0x3b700000
            },
            0,
            if change == "extent" { 0x40000 } else { 0x14000 },
        ],
    );
    b.cells("#address-cells", &[1]);
    b.cells("#size-cells", &[1]);
    for (i, (label, offset, parents, always)) in nodes.into_iter().enumerate() {
        if change == "admac-missing" && i == 11 {
            continue;
        }
        b.begin(&format!("power-controller@{offset:x}"));
        b.property(
            "compatible",
            b"apple,t8112-pmgr-pwrstate\0apple,pmgr-pwrstate\0",
        );
        b.property("label", format!("{label}\0").as_bytes());
        b.cells(
            "reg",
            &[
                if change == "cpu-start" && i == 2 || change == "admac-offset" && i == 11 {
                    0x34000
                } else {
                    offset
                },
                if change == "domain-size" && i == 2 {
                    4096
                } else {
                    4
                },
            ],
        );
        b.cells(
            "#power-domain-cells",
            &[if change == "domain-cells" && i == 2 {
                1
            } else {
                0
            }],
        );
        b.cells("#reset-cells", &[0]);
        b.cells(
            "phandle",
            &[if change == "duplicate-phandle" && i == 2 {
                1
            } else {
                i as u32 + 1
            }],
        );
        if always && !(change == "always-on" && i == 7) {
            b.property("apple,always-on", &[]);
        }
        if !parents.is_empty() {
            b.cells(
                "power-domains",
                if change == "admac-parent" && i == 11 {
                    &[10, 2]
                } else if change == "spi-parent" && i == 9 {
                    &[1]
                } else if change == "audio-parent" && i == 10 {
                    &[1]
                } else if change == "cycle" && i == 2 {
                    &[3]
                } else if change == "wrong-parent" && i == 2 {
                    &[6]
                } else if change == "parent-count" && i == 6 {
                    &[6]
                } else {
                    parents
                },
            );
        }
        b.end();
    }
    b.end();
    b.end();
    b.end();
    b.finish()
}

#[test]
fn actual_kernel_validator_accepts_exact_domain_inventory() {
    let bytes = tree("");
    assert_eq!(inventory::validate(&fdt::Fdt::new(&bytes).unwrap()), Ok(()));
}
#[test]
fn other_board_extent_cpu_start_and_dependency_changes_receive_no_capsule() {
    for change in [
        "admac-missing",
        "admac-offset",
        "admac-parent",
        "spi-parent",
        "audio-parent",
        "board",
        "base",
        "extent",
        "cpu-start",
        "domain-size",
        "domain-cells",
        "duplicate-phandle",
        "always-on",
        "cycle",
        "wrong-parent",
        "parent-count",
    ] {
        let bytes = tree(change);
        assert!(
            inventory::validate(&fdt::Fdt::new(&bytes).unwrap()).is_err(),
            "{change}"
        );
    }
}
#[test]
fn actual_pinned_tree_when_provided_must_also_match() {
    // Qualification sets this to the existing host-setup DTB and records its
    // SHA. CI's synthetic negative tests do not require external source caches.
    if let Some(path) = std::env::var_os("DROSS_PMGR_TEST_DTB") {
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(inventory::validate(&fdt::Fdt::new(&bytes).unwrap()), Ok(()));
    }
}
