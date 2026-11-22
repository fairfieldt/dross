//! IPA v3.5.1 registers and hardware configuration values, from Linux v6.12
//! `ipa_main.c`, `ipa_reg.h`, `ipa_reg-v3.5.1.c` and `ipa_data-v3.5.1.c`.

use crate::reg::ipa as r;

/// SDM845 register windows (`sdm845.dtsi` L2714-2719).
///
/// These are the device-tree values, used by the source checker and by the
/// documentation. The driver itself only ever uses offsets within a window: the
/// base of each mapping comes from the grant the platform hands the service, so
/// a platform that maps the same registers at a different base needs no change
/// here (the sibling platform task's held tree takes the base from its grant and
/// applies these offsets to it).
pub const REG_BASE: u64 = 0x01e4_0000;
pub const REG_SIZE: u64 = 0x7000;
pub const SHARED_BASE: u64 = 0x01e4_7000;
pub const SHARED_SIZE: u64 = 0x2000;
pub const GSI_BASE: u64 = 0x01e0_4000;
pub const GSI_SIZE: u64 = 0x2c000;

/// The IPA interrupts on SDM845: SPI 311 for the IPA and SPI 432 for GSI
/// (`sdm845.dtsi` L2721-2722).
pub const IPA_IRQ_SPI: u32 = 311;
pub const GSI_IRQ_SPI: u32 = 432;

/// The IPA's local (IPA-resident) memory window, i.e. `SHARED_SIZE`.
pub const LOCAL_MEM_SIZE: u32 = SHARED_SIZE as u32;

/// IPA v3.5.1 with GSI v1.3 (`ipa_version.h` L24-25). The iOS driver pins the
/// version instead of probing it, as Linux does through its match data.
pub const VERSION_MAJOR: u32 = 3;
pub const VERSION_MINOR: u32 = 5;
pub const VERSION_PATCH: u32 = 1;

/// Endpoint names, in Linux's order (`ipa_endpoint.h` `enum ipa_endpoint_name`,
/// `ipa_data-v3.5.1.c` L55-141). The last three belong to the modem's execution
/// environment: the AP never programs or starts them, but Linux's filtered
/// bitmap counts two of them and the AP's modem TX endpoint reports status to
/// `ModemApRx`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Name {
    ApCommandTx,
    ApLanRx,
    ApModemTx,
    ApModemRx,
    ModemLanTx,
    ModemApTx,
    ModemApRx,
}

pub const NAMES: [Name; 4] = [Name::ApCommandTx, Name::ApLanRx, Name::ApModemTx, Name::ApModemRx];

/// Backward compatibility register bits (`ipa_reg.h` L220-229), and the value
/// for v3.5.1 (`ipa_data-v3.5.1.c`: CMDQ_L_LACK_ONE_ENTRY, TX_NOT_USING_BRESP,
/// SUSPEND_L2_IRQ, HOLB_DROP_L2_IRQ, DUAL_TX).
pub const BCR_CMDQ_L_LACK_ONE_ENTRY: u32 = 1 << 0;
pub const BCR_TX_NOT_USING_BRESP: u32 = 1 << 1;
pub const BCR_SUSPEND_L2_IRQ: u32 = 1 << 3;
pub const BCR_HOLB_DROP_L2_IRQ: u32 = 1 << 4;
pub const BCR_DUAL_TX: u32 = 1 << 5;
pub const BCR_V3_5_1: u32 =
    BCR_CMDQ_L_LACK_ONE_ENTRY | BCR_TX_NOT_USING_BRESP | BCR_SUSPEND_L2_IRQ | BCR_HOLB_DROP_L2_IRQ | BCR_DUAL_TX;

/// Outstanding read/write limits for the DDR and PCIe masters
/// (`ipa_qsb_data` in `ipa_data-v3.5.1.c` L39-49).
pub const QSB_DDR_MAX_WRITES: u32 = 8;
pub const QSB_DDR_MAX_READS: u32 = 8;
pub const QSB_PCIE_MAX_WRITES: u32 = 4;
pub const QSB_PCIE_MAX_READS: u32 = 12;

/// The aggregation timer runs from the 32 kHz inactivity timer clock
/// (`ipa_main.c` L329-347).
pub const TIMER_FREQUENCY: u32 = 32_000;
/// `IPA_AGGR_GRANULARITY`, in microseconds (`ipa_endpoint.h` L23).
pub const AGGR_GRANULARITY: u32 = 500;

/// COUNTER_CFG AGGR_GRANULARITY value for a period, as
/// `ipa_aggr_granularity_val` (`ipa_main.c` L337-343): one less than the tick
/// count, rounded to nearest.
pub const fn aggr_granularity_val(usec: u32) -> u32 {
    // Div round closest without a 64-bit division by a non-constant.
    (usec * TIMER_FREQUENCY + 500_000) / 1_000_000 - 1
}

/// The idle indication debounce Linux programs (`ipa_hardware_dcd_config`,
/// `ipa_main.c` L478-482; "recommended values for IPA 3.5 and later").
pub const IDLE_INDICATION_DEBOUNCE: u32 = 256;

