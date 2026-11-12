//! WCN3990 SNOC tables from Linux v6.12 (adc218676eef): snoc.c
//! target_ce_config_wlan, target_service_to_ce_map_wlan and
//! target_shadow_reg_cfg_map, which ath10k_snoc_wlan_enable sends as the WLFW
//! WLAN configuration before mission mode; htc.h service IDs; ce.h attributes.
//! `tools/check-source.py` extracts the same arrays from the pinned snoc.c and
//! encodes them with the Linux QMI encoder; `examples/source-vectors.rs` compares.
use crate::config::{Configuration, Direction, Pipe, Service, Shadow};

/// htc.h enum ath10k_htc_svc_id: SVC(group, index) = group << 8 | index.
pub mod service {
    pub const RSVD_CTRL: u32 = 0x0001;
    pub const WMI_CONTROL: u32 = 0x0100;
    pub const WMI_DATA_BE: u32 = 0x0101;
    pub const WMI_DATA_BK: u32 = 0x0102;
    pub const WMI_DATA_VI: u32 = 0x0103;
    pub const WMI_DATA_VO: u32 = 0x0104;
    pub const HTT_DATA_MSG: u32 = 0x0300;
    pub const HTT_DATA2_MSG: u32 = 0x0301;
    pub const HTT_DATA3_MSG: u32 = 0x0302;
    pub const HTT_LOG_MSG: u32 = 0x0600;
    pub const TEST_RAW_STREAMS: u32 = 0xfe00;
}
/// ce.h CE_ATTR_FLAGS and CE_ATTR_DIS_INTR.
pub const CE_ATTR_FLAGS: u32 = 0;
pub const CE_ATTR_DIS_INTR: u32 = 1 << 3;
/// snoc.c WCN3990_SRC_WR_IDX_OFFSET and WCN3990_DST_WR_IDX_OFFSET.
pub const SRC_WR_IDX: u16 = 0x3c;
pub const DST_WR_IDX: u16 = 0x40;

const fn pipe(number: u32, direction: Direction, entries: u32, max_bytes: u32, flags: u32) -> Pipe {
    Pipe { number, direction, entries, max_bytes, flags }
}
/// target_ce_config_wlan (12 pipes).
pub const TARGET_CE_CONFIG: [Pipe; 12] = [
    pipe(0, Direction::Out, 32, 2048, CE_ATTR_FLAGS),
    pipe(1, Direction::In, 32, 2048, CE_ATTR_FLAGS),
    pipe(2, Direction::In, 64, 2048, CE_ATTR_FLAGS),
    pipe(3, Direction::Out, 32, 2048, CE_ATTR_FLAGS),
    pipe(4, Direction::Out, 256, 256, CE_ATTR_FLAGS | CE_ATTR_DIS_INTR),
    pipe(5, Direction::Out, 1024, 64, CE_ATTR_FLAGS | CE_ATTR_DIS_INTR),
    pipe(6, Direction::InOut, 32, 16384, CE_ATTR_FLAGS),
    pipe(7, Direction::HostOnly, 0, 0, CE_ATTR_FLAGS | CE_ATTR_DIS_INTR),
    pipe(8, Direction::In, 32, 2048, 0),
    pipe(9, Direction::In, 32, 2048, CE_ATTR_FLAGS),
    pipe(10, Direction::In, 32, 2048, CE_ATTR_FLAGS),
    pipe(11, Direction::In, 32, 2048, CE_ATTR_FLAGS),
];
const fn map(id: u32, direction: Direction, pipe: u32) -> Service {
    Service { id, direction, pipe }
}
/// target_service_to_ce_map_wlan, 21 entries. Linux sends the whole array,
/// including the duplicate TEST_RAW_STREAMS OUT entry and the zero terminator.
pub const SERVICE_TO_CE: [Service; 21] = {
    use service::*;
    use Direction::{In, Out};
    [
        map(WMI_DATA_VO, Out, 3),
        map(WMI_DATA_VO, In, 2),
        map(WMI_DATA_BK, Out, 3),
        map(WMI_DATA_BK, In, 2),
        map(WMI_DATA_BE, Out, 3),
        map(WMI_DATA_BE, In, 2),
        map(WMI_DATA_VI, Out, 3),
        map(WMI_DATA_VI, In, 2),
        map(WMI_CONTROL, Out, 3),
        map(WMI_CONTROL, In, 2),
        map(RSVD_CTRL, Out, 0),
        map(RSVD_CTRL, In, 2),
        map(TEST_RAW_STREAMS, Out, 0),
        map(TEST_RAW_STREAMS, In, 2),
        map(HTT_DATA_MSG, Out, 4),
        map(HTT_DATA_MSG, In, 1),
        map(TEST_RAW_STREAMS, Out, 5),
        map(HTT_DATA2_MSG, In, 9),
        map(HTT_DATA3_MSG, In, 10),
        map(HTT_LOG_MSG, In, 11),
        map(0, Direction::None, 0),
    ]
};
const fn shadow(pipe: u16, offset: u16) -> Shadow {
    Shadow { pipe, offset }
}
/// target_shadow_reg_cfg_map: source write indices of CE0/3/4/5/7, then
/// destination write indices of CE1/2/7/8/9/10/11.
pub const SHADOW: [Shadow; 12] = [
    shadow(0, SRC_WR_IDX),
    shadow(3, SRC_WR_IDX),
    shadow(4, SRC_WR_IDX),
    shadow(5, SRC_WR_IDX),
    shadow(7, SRC_WR_IDX),
    shadow(1, DST_WR_IDX),
    shadow(2, DST_WR_IDX),
    shadow(7, DST_WR_IDX),
    shadow(8, DST_WR_IDX),
    shadow(9, DST_WR_IDX),
    shadow(10, DST_WR_IDX),
    shadow(11, DST_WR_IDX),
];
/// The configuration ath10k_snoc_wlan_enable passes to ath10k_qmi_wlan_enable.
pub fn configuration() -> Configuration<'static> {
    Configuration { pipes: &TARGET_CE_CONFIG, services: &SERVICE_TO_CE, shadows: &SHADOW }
}
/// ath10k_snoc_hif_map_service_to_pipe: (uplink, downlink) pipes. Like Linux,
/// a later entry for the same direction replaces an earlier one.
pub fn service_pipes(id: u32) -> Option<(u32, u32)> {
    let (mut ul, mut dl) = (None, None);
    for s in SERVICE_TO_CE.iter().filter(|s| s.id == id) {
        match s.direction {
            Direction::In => dl = Some(s.pipe),
            Direction::Out => ul = Some(s.pipe),
            Direction::InOut => {
                dl = Some(s.pipe);
                ul = Some(s.pipe);
            }
            Direction::None | Direction::HostOnly => {}
        }
    }
    Some((ul?, dl?))
}

