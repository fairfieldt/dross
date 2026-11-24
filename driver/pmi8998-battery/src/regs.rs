// SPDX-License-Identifier: GPL-2.0-only
//! Register addresses and bits, all on PMI8998 SPMI slave 2. Names are the C names of the sources without `_REG`, so
//! `tools/check-sources.py` can compare every value with the pinned files (PROVENANCE.md). Fuel-gauge addresses are
//! the R11 `fg-reg.h` offsets added to the stock bases `0x4000` (`qcom,fg-batt-soc`) and `0x4100` (`qcom,fg-batt-info`).

// ---------------------------------------------------------------- REVID (R11 qpnp-revid.c, Linux qcom-spmi-pmic.c)
pub const REVID_BASE: u16 = 0x0100;
pub const REVID_REVISION3: u16 = REVID_BASE + 0x2;
pub const REVID_REVISION4: u16 = REVID_BASE + 0x3;
pub const REVID_TYPE: u16 = REVID_BASE + 0x4;
pub const REVID_SUBTYPE: u16 = REVID_BASE + 0x5;
/// `PMIC_TYPE_VALUE`: every Qualcomm PMIC's REVID type.
pub const PMIC_TYPE_VALUE: u8 = 0x51;
pub const PMI8998_SUBTYPE: u8 = 0x15;
/// Below this REVISION4, the gauge's voltage and current bytes are swapped (`PMI8998_V1_REV_WA`).
pub const PMI8998_V2P0_REV4: u8 = 0x02;

// ---------------------------------------------------------------- Fuel gauge (R11 fg-reg.h, qpnp-fg-gen3.c)
pub const BATT_SOC_BASE: u16 = 0x4000;
pub const BATT_INFO_BASE: u16 = 0x4100;
pub const PERPH_SUBTYPE_REG: u16 = 0x05;
pub const FG_BATT_SOC_PMI8998: u8 = 0x10;
pub const FG_BATT_INFO_PMI8998: u8 = 0x11;

pub const BATT_SOC_FG_ALG_STS: u16 = BATT_SOC_BASE + 0x06;
pub const BATT_SOC_FG_MONOTONIC_SOC: u16 = BATT_SOC_BASE + 0x09;
pub const BATT_SOC_FG_MONOTONIC_SOC_CP: u16 = BATT_SOC_BASE + 0x0A;
pub const BATT_SOC_INT_RT_STS: u16 = BATT_SOC_BASE + 0x10;
pub const BATT_SOC_EN_CTL: u16 = BATT_SOC_BASE + 0x46;
pub const SOC_READY_BIT: u8 = 1 << 1;
pub const MSOC_EMPTY_BIT: u8 = 1 << 5;
pub const FG_ALGORITHM_EN_BIT: u8 = 1 << 7;
/// `FULL_SOC_RAW`: the monotonic SOC register's full scale.
pub const FULL_SOC_RAW: u8 = 255;

pub const BATT_INFO_BATT_TEMP_STS: u16 = BATT_INFO_BASE + 0x06;
pub const BATT_INFO_SYS_BATT: u16 = BATT_INFO_BASE + 0x07;
pub const BATT_INFO_FG_STS: u16 = BATT_INFO_BASE + 0x09;
pub const BATT_INFO_INT_RT_STS: u16 = BATT_INFO_BASE + 0x10;
pub const BATT_INFO_BATT_TEMP_LSB: u16 = BATT_INFO_BASE + 0x50;
pub const BATT_INFO_BATT_TEMP_MSB: u16 = BATT_INFO_BASE + 0x51;
pub const BATT_INFO_VBATT_LSB: u16 = BATT_INFO_BASE + 0xA0;
pub const BATT_INFO_VBATT_MSB: u16 = BATT_INFO_BASE + 0xA1;
pub const BATT_INFO_IBATT_LSB: u16 = BATT_INFO_BASE + 0xA2;
pub const BATT_INFO_IBATT_MSB: u16 = BATT_INFO_BASE + 0xA3;
pub const BATT_TEMP_MSB_MASK: u8 = 0x07;
/// `BATT_MISSING_HW_BIT | BATT_MISSING_ALG_BIT | BATT_MISSING_CMP_BIT`.
pub const BATT_MISSING_MASK: u8 = 0x07;
pub const BT_MISS_BIT: u8 = 1 << 3;
/// `JEITA_TOO_HOT_STS_BIT` .. `JEITA_TOO_COLD_STS_BIT`, bits 7:4.
pub const JEITA_STS_MASK: u8 = 0xf0;
/// Scales: `BATT_VOLTAGE_NUMR/DENR` (122.070 uV a step), `BATT_CURRENT_NUMR/DENR` (488.281 uA a step, signed).
pub const BATT_VOLTAGE_NUMR: i64 = 122070;
pub const BATT_VOLTAGE_DENR: i64 = 1000;
pub const BATT_CURRENT_NUMR: i64 = 488281;
pub const BATT_CURRENT_DENR: i64 = 1000;

