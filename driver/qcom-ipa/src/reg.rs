//! IPA and GSI register descriptors for SDM845 (IPA v3.5.1, GSI v1.3).
//!
//! Every offset and field mask here is copied from Linux v6.12:
//! `drivers/net/ipa/reg/ipa_reg-v3.5.1.c` and `drivers/net/ipa/reg/gsi_reg-v3.5.1.c`.
//! `tools/check-source.py` parses those two files and fails if any value below
//! disagrees, so a guessed register access cannot survive the host checks.
//!
//! Field masks use the same layout as Linux's `struct reg`: `fmask[field]` is the
//! mask in place, and the field's shift is its number of trailing zeros. The
//! field order in each array matches the register's `enum ..._field_id` in
//! `ipa_reg.h` / `gsi_reg.h`, which is what the C `*_fmask[]` arrays index.

/// One register or strided register array, as Linux's `struct reg`.
#[derive(Clone, Copy, Debug)]
pub struct Reg {
    /// Offset of the first instance.
    pub offset: u32,
    /// Distance between instances; zero for a single register.
    pub stride: u32,
    /// Field masks in place, in the order of the C field enumeration.
    pub fmask: &'static [u32],
}

impl Reg {
    /// Offset of the register (the first instance).
    pub const fn offset(&self) -> u32 {
        self.offset
    }

    /// Offset of instance `n` of a strided register array.
    pub const fn n_offset(&self, n: u32) -> u32 {
        self.offset + n * self.stride
    }

    /// A field's mask in place.
    pub const fn fmask_of(&self, field: usize) -> u32 {
        self.fmask[field]
    }

    /// Value shifted into a field's position, as Linux's `reg_encode`.
    pub const fn encode(&self, field: usize, value: u32) -> u32 {
        let shift = self.fmask[field].trailing_zeros();
        (value << shift) & self.fmask[field]
    }

    /// A field's value, as Linux's `reg_decode`.
    pub const fn decode(&self, field: usize, value: u32) -> u32 {
        let shift = self.fmask[field].trailing_zeros();
        (value & self.fmask[field]) >> shift
    }

    /// A one-bit field's mask, as Linux's `reg_bit`.
    pub const fn bit(&self, field: usize) -> u32 {
        self.fmask[field]
    }

    /// A field's maximum value, as Linux's `reg_field_max`.
    pub const fn field_max(&self, field: usize) -> u32 {
        self.fmask[field] >> self.fmask[field].trailing_zeros()
    }
}

// Field indices are written by hand, in the order of the C field enumeration,
// next to the mask each one addresses. `tests/registers.rs` checks the masks
// themselves against the pinned C sources through `tools/check-source.py`, and
// checks that every index stays within its register's field list, so an index
// that drifts names the wrong mask and fails the host tests immediately.

pub mod ipa {
    use super::Reg;

    /// Backward compatibility register; value bits `BCR_*` (`enum ipa_bcr_compat`).
    pub static IPA_BCR: Reg = Reg { offset: 0x0000_01d0, stride: 0, fmask: &[] };

    /// Shared memory location and size, in 8-byte units (ipa_reg.h L186-191).
    pub mod shared_mem_size {
        pub const MEM_SIZE: usize = 0;
        pub const MEM_BADDR: usize = 1;
    }
    pub static SHARED_MEM_SIZE: Reg = Reg { offset: 0x0000_0054, stride: 0, fmask: &[0x0000_ffff, 0xffff_0000] };

    /// Default route (ipa_reg.h L60-70).
    pub mod route {
        pub const ROUTE_DIS: usize = 0;
        pub const ROUTE_DEF_PIPE: usize = 1;
        pub const ROUTE_DEF_HDR_TABLE: usize = 2;
        pub const ROUTE_DEF_HDR_OFST: usize = 3;
        pub const ROUTE_FRAG_DEF_PIPE: usize = 4;
        pub const ROUTE_DEF_RETAIN_HDR: usize = 5;
    }
    pub static ROUTE: Reg = Reg {
        offset: 0x0000_0048,
        stride: 0,
        fmask: &[0x0000_0001, 0x0000_003e, 0x0000_0040, 0x0001_ff80, 0x003e_0000, 0x0100_0000],
    };

    /// Outstanding read/write limits for the DDR (QMB 0) and PCIe (QMB 1) masters.
    pub mod qsb_max_writes {
        pub const GEN_QMB_0_MAX_WRITES: usize = 0;
        pub const GEN_QMB_1_MAX_WRITES: usize = 1;
    }
    pub static QSB_MAX_WRITES: Reg = Reg { offset: 0x0000_0074, stride: 0, fmask: &[0x0000_000f, 0x0000_00f0] };
    pub mod qsb_max_reads {
        pub const GEN_QMB_0_MAX_READS: usize = 0;
        pub const GEN_QMB_1_MAX_READS: usize = 1;
    }
    pub static QSB_MAX_READS: Reg = Reg { offset: 0x0000_0078, stride: 0, fmask: &[0x0000_000f, 0x0000_00f0] };

