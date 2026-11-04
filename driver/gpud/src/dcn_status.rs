// SPDX-License-Identifier: MIT
//! Read-only DCN301/DMUB readiness evidence. No register/AUX writes, polling
//! mailboxes or reconstruction of a lost display mode are performed here.
//!
//! Register/field definitions: Linux 7.3-rc7 commit 24a19b953e2a,
//! include/asic_reg/dcn/dcn_3_0_1_{offset,sh_mask}.h. Read semantics follow
//! dmub_dcn20.c diagnostics/is_hw_init/get_fw_boot_status, optc1_read_otg_state,
//! optc1_get_vblank_counter, link_enc2_read_state and dcn301_panel_cntl.c.
use anyhow::Context;
use gpud_platform::{Mmio, discovery::Ip};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
struct Register {
    label: &'static str,
    linux: &'static str,
    dword: u32,
}

#[rustfmt::skip]
const DMUB: &[Register] = &[
    Register { label: "support", linux: "mmCC_DC_PIPE_DIS", dword: 0x00ca },
    Register { label: "control", linux: "mmDMCUB_CNTL", dword: 0x01f6 },
    Register { label: "secure_control", linux: "mmDMCUB_SEC_CNTL", dword: 0x01ce },
    Register { label: "boot", linux: "mmDMCUB_SCRATCH0", dword: 0x01e3 },
    Register { label: "timer", linux: "mmDMCUB_TIMER_CURRENT", dword: 0x01fd },
    Register { label: "fetch_fault", linux: "mmDMCUB_INST_FETCH_FAULT_ADDR", dword: 0x01cc },
    Register { label: "write_fault", linux: "mmDMCUB_DATA_WRITE_FAULT_ADDR", dword: 0x01cd },
    Register { label: "undefined_fault", linux: "mmDMCUB_UNDEFINED_ADDRESS_FAULT_ADDR", dword: 0x01fa },
];
#[rustfmt::skip]
const DMUB_WINDOWS: &[Register] = &[
    Register { label: "cw0_base", linux: "mmDMCUB_REGION3_CW0_BASE_ADDRESS", dword: 0x01a5 },
    Register { label: "cw0_top", linux: "mmDMCUB_REGION3_CW0_TOP_ADDRESS", dword: 0x01ad },
    Register { label: "cw0_offset", linux: "mmDMCUB_REGION3_CW0_OFFSET", dword: 0x01b5 },
    Register { label: "cw0_offset_hi", linux: "mmDMCUB_REGION3_CW0_OFFSET_HIGH", dword: 0x01b6 },
    Register { label: "cw4_base", linux: "mmDMCUB_REGION3_CW4_BASE_ADDRESS", dword: 0x01a9 },
    Register { label: "cw4_top", linux: "mmDMCUB_REGION3_CW4_TOP_ADDRESS", dword: 0x01b1 },
    Register { label: "cw4_offset", linux: "mmDMCUB_REGION3_CW4_OFFSET", dword: 0x01bd },
    Register { label: "cw4_offset_hi", linux: "mmDMCUB_REGION3_CW4_OFFSET_HIGH", dword: 0x01be },
    Register { label: "cw6_base", linux: "mmDMCUB_REGION3_CW6_BASE_ADDRESS", dword: 0x01ab },
    Register { label: "cw6_top", linux: "mmDMCUB_REGION3_CW6_TOP_ADDRESS", dword: 0x01b3 },
    Register { label: "cw6_offset", linux: "mmDMCUB_REGION3_CW6_OFFSET", dword: 0x01c1 },
    Register { label: "cw6_offset_hi", linux: "mmDMCUB_REGION3_CW6_OFFSET_HIGH", dword: 0x01c2 },
];
#[rustfmt::skip]
const DMUB_MAILBOX: &[Register] = &[
    Register { label: "inbox1_base", linux: "mmDMCUB_INBOX1_BASE_ADDRESS", dword: 0x01d4 },
    Register { label: "inbox1_size", linux: "mmDMCUB_INBOX1_SIZE", dword: 0x01d5 },
    Register { label: "inbox1_rptr", linux: "mmDMCUB_INBOX1_RPTR", dword: 0x01d7 },
    Register { label: "inbox1_wptr", linux: "mmDMCUB_INBOX1_WPTR", dword: 0x01d6 },
    Register { label: "outbox1_base", linux: "mmDMCUB_OUTBOX1_BASE_ADDRESS", dword: 0x01dc },
    Register { label: "outbox1_size", linux: "mmDMCUB_OUTBOX1_SIZE", dword: 0x01dd },
    Register { label: "outbox1_rptr", linux: "mmDMCUB_OUTBOX1_RPTR", dword: 0x01df },
    Register { label: "outbox1_wptr", linux: "mmDMCUB_OUTBOX1_WPTR", dword: 0x01de },
];
#[rustfmt::skip]
const DMUB_SCRATCH: &[Register] = &[
    Register { label: "scratch0", linux: "mmDMCUB_SCRATCH0", dword: 0x01e3 },
    Register { label: "scratch1", linux: "mmDMCUB_SCRATCH1", dword: 0x01e4 },
    Register { label: "scratch2", linux: "mmDMCUB_SCRATCH2", dword: 0x01e5 },
    Register { label: "scratch3", linux: "mmDMCUB_SCRATCH3", dword: 0x01e6 },
    Register { label: "scratch4", linux: "mmDMCUB_SCRATCH4", dword: 0x01e7 },
    Register { label: "scratch5", linux: "mmDMCUB_SCRATCH5", dword: 0x01e8 },
    Register { label: "scratch6", linux: "mmDMCUB_SCRATCH6", dword: 0x01e9 },
    Register { label: "scratch7", linux: "mmDMCUB_SCRATCH7", dword: 0x01ea },
    Register { label: "scratch8", linux: "mmDMCUB_SCRATCH8", dword: 0x01eb },
    Register { label: "scratch9", linux: "mmDMCUB_SCRATCH9", dword: 0x01ec },
    Register { label: "scratch10", linux: "mmDMCUB_SCRATCH10", dword: 0x01ed },
    Register { label: "scratch11", linux: "mmDMCUB_SCRATCH11", dword: 0x01ee },
    Register { label: "scratch12", linux: "mmDMCUB_SCRATCH12", dword: 0x01ef },
    Register { label: "scratch13", linux: "mmDMCUB_SCRATCH13", dword: 0x01f0 },
    Register { label: "scratch14", linux: "mmDMCUB_SCRATCH14", dword: 0x01f1 },
    Register { label: "scratch15", linux: "mmDMCUB_SCRATCH15", dword: 0x01f2 },
];
#[rustfmt::skip]
const OTG0: &[Register] = &[
    Register { label: "control", linux: "mmOTG0_OTG_CONTROL", dword: 0x1b41 },
    Register { label: "h_total", linux: "mmOTG0_OTG_H_TOTAL", dword: 0x1b2a },
    Register { label: "v_total", linux: "mmOTG0_OTG_V_TOTAL", dword: 0x1b2f },
    Register { label: "h_blank", linux: "mmOTG0_OTG_H_BLANK_START_END", dword: 0x1b2b },
    Register { label: "v_blank", linux: "mmOTG0_OTG_V_BLANK_START_END", dword: 0x1b36 },
    Register { label: "position", linux: "mmOTG0_OTG_STATUS_POSITION", dword: 0x1b4a },
    Register { label: "frame", linux: "mmOTG0_OTG_STATUS_FRAME_COUNT", dword: 0x1b4c },
    Register { label: "clock", linux: "mmOTG0_OTG_CLOCK_CONTROL", dword: 0x1b86 },
];
#[rustfmt::skip]
const OTG1: &[Register] = &[
    Register { label: "control", linux: "mmOTG1_OTG_CONTROL", dword: 0x1bc1 },
    Register { label: "h_total", linux: "mmOTG1_OTG_H_TOTAL", dword: 0x1baa },
    Register { label: "v_total", linux: "mmOTG1_OTG_V_TOTAL", dword: 0x1baf },
    Register { label: "h_blank", linux: "mmOTG1_OTG_H_BLANK_START_END", dword: 0x1bab },
    Register { label: "v_blank", linux: "mmOTG1_OTG_V_BLANK_START_END", dword: 0x1bb6 },
    Register { label: "position", linux: "mmOTG1_OTG_STATUS_POSITION", dword: 0x1bca },
    Register { label: "frame", linux: "mmOTG1_OTG_STATUS_FRAME_COUNT", dword: 0x1bcc },
    Register { label: "clock", linux: "mmOTG1_OTG_CLOCK_CONTROL", dword: 0x1c06 },
];
#[rustfmt::skip]
const OTG2: &[Register] = &[
    Register { label: "control", linux: "mmOTG2_OTG_CONTROL", dword: 0x1c41 },
    Register { label: "h_total", linux: "mmOTG2_OTG_H_TOTAL", dword: 0x1c2a },
    Register { label: "v_total", linux: "mmOTG2_OTG_V_TOTAL", dword: 0x1c2f },
    Register { label: "h_blank", linux: "mmOTG2_OTG_H_BLANK_START_END", dword: 0x1c2b },
    Register { label: "v_blank", linux: "mmOTG2_OTG_V_BLANK_START_END", dword: 0x1c36 },
    Register { label: "position", linux: "mmOTG2_OTG_STATUS_POSITION", dword: 0x1c4a },
    Register { label: "frame", linux: "mmOTG2_OTG_STATUS_FRAME_COUNT", dword: 0x1c4c },
    Register { label: "clock", linux: "mmOTG2_OTG_CLOCK_CONTROL", dword: 0x1c86 },
];
#[rustfmt::skip]
const OTG3: &[Register] = &[
    Register { label: "control", linux: "mmOTG3_OTG_CONTROL", dword: 0x1cc1 },
    Register { label: "h_total", linux: "mmOTG3_OTG_H_TOTAL", dword: 0x1caa },
    Register { label: "v_total", linux: "mmOTG3_OTG_V_TOTAL", dword: 0x1caf },
    Register { label: "h_blank", linux: "mmOTG3_OTG_H_BLANK_START_END", dword: 0x1cab },
    Register { label: "v_blank", linux: "mmOTG3_OTG_V_BLANK_START_END", dword: 0x1cb6 },
    Register { label: "position", linux: "mmOTG3_OTG_STATUS_POSITION", dword: 0x1cca },
    Register { label: "frame", linux: "mmOTG3_OTG_STATUS_FRAME_COUNT", dword: 0x1ccc },
    Register { label: "clock", linux: "mmOTG3_OTG_CLOCK_CONTROL", dword: 0x1d06 },
];
#[rustfmt::skip]
const LINK0: &[Register] = &[
    Register { label: "mvid", linux: "mmDP0_DP_VID_M", dword: 0x2112 },
    Register { label: "nvid", linux: "mmDP0_DP_VID_N", dword: 0x2111 },
    Register { label: "video_timing", linux: "mmDP0_DP_VID_TIMING", dword: 0x2110 },
    Register { label: "be_control", linux: "mmDIG0_DIG_BE_CNTL", dword: 0x20b0 },
    Register { label: "enable", linux: "mmDIG0_DIG_BE_EN_CNTL", dword: 0x20b1 },
    Register { label: "link", linux: "mmDP0_DP_LINK_CNTL", dword: 0x2108 },
    Register { label: "stream", linux: "mmDP0_DP_VID_STREAM_CNTL", dword: 0x210c },
    Register { label: "dphy", linux: "mmDP0_DP_DPHY_CNTL", dword: 0x2117 },
];
#[rustfmt::skip]
const LINK1: &[Register] = &[
    Register { label: "mvid", linux: "mmDP1_DP_VID_M", dword: 0x2212 },
    Register { label: "nvid", linux: "mmDP1_DP_VID_N", dword: 0x2211 },
    Register { label: "video_timing", linux: "mmDP1_DP_VID_TIMING", dword: 0x2210 },
    Register { label: "be_control", linux: "mmDIG1_DIG_BE_CNTL", dword: 0x21b0 },
    Register { label: "enable", linux: "mmDIG1_DIG_BE_EN_CNTL", dword: 0x21b1 },
    Register { label: "link", linux: "mmDP1_DP_LINK_CNTL", dword: 0x2208 },
    Register { label: "stream", linux: "mmDP1_DP_VID_STREAM_CNTL", dword: 0x220c },
    Register { label: "dphy", linux: "mmDP1_DP_DPHY_CNTL", dword: 0x2217 },
];
#[rustfmt::skip]
const LINK2: &[Register] = &[
    Register { label: "mvid", linux: "mmDP2_DP_VID_M", dword: 0x2312 },
    Register { label: "nvid", linux: "mmDP2_DP_VID_N", dword: 0x2311 },
    Register { label: "video_timing", linux: "mmDP2_DP_VID_TIMING", dword: 0x2310 },
    Register { label: "be_control", linux: "mmDIG2_DIG_BE_CNTL", dword: 0x22b0 },
    Register { label: "enable", linux: "mmDIG2_DIG_BE_EN_CNTL", dword: 0x22b1 },
    Register { label: "link", linux: "mmDP2_DP_LINK_CNTL", dword: 0x2308 },
    Register { label: "stream", linux: "mmDP2_DP_VID_STREAM_CNTL", dword: 0x230c },
    Register { label: "dphy", linux: "mmDP2_DP_DPHY_CNTL", dword: 0x2317 },
];
#[rustfmt::skip]
const LINK3: &[Register] = &[
    Register { label: "mvid", linux: "mmDP3_DP_VID_M", dword: 0x2412 },
    Register { label: "nvid", linux: "mmDP3_DP_VID_N", dword: 0x2411 },
    Register { label: "video_timing", linux: "mmDP3_DP_VID_TIMING", dword: 0x2410 },
    Register { label: "be_control", linux: "mmDIG3_DIG_BE_CNTL", dword: 0x23b0 },
    Register { label: "enable", linux: "mmDIG3_DIG_BE_EN_CNTL", dword: 0x23b1 },
    Register { label: "link", linux: "mmDP3_DP_LINK_CNTL", dword: 0x2408 },
    Register { label: "stream", linux: "mmDP3_DP_VID_STREAM_CNTL", dword: 0x240c },
    Register { label: "dphy", linux: "mmDP3_DP_DPHY_CNTL", dword: 0x2417 },
];
#[rustfmt::skip]
const PANEL0: &[Register] = &[
    Register { label: "sequence", linux: "mmPANEL_PWRSEQ0_CNTL", dword: 0x2883 },
    Register { label: "state", linux: "mmPANEL_PWRSEQ0_STATE", dword: 0x2884 },
    Register { label: "pwm", linux: "mmBL_PWM0_CNTL", dword: 0x2888 },
    Register { label: "pwm2", linux: "mmBL_PWM0_CNTL2", dword: 0x2889 },
    Register { label: "period", linux: "mmBL_PWM0_PERIOD_CNTL", dword: 0x288a },
];
#[rustfmt::skip]
const PANEL1: &[Register] = &[
    Register { label: "sequence", linux: "mmPANEL_PWRSEQ1_CNTL", dword: 0x28a6 },
    Register { label: "state", linux: "mmPANEL_PWRSEQ1_STATE", dword: 0x28a7 },
    Register { label: "pwm", linux: "mmBL_PWM1_CNTL", dword: 0x28ab },
    Register { label: "pwm2", linux: "mmBL_PWM1_CNTL2", dword: 0x28ac },
    Register { label: "period", linux: "mmBL_PWM1_PERIOD_CNTL", dword: 0x28ad },
];

