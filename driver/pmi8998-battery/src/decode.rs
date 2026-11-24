// SPDX-License-Identifier: GPL-2.0-only
//! Decoding a [`Sample`] the way the stock driver reads it (R11 `qpnp-fg-gen3.c`, `smb-lib.c`), with Linux v6.12
//! `qcom_pmi8998_charger.c` where it says more. Raw values stay available for the record; the console lines are the
//! `Display` impls at the end.
use crate::Sample;
use crate::regs::*;
use core::fmt;

/// PMI8998 identity from REVID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Revision {
    pub kind: u8,
    pub subtype: u8,
    /// REVISION4 and REVISION3: printed as `v{major}.{minor}` (R11 `build_pmic_string`).
    pub major: u8,
    pub minor: u8,
}
impl Revision {
    pub fn is_pmi8998(self) -> bool {
        self.kind == PMIC_TYPE_VALUE && self.subtype == PMI8998_SUBTYPE
    }
    /// v1.x swaps the gauge's voltage and current bytes (`PMI8998_V1_REV_WA`, set when REVISION4 < `PMI8998_V2P0_REV4`).
    pub fn swapped_bytes(self) -> bool {
        self.major < PMI8998_V2P0_REV4
    }
}

/// The fuel gauge's readings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gauge {
    pub soc_subtype: u8,
    pub info_subtype: u8,
    /// `BATT_SOC_FG_MONOTONIC_SOC` and its shadow copy; the stock driver trusts them only when equal.
    pub msoc_raw: u8,
    pub msoc_copy: u8,
    pub alg_sts: u8,
    pub soc_rt_sts: u8,
    pub en_ctl: u8,
    pub temp_sts: u8,
    pub sys_batt: u8,
    pub fg_sts: u8,
    pub info_rt_sts: u8,
    /// 11-bit temperature in quarter kelvin.
    pub temp_raw: u16,
    pub vbatt_raw: u16,
    pub ibatt_raw: u16,
}
impl Gauge {
    pub fn subtypes_ok(&self) -> bool {
        self.soc_subtype == FG_BATT_SOC_PMI8998 && self.info_subtype == FG_BATT_INFO_PMI8998
    }
    pub fn shadow_ok(&self) -> bool {
        self.msoc_raw == self.msoc_copy
    }
    pub fn soc_ready(&self) -> bool {
        self.soc_rt_sts & SOC_READY_BIT != 0
    }
    pub fn empty(&self) -> bool {
        self.soc_rt_sts & MSOC_EMPTY_BIT != 0
    }
    pub fn algorithm_enabled(&self) -> bool {
        self.en_ctl & FG_ALGORITHM_EN_BIT != 0
    }
    /// Battery missing as the gauge sees it: any of the three `SYS_BATT` missing bits or the `BT_MISS` status.
    pub fn missing(&self) -> bool {
        self.sys_batt & BATT_MISSING_MASK != 0 || self.info_rt_sts & BT_MISS_BIT != 0
    }
    /// Percent as `fg_get_msoc`: 0 and 255 are the ends, 1..254 scale to 1..99, rounding to nearest.
    pub fn percent(&self) -> u8 {
        match self.msoc_raw {
            FULL_SOC_RAW => 100,
            0 => 0,
            raw => (((raw as u32 - 1) * 98 + 253 / 2) / 253 + 1) as u8,
        }
    }
    /// Microvolts, as `fg_get_battery_voltage` (122.070 uV a step, truncated).
    pub fn microvolts(&self) -> u32 {
        (self.vbatt_raw as i64 * BATT_VOLTAGE_NUMR / BATT_VOLTAGE_DENR) as u32
    }
    /// Microamps as `fg_get_battery_current`: signed, positive out of the battery (discharging) and negative into it.
    pub fn microamps(&self) -> i32 {
        (self.ibatt_raw as i16 as i64 * BATT_CURRENT_NUMR / BATT_CURRENT_DENR) as i32
    }
    /// Tenths of a degree Celsius at the register's quarter-kelvin resolution. `fg_get_battery_temp` rounds to whole
    /// kelvin first and subtracts 273; this keeps the quarters, so it is within 0.5 degrees of the driver's value.
    pub fn decicelsius(&self) -> i32 {
        (self.temp_raw as i32 * 5 + 1) / 2 - 2730
    }
}