    /// Where the IPA finds the modem's processing context, in IPA local memory.
    pub mod local_pkt_proc_cntxt {
        pub const IPA_BASE_ADDR: usize = 0;
    }
    pub static LOCAL_PKT_PROC_CNTXT: Reg = Reg { offset: 0x0000_01e8, stride: 0, fmask: &[0x0001_ffff] };

    /// Aggregation timer granularity (IPA v3.5-v4.2 only).
    pub mod counter_cfg {
        pub const AGGR_GRANULARITY: usize = 0;
    }
    pub static COUNTER_CFG: Reg = Reg { offset: 0x0000_01f0, stride: 0, fmask: &[0x0000_01f0] };

    /// Which endpoints the hardware has (ipa_reg.h L121-126).
    pub mod flavor_0 {
        pub const MAX_PIPES: usize = 0;
        pub const MAX_CONS_PIPES: usize = 1;
        pub const MAX_PROD_PIPES: usize = 2;
        pub const PROD_LOWEST: usize = 3;
    }
    pub static FLAVOR_0: Reg =
        Reg { offset: 0x0000_0210, stride: 0, fmask: &[0x0000_000f, 0x0000_1f00, 0x001f_0000, 0x0f00_0000] };

    /// Idle indication debounce for dynamic clock division (IPA v3.5.1+).
    pub mod idle_indication_cfg {
        pub const ENTER_IDLE_DEBOUNCE_THRESH: usize = 0;
        pub const CONST_NON_IDLE_ENABLE: usize = 1;
    }
    pub static IDLE_INDICATION_CFG: Reg = Reg { offset: 0x0000_0220, stride: 0, fmask: &[0x0000_ffff, 0x0001_0000] };

    /// Source resource group limits, groups 0/1 and 2/3 of each type.
    pub mod resource_limits {
        pub const X_MIN_LIM: usize = 0;
        pub const X_MAX_LIM: usize = 1;
        pub const Y_MIN_LIM: usize = 2;
        pub const Y_MAX_LIM: usize = 3;
    }
    pub static SRC_RSRC_GRP_01_RSRC_TYPE: Reg =
        Reg { offset: 0x0000_0400, stride: 0x0020, fmask: &[0x0000_003f, 0x0000_3f00, 0x003f_0000, 0x3f00_0000] };
    pub static SRC_RSRC_GRP_23_RSRC_TYPE: Reg =
        Reg { offset: 0x0000_0404, stride: 0x0020, fmask: &[0x0000_003f, 0x0000_3f00, 0x003f_0000, 0x3f00_0000] };
    pub static DST_RSRC_GRP_01_RSRC_TYPE: Reg =
        Reg { offset: 0x0000_0500, stride: 0x0020, fmask: &[0x0000_003f, 0x0000_3f00, 0x003f_0000, 0x3f00_0000] };
    pub static DST_RSRC_GRP_23_RSRC_TYPE: Reg =
        Reg { offset: 0x0000_0504, stride: 0x0020, fmask: &[0x0000_003f, 0x0000_3f00, 0x003f_0000, 0x3f00_0000] };

    /// Per-endpoint registers, 0x70 bytes apart (ipa_reg.h L232-...).
    pub mod endp_init_ctrl {
        pub const ENDP_SUSPEND: usize = 0;
        pub const ENDP_DELAY: usize = 1;
    }
    pub static ENDP_INIT_CTRL: Reg = Reg { offset: 0x0000_0800, stride: 0x0070, fmask: &[0x0000_0001, 0x0000_0002] };

    pub mod endp_init_cfg {
        pub const FRAG_OFFLOAD_EN: usize = 0;
        pub const CS_OFFLOAD_EN: usize = 1;
        pub const CS_METADATA_HDR_OFFSET: usize = 2;
        pub const CS_GEN_QMB_MASTER_SEL: usize = 3;
    }
    pub static ENDP_INIT_CFG: Reg =
        Reg { offset: 0x0000_0808, stride: 0x0070, fmask: &[0x0000_0001, 0x0000_0006, 0x0000_0078, 0x0000_0100] };

    pub mod endp_init_nat {
        pub const NAT_EN: usize = 0;
    }
    pub static ENDP_INIT_NAT: Reg = Reg { offset: 0x0000_080c, stride: 0x0070, fmask: &[0x0000_0003] };

