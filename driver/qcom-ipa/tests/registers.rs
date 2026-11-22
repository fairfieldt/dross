//! Structural checks on the register tables: every offset lands inside its
//! window, every strided instance does too, and every field mask is a
//! contiguous run of bits (Linux's `GENMASK`/`BIT` all are).
//!
//! The values themselves are checked against the pinned C sources by
//! `tools/check-source.py`.

use qcom_ipa::ipa::{GSI_SIZE, REG_SIZE};
use qcom_ipa::reg::{Reg, gsi, ipa};

fn check_window(regs: &[(&str, &Reg)], window: u64, max_instance: u32) {
    for (name, reg) in regs {
        assert!((reg.offset as u64) < window, "{name} offset {:#x} outside its window", reg.offset);
        let instances = if reg.stride == 0 { 1 } else { max_instance };
        for instance in 0..instances {
            let offset = reg.n_offset(instance) as u64;
            assert!(offset + 4 <= window, "{name} instance {instance} outside its window");
        }
        for (field, mask) in reg.fmask.iter().enumerate() {
            assert!(*mask != 0, "{name} field {field} has an empty mask");
            // A contiguous run of ones.
            let shift = mask.trailing_zeros();
            let width = mask.count_ones();
            let contiguous = (((1u64 << width) - 1) as u32) << shift;
            assert_eq!(*mask, contiguous, "{name} field {field} is not contiguous");
        }
    }
}

#[test]
fn ipa_registers_fit_the_ipa_window() {
    let regs: &[(&str, &Reg)] = &[
        ("IPA_BCR", &ipa::IPA_BCR),
        ("SHARED_MEM_SIZE", &ipa::SHARED_MEM_SIZE),
        ("ROUTE", &ipa::ROUTE),
        ("QSB_MAX_WRITES", &ipa::QSB_MAX_WRITES),
        ("QSB_MAX_READS", &ipa::QSB_MAX_READS),
        ("LOCAL_PKT_PROC_CNTXT", &ipa::LOCAL_PKT_PROC_CNTXT),
        ("COUNTER_CFG", &ipa::COUNTER_CFG),
        ("FLAVOR_0", &ipa::FLAVOR_0),
        ("IDLE_INDICATION_CFG", &ipa::IDLE_INDICATION_CFG),
        ("SRC_RSRC_GRP_01_RSRC_TYPE", &ipa::SRC_RSRC_GRP_01_RSRC_TYPE),
        ("SRC_RSRC_GRP_23_RSRC_TYPE", &ipa::SRC_RSRC_GRP_23_RSRC_TYPE),
        ("DST_RSRC_GRP_01_RSRC_TYPE", &ipa::DST_RSRC_GRP_01_RSRC_TYPE),
        ("DST_RSRC_GRP_23_RSRC_TYPE", &ipa::DST_RSRC_GRP_23_RSRC_TYPE),
        ("ENDP_INIT_CTRL", &ipa::ENDP_INIT_CTRL),
        ("ENDP_INIT_CFG", &ipa::ENDP_INIT_CFG),
        ("ENDP_INIT_NAT", &ipa::ENDP_INIT_NAT),
        ("ENDP_INIT_HDR", &ipa::ENDP_INIT_HDR),
        ("ENDP_INIT_HDR_EXT", &ipa::ENDP_INIT_HDR_EXT),
        ("ENDP_INIT_HDR_METADATA_MASK", &ipa::ENDP_INIT_HDR_METADATA_MASK),
        ("ENDP_INIT_MODE", &ipa::ENDP_INIT_MODE),
        ("ENDP_INIT_AGGR", &ipa::ENDP_INIT_AGGR),
        ("ENDP_INIT_HOL_BLOCK_EN", &ipa::ENDP_INIT_HOL_BLOCK_EN),
        ("ENDP_INIT_HOL_BLOCK_TIMER", &ipa::ENDP_INIT_HOL_BLOCK_TIMER),
        ("ENDP_INIT_DEAGGR", &ipa::ENDP_INIT_DEAGGR),
        ("ENDP_INIT_RSRC_GRP", &ipa::ENDP_INIT_RSRC_GRP),
        ("ENDP_INIT_SEQ", &ipa::ENDP_INIT_SEQ),
        ("ENDP_STATUS", &ipa::ENDP_STATUS),
        ("ENDP_FILTER_ROUTER_HSH_CFG", &ipa::ENDP_FILTER_ROUTER_HSH_CFG),
        ("IPA_IRQ_STTS", &ipa::IPA_IRQ_STTS),
        ("IPA_IRQ_EN", &ipa::IPA_IRQ_EN),
        ("IPA_IRQ_CLR", &ipa::IPA_IRQ_CLR),
        ("IPA_IRQ_UC", &ipa::IPA_IRQ_UC),
        ("IRQ_SUSPEND_INFO", &ipa::IRQ_SUSPEND_INFO),
        ("IRQ_SUSPEND_EN", &ipa::IRQ_SUSPEND_EN),
        ("IRQ_SUSPEND_CLR", &ipa::IRQ_SUSPEND_CLR),
    ];
    // Endpoint registers have at most 32 instances.
    check_window(regs, REG_SIZE, 32);
}