/// WCN3990 register map (hw.c wcn3990_regs, wcn3990_ce_regs; ce.c shadow addresses),
/// as offsets into the DT `membase` (0x18800000 + 0x800000).
pub mod regs {
    pub const MEMBASE: u64 = 0x1880_0000;
    pub const MEMBASE_BYTES: u64 = 0x80_0000;
    pub const CE_COUNT: u32 = 12;
    /// ce0_base_address; each CE is 0x1000 apart through ce11 (0x24b000).
    pub const CE0: u32 = 0x24_0000;
    pub const CE_WRAPPER: u32 = 0x24_c000;
    pub const SR_BASE_LO: u32 = 0x00;
    pub const SR_BASE_HI: u32 = 0x04;
    pub const SR_SIZE: u32 = 0x08;
    pub const DR_BASE_LO: u32 = 0x0c;
    pub const DR_BASE_HI: u32 = 0x10;
    pub const DR_SIZE: u32 = 0x14;
    pub const CTRL1: u32 = 0x18;
    pub const HOST_IE: u32 = 0x2c;
    pub const HOST_IS: u32 = 0x30;
    pub const MISC_IE: u32 = 0x34;
    pub const SR_WR_INDEX: u32 = 0x3c;
    pub const DST_WR_INDEX: u32 = 0x40;
    pub const CURRENT_SRRI: u32 = 0x44;
    pub const CURRENT_DRRI: u32 = 0x48;
    pub const SRC_WATERMARK: u32 = 0x4c;
    pub const DST_WATERMARK: u32 = 0x50;
    /// Absolute: ce_rri_low/high in the CE wrapper.
    pub const CE_RRI_LOW: u32 = 0x24_c004;
    pub const CE_RRI_HIGH: u32 = 0x24_c008;
    /// CTRL1 fields: dmax 15:0, src byte swap 17, dst byte swap 18, RRI update 19.
    pub const CTRL1_DMAX_MASK: u32 = 0xffff;
    pub const CTRL1_SRC_SWAP: u32 = 1 << 17;
    pub const CTRL1_DST_SWAP: u32 = 1 << 18;
    pub const CTRL1_UPD_RRI: u32 = 1 << 19;
    pub const fn ce(n: u32) -> u32 {
        CE0 + n * 0x1000
    }
    /// ce.c shadow_sr_wr_ind_addr: CE0/3/4/5/7 only. With shadow_reg_support,
    /// _ath10k_ce_send_nolock_64 publishes source write indices here; Linux
    /// writes destination write indices to DST_WR_INDEX directly.
    pub const fn shadow_source_write_index(ce: u32) -> Option<u32> {
        match ce {
            0 | 3 | 4 | 5 | 7 => Some(0x3_2000 + ce * 4),
            _ => None,
        }
    }
    /// Read-only words a mode-on check samples per CE, in this order. All are
    /// registers ath10k itself reads (ctrl1, read indices) or programs at
    /// ath10k_ce_init_pipe right after mission mode; nothing is written.
    pub const PROBE: [u32; 5] = [SR_SIZE, DR_SIZE, CTRL1, CURRENT_SRRI, CURRENT_DRRI];
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wlfw::Request;
    #[test]
    fn snoc_tables_encode_as_one_wlan_config_request() {
        let bytes = Request::Configuration(configuration()).encode(7).unwrap();
        let m = crate::qmi::Message::parse(&bytes).unwrap();
        assert_eq!(m.id, crate::wlfw::WLAN_CONFIG);
        let pipes = m.field(0x11).unwrap().unwrap();
        assert_eq!((pipes[0], pipes.len()), (12, 1 + 12 * 20));
        let services = m.field(0x12).unwrap().unwrap();
        assert_eq!((services[0], services.len()), (21, 1 + 21 * 12));
        // Terminator last: service 0, PIPEDIR_NONE, pipe 0.
        assert_eq!(&services[services.len() - 12..], &[0; 12]);
        let shadows = m.field(0x13).unwrap().unwrap();
        assert_eq!((shadows[0], shadows.len()), (12, 1 + 12 * 4));
        assert_eq!(&shadows[1..5], &[0, 0, 0x3c, 0]);
        // No host_version (0x10) or shadow v2 (0x14): Linux leaves them invalid.
        assert_eq!(m.field(0x10).unwrap(), None);
        assert_eq!(m.field(0x14).unwrap(), None);
        // CE4: 256 x 256 bytes, interrupts disabled.
        let ce4 = &pipes[1 + 4 * 20..1 + 5 * 20];
        let words: alloc::vec::Vec<u32> = ce4.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(words, [4, 2, 256, 256, 8]);
    }
    #[test]
    fn configuration_refuses_a_misplaced_terminator_or_an_identical_repeat() {
        use crate::config::Configuration;
        let encode = |services: &[Service]| {
            Request::Configuration(Configuration { pipes: &TARGET_CE_CONFIG, services, shadows: &SHADOW }).encode(1)
        };
        let mut moved = SERVICE_TO_CE;
        moved.swap(0, 20);
        assert_eq!(encode(&moved), Err(crate::Error::Range));
        let mut repeated = SERVICE_TO_CE;
        repeated[1] = repeated[0];
        assert_eq!(encode(&repeated), Err(crate::Error::Range));
        // The real table's distinct TEST_RAW_STREAMS OUT entries are accepted.
        assert!(encode(&SERVICE_TO_CE).is_ok());
        assert!(encode(&SERVICE_TO_CE[..20]).is_ok());
    }
    #[test]
    fn service_pipes_follow_the_linux_lookup() {
        assert_eq!(service_pipes(service::WMI_CONTROL), Some((3, 2)));
        assert_eq!(service_pipes(service::RSVD_CTRL), Some((0, 2)));
        assert_eq!(service_pipes(service::HTT_DATA_MSG), Some((4, 1)));
        assert_eq!(service_pipes(service::TEST_RAW_STREAMS), Some((5, 2)));
        assert_eq!(service_pipes(service::HTT_LOG_MSG), None);
        assert_eq!(service_pipes(0x0200), None);
    }
    #[test]
    fn register_map_matches_hw_c_and_ce_c() {
        assert_eq!(regs::ce(11), 0x24b000);
        assert_eq!(regs::shadow_source_write_index(7), Some(0x3201c));
        assert_eq!(regs::shadow_source_write_index(1), None);
        // Every shadow-configured source write index has a shadow address.
        for s in SHADOW.iter().filter(|s| s.offset == SRC_WR_IDX) {
            assert!(regs::shadow_source_write_index(u32::from(s.pipe)).is_some(), "{s:?}");
        }
    }
}