// ---------------------------------------------------------------- SMB2 charger (R11 smb-reg.h, Linux qcom_pmi8998_charger.c)
pub const CHGR_BASE: u16 = 0x1000;
pub const USBIN_BASE: u16 = 0x1300;
pub const MISC_BASE: u16 = 0x1600;
pub const PERPH_TYPE_OFFSET: u16 = 0x04;
pub const INT_RT_STS_OFFSET: u16 = 0x10;

pub const BATTERY_CHARGER_STATUS_1: u16 = CHGR_BASE + 0x06;
pub const BATTERY_CHARGER_STATUS_2: u16 = CHGR_BASE + 0x07;
pub const CHG_OPTION: u16 = CHGR_BASE + 0x08;
pub const BATTERY_CHARGER_STATUS_3: u16 = CHGR_BASE + 0x09;
pub const BATTERY_CHARGER_STATUS_4: u16 = CHGR_BASE + 0x0A;
pub const BATTERY_CHARGER_STATUS_5: u16 = CHGR_BASE + 0x0B;
pub const BATTERY_CHARGER_STATUS_6: u16 = CHGR_BASE + 0x0C;
pub const BATTERY_CHARGER_STATUS_7: u16 = CHGR_BASE + 0x0D;
pub const CHARGING_ENABLE_CMD: u16 = CHGR_BASE + 0x42;
pub const ALLOW_FAST_CHARGING_CMD: u16 = CHGR_BASE + 0x43;
pub const QNOVO_PT_ENABLE_CMD: u16 = CHGR_BASE + 0x44;
pub const CHGR_CFG1: u16 = CHGR_BASE + 0x50;
pub const CHGR_CFG2: u16 = CHGR_BASE + 0x51;
pub const CHARGER_ENABLE_CFG: u16 = CHGR_BASE + 0x52;
pub const CFG: u16 = CHGR_BASE + 0x53;
pub const PRE_CHARGE_CURRENT_CFG: u16 = CHGR_BASE + 0x60;
pub const FAST_CHARGE_CURRENT_CFG: u16 = CHGR_BASE + 0x61;
pub const CHARGE_CURRENT_TERMINATION_CFG: u16 = CHGR_BASE + 0x62;
pub const FLOAT_VOLTAGE_CFG: u16 = CHGR_BASE + 0x70;
pub const JEITA_EN_CFG: u16 = CHGR_BASE + 0x90;
pub const JEITA_FVCOMP_CFG: u16 = CHGR_BASE + 0x91;
pub const JEITA_CCCOMP_CFG: u16 = CHGR_BASE + 0x92;
pub const BATTERY_CHARGER_STATUS_MASK: u8 = 0x07;
pub const STEP_CHARGING_STATUS_SHIFT: u8 = 3;
pub const STEP_CHARGING_STATUS_MASK: u8 = 0x38;
pub const INPUT_CURRENT_LIMITED_BIT: u8 = 1 << 7;
pub const CHARGER_ERROR_STATUS_SFT_EXPIRE_BIT: u8 = 1 << 6;
pub const CHARGER_ERROR_STATUS_BAT_OV_BIT: u8 = 1 << 5;
pub const CHARGER_ERROR_STATUS_BAT_TERM_MISSING_BIT: u8 = 1 << 4;
pub const BAT_TEMP_STATUS_MASK: u8 = 0x0f;
/// `ENABLE_TRICKLE_BIT | ENABLE_PRE_CHARGING_BIT | ENABLE_FAST_CHARGING_BIT | ENABLE_FULLON_MODE_BIT`.
pub const ENABLE_CHARGING_STAGES_MASK: u8 = 0xf0;
pub const CHARGING_ENABLE_CMD_BIT: u8 = 1 << 0;
pub const CHG_EN_SRC_BIT: u8 = 1 << 7;
pub const CHG_EN_POLARITY_BIT: u8 = 1 << 6;
pub const VALID_INPUT_POWER_SOURCE_BIT: u8 = 1 << 7;
pub const DISABLE_CHARGING_BIT: u8 = 1 << 6;
pub const FORCE_ZERO_CHARGE_CURRENT_BIT: u8 = 1 << 5;
pub const CHARGING_ENABLE_BIT: u8 = 1 << 4;
pub const QNOVO_PT_ENABLE_CMD_BIT: u8 = 1 << 0;
pub const PRE_CHARGE_CURRENT_SETTING_MASK: u8 = 0x3f;
pub const JEITA_EN_HARDLIMIT_BIT: u8 = 1 << 4;
/// `JEITA_EN_HOT_SL_FCV_BIT | JEITA_EN_COLD_SL_FCV_BIT | JEITA_EN_HOT_SL_CCC_BIT | JEITA_EN_COLD_SL_CCC_BIT`.
pub const JEITA_EN_SOFT_MASK: u8 = 0x0f;
/// Current settings step 25 mA (`step_u = 25000` for fcc, usb_icl, icl_stat, jeita_cc_comp; Linux
/// `CURRENT_SCALE_FACTOR`); float voltage is 3487.5 mV plus 7.5 mV a step (`fv`).
pub const CURRENT_STEP_UA: u32 = 25000;
pub const FV_MIN_UV: u32 = 3487500;
pub const FV_STEP_UV: u32 = 7500;