/// `enum ipa_mode` (`ipa_reg.h` L395-401).
pub const IPA_BASIC: u32 = 0x0;
pub const IPA_DMA: u32 = 0x3;

/// `enum ipa_cs_offload_en` (`ipa_reg.h` L333-339).
pub const IPA_CS_OFFLOAD_NONE: u32 = 0x0;
pub const IPA_CS_OFFLOAD_UL: u32 = 0x1;
pub const IPA_CS_OFFLOAD_DL: u32 = 0x2;

/// `enum ipa_nat_type` (`ipa_reg.h` L346-351).
pub const IPA_NAT_TYPE_BYPASS: u32 = 0;

/// `enum ipa_aggr_enable` and `enum ipa_aggr_type` (`ipa_reg.h` L418-433).
pub const IPA_BYPASS_AGGR: u32 = 0x0;
pub const IPA_ENABLE_AGGR: u32 = 0x1;
pub const IPA_ENABLE_DEAGGR: u32 = 0x2;
pub const IPA_GENERIC: u32 = 0x4;
pub const IPA_QCMAP: u32 = 0x6;

/// `enum ipa_seq_type` and `enum ipa_seq_rep_type` (`ipa_reg.h` L487-511).
pub const IPA_SEQ_DMA: u32 = 0x00;
pub const IPA_SEQ_2_PASS_SKIP_LAST_UC: u32 = 0x04;
pub const IPA_SEQ_REP_DMA_PARSER: u32 = 0x08;

/// The QMAP mux-id mask in the modem's packet metadata
/// (`IPA_ENDPOINT_QMAP_METADATA_MASK`, `ipa_endpoint.c` L36).
pub const QMAP_METADATA_MASK: u32 = 0x0000_00ff;

/// IPA interrupt bits this driver cares about (`ipa_reg.h` L591-624).
pub const IRQ_UC_0: u32 = 0x2;
pub const IRQ_UC_1: u32 = 0x3;
pub const IRQ_TX_SUSPEND: u32 = 0xe;

/// What FLAVOR_0 says the hardware has (`ipa_endpoint_config`,
/// `ipa_endpoint.c` L1986-2085).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Flavor {
    pub max_pipes: u32,
    pub tx_count: u32,
    pub rx_count: u32,
    pub rx_base: u32,
}

impl Flavor {
    pub fn from_value(value: u32) -> Self {
        let reg = &r::FLAVOR_0;
        Self {
            max_pipes: reg.decode(r::flavor_0::MAX_PIPES, value),
            tx_count: reg.decode(r::flavor_0::MAX_CONS_PIPES, value),
            rx_count: reg.decode(r::flavor_0::MAX_PROD_PIPES, value),
            rx_base: reg.decode(r::flavor_0::PROD_LOWEST, value),
        }
    }

    /// Whether `endpoint` exists in the given direction, exactly as Linux
    /// checks it: an AP TX endpoint is an IPA consumer below `tx_count`, and an
    /// AP RX endpoint is an IPA producer at or above `rx_base`.
    pub fn has(&self, endpoint: u32, toward_ipa: bool) -> bool {
        if toward_ipa {
            endpoint < self.tx_count
        } else {
            endpoint >= self.rx_base && endpoint < self.rx_base + self.rx_count
        }
    }

    /// The highest endpoint number the hardware+software pair supports.
    pub const fn limit(&self) -> u32 {
        self.rx_base + self.rx_count
    }
}

/// Register values for the primitive hardware configuration
/// (`ipa_hardware_config`, `ipa_main.c` L495-504), in the order Linux writes
/// them, with the parts that do not apply to v3.5.1 left out as Linux leaves
/// them out (`ipa_hardware_config_tx`, `_clkon` and `_comp` all return early).
pub struct Config {
    pub bcr: u32,
    pub qsb_max_writes: u32,
    pub qsb_max_reads: u32,
    pub counter_cfg: u32,
    pub idle_indication: u32,
}

impl Config {
    /// The v3.5.1 configuration for this SoC.
    pub fn v3_5_1() -> Self {
        let writes = &r::QSB_MAX_WRITES;
        let reads = &r::QSB_MAX_READS;
        let qsb_max_writes = writes.encode(r::qsb_max_writes::GEN_QMB_0_MAX_WRITES, QSB_DDR_MAX_WRITES)
            | writes.encode(r::qsb_max_writes::GEN_QMB_1_MAX_WRITES, QSB_PCIE_MAX_WRITES);
        let qsb_max_reads = reads.encode(r::qsb_max_reads::GEN_QMB_0_MAX_READS, QSB_DDR_MAX_READS)
            | reads.encode(r::qsb_max_reads::GEN_QMB_1_MAX_READS, QSB_PCIE_MAX_READS);
        let counter_cfg =
            r::COUNTER_CFG.encode(r::counter_cfg::AGGR_GRANULARITY, aggr_granularity_val(AGGR_GRANULARITY));
        let idle =
            r::IDLE_INDICATION_CFG.encode(r::idle_indication_cfg::ENTER_IDLE_DEBOUNCE_THRESH, IDLE_INDICATION_DEBOUNCE);
        Self { bcr: BCR_V3_5_1, qsb_max_writes, qsb_max_reads, counter_cfg, idle_indication: idle }
    }
}