fn groups() -> Vec<(&'static str, &'static [Register])> {
    vec![
        ("DMUB", DMUB),
        ("DMUB_WINDOWS", DMUB_WINDOWS),
        ("DMUB_MAILBOX", DMUB_MAILBOX),
        ("DMUB_SCRATCH", DMUB_SCRATCH),
        ("OTG0", OTG0),
        ("OTG1", OTG1),
        ("OTG2", OTG2),
        ("OTG3", OTG3),
        ("LINK0", LINK0),
        ("LINK1", LINK1),
        ("LINK2", LINK2),
        ("LINK3", LINK3),
        ("PANEL0", PANEL0),
        ("PANEL1", PANEL1),
    ]
}

struct Block {
    name: &'static str,
    values: Vec<(Register, u32)>,
}

impl Block {
    fn value(&self, label: &str) -> u32 {
        self.values.iter().find(|(reg, _)| reg.label == label).unwrap().1
    }
}

pub(crate) struct Snapshot {
    blocks: Vec<Block>,
    surfaces: Vec<crate::dcn::Surface>,
    frames_after: [u32; 4],
    timer_after: u32,
    sample_us: u128,
}

fn flag(raw: u32, mask: u32) -> &'static str {
    if raw == u32::MAX {
        "unknown"
    } else if raw & mask != 0 {
        "1"
    } else {
        "0"
    }
}