#[test]
fn gsi_registers_fit_the_gsi_window() {
    let regs: &[(&str, &Reg)] = &[
        ("INTER_EE_SRC_CH_IRQ_MSK", &gsi::INTER_EE_SRC_CH_IRQ_MSK),
        ("INTER_EE_SRC_EV_CH_IRQ_MSK", &gsi::INTER_EE_SRC_EV_CH_IRQ_MSK),
        ("CH_C_CNTXT_0", &gsi::CH_C_CNTXT_0),
        ("CH_C_CNTXT_1", &gsi::CH_C_CNTXT_1),
        ("CH_C_CNTXT_2", &gsi::CH_C_CNTXT_2),
        ("CH_C_CNTXT_3", &gsi::CH_C_CNTXT_3),
        ("CH_C_QOS", &gsi::CH_C_QOS),
        ("CH_C_SCRATCH_0", &gsi::CH_C_SCRATCH_0),
        ("CH_C_SCRATCH_1", &gsi::CH_C_SCRATCH_1),
        ("CH_C_SCRATCH_2", &gsi::CH_C_SCRATCH_2),
        ("CH_C_SCRATCH_3", &gsi::CH_C_SCRATCH_3),
        ("EV_CH_E_CNTXT_0", &gsi::EV_CH_E_CNTXT_0),
        ("EV_CH_E_CNTXT_1", &gsi::EV_CH_E_CNTXT_1),
        ("EV_CH_E_CNTXT_2", &gsi::EV_CH_E_CNTXT_2),
        ("EV_CH_E_CNTXT_3", &gsi::EV_CH_E_CNTXT_3),
        ("EV_CH_E_CNTXT_4", &gsi::EV_CH_E_CNTXT_4),
        ("EV_CH_E_CNTXT_8", &gsi::EV_CH_E_CNTXT_8),
        ("EV_CH_E_CNTXT_9", &gsi::EV_CH_E_CNTXT_9),
        ("EV_CH_E_CNTXT_10", &gsi::EV_CH_E_CNTXT_10),
        ("EV_CH_E_CNTXT_11", &gsi::EV_CH_E_CNTXT_11),
        ("EV_CH_E_CNTXT_12", &gsi::EV_CH_E_CNTXT_12),
        ("EV_CH_E_CNTXT_13", &gsi::EV_CH_E_CNTXT_13),
        ("EV_CH_E_SCRATCH_0", &gsi::EV_CH_E_SCRATCH_0),
        ("EV_CH_E_SCRATCH_1", &gsi::EV_CH_E_SCRATCH_1),
        ("CH_C_DOORBELL_0", &gsi::CH_C_DOORBELL_0),
        ("EV_CH_E_DOORBELL_0", &gsi::EV_CH_E_DOORBELL_0),
        ("GSI_STATUS", &gsi::GSI_STATUS),
        ("CH_CMD", &gsi::CH_CMD),
        ("EV_CH_CMD", &gsi::EV_CH_CMD),
        ("GENERIC_CMD", &gsi::GENERIC_CMD),
        ("HW_PARAM_2", &gsi::HW_PARAM_2),
        ("CNTXT_TYPE_IRQ", &gsi::CNTXT_TYPE_IRQ),
        ("CNTXT_TYPE_IRQ_MSK", &gsi::CNTXT_TYPE_IRQ_MSK),
        ("CNTXT_SRC_CH_IRQ", &gsi::CNTXT_SRC_CH_IRQ),
        ("CNTXT_SRC_EV_CH_IRQ", &gsi::CNTXT_SRC_EV_CH_IRQ),
        ("CNTXT_SRC_CH_IRQ_MSK", &gsi::CNTXT_SRC_CH_IRQ_MSK),
        ("CNTXT_SRC_EV_CH_IRQ_MSK", &gsi::CNTXT_SRC_EV_CH_IRQ_MSK),
        ("CNTXT_SRC_CH_IRQ_CLR", &gsi::CNTXT_SRC_CH_IRQ_CLR),
        ("CNTXT_SRC_EV_CH_IRQ_CLR", &gsi::CNTXT_SRC_EV_CH_IRQ_CLR),
        ("CNTXT_SRC_IEOB_IRQ", &gsi::CNTXT_SRC_IEOB_IRQ),
        ("CNTXT_SRC_IEOB_IRQ_MSK", &gsi::CNTXT_SRC_IEOB_IRQ_MSK),
        ("CNTXT_SRC_IEOB_IRQ_CLR", &gsi::CNTXT_SRC_IEOB_IRQ_CLR),
        ("CNTXT_GLOB_IRQ_STTS", &gsi::CNTXT_GLOB_IRQ_STTS),
        ("CNTXT_GLOB_IRQ_EN", &gsi::CNTXT_GLOB_IRQ_EN),
        ("CNTXT_GLOB_IRQ_CLR", &gsi::CNTXT_GLOB_IRQ_CLR),
        ("CNTXT_GSI_IRQ_STTS", &gsi::CNTXT_GSI_IRQ_STTS),
        ("CNTXT_GSI_IRQ_EN", &gsi::CNTXT_GSI_IRQ_EN),
        ("CNTXT_GSI_IRQ_CLR", &gsi::CNTXT_GSI_IRQ_CLR),
        ("CNTXT_INTSET", &gsi::CNTXT_INTSET),
        ("ERROR_LOG", &gsi::ERROR_LOG),
        ("ERROR_LOG_CLR", &gsi::ERROR_LOG_CLR),
        ("CNTXT_SCRATCH_0", &gsi::CNTXT_SCRATCH_0),
    ];
    check_window(regs, GSI_SIZE, 32);
}