    pub mod endp_init_hdr {
        pub const HDR_LEN: usize = 0;
        pub const HDR_OFST_METADATA_VALID: usize = 1;
        pub const HDR_OFST_METADATA: usize = 2;
        pub const HDR_ADDITIONAL_CONST_LEN: usize = 3;
        pub const HDR_OFST_PKT_SIZE_VALID: usize = 4;
        pub const HDR_OFST_PKT_SIZE: usize = 5;
        pub const HDR_A5_MUX: usize = 6;
        pub const HDR_LEN_INC_DEAGG_HDR: usize = 7;
        pub const HDR_METADATA_REG_VALID: usize = 8;
    }
    pub static ENDP_INIT_HDR: Reg = Reg {
        offset: 0x0000_0810,
        stride: 0x0070,
        fmask: &[
            0x0000_003f,
            0x0000_0040,
            0x0000_1f80,
            0x0007_e000,
            0x0008_0000,
            0x03f0_0000,
            0x0400_0000,
            0x0800_0000,
            0x1000_0000,
        ],
    };

    pub mod endp_init_hdr_ext {
        pub const HDR_ENDIANNESS: usize = 0;
        pub const HDR_TOTAL_LEN_OR_PAD_VALID: usize = 1;
        pub const HDR_TOTAL_LEN_OR_PAD: usize = 2;
        pub const HDR_PAYLOAD_LEN_INC_PADDING: usize = 3;
        pub const HDR_TOTAL_LEN_OR_PAD_OFFSET: usize = 4;
        pub const HDR_PAD_TO_ALIGNMENT: usize = 5;
    }
    pub static ENDP_INIT_HDR_EXT: Reg = Reg {
        offset: 0x0000_0814,
        stride: 0x0070,
        fmask: &[0x0000_0001, 0x0000_0002, 0x0000_0004, 0x0000_0008, 0x0000_03f0, 0x0000_3c00],
    };

    pub static ENDP_INIT_HDR_METADATA_MASK: Reg = Reg { offset: 0x0000_0818, stride: 0x0070, fmask: &[] };

    pub mod endp_init_mode {
        pub const ENDP_MODE: usize = 0;
        pub const DEST_PIPE_INDEX: usize = 1;
        pub const BYTE_THRESHOLD: usize = 2;
        pub const PIPE_REPLICATION_EN: usize = 3;
        pub const PAD_EN: usize = 4;
        pub const HDR_FTCH_DISABLE: usize = 5;
    }
    pub static ENDP_INIT_MODE: Reg = Reg {
        offset: 0x0000_0820,
        stride: 0x0070,
        fmask: &[0x0000_0007, 0x0000_01f0, 0x0fff_f000, 0x1000_0000, 0x2000_0000, 0x4000_0000],
    };

    pub mod endp_init_aggr {
        pub const AGGR_EN: usize = 0;
        pub const AGGR_TYPE: usize = 1;
        pub const BYTE_LIMIT: usize = 2;
        pub const TIME_LIMIT: usize = 3;
        pub const PKT_LIMIT: usize = 4;
        pub const SW_EOF_ACTIVE: usize = 5;
        pub const FORCE_CLOSE: usize = 6;
        pub const HARD_BYTE_LIMIT_EN: usize = 7;
    }
    pub static ENDP_INIT_AGGR: Reg = Reg {
        offset: 0x0000_0824,
        stride: 0x0070,
        fmask: &[
            0x0000_0003,
            0x0000_001c,
            0x0000_03e0,
            0x0000_7c00,
            0x001f_8000,
            0x0020_0000,
            0x0040_0000,
            0x0100_0000,
        ],
    };

    pub mod endp_init_hol_block_en {
        pub const HOL_BLOCK_EN: usize = 0;
    }
    pub static ENDP_INIT_HOL_BLOCK_EN: Reg = Reg { offset: 0x0000_082c, stride: 0x0070, fmask: &[0x0000_0001] };

    pub mod endp_init_hol_block_timer {
        pub const TIMER_BASE_VALUE: usize = 0;
    }
    pub static ENDP_INIT_HOL_BLOCK_TIMER: Reg = Reg { offset: 0x0000_0830, stride: 0x0070, fmask: &[0xffff_ffff] };

    pub mod endp_init_deaggr {
        pub const DEAGGR_HDR_LEN: usize = 0;
        pub const SYSPIPE_ERR_DETECTION: usize = 1;
        pub const PACKET_OFFSET_VALID: usize = 2;
        pub const PACKET_OFFSET_LOCATION: usize = 3;
        pub const IGNORE_MIN_PKT_ERR: usize = 4;
        pub const MAX_PACKET_LEN: usize = 5;
    }
    pub static ENDP_INIT_DEAGGR: Reg = Reg {
        offset: 0x0000_0834,
        stride: 0x0070,
        fmask: &[0x0000_003f, 0x0000_0040, 0x0000_0080, 0x0000_3f00, 0x0000_4000, 0xffff_0000],
    };

    pub mod endp_init_rsrc_grp {
        pub const ENDP_RSRC_GRP: usize = 0;
    }
    pub static ENDP_INIT_RSRC_GRP: Reg = Reg { offset: 0x0000_0838, stride: 0x0070, fmask: &[0x0000_0003] };

