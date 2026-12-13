// SPDX-License-Identifier: GPL-2.0-only
//! `hoki-audiod`: restartable Dross userspace Hexagon ADSP + DMIC0 microphone
//! and Listen Sound Model (low-power voice wake) service for Fossil Gen 6 (`hoki`).
//!
//! Boot sequence on physical hardware:
//! 1. Reads `/IMAGE/ADSP.MDT` + `ADSP.B02..B14` from eMMC `modem` partition (`SDHC1` `0x0782_4900`)
//!    into the FDT-reserved Normal-NC regions (`0xbff3_0000` metadata, `0x8860_0000` 32 MiB ADSP).
//! 2. Authenticates and starts the Hexagon ADSP (`pas_id = 1`) via scoped kernel `hoki-adsp-pas`.
//! 3. Opens Qualcomm SMD channel `apr_audio_svc` on SMEM (`0x8630_0000`, edge 1, APCS IPC bit 8).
//! 4. Queries `Q6CORE GET_STATE` and probes `Q6LSM` (Listen Sound Model) over APR.
//! 5. Configures TLMM `GPIO 89/90` (`dmic0_clk`/`dmic0_data`), enables `msm_dig_codec` (`0x0c0f_0000`)
//!    DMIC1 + DEC1 + 9.6 MHz MCLK via `Q6AFE`, and starts 16 kHz mono capture on `TERTIARY_MI2S_TX`
//!    (`0x1005`) via `Q6ADM` + `Q6ASM` into Normal-NC buffer `0xbff5_0000`.
//! 6. Streams live dBFS, peak, 16-bar waveform, and voice-wake triggers to `oscar-watch`.
//!
//! Cleanly closes ASM/ADM/AFE/SMD and shuts down ADSP (`PAS_SHUTDOWN`) on `Service` stop.
//! Runs in simulated telemetry mode when hardware grants are absent (QEMU).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use dross_rt::{
    Error, Handle,
    abi::{io, vm},
    bootstrap::Bootstrap,
    deadline::Duration,
    println,
    service::Service,
    sys, thread,
};
use hoki_hw::{
    adsp_audio::{
        self, ADM_CMDRSP_DEVICE_OPEN_V5, AFE_PORT_TERTIARY_MI2S_TX, APR_BASIC_RSP_RESULT,
        APR_RSP_ACCEPTED, ASM_CMDRSP_SHARED_MEM_MAP_REGIONS, ASM_DATA_EVENT_READ_DONE_V2,
        AVCS_CMDRSP_GET_STATE, AprHeader, LPASS_CLK_ID_INTERNAL_DIGITAL_CODEC_CORE,
        LPASS_CLK_ID_TER_MI2S_IBIT, PERIOD_BYTES, SAMPLE_RATE,
    },
    protocol::{AUDIO_REQ_BYTES, AudioRequest, AudioTelemetry},
    sdhci_emmc::{self, Fat16, SDHCI_REG_OFFSET, SdhciEmmc, SdhciRegs},
    smd::{
        APCS_IPC_ADSP_BIT, SMD_EDGE_ADSP, SMEM_HOST_ADSP, SmdChannel, SmemAccess,
    },
};

dross_rt::main!(main);

const STOP_BIT: u64 = 1;
const CLIENT_BIT: u64 = 2;

const PAS_OP_SUPPORTED: u64 = 0;
const PAS_OP_INIT_IMAGE: u64 = 1;
const PAS_OP_MEM_SETUP: u64 = 2;
const PAS_OP_AUTH_AND_RESET: u64 = 3;
const PAS_OP_SHUTDOWN: u64 = 4;

// Offsets inside the 256 KiB Normal-NC `hoki-audio-dma` pool (`0xbff3_0000`):
const DMA_MDT_OFF: usize = 0x0000;     // 64 KiB for ADSP.MDT staging
const DMA_PCM_OFF: usize = 0x20000;    // 0xbff5_0000, 128 KiB PCM DMA pool (4 KiB aligned)
const DMA_PCM_MAP_SIZE: u32 = 0x10000; // 64 KiB mapped into Q6ASM

// TLMM per-pin config for DMIC0 (`GPIO 89` = dmic0_clk, `GPIO 90` = dmic0_data):
// func=1, drive=8mA (3 << 6), pull=none (0) -> 0x00c4
const TLMM_DMIC0_ACTIVE_CTL: u32 = (3 << 6) | (1 << 2);

struct MappedSdhci {
    base: u64,
}

impl SdhciRegs for MappedSdhci {
    fn read32(&mut self, offset: u64) -> u32 {
        io::device_fence();
        let v = io::read32(self.base + offset);
        io::device_fence();
        v
    }
    fn write32(&mut self, offset: u64, value: u32) {
        io::write32(self.base + offset, value);
        io::device_fence();
    }
    fn write16(&mut self, offset: u64, value: u16) {
        unsafe { ((self.base + offset) as *mut u16).write_volatile(value) };
        io::device_fence();
    }
    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}