#[test]
fn encode_and_decode_are_inverse() {
    let cases: &[(&Reg, usize, u32)] = &[
        (&ipa::SHARED_MEM_SIZE, ipa::shared_mem_size::MEM_BADDR, 1),
        (&ipa::ENDP_INIT_MODE, ipa::endp_init_mode::DEST_PIPE_INDEX, 12),
        (&ipa::FLAVOR_0, ipa::flavor_0::PROD_LOWEST, 8),
        (&gsi::CH_C_CNTXT_0, gsi::ch_c_cntxt_0::CHSTATE, 0xf),
        (&gsi::HW_PARAM_2, gsi::hw_param_2::NUM_EV_PER_EE, 28),
    ];
    for (reg, field, value) in cases {
        assert_eq!(reg.decode(*field, reg.encode(*field, *value)), *value);
    }
    // Encoding masks to the field: too large a value cannot spill into the
    // neighbouring field.
    let spilled = ipa::ENDP_INIT_MODE.encode(ipa::endp_init_mode::ENDP_MODE, 7)
        | ipa::ENDP_INIT_MODE.encode(ipa::endp_init_mode::DEST_PIPE_INDEX, 0xffff);
    assert_eq!(
        ipa::ENDP_INIT_MODE.decode(ipa::endp_init_mode::ENDP_MODE, spilled),
        7,
        "the mode field keeps its own bits"
    );
}

#[test]
fn tables_are_in_their_own_windows() {
    // IPA registers start at 0x1e40000 and GSI at 0x1e04000; nothing here
    // overlaps the other, and both are inside the SoC's register space.
    assert!(qcom_ipa::ipa::REG_BASE + qcom_ipa::ipa::REG_SIZE <= qcom_ipa::ipa::SHARED_BASE);
    assert!(qcom_ipa::ipa::GSI_BASE + qcom_ipa::ipa::GSI_SIZE <= qcom_ipa::ipa::REG_BASE);
}