fn frame_delta(before: u32, after: u32) -> Option<u32> {
    if before == u32::MAX || after == u32::MAX { None } else { Some(after.wrapping_sub(before) & 0x00ff_ffff) }
}

/// PCI D0/BAR decoding must already be restored. The caller holds the driver
/// request gate while capturing; this does not wake a powered-off PCI device.
pub(crate) fn capture(regs: &Mmio, ip: &Ip) -> anyhow::Result<Snapshot> {
    capture_after(regs, ip, || std::thread::sleep(Duration::from_millis(40)))
}

fn capture_after(regs: &Mmio, ip: &Ip, wait: impl FnOnce()) -> anyhow::Result<Snapshot> {
    anyhow::ensure!(
        ip.die == 0 && ip.hw_id == 271 && ip.instance == 0 && ip.version == [3, 0, 1],
        "readiness snapshot requires primary DCN 3.0.1"
    );
    let definitions = groups();
    // Validate the complete whitelist before the first read. All definitions
    // use DCN segment 2, including the highest panel register above HUBP.
    for (_, group) in &definitions {
        for reg in *group {
            ip.register_offset(2, reg.dword, regs.len()).with_context(|| reg.linux)?;
        }
    }
    let read =
        |reg: Register| -> anyhow::Result<u32> { Ok(regs.read32(ip.register_offset(2, reg.dword, regs.len())?)) };
    let start = Instant::now();
    let mut blocks = Vec::new();
    for (name, group) in definitions {
        let values = group.iter().map(|&reg| Ok((reg, read(reg)?))).collect::<anyhow::Result<Vec<_>>>()?;
        blocks.push(Block { name, values });
    }
    let surfaces = crate::dcn::read(regs, ip)?;
    wait();
    let mut frames_after = [0; 4];
    for (i, group) in [OTG0, OTG1, OTG2, OTG3].into_iter().enumerate() {
        frames_after[i] = read(*group.iter().find(|r| r.label == "frame").unwrap())?;
    }
    let timer_after = read(*DMUB.iter().find(|r| r.label == "timer").unwrap())?;
    Ok(Snapshot { blocks, surfaces, frames_after, timer_after, sample_us: start.elapsed().as_micros() })
}