/// What the charger detected on USB (R11 `smblib_apsd_results`, `smblib_get_apsd_result`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// Detection has not finished (`APSD_DTC_STATUS_DONE_BIT` clear).
    Pending,
    Unknown,
    Sdp,
    Cdp,
    Dcp,
    Ocp,
    Float,
    Hvdcp2,
    Hvdcp3,
}
impl Source {
    fn decode(apsd_status: u8, apsd_result: u8) -> Self {
        if apsd_status & APSD_DTC_STATUS_DONE_BIT == 0 {
            return Self::Pending;
        }
        // R11 compares the masked result with each row's bits for equality.
        let found = match apsd_result & APSD_RESULT_STATUS_MASK {
            SDP_CHARGER_BIT => Self::Sdp,
            CDP_CHARGER_BIT => Self::Cdp,
            DCP_CHARGER_BIT => Self::Dcp,
            OCP_CHARGER_BIT => Self::Ocp,
            FLOAT_CHARGER_BIT => Self::Float,
            x if x == DCP_CHARGER_BIT | QC_2P0_BIT => Self::Hvdcp2,
            x if x == DCP_CHARGER_BIT | QC_3P0_BIT => Self::Hvdcp3,
            _ => Self::Unknown,
        };
        if apsd_status & QC_CHARGER_BIT != 0 && found != Self::Hvdcp3 { Self::Hvdcp2 } else { found }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Unknown => "unknown",
            Self::Sdp => "SDP",
            Self::Cdp => "CDP",
            Self::Dcp => "DCP",
            Self::Ocp => "OCP",
            Self::Float => "FLOAT",
            Self::Hvdcp2 => "HVDCP2",
            Self::Hvdcp3 => "HVDCP3",
        }
    }
}

/// The current a Type-C source advertises (R11 `smblib_get_prop_ufp_mode`, an exact compare of `TYPE_C_STATUS_1`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Advertised {
    None,
    Default,
    Medium,
    High,
}
impl Advertised {
    fn decode(status_1: u8) -> Self {
        match status_1 {
            UFP_TYPEC_RDSTD_BIT => Self::Default,
            UFP_TYPEC_RD1P5_BIT => Self::Medium,
            UFP_TYPEC_RD3P0_BIT => Self::High,
            _ => Self::None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Default => "default",
            Self::Medium => "1.5A",
            Self::High => "3.0A",
        }
    }
}

/// `BATTERY_CHARGER_STATUS_1` bits 2:0.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Trickle,
    Pre,
    Fast,
    FullOn,
    Taper,
    Terminate,
    Inhibit,
    Disabled,
}
impl Phase {
    fn decode(status_1: u8) -> Self {
        [Self::Trickle, Self::Pre, Self::Fast, Self::FullOn, Self::Taper, Self::Terminate, Self::Inhibit, Self::Disabled]
            [(status_1 & BATTERY_CHARGER_STATUS_MASK) as usize]
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Trickle => "trickle",
            Self::Pre => "pre",
            Self::Fast => "fast",
            Self::FullOn => "full-on",
            Self::Taper => "taper",
            Self::Terminate => "terminate",
            Self::Inhibit => "inhibit",
            Self::Disabled => "disabled",
        }
    }
}

/// Battery status as the stock driver reports it (R11 `smblib_get_prop_batt_status`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Charging,
    Discharging,
    Full,
    NotCharging,
}
impl State {
    pub fn name(self) -> &'static str {
        match self {
            Self::Charging => "charging",
            Self::Discharging => "discharging",
            Self::Full => "full",
            Self::NotCharging => "not-charging",
        }
    }
}