pub const USBIN_INPUT_STATUS: u16 = USBIN_BASE + 0x06;
pub const APSD_STATUS: u16 = USBIN_BASE + 0x07;
pub const APSD_RESULT_STATUS: u16 = USBIN_BASE + 0x08;
pub const QC_CHANGE_STATUS: u16 = USBIN_BASE + 0x09;
pub const QC_PULSE_COUNT_STATUS: u16 = USBIN_BASE + 0x0A;
pub const TYPE_C_STATUS_1: u16 = USBIN_BASE + 0x0B;
pub const TYPE_C_STATUS_2: u16 = USBIN_BASE + 0x0C;
pub const TYPE_C_STATUS_3: u16 = USBIN_BASE + 0x0D;
pub const TYPE_C_STATUS_4: u16 = USBIN_BASE + 0x0E;
pub const TYPE_C_STATUS_5: u16 = USBIN_BASE + 0x0F;
pub const USBIN_CMD_IL: u16 = USBIN_BASE + 0x40;
pub const USBIN_ICL_OPTIONS: u16 = USBIN_BASE + 0x66;
pub const USBIN_CURRENT_LIMIT_CFG: u16 = USBIN_BASE + 0x70;
pub const USBIN_AICL_OPTIONS_CFG: u16 = USBIN_BASE + 0x80;
pub const APSD_DTC_STATUS_DONE_BIT: u8 = 1 << 0;
pub const QC_CHARGER_BIT: u8 = 1 << 1;
pub const APSD_RESULT_STATUS_MASK: u8 = 0x7f;
pub const QC_3P0_BIT: u8 = 1 << 6;
pub const QC_2P0_BIT: u8 = 1 << 5;
pub const FLOAT_CHARGER_BIT: u8 = 1 << 4;
pub const DCP_CHARGER_BIT: u8 = 1 << 3;
pub const CDP_CHARGER_BIT: u8 = 1 << 2;
pub const OCP_CHARGER_BIT: u8 = 1 << 1;
pub const SDP_CHARGER_BIT: u8 = 1 << 0;
pub const UFP_TYPEC_MASK: u8 = 0xe0;
pub const UFP_TYPEC_RDSTD_BIT: u8 = 1 << 7;
pub const UFP_TYPEC_RD1P5_BIT: u8 = 1 << 6;
pub const UFP_TYPEC_RD3P0_BIT: u8 = 1 << 5;
pub const TYPEC_VBUS_STATUS_BIT: u8 = 1 << 6;
pub const CC_ORIENTATION_BIT: u8 = 1 << 1;
pub const CC_ATTACHED_BIT: u8 = 1 << 0;
pub const USBIN_PLUGIN_RT_STS_BIT: u8 = 1 << 4;
pub const USBIN_SUSPEND_BIT: u8 = 1 << 0;
pub const CFG_USB3P0_SEL_BIT: u8 = 1 << 2;
pub const USB51_MODE_BIT: u8 = 1 << 1;
pub const USBIN_MODE_CHG_BIT: u8 = 1 << 0;