    pub mod endp_init_seq {
        pub const SEQ_TYPE: usize = 0;
        pub const SEQ_REP_TYPE: usize = 1;
    }
    pub static ENDP_INIT_SEQ: Reg = Reg { offset: 0x0000_083c, stride: 0x0070, fmask: &[0x0000_00ff, 0x0000_ff00] };

    pub mod endp_status {
        pub const STATUS_EN: usize = 0;
        pub const STATUS_ENDP: usize = 1;
        pub const STATUS_LOCATION: usize = 2;
    }
    pub static ENDP_STATUS: Reg =
        Reg { offset: 0x0000_0840, stride: 0x0070, fmask: &[0x0000_0001, 0x0000_003e, 0x0000_0100] };

    pub mod endp_filter_router_hsh_cfg {
        pub const FILTER_HASH_MSK_SRC_ID: usize = 0;
        pub const FILTER_HASH_MSK_SRC_IP: usize = 1;
        pub const FILTER_HASH_MSK_DST_IP: usize = 2;
        pub const FILTER_HASH_MSK_SRC_PORT: usize = 3;
        pub const FILTER_HASH_MSK_DST_PORT: usize = 4;
        pub const FILTER_HASH_MSK_PROTOCOL: usize = 5;
        pub const FILTER_HASH_MSK_METADATA: usize = 6;
        pub const FILTER_HASH_MSK_ALL: usize = 7;
        pub const ROUTER_HASH_MSK_SRC_ID: usize = 8;
        pub const ROUTER_HASH_MSK_SRC_IP: usize = 9;
        pub const ROUTER_HASH_MSK_DST_IP: usize = 10;
        pub const ROUTER_HASH_MSK_SRC_PORT: usize = 11;
        pub const ROUTER_HASH_MSK_DST_PORT: usize = 12;
        pub const ROUTER_HASH_MSK_PROTOCOL: usize = 13;
        pub const ROUTER_HASH_MSK_METADATA: usize = 14;
        pub const ROUTER_HASH_MSK_ALL: usize = 15;
    }
    pub static ENDP_FILTER_ROUTER_HSH_CFG: Reg = Reg {
        offset: 0x0000_085c,
        stride: 0x0070,
        fmask: &[
            0x0000_0001,
            0x0000_0002,
            0x0000_0004,
            0x0000_0008,
            0x0000_0010,
            0x0000_0020,
            0x0000_0040,
            0x0000_007f,
            0x0001_0000,
            0x0002_0000,
            0x0004_0000,
            0x0008_0000,
            0x0010_0000,
            0x0020_0000,
            0x0040_0000,
            0x007f_0000,
        ],
    };

    /// IPA interrupt status, enable and clear (only GSI_EE_AP is used).
    pub static IPA_IRQ_STTS: Reg = Reg { offset: 0x0000_3008, stride: 0, fmask: &[] };
    pub static IPA_IRQ_EN: Reg = Reg { offset: 0x0000_300c, stride: 0, fmask: &[] };
    pub static IPA_IRQ_CLR: Reg = Reg { offset: 0x0000_3010, stride: 0, fmask: &[] };

    pub mod ipa_irq_uc {
        pub const UC_INTR: usize = 0;
    }
    pub static IPA_IRQ_UC: Reg = Reg { offset: 0x0000_301c, stride: 0, fmask: &[0x0000_0001] };

    /// Which endpoints are suspended, 32 per word.
    pub static IRQ_SUSPEND_INFO: Reg = Reg { offset: 0x0000_3030, stride: 0x0004, fmask: &[] };
    pub static IRQ_SUSPEND_EN: Reg = Reg { offset: 0x0000_3034, stride: 0x0004, fmask: &[] };
    pub static IRQ_SUSPEND_CLR: Reg = Reg { offset: 0x0000_3038, stride: 0x0004, fmask: &[] };
}

pub mod gsi {
    use super::Reg;

    // GSI_EE_AP is 0 (`ipa_version.h` L53), so the C offsets written as
    // `0x... + 0x1000 * GSI_EE_AP` or `0x... + 0x4000 * GSI_EE_AP` are as shown.

    pub static INTER_EE_SRC_CH_IRQ_MSK: Reg = Reg { offset: 0x0000_c020, stride: 0, fmask: &[] };
    pub static INTER_EE_SRC_EV_CH_IRQ_MSK: Reg = Reg { offset: 0x0000_c024, stride: 0, fmask: &[] };

    pub mod ch_c_cntxt_0 {
        pub const CHTYPE_PROTOCOL: usize = 0;
        pub const CHTYPE_DIR: usize = 1;
        pub const CH_EE: usize = 2;
        pub const CHID: usize = 3;
        pub const ERINDEX: usize = 4;
        pub const CHSTATE: usize = 5;
        pub const ELEMENT_SIZE: usize = 6;
    }
    pub static CH_C_CNTXT_0: Reg = Reg {
        offset: 0x0001_c000,
        stride: 0x0080,
        fmask: &[0x0000_0007, 0x0000_0008, 0x0000_00f0, 0x0000_1f00, 0x0007_c000, 0x00f0_0000, 0xff00_0000],
    };