/// The input current limit's mode (`USBIN_ICL_OPTIONS`): with `USBIN_MODE_CHG_BIT` the limit register applies
/// (R11 `smblib_set_icl_current` sets it to override); without it, the USB 2.0/3.0 modes of `set_sdp_current`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IclMode {
    Register,
    Usb2_100,
    Usb3_150,
    Usb2_500,
    Usb3_900,
}
impl IclMode {
    fn decode(options: u8) -> Self {
        if options & USBIN_MODE_CHG_BIT != 0 {
            return Self::Register;
        }
        match (options & CFG_USB3P0_SEL_BIT != 0, options & USB51_MODE_BIT != 0) {
            (false, false) => Self::Usb2_100,
            (true, false) => Self::Usb3_150,
            (false, true) => Self::Usb2_500,
            (true, true) => Self::Usb3_900,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Register => "cfg",
            Self::Usb2_100 => "usb2-100",
            Self::Usb3_150 => "usb3-150",
            Self::Usb2_500 => "usb2-500",
            Self::Usb3_900 => "usb3-900",
        }
    }
}

/// The charger's readings and inherited settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Charger {
    pub status: [u8; 8],
    pub chgr_rt_sts: u8,
    pub enable_cmd: u8,
    pub qnovo_cmd: u8,
    pub cfg2: u8,
    pub pre_raw: u8,
    pub fcc_raw: u8,
    pub term_raw: u8,
    pub fv_raw: u8,
    pub jeita_en: u8,
    pub jeita_fvcomp: u8,
    pub jeita_cccomp: u8,
    pub apsd_status: u8,
    pub apsd_result: u8,
    pub typec_1: u8,
    pub typec_4: u8,
    pub usbin_rt_sts: u8,
    pub cmd_il: u8,
    pub icl_options: u8,
    pub icl_cfg_raw: u8,
    pub aicl_options: u8,
    pub temp_range: u8,
    pub icl_status_raw: u8,
    pub aicl_status: u8,
    pub power_path: u8,
    pub wdog_status: u8,
    pub misc_rt_sts: u8,
    pub wd_cfg: u8,
    pub wd_timeouts: u8,
}
impl Charger {
    pub fn phase(&self) -> Phase {
        Phase::decode(self.status[0])
    }
    pub fn step(&self) -> u8 {
        (self.status[0] & STEP_CHARGING_STATUS_MASK) >> STEP_CHARGING_STATUS_SHIFT
    }
    /// VBUS seen (R11 `smblib_get_prop_usb_present`).
    pub fn usb_present(&self) -> bool {
        self.usb_rt_plugin()
    }
    fn usb_rt_plugin(&self) -> bool {
        self.usbin_rt_sts & USBIN_PLUGIN_RT_STS_BIT != 0
    }
    /// USB is a valid source in use (R11 `smblib_get_prop_usb_online`, Linux `smb2_get_prop_usb_online`).
    pub fn usb_online(&self) -> bool {
        self.power_path & USE_USBIN_BIT != 0 && self.power_path & VALID_INPUT_POWER_SOURCE_STS_BIT != 0
    }
    pub fn dc_online(&self) -> bool {
        self.power_path & USE_DCIN_BIT != 0 && self.power_path & VALID_INPUT_POWER_SOURCE_STS_BIT != 0
    }
    pub fn source(&self) -> Source {
        Source::decode(self.apsd_status, self.apsd_result)
    }
    pub fn advertised(&self) -> Advertised {
        Advertised::decode(self.typec_1)
    }
    pub fn attached(&self) -> bool {
        self.typec_4 & CC_ATTACHED_BIT != 0
    }
    pub fn flipped(&self) -> bool {
        self.typec_4 & CC_ORIENTATION_BIT != 0
    }
    pub fn state(&self) -> State {
        let phase = self.phase();
        if !self.usb_online() && !self.dc_online() {
            return if matches!(phase, Phase::Terminate | Phase::Inhibit) { State::Full } else { State::Discharging };
        }
        let state = match phase {
            Phase::Trickle | Phase::Pre | Phase::Fast | Phase::FullOn | Phase::Taper => State::Charging,
            Phase::Terminate | Phase::Inhibit => State::Full,
            Phase::Disabled => State::NotCharging,
        };
        // Charging with every stage disabled is not charging, unless Qnovo pulse charging is on.
        if state == State::Charging
            && self.qnovo_cmd & QNOVO_PT_ENABLE_CMD_BIT == 0
            && self.status[7] & ENABLE_CHARGING_STAGES_MASK == 0
        {
            return State::NotCharging;
        }
        state
    }
    pub fn usb_suspended(&self) -> bool {
        self.cmd_il & USBIN_SUSPEND_BIT != 0 || self.power_path & USBIN_SUSPEND_STS_BIT != 0
    }
    pub fn icl_mode(&self) -> IclMode {
        IclMode::decode(self.icl_options)
    }
    pub fn icl_cfg_ma(&self) -> u32 {
        self.icl_cfg_raw as u32 * CURRENT_STEP_UA / 1000
    }
    /// The input limit in force (`ICL_STATUS`, Linux `smb2_get_current_limit`).
    pub fn icl_now_ma(&self) -> u32 {
        self.icl_status_raw as u32 * CURRENT_STEP_UA / 1000
    }
    pub fn fcc_ma(&self) -> u32 {
        self.fcc_raw as u32 * CURRENT_STEP_UA / 1000
    }
    pub fn pre_ma(&self) -> u32 {
        (self.pre_raw & PRE_CHARGE_CURRENT_SETTING_MASK) as u32 * CURRENT_STEP_UA / 1000
    }
    pub fn fv_microvolts(&self) -> u32 {
        FV_MIN_UV + self.fv_raw as u32 * FV_STEP_UV
    }
    /// Software command bit only; CHGR_CFG2 may select pin control. See charge_path_line for hardware status.
    pub fn enable_command_set(&self) -> bool {
        self.enable_cmd & CHARGING_ENABLE_CMD_BIT != 0
    }
    pub fn jeita_hard(&self) -> bool {
        self.jeita_en & JEITA_EN_HARDLIMIT_BIT != 0
    }
    pub fn jeita_soft(&self) -> u8 {
        self.jeita_en & JEITA_EN_SOFT_MASK
    }
    pub fn jeita_cc_comp_ma(&self) -> u32 {
        self.jeita_cccomp as u32 * CURRENT_STEP_UA / 1000
    }
    /// `BATTERY_CHARGER_STATUS_2`: safety timer expired, battery over-voltage, battery terminal missing.
    pub fn errors(&self) -> u8 {
        self.status[1]
            & (CHARGER_ERROR_STATUS_SFT_EXPIRE_BIT | CHARGER_ERROR_STATUS_BAT_OV_BIT | CHARGER_ERROR_STATUS_BAT_TERM_MISSING_BIT)
    }
    /// `BATTERY_CHARGER_STATUS_2` bits 3:0: hot soft, cold soft, too hot, too cold.
    pub fn battery_temp_status(&self) -> u8 {
        self.status[1] & BAT_TEMP_STATUS_MASK
    }
    pub fn input_limited(&self) -> bool {
        self.status[1] & INPUT_CURRENT_LIMITED_BIT != 0
    }
    /// The watchdog timer runs always or from plug-in.
    pub fn watchdog_enabled(&self) -> bool {
        self.wd_cfg & (WDOG_TIMER_EN_BIT | WDOG_TIMER_EN_ON_PLUGIN_BIT) != 0
    }
    /// Bark timeout in seconds: 16 s shifted by the field (R11 `qpnp-smb2.c` writes `ilog2(bark / 16)`).
    pub fn bark_seconds(&self) -> u32 {
        16 << ((self.wd_timeouts & BARK_WDOG_TIMEOUT_MASK) >> BARK_WDOG_TIMEOUT_SHIFT)
    }
    pub fn bite_field(&self) -> u8 {
        self.wd_timeouts & BITE_WDOG_TIMEOUT_MASK
    }
    pub fn bite_stops_charging(&self) -> bool {
        self.wd_timeouts & BITE_WDOG_DISABLE_CHARGING_CFG_BIT != 0
    }
}