pub const REVISION1: u16 = MISC_BASE + 0x00;
pub const REVISION4: u16 = MISC_BASE + 0x03;
pub const TEMP_RANGE_STATUS: u16 = MISC_BASE + 0x06;
pub const ICL_STATUS: u16 = MISC_BASE + 0x07;
pub const ADAPTER_5V_ICL_STATUS: u16 = MISC_BASE + 0x08;
pub const ADAPTER_9V_ICL_STATUS: u16 = MISC_BASE + 0x09;
pub const AICL_STATUS: u16 = MISC_BASE + 0x0A;
pub const POWER_PATH_STATUS: u16 = MISC_BASE + 0x0B;
pub const WDOG_STATUS: u16 = MISC_BASE + 0x0C;
pub const SYSOK_REASON_STATUS: u16 = MISC_BASE + 0x0D;
pub const WD_CFG: u16 = MISC_BASE + 0x51;
pub const MISC_CFG: u16 = MISC_BASE + 0x52;
pub const SNARL_BARK_BITE_WD_CFG: u16 = MISC_BASE + 0x53;
pub const USBIN_SUSPEND_STS_BIT: u8 = 1 << 6;
pub const USE_USBIN_BIT: u8 = 1 << 4;
pub const USE_DCIN_BIT: u8 = 1 << 3;
pub const VALID_INPUT_POWER_SOURCE_STS_BIT: u8 = 1 << 0;
pub const AICL_DONE_BIT: u8 = 1 << 0;
pub const BARK_BITE_STATUS_BIT: u8 = 1 << 0;
pub const WDOG_TIMER_EN_ON_PLUGIN_BIT: u8 = 1 << 1;
pub const WDOG_TIMER_EN_BIT: u8 = 1 << 0;
pub const BARK_WDOG_INT_EN_BIT: u8 = 1 << 6;
pub const BITE_WDOG_INT_EN_BIT: u8 = 1 << 5;
pub const BITE_WDOG_DISABLE_CHARGING_CFG_BIT: u8 = 1 << 7;
pub const BARK_WDOG_TIMEOUT_MASK: u8 = 0x0c;
pub const BARK_WDOG_TIMEOUT_SHIFT: u8 = 2;
pub const BITE_WDOG_TIMEOUT_MASK: u8 = 0x03;
/// The one bite encoding a source names: 3 is 8 s (R11 qpnp-smb2.c `BITE_WDOG_TIMEOUT_8S`).
pub const BITE_WDOG_TIMEOUT_8S: u8 = 0x3;