    pub mod ch_c_cntxt_1 {
        pub const CH_R_LENGTH: usize = 0;
    }
    pub static CH_C_CNTXT_1: Reg = Reg { offset: 0x0001_c004, stride: 0x0080, fmask: &[0x0000_ffff] };

    pub static CH_C_CNTXT_2: Reg = Reg { offset: 0x0001_c008, stride: 0x0080, fmask: &[] };
    pub static CH_C_CNTXT_3: Reg = Reg { offset: 0x0001_c00c, stride: 0x0080, fmask: &[] };

    pub mod ch_c_qos {
        pub const WRR_WEIGHT: usize = 0;
        pub const MAX_PREFETCH: usize = 1;
        pub const USE_DB_ENG: usize = 2;
    }
    pub static CH_C_QOS: Reg =
        Reg { offset: 0x0001_c05c, stride: 0x0080, fmask: &[0x0000_000f, 0x0000_0100, 0x0000_0200] };

    pub static CH_C_SCRATCH_0: Reg = Reg { offset: 0x0001_c060, stride: 0x0080, fmask: &[] };
    pub static CH_C_SCRATCH_1: Reg = Reg { offset: 0x0001_c064, stride: 0x0080, fmask: &[] };
    pub static CH_C_SCRATCH_2: Reg = Reg { offset: 0x0001_c068, stride: 0x0080, fmask: &[] };
    pub static CH_C_SCRATCH_3: Reg = Reg { offset: 0x0001_c06c, stride: 0x0080, fmask: &[] };

    pub mod ev_ch_e_cntxt_0 {
        pub const EV_CHTYPE: usize = 0;
        pub const EV_EE: usize = 1;
        pub const EV_EVCHID: usize = 2;
        pub const EV_INTYPE: usize = 3;
        pub const EV_CHSTATE: usize = 4;
        pub const EV_ELEMENT_SIZE: usize = 5;
    }
    pub static EV_CH_E_CNTXT_0: Reg = Reg {
        offset: 0x0001_d000,
        stride: 0x0080,
        fmask: &[0x0000_000f, 0x0000_00f0, 0x0000_ff00, 0x0001_0000, 0x00f0_0000, 0xff00_0000],
    };

    pub mod ev_ch_e_cntxt_1 {
        pub const R_LENGTH: usize = 0;
    }
    pub static EV_CH_E_CNTXT_1: Reg = Reg { offset: 0x0001_d004, stride: 0x0080, fmask: &[0x0000_ffff] };

    pub static EV_CH_E_CNTXT_2: Reg = Reg { offset: 0x0001_d008, stride: 0x0080, fmask: &[] };
    pub static EV_CH_E_CNTXT_3: Reg = Reg { offset: 0x0001_d00c, stride: 0x0080, fmask: &[] };
    pub static EV_CH_E_CNTXT_4: Reg = Reg { offset: 0x0001_d010, stride: 0x0080, fmask: &[] };

    pub mod ev_ch_e_cntxt_8 {
        pub const EV_MODT: usize = 0;
        pub const EV_MODC: usize = 1;
        pub const EV_MOD_CNT: usize = 2;
    }
    pub static EV_CH_E_CNTXT_8: Reg =
        Reg { offset: 0x0001_d020, stride: 0x0080, fmask: &[0x0000_ffff, 0x00ff_0000, 0xff00_0000] };

    pub static EV_CH_E_CNTXT_9: Reg = Reg { offset: 0x0001_d024, stride: 0x0080, fmask: &[] };
    pub static EV_CH_E_CNTXT_10: Reg = Reg { offset: 0x0001_d028, stride: 0x0080, fmask: &[] };
    pub static EV_CH_E_CNTXT_11: Reg = Reg { offset: 0x0001_d02c, stride: 0x0080, fmask: &[] };
    pub static EV_CH_E_CNTXT_12: Reg = Reg { offset: 0x0001_d030, stride: 0x0080, fmask: &[] };
    pub static EV_CH_E_CNTXT_13: Reg = Reg { offset: 0x0001_d034, stride: 0x0080, fmask: &[] };
    pub static EV_CH_E_SCRATCH_0: Reg = Reg { offset: 0x0001_d048, stride: 0x0080, fmask: &[] };
    pub static EV_CH_E_SCRATCH_1: Reg = Reg { offset: 0x0001_d04c, stride: 0x0080, fmask: &[] };

    pub static CH_C_DOORBELL_0: Reg = Reg { offset: 0x0001_e000, stride: 0x0008, fmask: &[] };
    pub static EV_CH_E_DOORBELL_0: Reg = Reg { offset: 0x0001_e100, stride: 0x0008, fmask: &[] };