struct MappedSmem {
    smem_va: u64,
    ipc_va: u64,
}

impl SmemAccess for MappedSmem {
    fn read32(&self, offset: usize) -> u32 {
        io::device_fence();
        unsafe { ((self.smem_va + offset as u64) as *const u32).read_volatile() }
    }
    fn write32(&mut self, offset: usize, value: u32) {
        unsafe { ((self.smem_va + offset as u64) as *mut u32).write_volatile(value) };
        io::device_fence();
    }
    fn read8(&self, offset: usize) -> u8 {
        io::device_fence();
        unsafe { ((self.smem_va + offset as u64) as *const u8).read_volatile() }
    }
    fn write8(&mut self, offset: usize, value: u8) {
        unsafe { ((self.smem_va + offset as u64) as *mut u8).write_volatile(value) };
        io::device_fence();
    }
    fn ring_ipc(&mut self, bit: u32) {
        io::write32(self.ipc_va + 8, bit);
        io::device_fence();
    }
    fn fence(&self) {
        io::device_fence();
    }
}

fn map_physical(boot: &Bootstrap, name: &str) -> Option<u64> {
    let res = boot.handle(&format!("resource/{name}"))?;
    let base = boot.value_u64(&format!("{name}-base"))?;
    let size = boot.value_u64(&format!("{name}-size"))?;
    let mem = sys::mem_physical(res, base, size).ok()?;
    let va = sys::vm_map(mem, 0, size, 0, vm::READ | vm::WRITE).ok()?;
    let _ = sys::close(mem);
    Some(va)
}

fn map_memory(boot: &Bootstrap, name: &str) -> Option<(u64, u64, u64)> {
    let mem = boot.handle(&format!("resource/{name}"))?;
    let phys = boot.value_u64(&format!("{name}-base"))?;
    let size = boot.value_u64(&format!("{name}-size"))?;
    let va = sys::vm_map(mem, 0, size, 0, vm::READ | vm::WRITE).ok()?;
    Some((va, phys, size))
}

fn nc_write_bytes(va: u64, offset: usize, data: &[u8]) {
    let dst = (va + offset as u64) as *mut u8;
    for (i, &b) in data.iter().enumerate() {
        unsafe { dst.add(i).write_volatile(b) };
    }
    io::device_fence();
}

fn nc_zero(va: u64, offset: usize, len: usize) {
    let dst = (va + offset as u64) as *mut u8;
    for i in 0..len {
        unsafe { dst.add(i).write_volatile(0) };
    }
    io::device_fence();
}

fn nc_read_bytes(va: u64, offset: usize, out: &mut [u8]) {
    io::device_fence();
    let src = (va + offset as u64) as *const u8;
    for (i, b) in out.iter_mut().enumerate() {
        *b = unsafe { src.add(i).read_volatile() };
    }
}

struct AudioHw {
    pas_h: Handle,
    smem: MappedSmem,
    lpass_mux_va: Option<u64>,
    dig_codec_va: Option<u64>,
    dma_va: u64,
    dma_phys: u32,
    smd_apr: Option<SmdChannel>,
    token: u32,
    asm_map_handle: u32,
    adm_copp_id: u16,
    afe_started: bool,
    asm_open: bool,
    lsm_open: bool,
    read_seq: u32,
    read_in_flight: bool,
}

fn apr_basic_status(rsp: &Option<(u32, alloc::vec::Vec<u8>)>) -> Option<u32> {
    let (op, pay) = rsp.as_ref()?;
    if *op == APR_BASIC_RSP_RESULT && pay.len() >= 8 {
        Some(u32::from_le_bytes(pay[4..8].try_into().ok()?))
    } else {
        Some(0xffff)
    }
}

impl AudioHw {
    fn next_token(&mut self) -> u32 {
        self.token = self.token.wrapping_add(1).max(1);
        self.token
    }