/// Everything one sample says.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Summary {
    pub revision: Revision,
    pub gauge: Gauge,
    pub charger: Charger,
}

/// A reason not to trust a sample. The check passes only when there are none.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    NotPmi8998,
    GaugeSubtype,
    ShadowMismatch,
    SocNotReady,
    Voltage,
    Temperature,
}
impl Problem {
    pub fn name(self) -> &'static str {
        match self {
            Self::NotPmi8998 => "REVID is not PMI8998",
            Self::GaugeSubtype => "gauge subtypes are not 10/11",
            Self::ShadowMismatch => "SOC and its shadow differ",
            Self::SocNotReady => "SOC not ready",
            Self::Voltage => "voltage outside 3000-4500 mV",
            Self::Temperature => "temperature outside -20..70 C",
        }
    }
}

impl Summary {
    pub fn decode(s: &Sample) -> Self {
        let revision = Revision {
            kind: s.byte(REVID_TYPE),
            subtype: s.byte(REVID_SUBTYPE),
            major: s.byte(REVID_REVISION4),
            minor: s.byte(REVID_REVISION3),
        };
        let word = |lsb: u16, msb: u16| {
            if revision.swapped_bytes() {
                (s.byte(lsb) as u16) << 8 | s.byte(msb) as u16
            } else {
                (s.byte(msb) as u16) << 8 | s.byte(lsb) as u16
            }
        };
        let gauge = Gauge {
            soc_subtype: s.byte(BATT_SOC_BASE + PERPH_SUBTYPE_REG),
            info_subtype: s.byte(BATT_INFO_BASE + PERPH_SUBTYPE_REG),
            msoc_raw: s.byte(BATT_SOC_FG_MONOTONIC_SOC),
            msoc_copy: s.byte(BATT_SOC_FG_MONOTONIC_SOC_CP),
            alg_sts: s.byte(BATT_SOC_FG_ALG_STS),
            soc_rt_sts: s.byte(BATT_SOC_INT_RT_STS),
            en_ctl: s.byte(BATT_SOC_EN_CTL),
            temp_sts: s.byte(BATT_INFO_BATT_TEMP_STS),
            sys_batt: s.byte(BATT_INFO_SYS_BATT),
            fg_sts: s.byte(BATT_INFO_FG_STS),
            info_rt_sts: s.byte(BATT_INFO_INT_RT_STS),
            // The temperature is never swapped (fg_get_battery_temp has no v1 case).
            temp_raw: ((s.byte(BATT_INFO_BATT_TEMP_MSB) & BATT_TEMP_MSB_MASK) as u16) << 8 | s.byte(BATT_INFO_BATT_TEMP_LSB) as u16,
            vbatt_raw: word(BATT_INFO_VBATT_LSB, BATT_INFO_VBATT_MSB),
            ibatt_raw: word(BATT_INFO_IBATT_LSB, BATT_INFO_IBATT_MSB),
        };
        let mut status = [0u8; 8];
        for (i, byte) in status.iter_mut().enumerate() {
            *byte = s.byte(BATTERY_CHARGER_STATUS_1 + i as u16);
        }
        let charger = Charger {
            status,
            chgr_rt_sts: s.byte(CHGR_BASE + INT_RT_STS_OFFSET),
            enable_cmd: s.byte(CHARGING_ENABLE_CMD),
            qnovo_cmd: s.byte(QNOVO_PT_ENABLE_CMD),
            cfg2: s.byte(CHGR_CFG2),
            pre_raw: s.byte(PRE_CHARGE_CURRENT_CFG),
            fcc_raw: s.byte(FAST_CHARGE_CURRENT_CFG),
            term_raw: s.byte(CHARGE_CURRENT_TERMINATION_CFG),
            fv_raw: s.byte(FLOAT_VOLTAGE_CFG),
            jeita_en: s.byte(JEITA_EN_CFG),
            jeita_fvcomp: s.byte(JEITA_FVCOMP_CFG),
            jeita_cccomp: s.byte(JEITA_CCCOMP_CFG),
            apsd_status: s.byte(APSD_STATUS),
            apsd_result: s.byte(APSD_RESULT_STATUS),
            typec_1: s.byte(TYPE_C_STATUS_1),
            typec_4: s.byte(TYPE_C_STATUS_4),
            usbin_rt_sts: s.byte(USBIN_BASE + INT_RT_STS_OFFSET),
            cmd_il: s.byte(USBIN_CMD_IL),
            icl_options: s.byte(USBIN_ICL_OPTIONS),
            icl_cfg_raw: s.byte(USBIN_CURRENT_LIMIT_CFG),
            aicl_options: s.byte(USBIN_AICL_OPTIONS_CFG),
            temp_range: s.byte(TEMP_RANGE_STATUS),
            icl_status_raw: s.byte(ICL_STATUS),
            aicl_status: s.byte(AICL_STATUS),
            power_path: s.byte(POWER_PATH_STATUS),
            wdog_status: s.byte(WDOG_STATUS),
            misc_rt_sts: s.byte(MISC_BASE + INT_RT_STS_OFFSET),
            wd_cfg: s.byte(WD_CFG),
            wd_timeouts: s.byte(SNARL_BARK_BITE_WD_CFG),
        };
        Self { revision, gauge, charger }
    }