    pub mod gsi_status {
        pub const ENABLED: usize = 0;
    }
    pub static GSI_STATUS: Reg = Reg { offset: 0x0001_f000, stride: 0, fmask: &[0x0000_0001] };

    pub mod ch_cmd {
        pub const CH_CHID: usize = 0;
        pub const CH_OPCODE: usize = 1;
    }
    pub static CH_CMD: Reg = Reg { offset: 0x0001_f008, stride: 0, fmask: &[0x0000_00ff, 0xff00_0000] };

    pub mod ev_ch_cmd {
        pub const EV_CHID: usize = 0;
        pub const EV_OPCODE: usize = 1;
    }
    pub static EV_CH_CMD: Reg = Reg { offset: 0x0001_f010, stride: 0, fmask: &[0x0000_00ff, 0xff00_0000] };

    pub mod generic_cmd {
        pub const GENERIC_OPCODE: usize = 0;
        pub const GENERIC_CHID: usize = 1;
        pub const GENERIC_EE: usize = 2;
    }
    pub static GENERIC_CMD: Reg =
        Reg { offset: 0x0001_f018, stride: 0, fmask: &[0x0000_001f, 0x0000_03e0, 0x0000_3c00] };

    pub mod hw_param_2 {
        pub const IRAM_SIZE: usize = 0;
        pub const NUM_CH_PER_EE: usize = 1;
        pub const NUM_EV_PER_EE: usize = 2;
        pub const GSI_CH_PEND_TRANSLATE: usize = 3;
        pub const GSI_CH_FULL_LOGIC: usize = 4;
    }
    pub static HW_PARAM_2: Reg = Reg {
        offset: 0x0001_f040,
        stride: 0,
        fmask: &[0x0000_0007, 0x0000_00f8, 0x0000_1f00, 0x0000_2000, 0x0000_4000],
    };

