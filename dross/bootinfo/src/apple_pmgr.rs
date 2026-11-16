// SPDX-License-Identifier: MIT
//! Fixed T8112 PMGR inventory for the I2C/PCIe and muted ADMAC owner. This describes
//! addresses and dependencies, not a grant to reset or power off any device.
//! Source: Linux 067c5c24cef23d913b67eaaf71ae67e7169a6620,
//! arch/arm64/boot/dts/apple/t8112-pmgr.dtsi (MIT alternative).

pub const BASE: u64 = 0x23b700000;
pub const PAGE_BYTES: u64 = 4096;
pub const TOPOLOGY: &str = "t8112-i2c13-apciegp-gpio-observe-admac-muted-mca012-v5-gate16";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub label: &'static str,
    pub offset: u16,
    /// Indices into NODES, ordered before the dependent node.
    pub parents: &'static [usize],
    pub always_on: bool,
}

pub const NODES: [Node; 15] = [
    Node {
        label: "sio_busif",
        offset: 0x1b0,
        parents: &[],
        always_on: false,
    },
    Node {
        label: "sio",
        offset: 0x1b8,
        parents: &[0],
        always_on: true,
    },
    Node {
        label: "i2c1",
        offset: 0x1e8,
        parents: &[1],
        always_on: false,
    },
    Node {
        label: "i2c3",
        offset: 0x1f8,
        parents: &[1],
        always_on: false,
    },
    Node {
        label: "pcie_ref",
        offset: 0x198,
        parents: &[],
        always_on: false,
    },
    Node {
        label: "imx",
        offset: 0x1a8,
        parents: &[],
        always_on: true,
    },
    Node {
        label: "apcie",
        offset: 0x348,
        parents: &[5, 4],
        always_on: false,
    },
    Node {
        label: "apcie_gp",
        offset: 0x400,
        parents: &[6],
        always_on: true,
    },
    Node {
        label: "gpio",
        offset: 0x120,
        parents: &[],
        always_on: false,
    },
    Node {
        label: "spi_p",
        offset: 0x208,
        parents: &[1],
        always_on: false,
    },
    Node {
        label: "audio_p",
        offset: 0x218,
        parents: &[1],
        always_on: false,
    },
    Node {
        label: "sio_adma",
        offset: 0x2a8,
        parents: &[9, 10],
        always_on: false,
    },
    // Externally clocked: enable NCO channel 1 before requesting it.
    Node {
        label: "mca1",
        offset: 0x2c8,
        parents: &[11, 10],
        always_on: false,
    },
    // Speaker-sense FE: its sync generator follows the speaker port clock.
    Node {
        label: "mca2",
        offset: 0x2d0,
        parents: &[11, 10],
        always_on: false,
    },
    // Speaker BE port 0 (the left amplifiers) lives in cluster 0. Firmware leaves it on at
    // boot, but it clock-gates once idle, and a register access then stalls the CPU.
    Node {
        label: "mca0",
        offset: 0x2c0,
        parents: &[11, 10],
        always_on: false,
    },
];

/// A domain nothing in Dross uses on J413, which apple-pmgr powers off at start (the PMGR survey found these active at
/// idle, as m1n1 leaves them). Each is checked against the device tree like NODES (label, offset, binding, not
/// always-on); a domain's device-tree children are earlier in GATED, so a child is always off before its parent.
/// Parents outside GATED (rmx0, pms, uart_p, spi_p) are never touched. Left out on purpose: uart0 (the debug
/// serial port) and spi1 (the NOR flash).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gated {
    pub label: &'static str,
    pub offset: u16,
}
pub const GATED: [Gated; 16] = [
    // The external display path (DisplayPort over USB-C), child first.
    Gated { label: "dispext_cpu0", offset: 0x3c8 },
    Gated { label: "dispext_fe", offset: 0x388 },
    Gated { label: "dispext_sys", offset: 0x380 },
    // The on-chip logic analyzer.
    Gated { label: "pmgr_soc_ocla", offset: 0x170 },
    Gated { label: "uart_n", offset: 0x258 },
    Gated { label: "uart1", offset: 0x268 },
    Gated { label: "uart2", offset: 0x270 },
    Gated { label: "uart3", offset: 0x278 },
    Gated { label: "uart4", offset: 0x280 },
    Gated { label: "uart5", offset: 0x288 },
    Gated { label: "uart6", offset: 0x290 },
    Gated { label: "uart7", offset: 0x298 },
    Gated { label: "spi0", offset: 0x228 },
    Gated { label: "spi2", offset: 0x238 },
    Gated { label: "spi3", offset: 0x240 },
    Gated { label: "spi4", offset: 0x248 },
];

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Domain {
    I2c1 = 0,
    I2c3 = 1,
    PcieGp = 2,
    /// Observation only; EnsureOn is never permitted for this selector.
    Gpio = 3,
    /// ADMAC power: sio_busif, sio, spi_p, audio_p, sio_adma.
    AudioDma = 4,
    /// Speaker FE cluster 1, on top of the ADMAC closure.
    Mca1 = 5,
    /// Speaker-sense FE cluster 2, on top of the ADMAC closure.
    Mca2 = 6,
    /// Speaker BE port 0's cluster 0, on top of the ADMAC closure.
    Mca0 = 7,
}
impl Domain {
    pub const fn decode(value: u16) -> Option<Self> {
        match value {
            0 => Some(Self::I2c1),
            1 => Some(Self::I2c3),
            2 => Some(Self::PcieGp),
            3 => Some(Self::Gpio),
            4 => Some(Self::AudioDma),
            5 => Some(Self::Mca1),
            6 => Some(Self::Mca2),
            7 => Some(Self::Mca0),
            _ => None,
        }
    }
    pub const fn node(self) -> usize {
        match self {
            Self::I2c1 => 2,
            Self::I2c3 => 3,
            Self::PcieGp => 7,
            Self::Gpio => 8,
            Self::AudioDma => 11,
            Self::Mca1 => 12,
            Self::Mca2 => 13,
            Self::Mca0 => 14,
        }
    }
    pub const fn closure(self) -> u16 {
        match self {
            Self::I2c1 => 0b0000_0111,
            Self::I2c3 => 0b0000_1011,
            Self::PcieGp => 0b1111_0000,
            Self::Gpio => 1 << 8,
            Self::AudioDma => 0b0_1110_0000_0011,
            Self::Mca1 => 0b01_1110_0000_0011,
            Self::Mca2 => 0b10_1110_0000_0011,
            Self::Mca0 => 0b100_1110_0000_0011,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closures_include_all_and_only_parents_in_dependency_order() {
        for domain in [Domain::I2c1, Domain::I2c3, Domain::PcieGp, Domain::Gpio, Domain::AudioDma, Domain::Mca1, Domain::Mca2, Domain::Mca0] {
            let mut closure = 1u16 << domain.node();
            for i in (0..NODES.len()).rev() {
                assert!((NODES[i].offset as u64) < PAGE_BYTES);
                for &parent in NODES[i].parents {
                    assert!(parent < i);
                    if closure & (1 << i) != 0 {
                        closure |= 1 << parent;
                    }
                }
            }
            assert_eq!(closure, domain.closure());
        }
    }
}