    fn send_apr_wait(&mut self, pkt: &[u8], want_rsp: u32, timeout_ms: u32) -> Option<(u32, alloc::vec::Vec<u8>)> {
        let ch = self.smd_apr.as_mut()?;
        let req_hdr = AprHeader::parse(pkt)?;
        if !ch.send_packet(&mut self.smem, pkt) {
            return None;
        }
        for _ in 0..timeout_ms {
            while let Some(rx) = ch.recv_packet(&mut self.smem) {
                if let Some(h) = AprHeader::parse(&rx) {
                    if h.token != req_hdr.token {
                        continue;
                    }
                    let pay = h.payload(&rx);
                    if h.opcode == APR_RSP_ACCEPTED {
                        continue;
                    }
                    if h.opcode == want_rsp {
                        return Some((h.opcode, pay.to_vec()));
                    }
                    if h.opcode == APR_BASIC_RSP_RESULT && pay.len() >= 8 {
                        let status = u32::from_le_bytes(pay[4..8].try_into().ok()?);
                        if status != 0 || want_rsp == APR_BASIC_RSP_RESULT {
                            return Some((h.opcode, pay.to_vec()));
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
        None
    }

    fn shutdown(&mut self) {
        if self.asm_open {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_asm_close(t), APR_BASIC_RSP_RESULT, 100);
            if self.asm_map_handle != 0 {
                let t2 = self.next_token();
                let _ = self.send_apr_wait(
                    &adsp_audio::cmd_asm_unmap_region(t2, self.asm_map_handle),
                    APR_BASIC_RSP_RESULT,
                    100,
                );
                self.asm_map_handle = 0;
            }
            self.asm_open = false;
        }
        if self.adm_copp_id != 0 {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_adm_close(t, self.adm_copp_id), APR_BASIC_RSP_RESULT, 100);
            self.adm_copp_id = 0;
        }
        if self.afe_started {
            let t = self.next_token();
            let _ = self.send_apr_wait(
                &adsp_audio::cmd_afe_device_run(t, AFE_PORT_TERTIARY_MI2S_TX, false),
                APR_BASIC_RSP_RESULT,
                100,
            );
            self.afe_started = false;
        }
        if self.lsm_open {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_lsm_close(t), APR_BASIC_RSP_RESULT, 100);
            self.lsm_open = false;
        }
        if let Some(ch) = self.smd_apr.as_mut() {
            ch.close(&mut self.smem);
        }
        let _ = sys::secure_firmware(self.pas_h, PAS_OP_SHUTDOWN, 0, 0, 0, 0);
    }

    fn start_mic_pipeline(&mut self, boot: &Bootstrap) -> bool {
        // 1. Configure TLMM GPIO 89 (dmic0_clk) & GPIO 90 (dmic0_data) to func=1.
        for pin in ["hoki-gpio89", "hoki-gpio90"] {
            if let Some(va) = map_physical(boot, pin) {
                io::write32(va, TLMM_DMIC0_ACTIVE_CTL);
                io::device_fence();
            }
        }
        // 2. Enable internal digital codec 9.6 MHz core clock + Tertiary MI2S bitclock via Q6AFE.
        let t1 = self.next_token();
        let clk1 = self.send_apr_wait(
            &adsp_audio::cmd_afe_clock_set(
                t1,
                AFE_PORT_TERTIARY_MI2S_TX,
                LPASS_CLK_ID_INTERNAL_DIGITAL_CODEC_CORE,
                9_600_000,
                true,
            ),
            APR_BASIC_RSP_RESULT,
            250,
        );
        let mut dig_st = apr_basic_status(&clk1);
        if dig_st != Some(0) {
            let t1b = self.next_token();
            let clk1b = self.send_apr_wait(
                &adsp_audio::cmd_afe_dig_cdc_clk(t1b, AFE_PORT_TERTIARY_MI2S_TX, 9_600_000),
                APR_BASIC_RSP_RESULT,
                250,
            );
            dig_st = apr_basic_status(&clk1b);
        }
        let t2 = self.next_token();
        let clk2 = self.send_apr_wait(
            &adsp_audio::cmd_afe_clock_set(
                t2,
                AFE_PORT_TERTIARY_MI2S_TX,
                LPASS_CLK_ID_TER_MI2S_IBIT,
                512_000,
                true,
            ),
            APR_BASIC_RSP_RESULT,
            250,
        );
        let ibit_st = apr_basic_status(&clk2);
        println!(
            "hoki-audiod: AFE clocks dig_core={dig_st:?} ter_ibit={ibit_st:?}"
        );

        // 3. Route LPASS Tertiary MI2S TX WS/SCLK to internal codec (`csr_gp_io_mux_mic_ctl` 0x0c05_1000)
        //    and configure msm_dig_codec (0x0c0f_0000) ONLY if AFE dig_core clock returned status=0.
        if dig_st == Some(0) {
            if let Some(mux) = self.lpass_mux_va {
                let before = io::read32(mux);
                let after = before | (1 << 21) | (1 << 1); // MIC_CTRL_TER_WS_SLAVE_SEL | MIC_CTRL_TLMM_SCLK_EN
                io::write32(mux, after);
                io::device_fence();
                println!("hoki-audiod: lpass mic_iomux (0x0c051000) {before:#x} -> {after:#x}");
            }
            if let Some(cdc) = self.dig_codec_va {
                let sd1 = io::read32(cdc + 0x1c8);
                adsp_audio::configure_dig_codec_dmic0(|off, val| {
                    io::write32(cdc + off, val);
                    io::device_fence();
                });
                println!("hoki-audiod: msm_dig_codec (0x0c0f0000) configured for DMIC0 -> DEC1 (sd1={sd1:#x})");
            }
        }

        // 4. Configure & start AFE Tertiary MI2S TX port (16 kHz / 16-bit mono).
        let t3 = self.next_token();
        let cfg = self.send_apr_wait(
            &adsp_audio::cmd_afe_i2s_config(t3, AFE_PORT_TERTIARY_MI2S_TX, SAMPLE_RATE),
            APR_BASIC_RSP_RESULT,
            250,
        );
        let t4 = self.next_token();
        let start = self.send_apr_wait(
            &adsp_audio::cmd_afe_device_run(t4, AFE_PORT_TERTIARY_MI2S_TX, true),
            APR_BASIC_RSP_RESULT,
            250,
        );
        let cfg_st = apr_basic_status(&cfg);
        let start_st = apr_basic_status(&start);
        let afe_ok = cfg_st == Some(0) && start_st == Some(0);
        println!("hoki-audiod: AFE TERTIARY_MI2S_TX cfg={cfg_st:?} start={start_st:?}");
        if !afe_ok {
            return false;
        }
        self.afe_started = true;

        // 5. Map Normal-NC PCM buffer (0xbff5_0000, 64 KiB) into Q6ASM.
        let pcm_phys = self.dma_phys.wrapping_add(DMA_PCM_OFF as u32);
        nc_zero(self.dma_va, DMA_PCM_OFF, DMA_PCM_MAP_SIZE as usize);
        let t5 = self.next_token();
        let map_rsp = self.send_apr_wait(
            &adsp_audio::cmd_asm_map_region(t5, pcm_phys, DMA_PCM_MAP_SIZE),
            ASM_CMDRSP_SHARED_MEM_MAP_REGIONS,
            300,
        );
        let Some((op, pay)) = map_rsp else {
            println!("hoki-audiod: ASM map region timed out");
            return false;
        };
        if op != ASM_CMDRSP_SHARED_MEM_MAP_REGIONS || pay.len() < 4 {
            println!("hoki-audiod: ASM map region rejected op={op:#x} pay={pay:02x?}");
            return false;
        }
        self.asm_map_handle = u32::from_le_bytes(pay[0..4].try_into().unwrap());

        // 6. Open ASM read stream, ADM TX COPP, route ASM -> ADM, set PCM encoder, RUN!
        let t6 = self.next_token();
        if self.send_apr_wait(&adsp_audio::cmd_asm_open_read(t6), APR_BASIC_RSP_RESULT, 300).is_none() {
            println!("hoki-audiod: ASM OPEN_READ failed");
            return false;
        }
        self.asm_open = true;

        let t7 = self.next_token();
        let copp_rsp = self.send_apr_wait(
            &adsp_audio::cmd_adm_open_tx(t7, AFE_PORT_TERTIARY_MI2S_TX, SAMPLE_RATE),
            ADM_CMDRSP_DEVICE_OPEN_V5,
            300,
        );
        let Some((cop, cpay)) = copp_rsp else {
            println!("hoki-audiod: ADM OPEN_TX timed out");
            return false;
        };
        if cop != ADM_CMDRSP_DEVICE_OPEN_V5 || cpay.len() < 8 {
            println!("hoki-audiod: ADM OPEN_TX rejected op={cop:#x} pay={cpay:02x?}");
            return false;
        }
        self.adm_copp_id = u32::from_le_bytes(cpay[4..8].try_into().unwrap()) as u16;

        let t8 = self.next_token();
        let route_r = self.send_apr_wait(
            &adsp_audio::cmd_adm_route_tx(t8, self.adm_copp_id),
            APR_BASIC_RSP_RESULT,
            250,
        );
        let t9 = self.next_token();
        let enc_r = self.send_apr_wait(
            &adsp_audio::cmd_asm_set_encoder(t9, SAMPLE_RATE),
            APR_BASIC_RSP_RESULT,
            250,
        );
        let t10 = self.next_token();
        let run = self.send_apr_wait(&adsp_audio::cmd_asm_run(t10), APR_BASIC_RSP_RESULT, 250);
        println!(
            "hoki-audiod: ASM/ADM capture pipeline live (map={:#x}, copp={}, route={:?}, enc={:?}, run={:?})",
            self.asm_map_handle,
            self.adm_copp_id,
            apr_basic_status(&route_r),
            apr_basic_status(&enc_r),
            apr_basic_status(&run)
        );
        apr_basic_status(&run) == Some(0)
    }

    fn issue_next_read(&mut self) {
        if !self.asm_open || self.read_in_flight {
            return;
        }
        self.read_seq = self.read_seq.wrapping_add(1).max(1);
        let t = self.next_token();
        let pcm_phys = self.dma_phys.wrapping_add(DMA_PCM_OFF as u32);
        let pkt = adsp_audio::cmd_asm_read(t, pcm_phys, self.asm_map_handle, PERIOD_BYTES as u32, self.read_seq);
        if let Some(ch) = self.smd_apr.as_mut()
            && ch.send_packet(&mut self.smem, &pkt)
        {
            self.read_in_flight = true;
        }
    }

    fn poll_pcm(&mut self) -> Option<adsp_audio::PcmMetrics> {
        let ch = self.smd_apr.as_mut()?;
        let mut got = None;
        while let Some(rx) = ch.recv_packet(&mut self.smem) {
            if let Some(h) = AprHeader::parse(&rx)
                && h.opcode == ASM_DATA_EVENT_READ_DONE_V2
            {
                self.read_in_flight = false;
                let pay = h.payload(&rx);
                if self.read_seq == 1 && pay.len() >= 28 {
                    let st = u32::from_le_bytes(pay[0..4].try_into().unwrap());
                    let addr = u32::from_le_bytes(pay[4..8].try_into().unwrap());
                    let size = u32::from_le_bytes(pay[16..20].try_into().unwrap());
                    let offset = u32::from_le_bytes(pay[20..24].try_into().unwrap());
                    let flags = u32::from_le_bytes(pay[24..28].try_into().unwrap());
                    println!(
                        "hoki-audiod: READ_DONE_V2 st={st:#x} addr={addr:#x} size={size} off={offset} flags={flags:#x}"
                    );
                }
                let mut pcm = [0u8; PERIOD_BYTES];
                nc_read_bytes(self.dma_va, DMA_PCM_OFF, &mut pcm);
                let metrics = adsp_audio::analyze_pcm_le16(&pcm);
                if matches!(self.read_seq, 1 | 2 | 25 | 50 | 100) {
                    let s0 = i16::from_le_bytes([pcm[0], pcm[1]]);
                    let s1 = i16::from_le_bytes([pcm[2], pcm[3]]);
                    let s2 = i16::from_le_bytes([pcm[4], pcm[5]]);
                    let s3 = i16::from_le_bytes([pcm[6], pcm[7]]);
                    println!(
                        "hoki-audiod: PCM frame#{} rms={} peak={} -{}dBFS voice={} samples=[{},{},{},{}]",
                        self.read_seq, metrics.rms_level, metrics.peak_level, metrics.dbfs_neg,
                        metrics.voice_active, s0, s1, s2, s3
                    );
                }
                got = Some(metrics);
            }
        }
        got
    }
}

fn set_sdcc1_apps_clk(clk_va: u64, cfg: u32, m: u32, n: u32, d: u32) {
    // Offsets inside GCC SDCC1 page (0x0184_2000): CMD=+0x04, CFG=+0x08, M=+0x0c, N=+0x10, D=+0x14.
    io::write32(clk_va + 0x0c, m);
    io::write32(clk_va + 0x10, n);
    io::write32(clk_va + 0x14, d);
    io::write32(clk_va + 0x08, cfg);
    io::write32(clk_va + 0x04, 1);
    for _ in 0..50_000 {
        if (io::read32(clk_va + 0x04) & 1) == 0 {
            break;
        }
        core::hint::spin_loop();
    }
    io::device_fence();
}

fn boot_adsp_hardware(boot: &Bootstrap, tel: &mut AudioTelemetry) -> Option<AudioHw> {
    let pas_h = boot.handle("resource/hoki-adsp-pas")?;
    let sdhc_va = map_physical(boot, "hoki-sdhc1")?;
    let sdcc_clk_va = map_physical(boot, "hoki-sdcc1-clk")?;
    let ipc_va = map_physical(boot, "hoki-apcs-ipc")?;
    let lpass_mux_va = map_physical(boot, "hoki-lpass-mux");
    let dig_codec_va = map_physical(boot, "hoki-dig-codec");
    let (smem_va, _smem_phys, _smem_sz) = map_memory(boot, "hoki-smem")?;
    let (adsp_va, _adsp_phys, adsp_sz) = map_memory(boot, "hoki-adsp-fw")?;
    let (dma_va, dma_phys, _dma_sz) = map_memory(boot, "hoki-audio-dma")?;

    // 1. Verify TZ PAS supports ADSP (pas_id = 1).
    let sup = sys::secure_firmware(pas_h, PAS_OP_SUPPORTED, 0, 0, 0, 0).unwrap_or(0);
    if sup != 1 {
        println!("hoki-audiod: TZ PAS_SUPPORTED(1) returned {sup}; skipping ADSP boot");
        tel.stage = 2;
        return None;
    }

    // 2. Drop SDCC1 apps clock to 400 kHz (19.2 MHz XO / 12 * 1/4), re-enable SDHCI HC mode,
    //    ack MSM PWRCTL handshake, initialize eMMC cleanly into 8-bit SDR, then raise to 19.2 MHz XO.
    let t0 = sys::clock();
    set_sdcc1_apps_clk(sdcc_clk_va, 0x2017, 1, !3u32, !4u32); // 400 kHz (works for 8-bit or 16-bit MND)
    let hc = io::read32(sdhc_va + 0x78);
    io::write32(sdhc_va + 0x78, hc | 1 | (1 << 13));
    io::device_fence();
    let mut emmc = SdhciEmmc::new(MappedSdhci { base: sdhc_va + SDHCI_REG_OFFSET });
    // Ack any PWRCTL BUS_ON / IO_SIG_HIGH IRQ raised by enabling PWR_CTL = 0x0b.
    let mut pwr_st = 0u32;
    for _ in 0..5000 {
        let st = io::read32(sdhc_va + 0xdc);
        if st != 0 {
            pwr_st |= st;
            io::write32(sdhc_va + 0xe4, st);
            io::write32(sdhc_va + 0xe8, 0x05);
            io::device_fence();
        }
        if (emmc.present_state() & 3) == 0 && (emmc.reg(0x2c) & 2) != 0 && pwr_st != 0 {
            break;
        }
        core::hint::spin_loop();
    }
    println!(
        "hoki-audiod: SDHC1 hc={hc:#x}->1 pwr_st={pwr_st:#x} present={:#x} ctl={:#x} clk={:#x} vspec={:#x}",
        emmc.present_state(),
        emmc.reg(0x28),
        emmc.reg(0x2c),
        emmc.reg(0x10c),
    );
    match emmc.wake_emmc_sdr(2) {
        Ok(r5) => {
            set_sdcc1_apps_clk(sdcc_clk_va, 0x0000, 0, 0, 0); // 19.2 MHz XO SDR (8-bit -> ~19 MB/s)
            println!("hoki-audiod: eMMC 8-bit SDR wake OK (cmd5={r5:#x}, clk=19.2MHz)");
        }
        Err((step, st, pr, e)) => {
            println!("hoki-audiod: eMMC wake_emmc_sdr failed: step={step} st={st:#x} pr={pr:#x} err={e:?}");
            tel.stage = 1;
            return None;
        }
    }
    let (modem_lba, _) = match sdhci_emmc::find_gpt_partition(&mut emmc, "modem") {
        Ok(p) => p,
        Err(e) => {
            println!("hoki-audiod: GPT modem lookup failed: {e:?}");
            tel.stage = 1;
            return None;
        }
    };
    let fat = match Fat16::mount(&mut emmc, modem_lba) {
        Ok(f) => f,
        Err(e) => {
            println!("hoki-audiod: FAT16 mount on modem LBA {modem_lba} failed: {e:?}");
            tel.stage = 1;
            return None;
        }
    };
    let img_dir = match fat.find_in_root(&mut emmc, "IMAGE") {
        Ok(d) => d,
        Err(e) => {
            println!("hoki-audiod: /IMAGE dir missing: {e:?}");
            tel.stage = 1;
            return None;
        }
    };
    let mdt_ent = match fat.find_in_subdir(&mut emmc, img_dir.cluster, "ADSP.MDT") {
        Ok(e) => e,
        Err(e) => {
            println!("hoki-audiod: /IMAGE/ADSP.MDT missing: {e:?}");
            tel.stage = 1;
            return None;
        }
    };
    let mdt = match fat.read_cluster_chain(&mut emmc, mdt_ent.cluster, mdt_ent.size as usize) {
        Ok(b) => b,
        Err(e) => {
            println!("hoki-audiod: read ADSP.MDT failed: {e:?}");
            tel.stage = 1;
            return None;
        }
    };
    let (min_pa, span, segs) = match sdhci_emmc::parse_mdt_elf32(&mdt) {
        Ok(parsed) => parsed,
        Err(e) => {
            println!("hoki-audiod: parse ADSP.MDT failed: {e:?}");
            tel.stage = 1;
            return None;
        }
    };
    if (span as u64) > adsp_sz {
        println!("hoki-audiod: ADSP span {span:#x} exceeds region {adsp_sz:#x}");
        tel.stage = 1;
        return None;
    }

    // Stage ADSP.MDT at 0xbff3_0000 and call PAS_INIT_IMAGE + PAS_MEM_SETUP.
    nc_write_bytes(dma_va, DMA_MDT_OFF, &mdt);
    if let Err(e) = sys::secure_firmware(pas_h, PAS_OP_INIT_IMAGE, 0, 0, 0, 0) {
        println!("hoki-audiod: PAS_INIT_IMAGE failed: {e:?}");
        tel.stage = 2;
        return None;
    }
    if let Err(e) = sys::secure_firmware(pas_h, PAS_OP_MEM_SETUP, 0, 0, 0, 0) {
        println!("hoki-audiod: PAS_MEM_SETUP failed: {e:?}");
        tel.stage = 2;
        return None;
    }

    // Stream each loadable ELF segment (`ADSP.B02..B14`) directly into 0x8860_0000 + (p_pa - min_pa).
    let mut total_loaded = 0usize;
    for seg in &segs {
        let dst_off = (seg.p_pa - min_pa) as usize;
        if seg.p_filesz > 0 {
            let fname = format!("ADSP.B{:02}", seg.index);
            let ent = match fat.find_in_subdir(&mut emmc, img_dir.cluster, &fname) {
                Ok(e) => e,
                Err(e) => {
                    println!("hoki-audiod: {fname} missing: {e:?}");
                    tel.stage = 1;
                    return None;
                }
            };
            if let Err(e) = fat.stream_file(&mut emmc, ent, |off, chunk| {
                nc_write_bytes(adsp_va, dst_off + off, chunk);
            }) {
                println!("hoki-audiod: read {fname} failed: {e:?}");
                tel.stage = 1;
                return None;
            }
            total_loaded += seg.p_filesz as usize;
        }
        if seg.p_memsz > seg.p_filesz {
            nc_zero(adsp_va, dst_off + seg.p_filesz as usize, (seg.p_memsz - seg.p_filesz) as usize);
        }
    }
    let load_ms = sys::clock().saturating_sub(t0) / 1_000_000;
    println!(
        "hoki-audiod: loaded ADSP.MDT + {} segments ({} KiB) from eMMC in {} ms; calling PAS_AUTH_AND_RESET...",
        segs.len(),
        total_loaded / 1024,
        load_ms
    );

    // 3. Authenticate and boot Hexagon ADSP!
    if let Err(e) = sys::secure_firmware(pas_h, PAS_OP_AUTH_AND_RESET, 0, 0, 0, 0) {
        println!("hoki-audiod: PAS_AUTH_AND_RESET failed: {e:?}");
        tel.stage = 2;
        return None;
    }
    println!("hoki-audiod: Hexagon ADSP booted via TZ PAS! Waiting for SMD apr_audio_svc...");

    let mut hw = AudioHw {
        pas_h,
        smem: MappedSmem { smem_va, ipc_va },
        lpass_mux_va,
        dig_codec_va,
        dma_va,
        dma_phys: dma_phys as u32,
        smd_apr: None,
        token: 1,
        asm_map_handle: 0,
        adm_copp_id: 0,
        afe_started: false,
        asm_open: false,
        lsm_open: false,
        read_seq: 0,
        read_in_flight: false,
    };

    // 4. Poll SMEM partition (0, 2) for ADSP's `apr_audio_svc` SMD channel (up to 3 seconds).
    let mut found_ch = None;
    for _ in 0..300 {
        if let Some(ch) = SmdChannel::find(&hw.smem, SMEM_HOST_ADSP, SMD_EDGE_ADSP, APCS_IPC_ADSP_BIT, "apr_audio_svc") {
            found_ch = Some(ch);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let Some(mut ch) = found_ch else {
        println!("hoki-audiod: SMD apr_audio_svc did not appear within 3s");
        tel.stage = 3;
        return Some(hw);
    };
    ch.open(&mut hw.smem);
    let mut opened = false;
    for _ in 0..200 {
        if ch.step_open(&mut hw.smem) {
            opened = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    println!("hoki-audiod: SMD apr_audio_svc open={opened} (fifo={}B word={})", ch.fifo_size, ch.word_aligned);
    if !opened {
        tel.stage = 3;
        return Some(hw);
    }
    hw.smd_apr = Some(ch);

    // 5. Query Q6CORE GET_STATE to confirm live Hexagon ADSP APR messaging.
    let tc = hw.next_token();
    if let Some((op, pay)) = hw.send_apr_wait(&adsp_audio::cmd_core_get_state(tc), AVCS_CMDRSP_GET_STATE, 500) {
        let state = if pay.len() >= 4 {
            u32::from_le_bytes(pay[0..4].try_into().unwrap())
        } else {
            0
        };
        println!("hoki-audiod: Q6CORE GET_STATE op={op:#x} state={state:#x} -> ADSP ONLINE!");
        tel.adsp_online = true;
        tel.stage = 4;
    } else {
        println!("hoki-audiod: Q6CORE GET_STATE timed out");
        tel.stage = 3;
        return Some(hw);
    }

    // 6. Probe Q6LSM (Hexagon ADSP Listen Sound Model — low-power wake-word DSP service).
    let lsm_probes = [
        ("OPEN_TX(v2)", adsp_audio::cmd_lsm_open_tx(hw.next_token(), 2)),
        ("OPEN_TX_V2(0x12c0b)", adsp_audio::cmd_lsm_open_tx_v2(hw.next_token(), 0x0001_2c0b)),
        ("OPEN_TX_V2(0x12c0c)", adsp_audio::cmd_lsm_open_tx_v2(hw.next_token(), 0x0001_2c0c)),
        ("OPEN_TX_V2(0x12c0d)", adsp_audio::cmd_lsm_open_tx_v2(hw.next_token(), 0x0001_2c0d)),
    ];
    for (label, pkt) in &lsm_probes {
        if let Some((op, pay)) = hw.send_apr_wait(pkt, APR_BASIC_RSP_RESULT, 300) {
            let st = if pay.len() >= 8 {
                u32::from_le_bytes(pay[4..8].try_into().unwrap())
            } else {
                0xff
            };
            println!("hoki-audiod: Q6LSM {label} op={op:#x} status={st:#x}");
            if st == 0 {
                tel.lsm_ready = true;
                hw.lsm_open = true;
                break;
            }
        }
    }

    // 7. Bring up DMIC0 + Q6AFE + Q6ADM + Q6ASM capture stream!
    if hw.start_mic_pipeline(boot) {
        tel.mic_live = true;
        tel.stage = 5;
        hw.issue_next_read();
    }

    Some(hw)
}

fn push_bar(tel: &mut AudioTelemetry, dbfs_neg: u8) {
    for i in 0..15 {
        tel.bars[i] = tel.bars[i + 1];
    }
    // Logarithmic level meter: -90 dBFS -> 0%, -12 dBFS -> 100%.
    let above_floor = 90u8.saturating_sub(dbfs_neg) as u32;
    let bar = ((above_floor * 100) / 78).min(100) as u8;
    tel.bars[15] = bar;
}

fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("hoki-audiod: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    let client = boot.handle("audio");

    let mut tel = AudioTelemetry {
        capture_on: true,
        listen_armed: true,
        dbfs_neg: 96,
        ..AudioTelemetry::default()
    };

    let mut hw = if boot.handle("resource/hoki-adsp-pas").is_some() {
        boot_adsp_hardware(&boot, &mut tel)
    } else {
        println!("hoki-audiod: run {} (no ADSP grants; QEMU/simulated mic mode)", service.start());
        None
    };

    let Ok(wake) = sys::notify_create() else {
        return 1;
    };
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP_BIT);
    }
    if let Some(ch) = client {
        let _ = sys::channel_bind(ch, wake, CLIENT_BIT);
    }

    let mut prev_voice = false;
    let mut tick: u32 = 0;

    loop {
        if service.stop_requested() {
            if let Some(h) = hw.as_mut() {
                h.shutdown();
            }
            println!("hoki-audiod: stopped cleanly (ADSP quiesced)");
            return 0;
        }

        // Handle IPC requests from oscar-watch.
        if let Some(ch) = client {
            let mut buf = [0u8; 64];
            let mut hs = [Handle(0); 4];
            while let Ok((n, nh)) = sys::channel_read(ch, &mut buf, &mut hs, 0) {
                for h in &hs[..nh] {
                    let _ = sys::close(*h);
                }
                if n >= AUDIO_REQ_BYTES
                    && let Some(req) = AudioRequest::decode(&buf[..n])
                {
                    match req {
                        AudioRequest::GetStatus => {}
                        AudioRequest::SetCapture { active } => tel.capture_on = active,
                        AudioRequest::SetListen { armed } => tel.listen_armed = armed,
                        AudioRequest::ResetWakeCount => tel.wake_count = 0,
                    }
                    let _ = sys::channel_write(ch, &tel.encode(), &[]);
                }
            }
        }

        // Poll real PCM frames from ADSP Q6ASM (or gently simulate in QEMU mode).
        if let Some(h) = hw.as_mut() {
            if tel.mic_live && (tel.capture_on || tel.listen_armed) {
                if let Some(m) = h.poll_pcm() {
                    tel.rms_level = m.rms_level;
                    tel.peak_level = m.peak_level;
                    tel.dbfs_neg = m.dbfs_neg;
                    tel.voice_active = m.voice_active;
                    tel.frame_count = tel.frame_count.wrapping_add(1);
                    if tel.listen_armed && m.voice_active && !prev_voice {
                        tel.wake_count = tel.wake_count.wrapping_add(1);
                    }
                    prev_voice = m.voice_active;
                    push_bar(&mut tel, m.dbfs_neg);
                    h.issue_next_read();
                } else if !h.read_in_flight {
                    h.issue_next_read();
                }
            }
        } else if tel.capture_on || tel.listen_armed {
            // Subtle deterministic ambient simulation in QEMU VM mode.
            let phase = (tick % 32) as u16;
            let wave = if phase < 16 { phase } else { 32 - phase };
            tel.rms_level = 180 + wave * 45;
            tel.peak_level = tel.rms_level * 2;
            tel.dbfs_neg = 42u8.saturating_sub((wave as u8) / 2);
            tel.frame_count = tel.frame_count.wrapping_add(1);
            let dbfs = tel.dbfs_neg;
            push_bar(&mut tel, dbfs);
        }

        tick = tick.wrapping_add(1);
        match sys::notify_wait(wake, sys::clock().saturating_add(20_000_000)) {
            Ok(_) | Err(Error::TimedOut) => {}
            Err(_) => {
                if let Some(h) = hw.as_mut() {
                    h.shutdown();
                }
                return 1;
            }
        }
    }
}