    pub static CNTXT_TYPE_IRQ: Reg = Reg { offset: 0x0001_f080, stride: 0, fmask: &[] };
    pub static CNTXT_TYPE_IRQ_MSK: Reg = Reg { offset: 0x0001_f088, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_CH_IRQ: Reg = Reg { offset: 0x0001_f090, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_EV_CH_IRQ: Reg = Reg { offset: 0x0001_f094, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_CH_IRQ_MSK: Reg = Reg { offset: 0x0001_f098, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_EV_CH_IRQ_MSK: Reg = Reg { offset: 0x0001_f09c, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_CH_IRQ_CLR: Reg = Reg { offset: 0x0001_f0a0, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_EV_CH_IRQ_CLR: Reg = Reg { offset: 0x0001_f0a4, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_IEOB_IRQ: Reg = Reg { offset: 0x0001_f0b0, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_IEOB_IRQ_MSK: Reg = Reg { offset: 0x0001_f0b8, stride: 0, fmask: &[] };
    pub static CNTXT_SRC_IEOB_IRQ_CLR: Reg = Reg { offset: 0x0001_f0c0, stride: 0, fmask: &[] };
    pub static CNTXT_GLOB_IRQ_STTS: Reg = Reg { offset: 0x0001_f100, stride: 0, fmask: &[] };
    pub static CNTXT_GLOB_IRQ_EN: Reg = Reg { offset: 0x0001_f108, stride: 0, fmask: &[] };
    pub static CNTXT_GLOB_IRQ_CLR: Reg = Reg { offset: 0x0001_f110, stride: 0, fmask: &[] };
    pub static CNTXT_GSI_IRQ_STTS: Reg = Reg { offset: 0x0001_f118, stride: 0, fmask: &[] };
    pub static CNTXT_GSI_IRQ_EN: Reg = Reg { offset: 0x0001_f120, stride: 0, fmask: &[] };
    pub static CNTXT_GSI_IRQ_CLR: Reg = Reg { offset: 0x0001_f128, stride: 0, fmask: &[] };

    pub mod cntxt_intset {
        pub const INTYPE: usize = 0;
    }
    pub static CNTXT_INTSET: Reg = Reg { offset: 0x0001_f180, stride: 0, fmask: &[0x0000_0001] };

    pub mod error_log {
        pub const ERR_ARG3: usize = 0;
        pub const ERR_ARG2: usize = 1;
        pub const ERR_ARG1: usize = 2;
        pub const ERR_CODE: usize = 3;
        pub const ERR_VIRT_IDX: usize = 4;
        pub const ERR_TYPE: usize = 5;
        pub const ERR_EE: usize = 6;
    }
    pub static ERROR_LOG: Reg = Reg {
        offset: 0x0001_f200,
        stride: 0,
        fmask: &[0x0000_000f, 0x0000_00f0, 0x0000_0f00, 0x0000_f000, 0x00f8_0000, 0x0f00_0000, 0xf000_0000],
    };
    pub static ERROR_LOG_CLR: Reg = Reg { offset: 0x0001_f210, stride: 0, fmask: &[] };

    pub mod cntxt_scratch_0 {
        pub const INTER_EE_RESULT: usize = 0;
        pub const GENERIC_EE_RESULT: usize = 1;
    }
    pub static CNTXT_SCRATCH_0: Reg = Reg { offset: 0x0001_f400, stride: 0, fmask: &[0x0000_0007, 0x0000_00e0] };
}

/// Field-preparation helper for values built by hand in tests and callers.
pub const fn field_prep(mask: u32, value: u32) -> u32 {
    (value << mask.trailing_zeros()) & mask
}

/// Field-extraction helper matching [`field_prep`].
pub const fn field_get(mask: u32, value: u32) -> u32 {
    (value & mask) >> mask.trailing_zeros()
}

/// Every register this driver uses, by name, separated by window. The source
/// checker and the register tests walk this list.
pub fn table() -> [(&'static str, &'static [(&'static str, &'static Reg)]); 2] {
    [("ipa", IPA_REGS), ("gsi", GSI_REGS)]
}

use gsi as g;
use ipa as i;

pub static IPA_REGS: &[(&str, &Reg)] = &[
    ("IPA_BCR", &i::IPA_BCR),
    ("SHARED_MEM_SIZE", &i::SHARED_MEM_SIZE),
    ("ROUTE", &i::ROUTE),
    ("QSB_MAX_WRITES", &i::QSB_MAX_WRITES),
    ("QSB_MAX_READS", &i::QSB_MAX_READS),
    ("LOCAL_PKT_PROC_CNTXT", &i::LOCAL_PKT_PROC_CNTXT),
    ("COUNTER_CFG", &i::COUNTER_CFG),
    ("FLAVOR_0", &i::FLAVOR_0),
    ("IDLE_INDICATION_CFG", &i::IDLE_INDICATION_CFG),
    ("SRC_RSRC_GRP_01_RSRC_TYPE", &i::SRC_RSRC_GRP_01_RSRC_TYPE),
    ("SRC_RSRC_GRP_23_RSRC_TYPE", &i::SRC_RSRC_GRP_23_RSRC_TYPE),
    ("DST_RSRC_GRP_01_RSRC_TYPE", &i::DST_RSRC_GRP_01_RSRC_TYPE),
    ("DST_RSRC_GRP_23_RSRC_TYPE", &i::DST_RSRC_GRP_23_RSRC_TYPE),
    ("ENDP_INIT_CTRL", &i::ENDP_INIT_CTRL),
    ("ENDP_INIT_CFG", &i::ENDP_INIT_CFG),
    ("ENDP_INIT_NAT", &i::ENDP_INIT_NAT),
    ("ENDP_INIT_HDR", &i::ENDP_INIT_HDR),
    ("ENDP_INIT_HDR_EXT", &i::ENDP_INIT_HDR_EXT),
    ("ENDP_INIT_HDR_METADATA_MASK", &i::ENDP_INIT_HDR_METADATA_MASK),
    ("ENDP_INIT_MODE", &i::ENDP_INIT_MODE),
    ("ENDP_INIT_AGGR", &i::ENDP_INIT_AGGR),
    ("ENDP_INIT_HOL_BLOCK_EN", &i::ENDP_INIT_HOL_BLOCK_EN),
    ("ENDP_INIT_HOL_BLOCK_TIMER", &i::ENDP_INIT_HOL_BLOCK_TIMER),
    ("ENDP_INIT_DEAGGR", &i::ENDP_INIT_DEAGGR),
    ("ENDP_INIT_RSRC_GRP", &i::ENDP_INIT_RSRC_GRP),
    ("ENDP_INIT_SEQ", &i::ENDP_INIT_SEQ),
    ("ENDP_STATUS", &i::ENDP_STATUS),
    ("ENDP_FILTER_ROUTER_HSH_CFG", &i::ENDP_FILTER_ROUTER_HSH_CFG),
    ("IPA_IRQ_STTS", &i::IPA_IRQ_STTS),
    ("IPA_IRQ_EN", &i::IPA_IRQ_EN),
    ("IPA_IRQ_CLR", &i::IPA_IRQ_CLR),
    ("IPA_IRQ_UC", &i::IPA_IRQ_UC),
    ("IRQ_SUSPEND_INFO", &i::IRQ_SUSPEND_INFO),
    ("IRQ_SUSPEND_EN", &i::IRQ_SUSPEND_EN),
    ("IRQ_SUSPEND_CLR", &i::IRQ_SUSPEND_CLR),
];

pub static GSI_REGS: &[(&str, &Reg)] = &[
    ("INTER_EE_SRC_CH_IRQ_MSK", &g::INTER_EE_SRC_CH_IRQ_MSK),
    ("INTER_EE_SRC_EV_CH_IRQ_MSK", &g::INTER_EE_SRC_EV_CH_IRQ_MSK),
    ("CH_C_CNTXT_0", &g::CH_C_CNTXT_0),
    ("CH_C_CNTXT_1", &g::CH_C_CNTXT_1),
    ("CH_C_CNTXT_2", &g::CH_C_CNTXT_2),
    ("CH_C_CNTXT_3", &g::CH_C_CNTXT_3),
    ("CH_C_QOS", &g::CH_C_QOS),
    ("CH_C_SCRATCH_0", &g::CH_C_SCRATCH_0),
    ("CH_C_SCRATCH_1", &g::CH_C_SCRATCH_1),
    ("CH_C_SCRATCH_2", &g::CH_C_SCRATCH_2),
    ("CH_C_SCRATCH_3", &g::CH_C_SCRATCH_3),
    ("EV_CH_E_CNTXT_0", &g::EV_CH_E_CNTXT_0),
    ("EV_CH_E_CNTXT_1", &g::EV_CH_E_CNTXT_1),
    ("EV_CH_E_CNTXT_2", &g::EV_CH_E_CNTXT_2),
    ("EV_CH_E_CNTXT_3", &g::EV_CH_E_CNTXT_3),
    ("EV_CH_E_CNTXT_4", &g::EV_CH_E_CNTXT_4),
    ("EV_CH_E_CNTXT_8", &g::EV_CH_E_CNTXT_8),
    ("EV_CH_E_CNTXT_9", &g::EV_CH_E_CNTXT_9),
    ("EV_CH_E_CNTXT_10", &g::EV_CH_E_CNTXT_10),
    ("EV_CH_E_CNTXT_11", &g::EV_CH_E_CNTXT_11),
    ("EV_CH_E_CNTXT_12", &g::EV_CH_E_CNTXT_12),
    ("EV_CH_E_CNTXT_13", &g::EV_CH_E_CNTXT_13),
    ("EV_CH_E_SCRATCH_0", &g::EV_CH_E_SCRATCH_0),
    ("EV_CH_E_SCRATCH_1", &g::EV_CH_E_SCRATCH_1),
    ("CH_C_DOORBELL_0", &g::CH_C_DOORBELL_0),
    ("EV_CH_E_DOORBELL_0", &g::EV_CH_E_DOORBELL_0),
    ("GSI_STATUS", &g::GSI_STATUS),
    ("CH_CMD", &g::CH_CMD),
    ("EV_CH_CMD", &g::EV_CH_CMD),
    ("GENERIC_CMD", &g::GENERIC_CMD),
    ("HW_PARAM_2", &g::HW_PARAM_2),
    ("CNTXT_TYPE_IRQ", &g::CNTXT_TYPE_IRQ),
    ("CNTXT_TYPE_IRQ_MSK", &g::CNTXT_TYPE_IRQ_MSK),
    ("CNTXT_SRC_CH_IRQ", &g::CNTXT_SRC_CH_IRQ),
    ("CNTXT_SRC_EV_CH_IRQ", &g::CNTXT_SRC_EV_CH_IRQ),
    ("CNTXT_SRC_CH_IRQ_MSK", &g::CNTXT_SRC_CH_IRQ_MSK),
    ("CNTXT_SRC_EV_CH_IRQ_MSK", &g::CNTXT_SRC_EV_CH_IRQ_MSK),
    ("CNTXT_SRC_CH_IRQ_CLR", &g::CNTXT_SRC_CH_IRQ_CLR),
    ("CNTXT_SRC_EV_CH_IRQ_CLR", &g::CNTXT_SRC_EV_CH_IRQ_CLR),
    ("CNTXT_SRC_IEOB_IRQ", &g::CNTXT_SRC_IEOB_IRQ),
    ("CNTXT_SRC_IEOB_IRQ_MSK", &g::CNTXT_SRC_IEOB_IRQ_MSK),
    ("CNTXT_SRC_IEOB_IRQ_CLR", &g::CNTXT_SRC_IEOB_IRQ_CLR),
    ("CNTXT_GLOB_IRQ_STTS", &g::CNTXT_GLOB_IRQ_STTS),
    ("CNTXT_GLOB_IRQ_EN", &g::CNTXT_GLOB_IRQ_EN),
    ("CNTXT_GLOB_IRQ_CLR", &g::CNTXT_GLOB_IRQ_CLR),
    ("CNTXT_GSI_IRQ_STTS", &g::CNTXT_GSI_IRQ_STTS),
    ("CNTXT_GSI_IRQ_EN", &g::CNTXT_GSI_IRQ_EN),
    ("CNTXT_GSI_IRQ_CLR", &g::CNTXT_GSI_IRQ_CLR),
    ("CNTXT_INTSET", &g::CNTXT_INTSET),
    ("ERROR_LOG", &g::ERROR_LOG),
    ("ERROR_LOG_CLR", &g::ERROR_LOG_CLR),
    ("CNTXT_SCRATCH_0", &g::CNTXT_SCRATCH_0),
];