    /// The first reason not to trust this sample, if any.
    pub fn problem(&self) -> Option<Problem> {
        let mv = self.gauge.microvolts() / 1000;
        let dc = self.gauge.decicelsius();
        if !self.revision.is_pmi8998() {
            Some(Problem::NotPmi8998)
        } else if !self.gauge.subtypes_ok() {
            Some(Problem::GaugeSubtype)
        } else if !self.gauge.shadow_ok() {
            Some(Problem::ShadowMismatch)
        } else if !self.gauge.soc_ready() {
            Some(Problem::SocNotReady)
        } else if !(3000..=4500).contains(&mv) {
            Some(Problem::Voltage)
        } else if !(-200..=700).contains(&dc) {
            Some(Problem::Temperature)
        } else {
            None
        }
    }

    pub fn pmic_line(&self) -> impl fmt::Display + '_ {
        Line(self, Kind::Pmic)
    }
    pub fn gauge_line(&self) -> impl fmt::Display + '_ {
        Line(self, Kind::Gauge)
    }
    pub fn usb_line(&self) -> impl fmt::Display + '_ {
        Line(self, Kind::Usb)
    }
    pub fn charger_line(&self) -> impl fmt::Display + '_ {
        Line(self, Kind::Charger)
    }
    /// Charge enable command vs actual hardware status, and the current cap after thermal compensation.
    pub fn charge_path_line(&self) -> impl fmt::Display + '_ {
        Line(self, Kind::ChargePath)
    }
    /// The one-line result: percent, voltage, current, temperature, USB, state.
    pub fn brief(&self) -> impl fmt::Display + '_ {
        Line(self, Kind::Brief)
    }
}