impl Snapshot {
    /// Preserve raw values, including all-ones power-gated/unavailable reads.
    /// A source training-complete bit is not a receiver/AUX link-status proof.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("read_only sample_us={}", self.sample_us)];
        for block in &self.blocks {
            let mut line = block.name.to_owned();
            for (reg, value) in &block.values {
                line.push_str(&format!(" {}={value:#010x}", reg.label));
            }
            match block.name {
                "DMUB" => {
                    let control = block.value("control");
                    let boot = block.value("boot");
                    line.push_str(&format!(
                        " supported={} enabled={} soft_reset={} dal_fw={} mailbox_ready={} timer_after={:#010x}",
                        flag(block.value("support"), 1 << 16),
                        flag(control, 1 << 16),
                        flag(control, 1 << 17),
                        flag(boot, 1),
                        flag(boot, 2),
                        self.timer_after
                    ));
                }
                name if name.starts_with("OTG") => {
                    let index = name.as_bytes()[3] as usize - b'0' as usize;
                    line.push_str(&format!(
                        " master={} frame_after={:#010x} frame_delta={:?}",
                        flag(block.value("control"), 1),
                        self.frames_after[index],
                        frame_delta(block.value("frame"), self.frames_after[index])
                    ));
                }
                name if name.starts_with("LINK") => {
                    line.push_str(&format!(
                        " dig_enabled={} training_complete={} stream_enabled={} stream_active={}",
                        flag(block.value("enable"), 1),
                        flag(block.value("link"), 1 << 4),
                        flag(block.value("stream"), 1),
                        flag(block.value("stream"), 1 << 16)
                    ));
                }
                name if name.starts_with("PANEL") => {
                    let control = block.value("sequence");
                    let state = block.value("state");
                    let powered = if control == u32::MAX || state == u32::MAX {
                        "unknown"
                    } else if state & 1 == 1 || control & 0x30000 == 0x30000 {
                        "1"
                    } else {
                        "0"
                    };
                    line.push_str(&format!(
                        " panel_powered={powered} backlight_on={} pwm_enabled={}",
                        flag(control, 1 << 24),
                        flag(block.value("pwm"), 1 << 31)
                    ));
                }
                _ => {}
            }
            lines.push(line);
        }
        for s in &self.surfaces {
            lines.push(format!(
                "HUBP{} blank={} {}x{} pitch={} format={} rotation={} mirror={} swizzle={} dcc={} vmid={} address={:#x} in_use={:#x} flip={:#x}",
                s.pipe, s.blank, s.width, s.height, s.pitch_field, s.format, s.rotation,
                s.mirror, s.swizzle, s.compressed, s.vmid, s.address, s.in_use, s.flip));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpud_platform::{PciDevice, Region, discovery::Discovery, mock::MockDevice};

    #[test]
    fn whitelist_matches_unmodified_linux_dcn301_definitions() {
        let source = include_str!("../../linux/drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_3_0_1_offset.h");
        for (_, group) in groups() {
            for reg in group {
                let lookup = |name: &str| {
                    source
                        .lines()
                        .find_map(|line| {
                            let mut fields = line.split_whitespace();
                            (fields.next() == Some("#define") && fields.next() == Some(name))
                                .then(|| fields.next().unwrap())
                        })
                        .unwrap()
                };
                assert_eq!(u32::from_str_radix(lookup(reg.linux).trim_start_matches("0x"), 16).unwrap(), reg.dword);
                assert_eq!(lookup(&format!("{}_BASE_IDX", reg.linux)), "2");
            }
        }
    }

    #[test]
    fn capture_is_read_only_and_unavailable_values_do_not_claim_readiness() {
        let discovery =
            Discovery::parse(include_bytes!("../../platform/tests/data/steamdeck-lcd-discovery.bin")).unwrap();
        let ip = discovery.ips.into_iter().find(|ip| ip.hw_id == 271).unwrap();
        let device = MockDevice::new("0000:04:00.0".parse().unwrap(), 0x1002, 0x163f, &[(5, 512 << 10)]);
        let regs = device.map(Region::Bar(5)).unwrap();
        let offset = |reg| ip.register_offset(2, reg, regs.len()).unwrap();
        regs.write32(offset(0x1f6), u32::MAX);
        regs.write32(offset(0x1e3), u32::MAX);
        regs.write32(offset(0x1b4c), 0x00ff_ffff);
        let mut before = vec![0; regs.len() / 4];
        regs.read_dwords(0, &mut before);
        let snapshot = capture_after(&regs, &ip, || {}).unwrap();
        let mut after = vec![0; regs.len() / 4];
        regs.read_dwords(0, &mut after);
        assert_eq!(before, after);
        let lines = snapshot.lines();
        assert!(lines.iter().any(|l| l.contains("enabled=unknown") && l.contains("dal_fw=unknown")));
        assert!(lines.iter().all(|l| l.len() < 1024));
        assert_eq!(frame_delta(0x00ff_ffff, 1), Some(2));
        assert_eq!(frame_delta(u32::MAX, 1), None);
        let mut invalid = ip.clone();
        invalid.version = [3, 0, 0];
        assert!(capture_after(&regs, &invalid, || {}).is_err());
        invalid = ip;
        invalid.bases[2] = u32::MAX as u64;
        assert!(capture_after(&regs, &invalid, || {}).is_err());
    }
}