/// Every register the crate reads, by the source and C expression that defines it: `smb` is R11 `smb-reg.h`,
/// `fg` is R11 `fg-reg.h` with the stock bases, `fg-gen3` is R11 `qpnp-fg-gen3.c` with the stock bases, `revid` is
/// R11 `qpnp-revid.c` at the stock REVID base. The host tests check that this is exactly the set [`crate::READS`]
/// covers, and `tools/check-sources.py` evaluates each expression in the pinned files.
pub const READ_NAMES: [(u16, &str, &str); 81] = [
    (0x0102, "revid", "revid_base + REVID_REVISION3"),
    (0x0103, "revid", "revid_base + REVID_REVISION4"),
    (0x0104, "revid", "revid_base + REVID_TYPE"),
    (0x0105, "revid", "revid_base + REVID_SUBTYPE"),
    (0x4005, "fg-gen3", "batt_soc_base + PERPH_SUBTYPE_REG"),
    (0x4006, "fg", "BATT_SOC_FG_ALG_STS"),
    (0x4009, "fg", "BATT_SOC_FG_MONOTONIC_SOC"),
    (0x400a, "fg", "BATT_SOC_FG_MONOTONIC_SOC_CP"),
    (0x4010, "fg", "BATT_SOC_INT_RT_STS"),
    (0x4046, "fg", "BATT_SOC_EN_CTL"),
    (0x4105, "fg-gen3", "batt_info_base + PERPH_SUBTYPE_REG"),
    (0x4106, "fg", "BATT_INFO_BATT_TEMP_STS"),
    (0x4107, "fg", "BATT_INFO_SYS_BATT"),
    (0x4109, "fg", "BATT_INFO_FG_STS"),
    (0x4110, "fg", "BATT_INFO_INT_RT_STS"),
    (0x4150, "fg", "BATT_INFO_BATT_TEMP_LSB"),
    (0x4151, "fg", "BATT_INFO_BATT_TEMP_MSB"),
    (0x41a0, "fg", "BATT_INFO_VBATT_LSB"),
    (0x41a1, "fg", "BATT_INFO_VBATT_MSB"),
    (0x41a2, "fg", "BATT_INFO_IBATT_LSB"),
    (0x41a3, "fg", "BATT_INFO_IBATT_MSB"),
    (0x1004, "smb", "CHGR_BASE + PERPH_TYPE_OFFSET"),
    (0x1005, "smb", "CHGR_BASE + PERPH_SUBTYPE_OFFSET"),
    (0x1006, "smb", "BATTERY_CHARGER_STATUS_1_REG"),
    (0x1007, "smb", "BATTERY_CHARGER_STATUS_2_REG"),
    (0x1008, "smb", "CHG_OPTION_REG"),
    (0x1009, "smb", "BATTERY_CHARGER_STATUS_3_REG"),
    (0x100a, "smb", "BATTERY_CHARGER_STATUS_4_REG"),
    (0x100b, "smb", "BATTERY_CHARGER_STATUS_5_REG"),
    (0x100c, "smb", "BATTERY_CHARGER_STATUS_6_REG"),
    (0x100d, "smb", "BATTERY_CHARGER_STATUS_7_REG"),
    (0x1010, "smb", "CHGR_BASE + INT_RT_STS_OFFSET"),
    (0x1042, "smb", "CHARGING_ENABLE_CMD_REG"),
    (0x1043, "smb", "ALLOW_FAST_CHARGING_CMD_REG"),
    (0x1044, "smb", "QNOVO_PT_ENABLE_CMD_REG"),
    (0x1050, "smb", "CHGR_CFG1_REG"),
    (0x1051, "smb", "CHGR_CFG2_REG"),
    (0x1052, "smb", "CHARGER_ENABLE_CFG_REG"),
    (0x1053, "smb", "CFG_REG"),
    (0x1060, "smb", "PRE_CHARGE_CURRENT_CFG_REG"),
    (0x1061, "smb", "FAST_CHARGE_CURRENT_CFG_REG"),
    (0x1062, "smb", "CHARGE_CURRENT_TERMINATION_CFG_REG"),
    (0x1070, "smb", "FLOAT_VOLTAGE_CFG_REG"),
    (0x1090, "smb", "JEITA_EN_CFG_REG"),
    (0x1091, "smb", "JEITA_FVCOMP_CFG_REG"),
    (0x1092, "smb", "JEITA_CCCOMP_CFG_REG"),
    (0x1304, "smb", "USBIN_BASE + PERPH_TYPE_OFFSET"),
    (0x1305, "smb", "USBIN_BASE + PERPH_SUBTYPE_OFFSET"),
    (0x1306, "smb", "USBIN_INPUT_STATUS_REG"),
    (0x1307, "smb", "APSD_STATUS_REG"),
    (0x1308, "smb", "APSD_RESULT_STATUS_REG"),
    (0x1309, "smb", "QC_CHANGE_STATUS_REG"),
    (0x130a, "smb", "QC_PULSE_COUNT_STATUS_REG"),
    (0x130b, "smb", "TYPE_C_STATUS_1_REG"),
    (0x130c, "smb", "TYPE_C_STATUS_2_REG"),
    (0x130d, "smb", "TYPE_C_STATUS_3_REG"),
    (0x130e, "smb", "TYPE_C_STATUS_4_REG"),
    (0x130f, "smb", "TYPE_C_STATUS_5_REG"),
    (0x1310, "smb", "USBIN_BASE + INT_RT_STS_OFFSET"),
    (0x1340, "smb", "USBIN_CMD_IL_REG"),
    (0x1366, "smb", "USBIN_ICL_OPTIONS_REG"),
    (0x1370, "smb", "USBIN_CURRENT_LIMIT_CFG_REG"),
    (0x1380, "smb", "USBIN_AICL_OPTIONS_CFG_REG"),
    (0x1600, "smb", "REVISION1_REG"),
    (0x1601, "smb", "REVISION2_REG"),
    (0x1602, "smb", "REVISION3_REG"),
    (0x1603, "smb", "REVISION4_REG"),
    (0x1604, "smb", "MISC_BASE + PERPH_TYPE_OFFSET"),
    (0x1605, "smb", "MISC_BASE + PERPH_SUBTYPE_OFFSET"),
    (0x1606, "smb", "TEMP_RANGE_STATUS_REG"),
    (0x1607, "smb", "ICL_STATUS_REG"),
    (0x1608, "smb", "ADAPTER_5V_ICL_STATUS_REG"),
    (0x1609, "smb", "ADAPTER_9V_ICL_STATUS_REG"),
    (0x160a, "smb", "AICL_STATUS_REG"),
    (0x160b, "smb", "POWER_PATH_STATUS_REG"),
    (0x160c, "smb", "WDOG_STATUS_REG"),
    (0x160d, "smb", "SYSOK_REASON_STATUS_REG"),
    (0x1610, "smb", "MISC_BASE + INT_RT_STS_OFFSET"),
    (0x1651, "smb", "WD_CFG_REG"),
    (0x1652, "smb", "MISC_CFG_REG"),
    (0x1653, "smb", "SNARL_BARK_BITE_WD_CFG_REG"),
];