/// Signed milliamps and the direction: `in` charges the battery, `out` drains it.
struct Milliamps(i32);
impl fmt::Display for Milliamps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ma = self.0 / 1000;
        let way = if ma < 0 { "in" } else if ma > 0 { "out" } else { "none" };
        write!(f, "{ma}mA({way})")
    }
}
/// Tenths of a degree as `-1.5C`.
struct Celsius(i32);
impl fmt::Display for Celsius {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        write!(f, "{sign}{}.{}C", self.0.unsigned_abs() / 10, self.0.unsigned_abs() % 10)
    }
}
/// Microvolts as millivolts with one decimal.
struct Millivolts(u32);
impl fmt::Display for Millivolts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}mV", self.0 / 1000, self.0 % 1000 / 100)
    }
}

enum Kind {
    Pmic,
    Gauge,
    Usb,
    Charger,
    ChargePath,
    Brief,
}
struct Line<'a>(&'a Summary, Kind);
impl fmt::Display for Line<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (r, g, c) = (&self.0.revision, &self.0.gauge, &self.0.charger);
        match self.1 {
            Kind::Pmic => write!(
                f,
                "pmic type={:02x} subtype={:02x} v{}.{} {} fg={:02x}/{:02x}",
                r.kind,
                r.subtype,
                r.major,
                r.minor,
                if r.is_pmi8998() { "PMI8998" } else { "unexpected" },
                g.soc_subtype,
                g.info_subtype
            ),
            Kind::Gauge => write!(
                f,
                "gauge soc={}% raw={:02x}/{:02x} ready={} empty={} alg={} vbat={}mV ibat={} temp={} missing={} \
                 jeita={:x} sts={:02x}/{:02x}/{:02x}",
                g.percent(),
                g.msoc_raw,
                g.msoc_copy,
                g.soc_ready() as u8,
                g.empty() as u8,
                g.algorithm_enabled() as u8,
                g.microvolts() / 1000,
                Milliamps(g.microamps()),
                Celsius(g.decicelsius()),
                g.missing() as u8,
                (g.temp_sts & JEITA_STS_MASK) >> 4,
                g.alg_sts,
                g.fg_sts,
                g.info_rt_sts
            ),
            Kind::Usb => write!(
                f,
                "usb present={} online={} source={} typec={} attached={} flip={} icl={}mA({}) now={}mA suspended={} \
                 limited={} aicl={:02x}",
                c.usb_present() as u8,
                c.usb_online() as u8,
                c.source().name(),
                c.advertised().name(),
                c.attached() as u8,
                c.flipped() as u8,
                c.icl_cfg_ma(),
                c.icl_mode().name(),
                c.icl_now_ma(),
                c.usb_suspended() as u8,
                c.input_limited() as u8,
                c.aicl_status
            ),
            Kind::Charger => write!(
                f,
                "charger state={} phase={} step={} cmd={} fcc={}mA pre={}mA fv={} jeita=hard:{} soft:{:x} cc-{}mA \
                 temp={:x} err={:02x} wd={} bark={}s bite={:x} stop={} wd-sts={}",
                c.state().name(),
                c.phase().name(),
                c.step(),
                c.enable_command_set() as u8,
                c.fcc_ma(),
                c.pre_ma(),
                Millivolts(c.fv_microvolts()),
                c.jeita_hard() as u8,
                c.jeita_soft(),
                c.jeita_cc_comp_ma(),
                c.battery_temp_status(),
                c.errors(),
                c.watchdog_enabled() as u8,
                c.bark_seconds(),
                c.bite_field(),
                c.bite_stops_charging() as u8,
                (c.wdog_status & BARK_BITE_STATUS_BIT) as u8
            ),
            Kind::ChargePath => {
                // R11 qpnp-smb2.c configures CHGR_CFG2 bits 7:6 = 0 for software control, active high.
                // STATUS_4 is post-JEITA FCC; STATUS_5 (not the command) reports the internal charge path.
                let post = c.status[(BATTERY_CHARGER_STATUS_4 - BATTERY_CHARGER_STATUS_1) as usize];
                let path = c.status[(BATTERY_CHARGER_STATUS_5 - BATTERY_CHARGER_STATUS_1) as usize];
                write!(f, "charge-path cmd={} src-bit={} polarity-bit={} valid-input={} disabled={} force-zero={} enabled={} post-jeita-raw={:02x}",
                    c.enable_command_set() as u8, (c.cfg2 & CHG_EN_SRC_BIT != 0) as u8, (c.cfg2 & CHG_EN_POLARITY_BIT != 0) as u8,
                    (path & VALID_INPUT_POWER_SOURCE_BIT != 0) as u8, (path & DISABLE_CHARGING_BIT != 0) as u8,
                    (path & FORCE_ZERO_CHARGE_CURRENT_BIT != 0) as u8, (path & CHARGING_ENABLE_BIT != 0) as u8,
                    post)
            }
            Kind::Brief => write!(
                f,
                "soc={}% vbat={}mV ibat={} temp={} usb={} state={}",
                g.percent(),
                g.microvolts() / 1000,
                Milliamps(g.microamps()),
                Celsius(g.decicelsius()),
                c.usb_online() as u8,
                c.state().name()
            ),
        }
    }
}

/// One read's address and bytes as `1006:0a 00 ..`, for the raw record lines.
pub struct Raw<'a>(pub &'a Sample, pub core::ops::Range<usize>);
impl fmt::Display for Raw<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (n, index) in self.1.clone().enumerate() {
            let (read, bytes) = self.0.read(index);
            write!(f, "{}{:04x}:", if n == 0 { "" } else { " " }, read.address)?;
            for (i, b) in bytes.iter().enumerate() {
                write!(f, "{}{b:02x}", if i == 0 { "" } else { "." })?;
            }
        }
        Ok(())
    }
}
