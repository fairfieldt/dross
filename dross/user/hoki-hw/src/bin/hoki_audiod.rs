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

use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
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
        self, ADM_CMDRSP_DEVICE_OPEN_V5, AFE_PORT_QUATERNARY_MI2S_RX, AFE_PORT_SLIMBUS_7_RX,
        AFE_PORT_SLIMBUS_7_TX, AFE_PORT_TERTIARY_MI2S_TX, AFE_SLIMBUS_DEVICE_1,
        APR_BASIC_RSP_RESULT, APR_RSP_ACCEPTED, ASM_BT_RX_PORT,
        ASM_BT_TX_PORT, ASM_CMDRSP_SHARED_MEM_MAP_REGIONS, ASM_DATA_EVENT_READ_DONE_V2,
        ASM_DATA_EVENT_WRITE_DONE_V2, ASM_PORT, ASM_RX_PORT, AVCS_CMDRSP_GET_STATE, AprHeader,
        LPASS_CLK_ID_INTERNAL_DIGITAL_CODEC_CORE, LPASS_CLK_ID_QUAD_MI2S_IBIT,
        LPASS_CLK_ID_TER_MI2S_IBIT, PERIOD_BYTES, SAMPLE_RATE,
    },
    bt_watch::{
        BT_REQ_BYTES, BtDeviceInfo, BtRequest, BtState, BtTelemetry, BtWatch, BtWatchEvent,
        ScoFormat,
    },
    config_store::{self, ChatPersistedConfig, WatchConfig},
    gnss_client::{
        GPS_REQ_BYTES, GPS_STATE_BOOTING, GPS_STATE_FAILED, GPS_STATE_OFF, GPS_STATE_SEARCHING,
        GnssClient, GpsRequest,
        GpsSnapshot, LOCAL_NODE, MODEM_SMD_CHANNEL, MODEM_SMD_EDGE, MODEM_SMD_IPC_BIT,
        MODEM_SMEM_HOST, MODEM_SMP2P_INBOUND_ITEM, MODEM_SMP2P_IPC_BIT, MODEM_SMP2P_OUTBOUND_ITEM,
        ModemSmp2p,
    },
    mss_q6v5::{self, MssError, MssRegs},
    pn544_nfc::{self, NfcBus, PN544_I2C_ADDR},
    protocol::{
        AUDIO_REQ_BYTES, AudioRequest, AudioTelemetry, PCM_HEADER_BYTES, PCM_MAGIC,
        PCM_OP_CFG_LOAD, PCM_OP_CFG_SAVE, PCM_OP_FLUSH_SPK, PCM_OP_MIC_FRAME, PCM_OP_SCO_STATE,
        PCM_OP_SET_ROUTE, PCM_OP_SET_STREAMING, PCM_OP_SPK_FRAME, WIFI_REQ_BYTES, WifiLinkStage,
        WifiRequest, WifiTelemetry,
    },
    qup_i2c::{I2cError, QupI2c, QupRegs},
    qup_spi::{QupSpi, QupSpiRegs},
    sdhci_emmc::{self, Ext4Ro, Fat16, SDHCI_REG_OFFSET, SdhciEmmc, SdhciRegs},
    slimbus_bt::{
        self, SCO_RX_SHARED_CHAN, SCO_TX_SHARED_CHAN, SlimBank, SlimNgd, SlimQmiClient,
        Wcn3990SlimInfo,
    },
    smd::{
        self, APCS_IPC_ADSP_BIT, APCS_IPC_RPM_BIT, APCS_IPC_WCNSS_BIT, SMD_EDGE_ADSP,
        SMD_EDGE_RPM, SMD_EDGE_WCNSS, SMEM_AUX_FLAG, SMEM_HOST_ADSP, SMEM_HOST_GLOBAL,
        SMEM_HOST_WCNSS, SmdChannel, SmemAccess, WCNSS_CBC_COMPLETE_IND, WCNSS_DOWNLOAD_NV_RESP,
        WCNSS_NV_FRAGMENT_SIZE, WCNSS_VERSION_REQ,
    },
    tfa9897::{self, TFA9897_I2C_ADDR, TfaBus, TfaStatus},
    uartdm::{
        self, GCC_BLSP2_UART2_APPS_CBCR, GCC_BLSP2_UART2_CFG_RCGR, GCC_BLSP2_UART2_CMD_RCGR,
        GCC_BLSP2_UART2_D, GCC_BLSP2_UART2_M, GCC_BLSP2_UART2_N, UartDm, UartDmRegs,
    },
    wcn36xx::{
        ChipVariant,
        dxe::{DxeDma, DxeIo},
        station::{
            CHANNELS_2GHZ, CHANNELS_5GHZ_NON_DFS, HalTransport, Security, StationEvent,
            StationState, Wcn36xxStation,
        },
    },
};
use oscar_ethernet::{Info as EthInfo, Link as EthLink, MAX_PACKET as ETH_MAX_PACKET, Packet as EthPacket};
use qca_bt::{
    startup::{Config as QcaStartupConfig, Startup as QcaStartup, Step as QcaStep},
    tlv::PatchHeader,
};
use qcom_ipc::smp2p;
use qcom_loc::session::Config as LocConfig;
use qcom_rmtfs::{image::Images as RmtfsImages, plan::Geometry as RmtfsGeometry, service::Service as RmtfsService};
use wcn3990::file_service::Memory as RmtfsMemory;

static STOP_WORKERS: AtomicBool = AtomicBool::new(false);
static WIFI_STOPPED: AtomicBool = AtomicBool::new(true);
/// True while Wi-Fi has a target SSID and is actively scanning/associating/handshaking,
/// so background BT paging waits and never jams 2.4 GHz Wi-Fi scans or EAPOL frames.
static WIFI_BUSY: AtomicBool = AtomicBool::new(false);
static BT_STOPPED: AtomicBool = AtomicBool::new(true);
static GNSS_STOPPED: AtomicBool = AtomicBool::new(true);

const PAS_ID_MODEM: u64 = 5;

dross_rt::main!(main);

const STOP_BIT: u64 = 1;
const CLIENT_BIT: u64 = 2;
const PCM_BIT: u64 = 4;
const BT_SCO_BIT: u64 = 8;

const SPK_SLOTS: usize = 4;
const SPK_SLOT_BYTES: usize = 4096;
const SPK_MAX_IN_FLIGHT: u8 = 3;
// BT CVSD 8 kHz uses 1600 B per 100 ms -> 8 slots x 2048 B fits inside the 16 KiB DMA_BT_RX_OFF window,
// keeping up to 600 ms in-flight in Q6ASM to absorb 2.4 GHz Wi-Fi/BT jitter without underruns.
const BT_SPK_SLOTS: usize = 8;
const BT_SPK_SLOT_BYTES: usize = 2048;
const BT_SPK_MAX_IN_FLIGHT: u8 = 6;
const SPK_QUEUE_MAX: usize = 160;

const PAS_OP_SUPPORTED: u64 = 0;
const PAS_OP_INIT_IMAGE: u64 = 1;
const PAS_OP_MEM_SETUP: u64 = 2;
const PAS_OP_AUTH_AND_RESET: u64 = 3;
const PAS_OP_SHUTDOWN: u64 = 4;

const PAS_ID_ADSP: u64 = 1;
const PAS_ID_WCNSS: u64 = 6;

// Offsets inside the 256 KiB Normal-NC `hoki-audio-dma` pool (`0xbff3_0000`):
const DMA_MDT_OFF: usize = 0x0000;     // 64 KiB for ADSP.MDT staging
const DMA_PCM_OFF: usize = 0x20000;    // 0xbff5_0000, 16 KiB watch DMIC0 capture buffer
const DMA_BT_TX_OFF: usize = 0x24000;  // 0xbff5_4000, 16 KiB BT headset mic capture buffer
const DMA_SPK_OFF: usize = 0x28000;    // 0xbff5_8000, 16 KiB watch speaker playback buffer
const DMA_BT_RX_OFF: usize = 0x2c000;  // 0xbff5_c000, 16 KiB BT headset speaker playback buffer
const DMA_PCM_MAP_SIZE: u32 = 0x10000; // 64 KiB mapped into Q6ASM (0x20000..0x30000)
const CHIME_BYTES: usize = 15_360;     // 480 ms @ 16 kHz / 16-bit mono (fits inside 16 KiB)

// TLMM per-pin config for DMIC0 (`GPIO 89` = dmic0_clk, `GPIO 90` = dmic0_data):
// func=1, drive=8mA (3 << 6), pull=none (0) -> 0x00c4
const TLMM_DMIC0_ACTIVE_CTL: u32 = (3 << 6) | (1 << 2);
// Quat MI2S SCK/WS (GPIO 94/95): func=2 (sec_mi2s), drive=8mA -> 0x00c8
const TLMM_QUAT_SCK_WS_CTL: u32 = (3 << 6) | (2 << 2);
// Quat MI2S DOUT/DIN (GPIO 12/13): func=3 (sec_mi2s), drive=8mA -> 0x00cc
const TLMM_QUAT_DATA_CTL: u32 = (3 << 6) | (3 << 2);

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
    rpm_msg_va: u64,
    ipc_va: u64,
}

impl MappedSmem {
    fn addr(&self, offset: usize) -> u64 {
        if (offset & SMEM_AUX_FLAG) != 0 {
            self.rpm_msg_va + (offset & !SMEM_AUX_FLAG) as u64
        } else {
            self.smem_va + offset as u64
        }
    }
}

impl SmemAccess for MappedSmem {
    fn read32(&self, offset: usize) -> u32 {
        io::device_fence();
        unsafe { (self.addr(offset) as *const u32).read_volatile() }
    }
    fn write32(&mut self, offset: usize, value: u32) {
        unsafe { (self.addr(offset) as *mut u32).write_volatile(value) };
        io::device_fence();
    }
    fn read8(&self, offset: usize) -> u8 {
        io::device_fence();
        unsafe { (self.addr(offset) as *const u8).read_volatile() }
    }
    fn write8(&mut self, offset: usize, value: u8) {
        unsafe { (self.addr(offset) as *mut u8).write_volatile(value) };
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

struct MappedSlim {
    base: u64,
}

impl SlimBank for MappedSlim {
    fn read32(&mut self, offset: u32) -> u32 {
        io::device_fence();
        let v = io::read32(self.base + offset as u64);
        io::device_fence();
        v
    }
    fn write32(&mut self, offset: u32, value: u32) {
        io::write32(self.base + offset as u64, value);
        io::device_fence();
    }
    fn delay_us(&mut self, us: u32) {
        thread::sleep(Duration::from_nanos(u64::from(us).max(50) * 1_000));
    }
}

struct AudioHw {
    pas_h: Handle,
    smem: MappedSmem,
    lpass_mux_va: Option<u64>,
    dig_codec_va: Option<u64>,
    slimbus_va: Option<u64>,
    i2c2_va: Option<u64>,
    dma_va: u64,
    dma_phys: u32,
    smd_apr: Option<SmdChannel>,
    smd_adsp_ipcrtr: Option<SmdChannel>,
    smd_wcnss: Option<SmdChannel>,
    smd_bt: Option<SmdChannel>,
    slim_qmi: Option<SlimQmiClient>,
    slim_ngd: Option<SlimNgd<MappedSlim>>,
    wcn_slim: Option<Wcn3990SlimInfo>,
    token: u32,
    asm_map_handle: u32,
    adm_copp_id: u16,
    adm_rx_copp_id: u16,
    afe_started: bool,
    afe_rx_started: bool,
    asm_open: bool,
    asm_rx_open: bool,
    lsm_open: bool,
    // Bidirectional Bluetooth headset SLIMbus (`SLIMBUS_7_TX`/`RX`) + ADSP ASM sessions 3/4
    bt_slim_dev_id: u16,
    bt_afe_tx_started: bool,
    bt_afe_rx_started: bool,
    bt_adm_tx_copp_id: u16,
    bt_adm_rx_copp_id: u16,
    bt_asm_tx_open: bool,
    bt_asm_rx_open: bool,
    bt_sco_tx_open: bool,
    bt_sco_rx_open: bool,
    bt_read_seq: u32,
    bt_write_seq: u32,
    bt_read_in_flight: bool,
    bt_sco_rate: u32,
    bt_spk_queue: VecDeque<Vec<u8>>,
    bt_spk_in_flight: u8,
    bt_spk_slot: usize,
    bt_spk_done: u32,
    bt_spk_prebuf_since_ms: u64,
    bt_spk_bypass_prebuf: bool,
    tfa_present: bool,
    tfa_spk_active: bool,
    spk_queue: VecDeque<Vec<u8>>,
    spk_in_flight: u8,
    spk_slot: usize,
    spk_done: u32,
    spk_last_done_ms: u64,
    wcnss_booted: bool,
    read_seq: u32,
    write_seq: u32,
    read_in_flight: bool,
    emmc: Option<SdhciEmmc<MappedSdhci>>,
    cache_range: Option<(u64, u64)>,
    watch_cfg: WatchConfig,
    watch_cfg_gen: u32,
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
                    if h.opcode == ASM_DATA_EVENT_READ_DONE_V2 {
                        if h.src_port == ASM_PORT || h.dst_port == ASM_PORT {
                            self.read_in_flight = false;
                        } else if h.src_port == ASM_BT_TX_PORT || h.dst_port == ASM_BT_TX_PORT {
                            self.bt_read_in_flight = false;
                        }
                    } else if h.opcode == ASM_DATA_EVENT_WRITE_DONE_V2 {
                        if h.src_port == ASM_RX_PORT || h.dst_port == ASM_RX_PORT {
                            self.spk_in_flight = self.spk_in_flight.saturating_sub(1);
                            self.spk_done = self.spk_done.saturating_add(1);
                            self.spk_last_done_ms = sys::clock() / 1_000_000;
                        } else if h.src_port == ASM_BT_RX_PORT || h.dst_port == ASM_BT_RX_PORT {
                            self.bt_spk_in_flight = self.bt_spk_in_flight.saturating_sub(1);
                            self.bt_spk_done = self.bt_spk_done.saturating_add(1);
                        }
                    }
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
        self.set_tfa_spk_power(false);
        self.stop_bt_audio_pipeline();
        if let (Some(qmi), Some(ch)) = (self.slim_qmi.as_mut(), self.smd_adsp_ipcrtr.as_mut()) {
            let _ = qmi.send_power_req(false);
            for pkt in qmi.take_tx() {
                let _ = ch.send_packet(&mut self.smem, &pkt);
            }
            thread::sleep(Duration::from_millis(20));
            ch.close(&mut self.smem);
        }
        if self.asm_rx_open {
            if let Some(i2c2) = self.i2c2_va
                && self.tfa_present
            {
                let mut tfa = I2cTfa(QupI2c::new(MappedQup { base: i2c2 }, 19_200_000, 100_000));
                let _ = tfa9897::set_power(&mut tfa, false);
            }
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_asm_close_rx(t), APR_BASIC_RSP_RESULT, 100);
            self.asm_rx_open = false;
        }
        if self.adm_rx_copp_id != 0 {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_adm_close(t, self.adm_rx_copp_id), APR_BASIC_RSP_RESULT, 100);
            self.adm_rx_copp_id = 0;
        }
        if self.afe_rx_started {
            let t = self.next_token();
            let _ = self.send_apr_wait(
                &adsp_audio::cmd_afe_device_run(t, AFE_PORT_QUATERNARY_MI2S_RX, false),
                APR_BASIC_RSP_RESULT,
                100,
            );
            self.afe_rx_started = false;
        }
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
        let _ = sys::secure_firmware(self.pas_h, PAS_OP_SHUTDOWN, PAS_ID_ADSP, 0, 0, 0);
        STOP_WORKERS.store(true, Ordering::SeqCst);
        for _ in 0..120 {
            if WIFI_STOPPED.load(Ordering::SeqCst)
                && BT_STOPPED.load(Ordering::SeqCst)
                && GNSS_STOPPED.load(Ordering::SeqCst)
            {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        if self.wcnss_booted {
            if let Some(ch) = self.smd_bt.as_mut() {
                ch.close(&mut self.smem);
            }
            if let Some(ch) = self.smd_wcnss.as_mut() {
                ch.close(&mut self.smem);
            }
            let _ = sys::secure_firmware(self.pas_h, PAS_OP_SHUTDOWN, PAS_ID_WCNSS, 0, 0, 0);
            self.wcnss_booted = false;
        }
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

    fn start_speaker_pipeline(&mut self, boot: &Bootstrap, tel: &mut AudioTelemetry) -> bool {
        if !self.tfa_present || self.asm_map_handle == 0 {
            return false;
        }
        for pin in ["hoki-gpio94", "hoki-gpio95"] {
            if let Some(va) = map_physical(boot, pin) {
                io::write32(va, TLMM_QUAT_SCK_WS_CTL);
                io::device_fence();
            }
        }
        for pin in ["hoki-gpio12", "hoki-gpio13"] {
            if let Some(va) = map_physical(boot, pin) {
                io::write32(va, TLMM_QUAT_DATA_CTL);
                io::device_fence();
            }
        }
        if let Some(mux) = self.lpass_mux_va {
            let cur = io::read32(mux);
            io::write32(mux, cur | (1 << 17) | (1 << 1));
            io::device_fence();
        }
        let t1 = self.next_token();
        let clk = self.send_apr_wait(
            &adsp_audio::cmd_afe_clock_set(t1, AFE_PORT_QUATERNARY_MI2S_RX, LPASS_CLK_ID_QUAD_MI2S_IBIT, 512_000, true),
            APR_BASIC_RSP_RESULT,
            250,
        );
        let t2 = self.next_token();
        let cfg = self.send_apr_wait(
            &adsp_audio::cmd_afe_i2s_config(t2, AFE_PORT_QUATERNARY_MI2S_RX, SAMPLE_RATE),
            APR_BASIC_RSP_RESULT,
            250,
        );
        let t3 = self.next_token();
        let start = self.send_apr_wait(
            &adsp_audio::cmd_afe_device_run(t3, AFE_PORT_QUATERNARY_MI2S_RX, true),
            APR_BASIC_RSP_RESULT,
            250,
        );
        println!(
            "hoki-audiod: AFE QUATERNARY_MI2S_RX clk={:?} cfg={:?} start={:?}",
            apr_basic_status(&clk),
            apr_basic_status(&cfg),
            apr_basic_status(&start)
        );
        if apr_basic_status(&start) != Some(0) {
            return false;
        }
        self.afe_rx_started = true;

        let t4 = self.next_token();
        if apr_basic_status(&self.send_apr_wait(&adsp_audio::cmd_asm_open_write(t4), APR_BASIC_RSP_RESULT, 300)) != Some(0) {
            println!("hoki-audiod: ASM OPEN_WRITE failed");
            return false;
        }
        self.asm_rx_open = true;

        let t5 = self.next_token();
        let Some((cop, cpay)) = self.send_apr_wait(
            &adsp_audio::cmd_adm_open_rx(t5, AFE_PORT_QUATERNARY_MI2S_RX, SAMPLE_RATE),
            ADM_CMDRSP_DEVICE_OPEN_V5,
            300,
        ) else {
            println!("hoki-audiod: ADM OPEN_RX timed out");
            return false;
        };
        if cop != ADM_CMDRSP_DEVICE_OPEN_V5 || cpay.len() < 8 {
            println!("hoki-audiod: ADM OPEN_RX rejected op={cop:#x}");
            return false;
        }
        self.adm_rx_copp_id = u32::from_le_bytes(cpay[4..8].try_into().unwrap()) as u16;

        let t6 = self.next_token();
        let route_r = self.send_apr_wait(&adsp_audio::cmd_adm_route_rx(t6, self.adm_rx_copp_id), APR_BASIC_RSP_RESULT, 250);
        let t7 = self.next_token();
        let fmt_r = self.send_apr_wait(&adsp_audio::cmd_asm_media_fmt_pcm(t7, SAMPLE_RATE), APR_BASIC_RSP_RESULT, 250);
        let t8 = self.next_token();
        let run_r = self.send_apr_wait(&adsp_audio::cmd_asm_run_rx(t8), APR_BASIC_RSP_RESULT, 250);

        let mut chime = alloc::vec![0u8; CHIME_BYTES];
        adsp_audio::generate_chime_pcm(&mut chime);
        nc_write_bytes(self.dma_va, DMA_SPK_OFF, &chime);

        if let Some(i2c2) = self.i2c2_va {
            let mut tfa = I2cTfa(QupI2c::new(MappedQup { base: i2c2 }, 19_200_000, 100_000));
            if let Ok(raw_on) = tfa9897::set_power(&mut tfa, true) {
                thread::sleep(Duration::from_millis(10));
                let raw2 = tfa.read_reg16(tfa9897::REG_STATUS).unwrap_or(raw_on);
                let st = TfaStatus::decode(tel.tfa_rev, raw2);
                tel.tfa_status = raw2;
                println!(
                    "hoki-audiod: TFA9897 speaker live! copp={} route={:?} fmt={:?} run={:?} st={:#x} (vdds={} pll={} clk={} amp={})",
                    self.adm_rx_copp_id,
                    apr_basic_status(&route_r),
                    apr_basic_status(&fmt_r),
                    apr_basic_status(&run_r),
                    raw2,
                    st.vdds,
                    st.pll_locked,
                    st.clk_stable,
                    st.amp_switching
                );
                let _ = tfa9897::set_power(&mut tfa, false);
            }
        }
        apr_basic_status(&run_r) == Some(0)
    }

    fn play_chime(&mut self, tel: &mut AudioTelemetry) {
        if !self.asm_rx_open || !self.tfa_present {
            return;
        }
        if let Some(i2c2) = self.i2c2_va {
            let mut tfa = I2cTfa(QupI2c::new(MappedQup { base: i2c2 }, 19_200_000, 100_000));
            if let Ok(raw) = tfa9897::set_power(&mut tfa, true) {
                tel.tfa_status = raw;
            }
        }
        self.write_seq = self.write_seq.wrapping_add(1).max(1);
        let t = self.next_token();
        let spk_phys = self.dma_phys.wrapping_add(DMA_SPK_OFF as u32);
        let pkt = adsp_audio::cmd_asm_write(t, spk_phys, self.asm_map_handle, CHIME_BYTES as u32, self.write_seq);
        let rsp = self.send_apr_wait(&pkt, ASM_DATA_EVENT_WRITE_DONE_V2, 700);
        println!("hoki-audiod: speaker chime #{} write_done={}", self.write_seq, rsp.is_some());
        if let Some(i2c2) = self.i2c2_va {
            let mut tfa = I2cTfa(QupI2c::new(MappedQup { base: i2c2 }, 19_200_000, 100_000));
            let _ = tfa9897::set_power(&mut tfa, false);
        }
        self.tfa_spk_active = false;
    }

    fn persist_watch_cfg(&mut self) {
        let (Some(emmc), Some((first, last))) = (self.emmc.as_mut(), self.cache_range) else {
            return;
        };
        match config_store::save_watch_config(emmc, first, last, &self.watch_cfg, self.watch_cfg_gen) {
            Ok(g) => {
                self.watch_cfg_gen = g;
                println!(
                    "hoki-audiod: saved WatchConfig to eMMC cache (gen={g} wifi={} bt={} openai_key_len={} route={})",
                    !self.watch_cfg.wifi_ssid.is_empty(),
                    self.watch_cfg.bt_peer.is_some(),
                    self.watch_cfg.openai_api_key.len(),
                    self.watch_cfg.audio_route,
                );
            }
            Err(e) => {
                println!("hoki-audiod: failed to save WatchConfig to eMMC cache: {e:?}");
            }
        }
    }

    fn set_tfa_spk_power(&mut self, on: bool) {
        if !self.tfa_present || self.tfa_spk_active == on {
            return;
        }
        if let Some(i2c2) = self.i2c2_va {
            let mut tfa = I2cTfa(QupI2c::new(MappedQup { base: i2c2 }, 19_200_000, 100_000));
            let _ = tfa9897::set_power(&mut tfa, on);
            if on {
                thread::sleep(Duration::from_millis(8));
            }
            self.tfa_spk_active = on;
        }
    }

    fn enqueue_spk_pcm_16k(&mut self, pcm_bytes: &[u8]) {
        if !self.asm_rx_open || !self.tfa_present || pcm_bytes.is_empty() {
            return;
        }
        for chunk in pcm_bytes.chunks(SPK_SLOT_BYTES) {
            if self.spk_queue.len() >= SPK_QUEUE_MAX {
                self.spk_queue.pop_front();
            }
            self.spk_queue.push_back(chunk.to_vec());
        }
        self.pump_spk_tx();
    }

    fn pump_spk_tx(&mut self) {
        if !self.asm_rx_open || !self.tfa_present {
            self.spk_queue.clear();
            return;
        }
        while self.spk_in_flight < SPK_MAX_IN_FLIGHT {
            let Some(chunk) = self.spk_queue.pop_front() else {
                break;
            };
            self.set_tfa_spk_power(true);
            let slot = self.spk_slot % SPK_SLOTS;
            self.spk_slot = self.spk_slot.wrapping_add(1);
            let off = DMA_SPK_OFF + slot * SPK_SLOT_BYTES;
            nc_write_bytes(self.dma_va, off, &chunk);
            self.write_seq = self.write_seq.wrapping_add(1).max(1);
            let t = self.next_token();
            let spk_phys = self.dma_phys.wrapping_add(off as u32);
            let pkt = adsp_audio::cmd_asm_write_port_stream(
                ASM_RX_PORT,
                t,
                spk_phys,
                self.asm_map_handle,
                chunk.len() as u32,
                self.write_seq,
            );
            if let Some(ch) = self.smd_apr.as_mut()
                && ch.send_packet(&mut self.smem, &pkt)
            {
                self.spk_in_flight = self.spk_in_flight.saturating_add(1);
            } else {
                self.spk_queue.push_front(chunk);
                break;
            }
        }
    }

    fn enqueue_bt_pcm_8k(&mut self, pcm_bytes: &[u8], attenuate_cvsd: bool, immediate: bool) {
        if !self.bt_asm_rx_open || self.bt_adm_rx_copp_id == 0 || pcm_bytes.is_empty() {
            return;
        }
        // Attenuate full-scale 0 dBFS speech by ~-8 dB (* 2 / 5, soft-clamped to +/-14000) before
        // WCN3990's 8 kHz CVSD 1-bit delta modulator to eliminate CVSD slope-overload clipping.
        let mut atten = Vec::new();
        let out_bytes: &[u8] = if attenuate_cvsd {
            atten.reserve(pcm_bytes.len());
            for pair in pcm_bytes.chunks_exact(2) {
                let s = i16::from_le_bytes([pair[0], pair[1]]) as i32;
                let scaled = ((s * 2) / 5).clamp(-14_000, 14_000) as i16;
                atten.extend_from_slice(&scaled.to_le_bytes());
            }
            &atten
        } else {
            pcm_bytes
        };
        if immediate {
            self.bt_spk_bypass_prebuf = true;
        }
        for chunk in out_bytes.chunks(BT_SPK_SLOT_BYTES) {
            if self.bt_spk_queue.len() >= SPK_QUEUE_MAX {
                self.bt_spk_queue.pop_front();
            }
            self.bt_spk_queue.push_back(chunk.to_vec());
        }
        self.pump_bt_spk_tx();
    }

    fn enqueue_bt_pcm_16k(&mut self, pcm_bytes: &[u8], attenuate_cvsd: bool, immediate: bool) {
        if !self.bt_asm_rx_open || self.bt_adm_rx_copp_id == 0 || pcm_bytes.is_empty() {
            return;
        }
        if self.bt_sco_rate == 8_000 {
            let mut in_16k = Vec::with_capacity(pcm_bytes.len() / 2);
            for pair in pcm_bytes.chunks_exact(2) {
                in_16k.push(i16::from_le_bytes([pair[0], pair[1]]));
            }
            let mut out_8k = Vec::with_capacity(in_16k.len() / 2);
            hoki_hw::bt_watch::downsample_16k_to_8k(&in_16k, &mut out_8k);
            let mut down_bytes = Vec::with_capacity(out_8k.len() * 2);
            for s in out_8k {
                down_bytes.extend_from_slice(&s.to_le_bytes());
            }
            self.enqueue_bt_pcm_8k(&down_bytes, attenuate_cvsd, immediate);
        } else {
            self.enqueue_bt_pcm_8k(pcm_bytes, attenuate_cvsd, immediate);
        }
    }

    fn pump_bt_spk_tx(&mut self) {
        if !self.bt_asm_rx_open || self.bt_adm_rx_copp_id == 0 {
            self.bt_spk_queue.clear();
            self.bt_spk_prebuf_since_ms = 0;
            self.bt_spk_bypass_prebuf = false;
            return;
        }
        if self.bt_spk_queue.is_empty() {
            if self.bt_spk_in_flight == 0 {
                self.bt_spk_prebuf_since_ms = 0;
                self.bt_spk_bypass_prebuf = false;
            }
            return;
        }
        // Jitter pre-buffer: when starting from idle, wait for 3 chunks (300 ms) or 220 ms
        // so 2.4 GHz Wi-Fi/BT jitter never starves Q6ASM right after the first packet.
        if self.bt_spk_in_flight == 0 && !self.bt_spk_bypass_prebuf && self.bt_spk_queue.len() < 3 {
            let now = sys::clock() / 1_000_000;
            if self.bt_spk_prebuf_since_ms == 0 {
                self.bt_spk_prebuf_since_ms = now;
                return;
            }
            if now.saturating_sub(self.bt_spk_prebuf_since_ms) < 220 {
                return;
            }
        }
        self.bt_spk_prebuf_since_ms = 0;
        self.bt_spk_bypass_prebuf = false;
        while self.bt_spk_in_flight < BT_SPK_MAX_IN_FLIGHT {
            let Some(chunk) = self.bt_spk_queue.pop_front() else {
                break;
            };
            let slot = self.bt_spk_slot % BT_SPK_SLOTS;
            self.bt_spk_slot = self.bt_spk_slot.wrapping_add(1);
            let off = DMA_BT_RX_OFF + slot * BT_SPK_SLOT_BYTES;
            nc_write_bytes(self.dma_va, off, &chunk);
            self.bt_write_seq = self.bt_write_seq.wrapping_add(1).max(1);
            let t = self.next_token();
            let phys = self.dma_phys.wrapping_add(off as u32);
            let pkt = adsp_audio::cmd_asm_write_port_stream(
                ASM_BT_RX_PORT,
                t,
                phys,
                self.asm_map_handle,
                chunk.len() as u32,
                self.bt_write_seq,
            );
            if let Some(ch) = self.smd_apr.as_mut()
                && ch.send_packet(&mut self.smem, &pkt)
            {
                self.bt_spk_in_flight = self.bt_spk_in_flight.saturating_add(1);
                if matches!(self.bt_write_seq, 2 | 3 | 4 | 10 | 20) || self.bt_write_seq % 40 == 0 {
                    println!(
                        "hoki-slim: BT SPK queued #{} ({}B @ {}Hz, inflight={} q={} done={})",
                        self.bt_write_seq,
                        chunk.len(),
                        self.bt_sco_rate,
                        self.bt_spk_in_flight,
                        self.bt_spk_queue.len(),
                        self.bt_spk_done
                    );
                }
            } else {
                self.bt_spk_queue.push_front(chunk);
                break;
            }
        }
    }

    fn enqueue_bt_ready_chirp(&mut self) {
        // Gentle 180 ms 2-note ready chirp (660 Hz -> 880 Hz) sent ONLY to BT earbuds when eSCO comes up.
        let mut chirp = alloc::vec![0u8; 5_760]; // 180 ms @ 16 kHz mono s16le
        let total = chirp.len() / 2;
        let half_len = total / 2;
        for i in 0..total {
            let freq: u32 = if i < half_len { 660 } else { 880 };
            let local = if i < half_len { i } else { i - half_len };
            let period = (SAMPLE_RATE / freq).max(4) as usize;
            let ph = local % period;
            let p2 = period / 2;
            let tri: i32 = if ph < p2 {
                -1000 + (2000 * ph as i32) / (p2 as i32)
            } else {
                1000 - (2000 * (ph - p2) as i32) / (p2 as i32)
            };
            let env: i32 = if local < 160 {
                (local as i32 * 600) / 160
            } else {
                ((half_len.saturating_sub(local) as i32) * 600) / (half_len as i32)
            };
            let s = ((tri * env) / 100).clamp(-6_000, 6_000) as i16;
            chirp[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
        }
        self.enqueue_bt_pcm_16k(&chirp, false, true);
    }

    fn clear_playback_queues(&mut self) {
        self.spk_queue.clear();
        self.bt_spk_queue.clear();
        self.bt_spk_prebuf_since_ms = 0;
        self.bt_spk_bypass_prebuf = false;
    }

    /// Power up ADSP's SLIMbus controller via QMI `0x0301` over ADSP SMD `IPCRTR`,
    /// then initialize the register-mode NGD (`0x0c14_0000`) as a satellite.
    fn init_slimbus_controller(&mut self) {
        let Some(mut ch) = SmdChannel::find(&self.smem, SMEM_HOST_ADSP, SMD_EDGE_ADSP, APCS_IPC_ADSP_BIT, "IPCRTR")
            .or_else(|| SmdChannel::find(&self.smem, SMEM_HOST_GLOBAL, SMD_EDGE_ADSP, APCS_IPC_ADSP_BIT, "IPCRTR"))
        else {
            println!("hoki-slim: ADSP SMD IPCRTR not found");
            return;
        };
        ch.open(&mut self.smem);
        let mut opened = false;
        for _ in 0..200 {
            if ch.step_open(&mut self.smem) {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        println!("hoki-slim: ADSP SMD IPCRTR open={opened} (fifo={}B)", ch.fifo_size);
        if !opened {
            return;
        }
        let Some(mut qmi) = SlimQmiClient::new(LOCAL_NODE) else {
            return;
        };
        qmi.begin();
        for _ in 0..300 {
            for pkt in qmi.take_tx() {
                let _ = ch.send_packet(&mut self.smem, &pkt);
            }
            while let Some(rx) = ch.recv_packet(&mut self.smem) {
                qmi.recv_smd_packet(&rx);
            }
            if qmi.slim_server().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let svcs: Vec<(u32, u32, u32, u32)> = qmi
            .discovered()
            .iter()
            .map(|a| (a.service, a.instance, a.node, a.port))
            .collect();
        println!("hoki-slim: ADSP QRTR discovered ({}): {svcs:x?} slim_srv={:?}", svcs.len(), qmi.slim_server());
        if qmi.slim_server().is_none() {
            self.smd_adsp_ipcrtr = Some(ch);
            self.slim_qmi = Some(qmi);
            return;
        }
        let pump_qmi_rsp = |qmi: &mut SlimQmiClient, ch: &mut SmdChannel, smem: &mut MappedSmem, want_id: u16| -> Option<slimbus_bt::SlimQmiResp> {
            for _ in 0..200 {
                for pkt in qmi.take_tx() {
                    let _ = ch.send_packet(smem, &pkt);
                }
                while let Some(rx) = ch.recv_packet(smem) {
                    qmi.recv_smd_packet(&rx);
                }
                for r in qmi.take_responses() {
                    if r.msg_id == want_id {
                        return Some(r);
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
            None
        };
        let _ = qmi.send_select_instance(0, true);
        let sel_rsp = pump_qmi_rsp(&mut qmi, &mut ch, &mut self.smem, slimbus_bt::SLIMBUS_QMI_SELECT_INSTANCE_REQ);
        let _ = qmi.send_power_req(true);
        let pwr_rsp = pump_qmi_rsp(&mut qmi, &mut ch, &mut self.smem, slimbus_bt::SLIMBUS_QMI_POWER_REQ);
        println!("hoki-slim: QMI select_inst={sel_rsp:?} power_active={pwr_rsp:?}");
        self.smd_adsp_ipcrtr = Some(ch);
        self.slim_qmi = Some(qmi);

        let pwr_ok = pwr_rsp.is_some_and(|r| r.result == 0);
        if !pwr_ok {
            return;
        }
        let Some(slim_va) = self.slimbus_va else {
            println!("hoki-slim: hoki-slimbus MMIO not granted");
            return;
        };
        let mut ngd = SlimNgd::new(MappedSlim { base: slim_va });
        match ngd.init_satellite(1) {
            Ok(info) => {
                println!(
                    "hoki-slim: NGD online! ver={} base={:#x} status={:#x} cap_exchanged={}",
                    info.ver, info.ngd_base, info.status, info.cap_exchanged
                );
                self.slim_ngd = Some(ngd);
            }
            Err(e) => {
                println!("hoki-slim: NGD init_satellite failed: {e:?}");
            }
        }
    }

    /// Bring up bidirectional WCN3990 SLIMbus (`SLIMBUS_7_TX` ch 161 + `SLIMBUS_7_RX` ch 157)
    /// and ADSP Q6AFE/Q6ADM/Q6ASM sessions 3 (mic capture) & 4 (earbud playback).
    fn start_bt_audio_pipeline(&mut self, rate_hz: u32) -> bool {
        self.stop_bt_audio_pipeline();
        if self.asm_map_handle == 0 {
            println!("hoki-slim: cannot start BT audio (ASM map handle = 0)");
            return false;
        }
        let Some(ngd) = self.slim_ngd.as_mut() else {
            println!("hoki-slim: cannot start BT audio (NGD not initialized)");
            return false;
        };
        let mut wcn = self.wcn_slim;
        if wcn.is_none() {
            for attempt in 1..=10 {
                match ngd.probe_wcn3990() {
                    Ok(info) => {
                        println!(
                            "hoki-slim: WCN3990 enumerated on attempt {attempt}! ifd_la={:#x} pgd_la={:#x} hw_rev={:#04x}.{:#04x}",
                            info.ifd_la, info.pgd_la, info.hw_rev_msb, info.hw_rev_lsb
                        );
                        wcn = Some(info);
                        self.wcn_slim = wcn;
                        break;
                    }
                    Err(e) => {
                        if attempt == 1 || attempt == 10 {
                            println!("hoki-slim: WCN3990 probe attempt {attempt}: {e:?}");
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        }
        let Some(wcn) = wcn else {
            return false;
        };
        let sco_rate = if rate_hz == 16_000 { 16_000 } else { 8_000 };
        self.bt_sco_rate = sco_rate;

        // Helper to test AFE SLIMbus config + start for a (port, dev_id, ch, rate) tuple.
        let try_afe_slim = |this: &mut Self, port: u16, dev_id: u16, ch: u8, rate: u32, label: &str| -> bool {
            let t1 = this.next_token();
            let cfg = this.send_apr_wait(
                &adsp_audio::cmd_afe_slimbus_config(t1, port, dev_id, ch, rate),
                APR_BASIC_RSP_RESULT,
                250,
            );
            let cfg_st = apr_basic_status(&cfg);
            let t2 = this.next_token();
            let st = this.send_apr_wait(
                &adsp_audio::cmd_afe_device_run(t2, port, true),
                APR_BASIC_RSP_RESULT,
                250,
            );
            let start_st = apr_basic_status(&st);
            println!("hoki-slim: AFE {label} port={port:#x} dev={dev_id} ch={ch} rate={rate} cfg={cfg_st:?} start={start_st:?}");
            cfg_st == Some(0) && start_st == Some(0)
        };

        // Connect WCN3990 SCO TX (port 0 -> ch 161) and SCO RX (port 16 -> ch 157) BEFORE
        // ADSP Q6AFE DEVICE_START, letting ADSP define & activate the shared channels once!
        if let Some(ngd) = self.slim_ngd.as_mut() {
            if let Err(e) = ngd.connect_sco_tx_port(wcn) {
                println!("hoki-slim: connect_sco_tx_port failed: {e:?}");
                return false;
            }
            self.bt_sco_tx_open = true;
            if let Err(e) = ngd.connect_sco_rx_port(wcn) {
                println!("hoki-slim: connect_sco_rx_port failed: {e:?}");
                self.stop_bt_audio_pipeline();
                return false;
            }
            self.bt_sco_rx_open = true;
        }

        let active_tx_port = AFE_PORT_SLIMBUS_7_TX;
        let active_rx_port = AFE_PORT_SLIMBUS_7_RX;
        let tx_dev = AFE_SLIMBUS_DEVICE_1;
        let mut tx_ok = try_afe_slim(self, active_tx_port, tx_dev, SCO_TX_SHARED_CHAN, sco_rate, "SLIM7_TX");
        let mut rx_ok = try_afe_slim(self, active_rx_port, tx_dev, SCO_RX_SHARED_CHAN, sco_rate, "SLIM7_RX");
        if !tx_ok || !rx_ok {
            // Fallback: disconnect WCN3990 ports, start AFE first, then reconnect WCN3990 ports!
            if let Some(ngd) = self.slim_ngd.as_mut() {
                ngd.close_sco_rx(wcn);
                ngd.close_sco_tx(wcn);
                self.bt_sco_rx_open = false;
                self.bt_sco_tx_open = false;
            }
            if !tx_ok {
                tx_ok = try_afe_slim(self, active_tx_port, tx_dev, SCO_TX_SHARED_CHAN, sco_rate, "FALLBACK_SLIM7_TX");
            }
            if !rx_ok {
                rx_ok = try_afe_slim(self, active_rx_port, tx_dev, SCO_RX_SHARED_CHAN, sco_rate, "FALLBACK_SLIM7_RX");
            }
            if let Some(ngd) = self.slim_ngd.as_mut() {
                if tx_ok {
                    let r = ngd.connect_sco_tx_port(wcn);
                    println!("hoki-slim: post-AFE connect_sco_tx_port={r:?}");
                    self.bt_sco_tx_open = r.is_ok();
                }
                if rx_ok {
                    let r = ngd.connect_sco_rx_port(wcn);
                    println!("hoki-slim: post-AFE connect_sco_rx_port={r:?}");
                    self.bt_sco_rx_open = r.is_ok();
                }
            }
        }
        if let Some(ngd) = self.slim_ngd.as_mut() {
            let rx0_st = ngd.read_reg(wcn.ifd_la, slimbus_bt::WCN3990_SLIM_REG_OFFSET + 0x80);
            let tx0_st = ngd.read_reg(wcn.ifd_la, slimbus_bt::WCN3990_SLIM_REG_OFFSET + 0x90);
            println!("hoki-slim: post-AFE WCN3990 port status rx0={rx0_st:?} tx0={tx0_st:?}");
        }
        if !tx_ok {
            self.stop_bt_audio_pipeline();
            return false;
        }
        self.bt_slim_dev_id = tx_dev;
        self.bt_afe_tx_started = true;
        self.bt_afe_rx_started = rx_ok;

        // Open Q6ASM session 3 (BT mic capture @ 16 kHz mono -> ADSP resamples 8k->16k) + ADM TX.
        let t5 = self.next_token();
        if apr_basic_status(&self.send_apr_wait(
            &adsp_audio::cmd_asm_open_read_port(ASM_BT_TX_PORT, t5),
            APR_BASIC_RSP_RESULT,
            300,
        )) == Some(0)
        {
            self.bt_asm_tx_open = true;
            let t6 = self.next_token();
            if let Some((op, pay)) = self.send_apr_wait(
                &adsp_audio::cmd_adm_open_tx(t6, active_tx_port, sco_rate),
                ADM_CMDRSP_DEVICE_OPEN_V5,
                300,
            ) && op == ADM_CMDRSP_DEVICE_OPEN_V5
                && pay.len() >= 8
            {
                self.bt_adm_tx_copp_id = u32::from_le_bytes(pay[4..8].try_into().unwrap()) as u16;
                let t7 = self.next_token();
                let rt = self.send_apr_wait(
                    &adsp_audio::cmd_adm_route_session(1, ASM_BT_TX_PORT >> 8, t7, self.bt_adm_tx_copp_id),
                    APR_BASIC_RSP_RESULT,
                    250,
                );
                let t8 = self.next_token();
                let enc = self.send_apr_wait(
                    &adsp_audio::cmd_asm_set_encoder_port(ASM_BT_TX_PORT, t8, SAMPLE_RATE),
                    APR_BASIC_RSP_RESULT,
                    250,
                );
                let t9 = self.next_token();
                let run = self.send_apr_wait(
                    &adsp_audio::cmd_asm_run_port(ASM_BT_TX_PORT, t9),
                    APR_BASIC_RSP_RESULT,
                    250,
                );
                println!(
                    "hoki-slim: BT MIC (port={active_tx_port:#x} -> ASM3) live! copp={} route={:?} enc={:?} run={:?}",
                    self.bt_adm_tx_copp_id,
                    apr_basic_status(&rt),
                    apr_basic_status(&enc),
                    apr_basic_status(&run)
                );
            } else {
                println!("hoki-slim: ADM OPEN_TX port={active_tx_port:#x} failed");
            }
        }

        // Open Q6ASM session 4 (BT speaker playback @ 16 kHz mono -> ADSP resamples 16k->8k) + ADM RX.
        if self.bt_afe_rx_started {
            let t10 = self.next_token();
            if apr_basic_status(&self.send_apr_wait(
                &adsp_audio::cmd_asm_open_write_port(ASM_BT_RX_PORT, t10),
                APR_BASIC_RSP_RESULT,
                300,
            )) == Some(0)
            {
                self.bt_asm_rx_open = true;
                let t11 = self.next_token();
                if let Some((op, pay)) = self.send_apr_wait(
                    &adsp_audio::cmd_adm_open_rx(t11, active_rx_port, sco_rate),
                    ADM_CMDRSP_DEVICE_OPEN_V5,
                    300,
                ) && op == ADM_CMDRSP_DEVICE_OPEN_V5
                    && pay.len() >= 8
                {
                    self.bt_adm_rx_copp_id = u32::from_le_bytes(pay[4..8].try_into().unwrap()) as u16;
                    let t12 = self.next_token();
                    let rt = self.send_apr_wait(
                        &adsp_audio::cmd_adm_route_session(0, ASM_BT_RX_PORT >> 8, t12, self.bt_adm_rx_copp_id),
                        APR_BASIC_RSP_RESULT,
                        250,
                    );
                    let t13 = self.next_token();
                    let fmt = self.send_apr_wait(
                        &adsp_audio::cmd_asm_media_fmt_pcm_port(ASM_BT_RX_PORT, t13, sco_rate),
                        APR_BASIC_RSP_RESULT,
                        250,
                    );
                    let t14 = self.next_token();
                    let run = self.send_apr_wait(
                        &adsp_audio::cmd_asm_run_port(ASM_BT_RX_PORT, t14),
                        APR_BASIC_RSP_RESULT,
                        250,
                    );
                    println!(
                        "hoki-slim: BT SPK (ASM4 -> port={active_rx_port:#x} @ {sco_rate} Hz) live! copp={} route={:?} fmt={:?} run={:?}",
                        self.bt_adm_rx_copp_id,
                        apr_basic_status(&rt),
                        apr_basic_status(&fmt),
                        apr_basic_status(&run)
                    );
                    // Bounded silent 40 ms playback verification (zero audio glitch, proves WRITE_DONE_V2!).
                    let silence = [0u8; PERIOD_BYTES * 2];
                    let wr_ok = self.play_bt_pcm_16k(&silence);
                    if let Some(ngd) = self.slim_ngd.as_mut() {
                        let rx0_st = ngd.read_reg(wcn.ifd_la, slimbus_bt::WCN3990_SLIM_REG_OFFSET + 0x80);
                        let tx0_st = ngd.read_reg(wcn.ifd_la, slimbus_bt::WCN3990_SLIM_REG_OFFSET + 0x90);
                        println!("hoki-slim: BT SPK silent probe write_done={wr_ok} rx0={rx0_st:?} tx0={tx0_st:?}");
                    } else {
                        println!("hoki-slim: BT SPK silent probe write_done={wr_ok}");
                    }
                } else {
                    println!("hoki-slim: ADM OPEN_RX port={active_rx_port:#x} failed");
                }
            }
        }

        self.bt_read_seq = 0;
        self.bt_read_in_flight = false;
        self.issue_next_bt_read();
        self.bt_asm_tx_open && self.bt_adm_tx_copp_id != 0
    }

    fn stop_bt_audio_pipeline(&mut self) {
        if self.bt_asm_rx_open {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_asm_close_port(ASM_BT_RX_PORT, t), APR_BASIC_RSP_RESULT, 100);
            self.bt_asm_rx_open = false;
        }
        if self.bt_adm_rx_copp_id != 0 {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_adm_close(t, self.bt_adm_rx_copp_id), APR_BASIC_RSP_RESULT, 100);
            self.bt_adm_rx_copp_id = 0;
        }
        if self.bt_afe_rx_started {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_afe_device_run(t, AFE_PORT_SLIMBUS_7_RX, false), APR_BASIC_RSP_RESULT, 100);
            self.bt_afe_rx_started = false;
        }
        if self.bt_asm_tx_open {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_asm_close_port(ASM_BT_TX_PORT, t), APR_BASIC_RSP_RESULT, 100);
            self.bt_asm_tx_open = false;
        }
        if self.bt_adm_tx_copp_id != 0 {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_adm_close(t, self.bt_adm_tx_copp_id), APR_BASIC_RSP_RESULT, 100);
            self.bt_adm_tx_copp_id = 0;
        }
        if self.bt_afe_tx_started {
            let t = self.next_token();
            let _ = self.send_apr_wait(&adsp_audio::cmd_afe_device_run(t, AFE_PORT_SLIMBUS_7_TX, false), APR_BASIC_RSP_RESULT, 100);
            self.bt_afe_tx_started = false;
        }
        self.bt_read_in_flight = false;
        self.bt_spk_in_flight = 0;
        self.bt_spk_queue.clear();
        self.bt_spk_prebuf_since_ms = 0;
        self.bt_spk_bypass_prebuf = false;
        if let (Some(ngd), Some(wcn)) = (self.slim_ngd.as_mut(), self.wcn_slim) {
            if self.bt_sco_rx_open {
                ngd.disconnect_sco_rx_port(wcn);
                self.bt_sco_rx_open = false;
            }
            if self.bt_sco_tx_open {
                ngd.disconnect_sco_tx_port(wcn);
                self.bt_sco_tx_open = false;
            }
        }
    }

    fn play_bt_chime(&mut self) {
        if !self.bt_asm_rx_open || self.bt_adm_rx_copp_id == 0 {
            return;
        }
        let mut chime = alloc::vec![0u8; CHIME_BYTES];
        adsp_audio::generate_chime_pcm(&mut chime);
        let ok = self.play_bt_pcm_16k(&chime);
        println!("hoki-slim: BT headset chime #{} write_done={ok}", self.bt_write_seq);
    }

    fn play_bt_pcm_16k(&mut self, pcm_bytes: &[u8]) -> bool {
        if !self.bt_asm_rx_open || self.bt_adm_rx_copp_id == 0 || pcm_bytes.is_empty() {
            return false;
        }
        let mut down_bytes = Vec::new();
        let out_bytes: &[u8] = if self.bt_sco_rate == 8_000 {
            let mut in_16k = Vec::with_capacity(pcm_bytes.len() / 2);
            for pair in pcm_bytes.chunks_exact(2) {
                in_16k.push(i16::from_le_bytes([pair[0], pair[1]]));
            }
            let mut out_8k = Vec::with_capacity(in_16k.len() / 2);
            hoki_hw::bt_watch::downsample_16k_to_8k(&in_16k, &mut out_8k);
            down_bytes.reserve(out_8k.len() * 2);
            for s in out_8k {
                down_bytes.extend_from_slice(&s.to_le_bytes());
            }
            &down_bytes
        } else {
            pcm_bytes
        };
        if out_bytes.is_empty() {
            return false;
        }
        let chunk_len = out_bytes.len().min(16_384);
        nc_write_bytes(self.dma_va, DMA_BT_RX_OFF, &out_bytes[..chunk_len]);
        self.bt_write_seq = self.bt_write_seq.wrapping_add(1).max(1);
        let t = self.next_token();
        let phys = self.dma_phys.wrapping_add(DMA_BT_RX_OFF as u32);
        let pkt = adsp_audio::cmd_asm_write_port(
            ASM_BT_RX_PORT,
            t,
            phys,
            self.asm_map_handle,
            chunk_len as u32,
            self.bt_write_seq,
        );
        let ok = self.send_apr_wait(&pkt, ASM_DATA_EVENT_WRITE_DONE_V2, 500).is_some();
        if self.bt_write_seq == 2 || self.bt_write_seq % 40 == 0 {
            println!(
                "hoki-slim: BT SPK write #{} ({}B -> {}B @ {}Hz) ok={ok}",
                self.bt_write_seq,
                pcm_bytes.len(),
                chunk_len,
                self.bt_sco_rate
            );
        }
        ok
    }

    fn issue_next_bt_read(&mut self) {
        if !self.bt_asm_tx_open || self.bt_adm_tx_copp_id == 0 || self.bt_read_in_flight {
            return;
        }
        self.bt_read_seq = self.bt_read_seq.wrapping_add(1).max(1);
        let t = self.next_token();
        let phys = self.dma_phys.wrapping_add(DMA_BT_TX_OFF as u32);
        let pkt = adsp_audio::cmd_asm_read_port(
            ASM_BT_TX_PORT,
            t,
            phys,
            self.asm_map_handle,
            PERIOD_BYTES as u32,
            self.bt_read_seq,
        );
        if let Some(ch) = self.smd_apr.as_mut()
            && ch.send_packet(&mut self.smem, &pkt)
        {
            self.bt_read_in_flight = true;
        }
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

    fn poll_pcm(
        &mut self,
        watch_pcm_out: Option<&mut [u8; PERIOD_BYTES]>,
        bt_pcm_out: Option<&mut [u8; PERIOD_BYTES]>,
    ) -> (Option<adsp_audio::PcmMetrics>, Option<adsp_audio::PcmMetrics>) {
        let Some(ch) = self.smd_apr.as_mut() else {
            return (None, None);
        };
        let mut got_watch = None;
        let mut got_bt = None;
        let mut watch_slot = watch_pcm_out;
        let mut bt_slot = bt_pcm_out;
        while let Some(rx) = ch.recv_packet(&mut self.smem) {
            if let Some(h) = AprHeader::parse(&rx)
                && h.opcode == ASM_DATA_EVENT_WRITE_DONE_V2
            {
                if h.src_port == ASM_RX_PORT || h.dst_port == ASM_RX_PORT {
                    self.spk_in_flight = self.spk_in_flight.saturating_sub(1);
                    self.spk_done = self.spk_done.saturating_add(1);
                    self.spk_last_done_ms = sys::clock() / 1_000_000;
                } else if h.src_port == ASM_BT_RX_PORT || h.dst_port == ASM_BT_RX_PORT {
                    self.bt_spk_in_flight = self.bt_spk_in_flight.saturating_sub(1);
                    self.bt_spk_done = self.bt_spk_done.saturating_add(1);
                }
                continue;
            }
            if let Some(h) = AprHeader::parse(&rx)
                && h.opcode == ASM_DATA_EVENT_READ_DONE_V2
            {
                let is_bt = h.src_port == ASM_BT_TX_PORT || h.dst_port == ASM_BT_TX_PORT;
                let pay = h.payload(&rx);
                if is_bt {
                    self.bt_read_in_flight = false;
                    if self.bt_read_seq == 1 && pay.len() >= 28 {
                        let st = u32::from_le_bytes(pay[0..4].try_into().unwrap());
                        let addr = u32::from_le_bytes(pay[4..8].try_into().unwrap());
                        let size = u32::from_le_bytes(pay[16..20].try_into().unwrap());
                        println!("hoki-slim: BT READ_DONE_V2 st={st:#x} addr={addr:#x} size={size}");
                    }
                    let mut pcm = [0u8; PERIOD_BYTES];
                    nc_read_bytes(self.dma_va, DMA_BT_TX_OFF, &mut pcm);
                    if let Some(dst) = bt_slot.as_deref_mut() {
                        dst.copy_from_slice(&pcm);
                    }
                    let metrics = adsp_audio::analyze_pcm_le16(&pcm);
                    if matches!(self.bt_read_seq, 1 | 2 | 25 | 50 | 100 | 250) {
                        let s0 = i16::from_le_bytes([pcm[0], pcm[1]]);
                        let s1 = i16::from_le_bytes([pcm[2], pcm[3]]);
                        let s2 = i16::from_le_bytes([pcm[4], pcm[5]]);
                        let s3 = i16::from_le_bytes([pcm[6], pcm[7]]);
                        println!(
                            "hoki-slim: BT MIC frame#{} rms={} peak={} -{}dBFS voice={} samples=[{},{},{},{}]",
                            self.bt_read_seq, metrics.rms_level, metrics.peak_level, metrics.dbfs_neg,
                            metrics.voice_active, s0, s1, s2, s3
                        );
                    }
                    got_bt = Some(metrics);
                } else {
                    self.read_in_flight = false;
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
                    if let Some(dst) = watch_slot.as_deref_mut() {
                        dst.copy_from_slice(&pcm);
                    }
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
                    got_watch = Some(metrics);
                }
            }
        }
        (got_watch, got_bt)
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

struct MappedQup {
    base: u64,
}

impl QupRegs for MappedQup {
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
    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}

struct I2cTfa(QupI2c<MappedQup>);

impl TfaBus for I2cTfa {
    type Error = I2cError;
    fn read_reg16(&mut self, reg: u8) -> Result<u16, I2cError> {
        let mut buf = [0u8; 2];
        self.0.write_read(TFA9897_I2C_ADDR, &[reg], &mut buf)?;
        Ok(u16::from_be_bytes(buf))
    }
    fn write_reg16(&mut self, reg: u8, val: u16) -> Result<(), I2cError> {
        let b = val.to_be_bytes();
        self.0.write(TFA9897_I2C_ADDR, &[reg, b[0], b[1]])
    }
}

struct I2cNfc {
    i2c: QupI2c<MappedQup>,
    irq_va: u64,
}

impl NfcBus for I2cNfc {
    type Error = I2cError;
    fn write_nci(&mut self, data: &[u8]) -> Result<(), I2cError> {
        self.i2c.write(PN544_I2C_ADDR, data)
    }
    fn read_nci(&mut self, buf: &mut [u8]) -> Result<(), I2cError> {
        self.i2c.read(PN544_I2C_ADDR, buf)
    }
    fn irq_high(&mut self) -> bool {
        (io::read32(self.irq_va + 4) & 1) != 0
    }
    fn delay_ms(&mut self, ms: u32) {
        thread::sleep(Duration::from_millis(ms as u64));
    }
}

fn init_i2c2_speaker_and_nfc(boot: &Bootstrap, tel: &mut AudioTelemetry) -> (Option<u64>, bool) {
    let (Some(g6), Some(g7), Some(i2c2_va)) = (
        map_physical(boot, "hoki-gpio6"),
        map_physical(boot, "hoki-gpio7"),
        map_physical(boot, "hoki-i2c2"),
    ) else {
        return (None, false);
    };
    io::write32(g6, (3 << 2) | 3); // func=3 (blsp_i2c2), pull-up
    io::write32(g7, (3 << 2) | 3);
    io::device_fence();

    // Release TFA9897 active-high reset (GPIO 68 -> output LOW)
    if let Some(g68) = map_physical(boot, "hoki-gpio68") {
        io::write32(g68, (1 << 9) | (1 << 6));
        io::write32(g68 + 4, 0);
        io::device_fence();
        thread::sleep(Duration::from_millis(5));
    }

    let mut tfa_present = false;
    let mut tfa = I2cTfa(QupI2c::new(MappedQup { base: i2c2_va }, 19_200_000, 100_000));
    if let Ok(Some(rev)) = tfa9897::probe(&mut tfa) {
        tel.tfa_rev = rev;
        if tfa9897::init_bypass_16khz(&mut tfa).is_ok() {
            tfa_present = true;
            println!("hoki-audiod: NXP TFA9897 speaker PA ready (rev={rev:#06x}, 16kHz bypass)");
        }
    }

    // Power-cycle NXP PN544/SN100 NFC (VEN=GPIO125, FWDL=GPIO130, IRQ=GPIO126) & probe NCI!
    if let (Some(g125), Some(g126), Some(g130)) = (
        map_physical(boot, "hoki-gpio125"),
        map_physical(boot, "hoki-gpio126"),
        map_physical(boot, "hoki-gpio130"),
    ) {
        io::write32(g126, 1); // input, pull-down
        io::write32(g130, 1 << 9);
        io::write32(g130 + 4, 0); // FW_DWNLD = 0
        io::write32(g125, 1 << 9);
        io::write32(g125 + 4, 0); // VEN = 0
        io::device_fence();
        thread::sleep(Duration::from_millis(10));
        io::write32(g125 + 4, 2); // VEN = 1
        io::device_fence();
        thread::sleep(Duration::from_millis(25));
        let mut nfc = I2cNfc {
            i2c: QupI2c::new(MappedQup { base: i2c2_va }, 19_200_000, 100_000),
            irq_va: g126,
        };
        let info = pn544_nfc::probe_nci(&mut nfc);
        tel.nfc_ok = info.detected;
        tel.nfc_nci_ver = info.nci_version;
        tel.nfc_mfr_id = info.manufacturer_id;
        println!(
            "hoki-audiod: NXP PN544 NFC detected={} nci={:#x} mfr={:#x} fw={:02x?} irq={}",
            info.detected, info.nci_version, info.manufacturer_id, info.fw_version, nfc.irq_high()
        );
    }

    (Some(i2c2_va), tfa_present)
}

fn boot_wcnss_pronto<R: SdhciRegs>(
    boot: &Bootstrap,
    emmc: &mut SdhciEmmc<R>,
    fat: &Fat16,
    img_cluster: u16,
    hw: &mut AudioHw,
    tel: &mut AudioTelemetry,
) {
    let Some((wcnss_va, _wcnss_phys, wcnss_sz)) = map_memory(boot, "hoki-wcnss-fw") else {
        return;
    };
    let Some((dsi_dma_va, _, _)) = map_memory(boot, "hoki-dsi-dma") else {
        return;
    };
    if sys::secure_firmware(hw.pas_h, PAS_OP_SUPPORTED, PAS_ID_WCNSS, 0, 0, 0).unwrap_or(0) != 1 {
        return;
    }
    let Ok(mdt_ent) = fat.find_in_subdir(emmc, img_cluster, "WCNSS.MDT") else {
        return;
    };
    let Ok(mdt) = fat.read_cluster_chain(emmc, mdt_ent.cluster, mdt_ent.size as usize) else {
        return;
    };
    let Ok((min_pa, span, segs)) = sdhci_emmc::parse_mdt_elf32(&mdt) else {
        return;
    };
    if (span as u64) > wcnss_sz {
        return;
    }
    // Stage WCNSS.MDT at 0xbff2_1000 (hoki-dsi-dma + 0x1000, leaving +0x0000 for DSI0 DCS packets).
    nc_write_bytes(dsi_dma_va, 0x1000, &mdt);
    if sys::secure_firmware(hw.pas_h, PAS_OP_INIT_IMAGE, PAS_ID_WCNSS, 0, 0, 0).is_err() {
        return;
    }
    // Lock the WCNSS ELF segments + 1 guard page (0x5f_2000 for Pronto v1.5.1.2) via TZ PAS,
    // leaving Pronto's trailing BMU external DDR PDU pool (starting at +0x5f_2000) outside the
    // BIMC XPU lock so Pronto DXE can DMA into DDR without triggering A2XB SLVERR.
    let pas_span = ((span as u64) + 0x1fff) & !0xfff;
    if sys::secure_firmware(hw.pas_h, PAS_OP_MEM_SETUP, PAS_ID_WCNSS, pas_span, 0, 0).is_err() {
        return;
    }
    let mut loaded = 0usize;
    for seg in &segs {
        let dst_off = (seg.p_pa - min_pa) as usize;
        if seg.p_filesz > 0 {
            let fname = format!("WCNSS.B{:02}", seg.index);
            let Ok(ent) = fat.find_in_subdir(emmc, img_cluster, &fname) else {
                return;
            };
            if fat
                .stream_file(emmc, ent, |off, chunk| nc_write_bytes(wcnss_va, dst_off + off, chunk))
                .is_err()
            {
                return;
            }
            loaded += seg.p_filesz as usize;
        }
        if seg.p_memsz > seg.p_filesz {
            nc_zero(wcnss_va, dst_off + seg.p_filesz as usize, (seg.p_memsz - seg.p_filesz) as usize);
        }
    }
    // Open RPM SMD `rpm_requests` (in RPM MSG RAM 0x0006_0000) and vote Pronto/Iris & Blackghost rails ON!
    if let Some(mut rpm) = SmdChannel::find(&hw.smem, SMEM_HOST_GLOBAL, SMD_EDGE_RPM, APCS_IPC_RPM_BIT, "rpm_requests") {
        rpm.open(&mut hw.smem);
        let mut rpm_open = false;
        for _ in 0..120 {
            if rpm.step_open(&mut hw.smem) {
                rpm_open = true;
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        println!(
            "hoki-audiod: RPM SMD rpm_requests open={rpm_open} (tx={} rx={})",
            rpm.tx_state(&hw.smem),
            rpm.rx_state(&hw.smem)
        );
        if rpm_open {
            let mut send_rpm = |label: &str, pkt: &[u8]| {
                let sent = rpm.send_packet(&mut hw.smem, pkt);
                let mut got = None;
                for _ in 0..40 {
                    if let Some(rx) = rpm.recv_packet(&mut hw.smem) {
                        got = Some(rx);
                        break;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                let rsp_str = got
                    .as_deref()
                    .map(|r| core::str::from_utf8(r).unwrap_or("bin"))
                    .unwrap_or("none");
                println!(
                    "hoki-audiod: RPM {label} sent={sent} rsp_len={} tag={:?}",
                    got.as_ref().map_or(0, |v| v.len()),
                    &rsp_str[..rsp_str.len().min(16)]
                );
            };
            let mut mid = 1u32;
            let mut next_id = || {
                let id = mid;
                mid += 1;
                id
            };
            // Vote PM660 LDOs in HPM (`swen=1, uv, ip, lsmd=1`) for BOTH Active (0) and Sleep (1) sets.
            for set in [0u32, 1u32] {
                send_rpm("ldoa12(1.8V)", &smd::build_rpm_reg_hpm_packet(next_id(), set, b"ldoa", 12, 1_800_000, 100));
                send_rpm("ldoa5(1.3V)", &smd::build_rpm_reg_hpm_packet(next_id(), set, b"ldoa", 5, 1_300_000, 200));
                send_rpm("ldoa13(1.8V)", &smd::build_rpm_reg_hpm_packet(next_id(), set, b"ldoa", 13, 1_800_000, 100));
                send_rpm("smpa5(bt1.35V)", &smd::build_rpm_reg_enable_ipeak_packet(next_id(), b"smpa", 5, 1_352_000, 100));
                // `clka` (`QCOM_SMD_RPM_CLK_BUF_A`: rf_clk1 #4, rf_clk2 #5) requires `b"swen"`, NOT `b"Enab"`!
                send_rpm("clk0#0(cxo)", &smd::build_rpm_kvp_u32_packet(next_id(), set, b"clk0", 0, b"Enab", 1));
                send_rpm("clka#4(rf1)", &smd::build_rpm_kvp_u32_packet(next_id(), set, b"clka", 4, b"swen", 1));
                send_rpm("clka#5(rf2)", &smd::build_rpm_kvp_u32_packet(next_id(), set, b"clka", 5, b"swen", 1));
                send_rpm("clk1#0(pcnoc)", &smd::build_rpm_kvp_u32_packet(next_id(), set, b"clk1", 0, b"KHz\0", 100_000));
                send_rpm("clk1#1(snoc)", &smd::build_rpm_kvp_u32_packet(next_id(), set, b"clk1", 1, b"KHz\0", 200_000));
                send_rpm("clk2#0(bimc)", &smd::build_rpm_kvp_u32_packet(next_id(), set, b"clk2", 0, b"KHz\0", 400_000));
            }
            send_rpm("ldoa9(1.8V)", &smd::build_rpm_ldo_enable_ma_packet(next_id(), 9, 1_800_000, 50));
            send_rpm("smpa6(vddmss)", &hoki_hw::mss_q6v5::build_rpm_smps_level_packet(next_id(), 6, 0x180));
            send_rpm("smpa2(vddmx)", &hoki_hw::mss_q6v5::build_rpm_smps_level_packet(next_id(), 2, 0x180));
            send_rpm("smpa1(vddcx)", &hoki_hw::mss_q6v5::build_rpm_smps_level_packet(next_id(), 1, 0x180));
        }
    }

    // Configure 5-wire Pronto/Iris WLAN TLMM pins (GPIO 76..80: func=1 wcss_wlan*, 6mA, pull-up).
    for pin in ["hoki-gpio76", "hoki-gpio77", "hoki-gpio78", "hoki-gpio79", "hoki-gpio80"] {
        if let Some(va) = map_physical(boot, pin) {
            io::write32(va, (2 << 6) | (1 << 2) | 3); // drive=6mA, func=1, pull-up
            io::device_fence();
        }
    }

    // Locate factory-calibrated `WCNSS_qcom_wlan_nv.bin` on the watch's own `persist` / `vendor` ext4 partitions.
    let mut wlan_nv: Option<Vec<u8>> = None;
    for (part, paths) in [
        ("persist", &["WCNSS_qcom_wlan_nv.bin", "wlan/prima/WCNSS_qcom_wlan_nv.bin"][..]),
        (
            "vendor",
            &[
                "firmware/wlan/prima/WCNSS_qcom_wlan_nv.bin",
                "etc/wifi/WCNSS_qcom_wlan_nv.bin",
                "firmware/WCNSS_qcom_wlan_nv.bin",
            ][..],
        ),
    ] {
        if wlan_nv.is_some() {
            break;
        }
        if let Ok((start, _)) = sdhci_emmc::find_gpt_partition(emmc, part) {
            match Ext4Ro::mount(emmc, start) {
                Ok(fs) => {
                    for p in paths {
                        if let Ok(data) = fs.read_path(emmc, p, 256 * 1024) {
                            println!(
                                "hoki-audiod: loaded {part}:/{p} ({} bytes, hdr={:02x?})",
                                data.len(),
                                &data[..data.len().min(12)]
                            );
                            wlan_nv = Some(data);
                            break;
                        }
                    }
                    if wlan_nv.is_none() {
                        if let Ok(root) = fs.list_dir(emmc, 2) {
                            let names: Vec<_> = root.into_iter().take(16).map(|(n, _, _)| n).collect();
                            println!("hoki-audiod: ext4 {part}:/ = {names:?}");
                        }
                    }
                }
                Err(e) => println!("hoki-audiod: ext4 mount {part} err={e:?}"),
            }
        }
    }

    // Configure Pronto Iris PMU XO (0x0a21_b000 + 0x1004) + WCNSS_SPARE_NVBIN_DLND (+0x1088 bit 25)
    // matching Linux qcom_wcnss.c `wcnss_configure_iris` + `wcnss_indicate_nv_download`.
    if let Some(pmu_base) = map_physical(boot, "hoki-pronto-pmu") {
        let pmu_cfg = pmu_base + 0x1004;
        let spare_out = pmu_base + 0x1088;
        let pmu_init = io::read32(pmu_cfg);
        io::write32(pmu_cfg, 0);
        io::device_fence();
        let mut val: u32 = (1 << 5) | (1 << 4); // GC_BUS_MUX_SEL_TOP | IRIS_XO_EN (XO_MODE=0 = 19.2MHz)
        io::write32(pmu_cfg, val);
        io::device_fence();
        val |= 1 << 7; // IRIS_RESET
        io::write32(pmu_cfg, val);
        io::device_fence();
        for _ in 0..100_000 {
            if (io::read32(pmu_cfg) & (1 << 8)) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        val &= !(1 << 7);
        io::write32(pmu_cfg, val);
        io::device_fence();
        val |= 1 << 3; // IRIS_XO_CFG
        io::write32(pmu_cfg, val);
        io::device_fence();
        for _ in 0..100_000 {
            if (io::read32(pmu_cfg) & (1 << 6)) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        val &= !((1 << 5) | (1 << 3));
        io::write32(pmu_cfg, val);
        let sp = if wlan_nv.is_some() {
            io::read32(spare_out) | (1 << 25)
        } else {
            io::read32(spare_out) & !(1 << 25)
        };
        io::write32(spare_out, sp);
        io::device_fence();
        thread::sleep(Duration::from_millis(20));
        println!(
            "hoki-audiod: Pronto Iris PMU configured (init={pmu_init:#x} pmu_cfg={:#x}, spare={:#x})",
            io::read32(pmu_cfg),
            io::read32(spare_out)
        );
    }

    println!(
        "hoki-audiod: loaded WCNSS.MDT (min_pa={min_pa:#x} span={span:#x} pas_sz={pas_span:#x}) + {} segs ({} KiB); calling PAS_AUTH_AND_RESET(6)...",
        segs.len(),
        loaded / 1024
    );
    // Signal APPS SMSM_INIT (bit 0) | SMSM_SMDINIT (bit 3) in SMEM_SMSM_SHARED_STATE (item 85)
    // so Pronto WCNSS initializes its SMD channels after boot.
    if let Some(smsm) = smd::smem_get(&hw.smem, SMEM_HOST_GLOBAL, 85)
        && smsm.size >= 16
    {
        let cur = hw.smem.read32(smsm.offset);
        hw.smem.write32(smsm.offset, cur | 0x09);
        hw.smem.fence();
        hw.smem.ring_ipc(1 << 19); // qcom,smsm ipc-3 (wcnss)
    }
    let _ = sys::vm_unmap(wcnss_va, wcnss_sz);
    if let Err(e) = sys::secure_firmware(hw.pas_h, PAS_OP_AUTH_AND_RESET, PAS_ID_WCNSS, 0, 0, 0) {
        println!("hoki-audiod: WCNSS PAS_AUTH_AND_RESET(6) failed: {e:?}");
        return;
    }
    hw.wcnss_booted = true;
    // Re-ring WCNSS SMSM doorbell once Pronto starts running.
    thread::sleep(Duration::from_millis(50));
    hw.smem.ring_ipc(1 << 19);
    println!("hoki-audiod: Pronto WCNSS booted via TZ PAS! Polling SMD WCNSS_CTRL...");

    // Poll SMEM (both host4 and global) for WCNSS_CTRL (edge 6, APCS IPC bit 17).
    let mut ctrl_ch = None;
    for _ in 0..250 {
        if let Some(ch) = SmdChannel::find(&hw.smem, SMEM_HOST_WCNSS, SMD_EDGE_WCNSS, APCS_IPC_WCNSS_BIT, "WCNSS_CTRL")
            .or_else(|| SmdChannel::find(&hw.smem, SMEM_HOST_GLOBAL, SMD_EDGE_WCNSS, APCS_IPC_WCNSS_BIT, "WCNSS_CTRL"))
        {
            ctrl_ch = Some(ch);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    if ctrl_ch.is_none() {
        let mut crash_msg = alloc::vec::Vec::new();
        if let Some(sl) = smd::smem_get(&hw.smem, SMEM_HOST_GLOBAL, 422) {
            for i in 0..sl.size.min(96) {
                let b = hw.smem.read8(sl.offset + i);
                if b == 0 {
                    break;
                }
                crash_msg.push(b);
            }
        }
        println!(
            "hoki-audiod: WCNSS SMD WCNSS_CTRL did not appear (smem422={:?}, host4={:?})",
            core::str::from_utf8(&crash_msg).unwrap_or("?"),
            SmdChannel::list_channels(&hw.smem, SMEM_HOST_WCNSS)
        );
    }
    if let Some(mut ch) = ctrl_ch {
        ch.open(&mut hw.smem);
        let mut opened = false;
        for _ in 0..150 {
            if ch.step_open(&mut hw.smem) {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        if opened && ch.send_packet(&mut hw.smem, &WCNSS_VERSION_REQ) {
            for _ in 0..150 {
                if let Some(rx) = ch.recv_packet(&mut hw.smem) {
                    if let Some(ver) = smd::parse_wcnss_version_resp(&rx) {
                        tel.wcnss_online = true;
                        tel.wcnss_ver = ver;
                        println!(
                            "hoki-audiod: WCNSS_CTRL ONLINE! Pronto FW v{}.{}.{}.{} | host4_chs={:?}",
                            ver[0],
                            ver[1],
                            ver[2],
                            ver[3],
                            SmdChannel::list_channels(&hw.smem, SMEM_HOST_WCNSS)
                        );
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
            // Download `WCNSS_qcom_wlan_nv.bin` over `WCNSS_CTRL` verbatim (`fw->data`, `fw->size`),
            // matching Linux `drivers/soc/qcom/wcnss_ctrl.c:wcnss_download_nv`.
            // Pronto replies with ONE 9-byte `WCNSS_DOWNLOAD_NV_RESP` (`status=1` -> expect CBC, `2` -> done).
            if let Some(ref nv) = wlan_nv
                && !nv.is_empty()
            {
                let payload = &nv[..];
                let mut off = 0usize;
                let mut seq = 0u16;
                let mut nv_ok = true;
                while off < payload.len() {
                    let take = (payload.len() - off).min(WCNSS_NV_FRAGMENT_SIZE);
                    let is_last = off + take >= payload.len();
                    let pkt = smd::build_wcnss_nv_fragment(seq, is_last, &payload[off..off + take]);
                    let mut sent = false;
                    for _ in 0..200 {
                        if ch.send_packet(&mut hw.smem, &pkt) {
                            sent = true;
                            break;
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                    if !sent {
                        println!("hoki-audiod: WCNSS NV frag #{seq} TX FIFO full");
                        nv_ok = false;
                        break;
                    }
                    off += take;
                    seq += 1;
                    thread::sleep(Duration::from_millis(2));
                }
                let mut nv_rsp_st: Option<u8> = None;
                let mut cbc_done = false;
                if nv_ok {
                    // Wait up to 4s for WCNSS_DOWNLOAD_NV_RESP (0x0100_0003) and WCNSS_CBC_COMPLETE_IND (0x0100_0004).
                    for _ in 0..800 {
                        while let Some(rx) = ch.recv_packet(&mut hw.smem) {
                            let ty = if rx.len() >= 4 {
                                u32::from_le_bytes(rx[0..4].try_into().unwrap())
                            } else {
                                0
                            };
                            if ty == WCNSS_DOWNLOAD_NV_RESP {
                                let st = rx.get(8).copied().unwrap_or(0xff);
                                nv_rsp_st = Some(st);
                            } else if ty == WCNSS_CBC_COMPLETE_IND {
                                cbc_done = true;
                            }
                        }
                        if matches!(nv_rsp_st, Some(2)) || (matches!(nv_rsp_st, Some(1)) && cbc_done) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                }
                println!(
                    "hoki-audiod: WCNSS NV download done (bytes={} frags={seq} ok={nv_ok} rsp={nv_rsp_st:?} cbc={cbc_done})",
                    payload.len()
                );
            }
        }
        hw.smd_wcnss = Some(ch);
    }

    // Launch Pronto v3 WCN36xx Wi-Fi station + OETH Ethernet worker thread!
    spawn_wifi_worker(boot, hw, wlan_nv);
}

struct MappedDxeIo {
    wcnss_mmio_va: u64,
    smem_va: u64,
    smsm_offset: Option<usize>,
    ipc_va: u64,
}

impl DxeIo for MappedDxeIo {
    fn read32(&mut self, off: u64) -> u32 {
        io::device_fence();
        let v = io::read32(self.wcnss_mmio_va + off);
        io::device_fence();
        v
    }
    fn write32(&mut self, off: u64, val: u32) {
        io::write32(self.wcnss_mmio_va + off, val);
        io::device_fence();
    }
    fn set_smsm(&mut self, set_mask: u32, clear_mask: u32) {
        if let Some(off) = self.smsm_offset {
            let ptr = (self.smem_va + off as u64) as *mut u32;
            let cur = unsafe { ptr.read_volatile() };
            let next = (cur & !clear_mask) | set_mask;
            unsafe { ptr.write_volatile(next) };
            io::device_fence();
            io::write32(self.ipc_va + 8, 1 << 19); // APCS IPC WCNSS SMSM
            io::device_fence();
        }
    }
    fn fence(&self) {
        io::device_fence();
    }
}

struct SmdHalTransport {
    ch: SmdChannel,
    smem: MappedSmem,
}

impl HalTransport for SmdHalTransport {
    fn send_hal(&mut self, msg: &[u8]) -> bool {
        self.ch.send_packet(&mut self.smem, msg)
    }
    fn recv_hal(&mut self) -> Option<Vec<u8>> {
        self.ch.recv_packet(&mut self.smem)
    }
}

fn spawn_wifi_worker(
    boot: &Bootstrap,
    hw: &mut AudioHw,
    wlan_nv: Option<Vec<u8>>,
) {
    let Some(wcnss_mmio_va) = map_physical(boot, "hoki-wcnss-mmio") else {
        println!("hoki-wifi: hoki-wcnss-mmio grant missing");
        return;
    };
    let Some((wlan_dma_va, wlan_dma_phys, wlan_dma_sz)) = map_memory(boot, "hoki-wlan-dma") else {
        println!("hoki-wifi: hoki-wlan-dma grant missing");
        return;
    };
    let Some(mut wlan_ch) = SmdChannel::find(&hw.smem, SMEM_HOST_WCNSS, SMD_EDGE_WCNSS, APCS_IPC_WCNSS_BIT, "WLAN_CTRL") else {
        println!("hoki-wifi: SMD WLAN_CTRL channel not found");
        return;
    };
    wlan_ch.open(&mut hw.smem);
    let mut opened = false;
    for _ in 0..120 {
        if wlan_ch.step_open(&mut hw.smem) {
            opened = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    if !opened {
        println!("hoki-wifi: SMD WLAN_CTRL failed to open");
        return;
    }

    let smsm_offset = smd::smem_get(&hw.smem, SMEM_HOST_GLOBAL, 85).map(|e| e.offset);
    let smem_va = hw.smem.smem_va;
    let rpm_msg_va = hw.smem.rpm_msg_va;
    let ipc_va = hw.smem.ipc_va;
    let eth_ch = boot.handle("ethernet");
    let wifi_ch = boot.handle("wifi");
    let probe_ch = boot.handle("wifi-probe");
    let auto_ssid = boot
        .value("wifi-ssid")
        .map(String::from)
        .or_else(|| (!hw.watch_cfg.wifi_ssid.is_empty()).then(|| hw.watch_cfg.wifi_ssid.clone()));
    let auto_pass = boot
        .value("wifi-pass")
        .map(String::from)
        .or_else(|| (!hw.watch_cfg.wifi_pass.is_empty()).then(|| hw.watch_cfg.wifi_pass.clone()));

    WIFI_STOPPED.store(false, Ordering::SeqCst);
    let res = thread::spawn(0, move || {
        let own_mac = [0x02, 0x48, 0x4f, 0x4b, 0x49, 0x06]; // locally-administered "HOKI-6"
        let dxe = match unsafe { DxeDma::new(wlan_dma_va as *mut u8, wlan_dma_phys, wlan_dma_sz as usize) } {
            Ok(d) => d,
            Err(e) => {
                println!("hoki-wifi: DxeDma::new failed: {e:?}");
                WIFI_STOPPED.store(true, Ordering::SeqCst);
                return;
            }
        };
        let mut dxe_io = MappedDxeIo {
            wcnss_mmio_va,
            smem_va,
            smsm_offset,
            ipc_va,
        };
        let mut hal_tx = SmdHalTransport {
            ch: wlan_ch,
            smem: MappedSmem { smem_va, rpm_msg_va, ipc_va },
        };
        // Send WCN36XX_HAL_DOWNLOAD_NV_REQ (type=55) on WLAN_CTRL before HAL_START_REQ,
        // matching Linux `wcn36xx/main.c:234` + `wcn36xx/smd.c:wcn36xx_smd_load_nv` (skip 4B nv_data.table header).
        if let Some(ref nv) = wlan_nv
            && nv.len() > 4
        {
            let body = &nv[4..];
            let mut off = 0usize;
            let mut frag = 0u16;
            let mut ok_frags = 0u16;
            let mut last_st = 0u32;
            while off < body.len() {
                let take = (body.len() - off).min(3072);
                let is_last: u16 = if off + take >= body.len() { 1 } else { 0 };
                let total_len = (16 + take) as u32;
                let mut msg = Vec::with_capacity(16 + take);
                msg.extend_from_slice(&55u16.to_le_bytes()); // WCN36XX_HAL_DOWNLOAD_NV_REQ
                msg.extend_from_slice(&0u16.to_le_bytes());
                msg.extend_from_slice(&total_len.to_le_bytes());
                msg.extend_from_slice(&frag.to_le_bytes());
                msg.extend_from_slice(&is_last.to_le_bytes());
                msg.extend_from_slice(&(take as u32).to_le_bytes());
                msg.extend_from_slice(&body[off..off + take]);
                let mut sent = false;
                for _ in 0..100 {
                    if hal_tx.ch.send_packet(&mut hal_tx.smem, &msg) {
                        sent = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                if !sent {
                    break;
                }
                let mut got_rsp = false;
                for _ in 0..2500 {
                    if let Some(rx) = hal_tx.ch.recv_packet(&mut hal_tx.smem) {
                        if rx.len() >= 12 {
                            let ty = u16::from_le_bytes([rx[0], rx[1]]);
                            let st = u32::from_le_bytes([rx[8], rx[9], rx[10], rx[11]]);
                            if ty == 56 {
                                last_st = st;
                                got_rsp = true;
                                break;
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                if !got_rsp || last_st != 0 {
                    println!("hoki-wifi: HAL_DOWNLOAD_NV_REQ stopped at frag={frag} got_rsp={got_rsp} st={last_st:#x}");
                    break;
                }
                ok_frags += 1;
                off += take;
                frag += 1;
            }
            println!("hoki-wifi: HAL_DOWNLOAD_NV_REQ done (frags={ok_frags}/{frag} last_st={last_st:#x})");
        }
        let mut sta = Wcn36xxStation::new(ChipVariant::Wcn3660, own_mac, dxe);
        let mut wtel = WifiTelemetry {
            stage: WifiLinkStage::Starting,
            ..WifiTelemetry::default()
        };
        wtel.set_note("Starting Pronto v3 HAL...");

        let mut target_ssid = auto_ssid;
        let mut target_pass = auto_pass;
        let mut scanning_5ghz = false;
        let mut eth_announced = false;
        let mut connect_attempts: u32 = 0;
        let mut next_reconnect_ms: u64 = 0;
        let mut tx_err_logged: u32 = 0;
        let mut last_ka_logged: u32 = 0;

        if let Err(e) = sta.start(&[]) {
            println!("hoki-wifi: station.start failed: {e:?}");
            WIFI_STOPPED.store(true, Ordering::SeqCst);
            return;
        }
        println!(
            "hoki-wifi: Pronto v3 station thread started (mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, auto_ssid={:?})",
            own_mac[0], own_mac[1], own_mac[2], own_mac[3], own_mac[4], own_mac[5],
            target_ssid.as_deref()
        );

        let mut eth_buf = [0u8; ETH_MAX_PACKET];
        let mut req_buf = [0u8; 128];
        let mut hs = [Handle(0); 4];
        let mut rx_to_netd_q: VecDeque<Vec<u8>> = VecDeque::with_capacity(32);
        let mut tx_from_netd_q: VecDeque<Vec<u8>> = VecDeque::with_capacity(32);

        while !STOP_WORKERS.load(Ordering::SeqCst) {
            let now_ms = sys::clock() / 1_000_000;
            WIFI_BUSY.store(
                target_ssid.is_some() && sta.state() != StationState::Connected,
                Ordering::Relaxed,
            );

            // 1. Poll WCN36xx HAL + DXE rings.
            let events = sta.poll(&mut dxe_io, &mut hal_tx, now_ms);
            for ev in events {
                match ev {
                    StationEvent::Ready { api_version, dot11ac } => {
                        println!(
                            "hoki-wifi: HAL READY! api={}.{}.{}.{} dot11ac={dot11ac}",
                            api_version[0], api_version[1], api_version[2], api_version[3]
                        );
                        wtel.stage = WifiLinkStage::Ready;
                        wtel.set_note("Scanning 2.4 GHz...");
                        if !eth_announced
                            && let Some(ech) = eth_ch
                            && let Ok(wire) = oscar_ethernet::encode(EthPacket::Info(EthInfo {
                                mac: own_mac,
                                mtu: 1500,
                                link: EthLink { up: false, mbps: 54 },
                            }))
                        {
                            let _ = sys::channel_write(ech, &wire, &[]);
                            eth_announced = true;
                        }
                        // Fossil Gen 6 (SDM429W) has a 2.4 GHz RF front-end; scan 2.4 GHz first
                        // and fall back to 5 GHz only if the target SSID isn't found on 2.4 GHz.
                        scanning_5ghz = false;
                        if sta.start_scan(CHANNELS_2GHZ, true, None, Some(120)).is_ok() {
                            wtel.stage = WifiLinkStage::Scanning;
                        }
                    }
                    StationEvent::ScanComplete => {
                        let results = sta.scan_results().to_vec();
                        wtel.ap_count = results.len().min(255) as u8;
                        let band = if scanning_5ghz { "5 GHz" } else { "2.4 GHz" };
                        println!("hoki-wifi: {band} scan complete ({} APs found):", results.len());
                        for ap in results.iter().take(16) {
                            let s = core::str::from_utf8(&ap.ssid).unwrap_or("<bin>");
                            println!(
                                "  AP ssid={s:?} ch={} rssi={}dBm sec={:?} bssid={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                                ap.channel, ap.rssi_dbm, ap.security,
                                ap.bssid[0], ap.bssid[1], ap.bssid[2], ap.bssid[3], ap.bssid[4], ap.bssid[5]
                            );
                        }
                        let matched = target_ssid.as_deref().and_then(|want| {
                            results
                                .iter()
                                .filter(|ap| ap.ssid.as_slice() == want.as_bytes())
                                .filter(|ap| !scanning_5ghz || ap.rssi_dbm >= -78)
                                .max_by_key(|ap| ap.rssi_dbm)
                                .cloned()
                        });
                        if let Some(ap) = matched {
                            let ssid_str = core::str::from_utf8(&ap.ssid).unwrap_or("");
                            wtel.set_ssid(ssid_str);
                            wtel.channel = ap.channel;
                            wtel.rssi_dbm = ap.rssi_dbm.clamp(-127, 0) as i8;
                            wtel.bssid = ap.bssid;
                            wtel.stage = WifiLinkStage::Connecting;
                            wtel.set_note("Associating + WPA2...");
                            let pass_opt = match ap.security {
                                Security::Open => None,
                                Security::Wpa2Psk => target_pass.as_deref().map(|s| s.as_bytes()),
                                Security::Other => None,
                            };
                            connect_attempts = connect_attempts.saturating_add(1);
                            println!(
                                "hoki-wifi: connecting to {ssid_str:?} ch={} ({band}) rssi={}dBm rsnxe={:?} (attempt #{connect_attempts})...",
                                ap.channel, ap.rssi_dbm, ap.rsnxe
                            );
                            if let Err(e) = sta.connect(&ap, pass_opt, now_ms) {
                                println!("hoki-wifi: connect error: {e:?}");
                                wtel.stage = WifiLinkStage::Error;
                                wtel.set_note("Connect error");
                                next_reconnect_ms = now_ms.saturating_add(4_000);
                            }
                        } else if !scanning_5ghz && target_ssid.is_some() {
                            scanning_5ghz = true;
                            println!("hoki-wifi: target SSID not on 2.4 GHz; scanning 5 GHz...");
                            wtel.set_note("Scanning 5 GHz...");
                            if sta.start_scan(CHANNELS_5GHZ_NON_DFS, true, None, Some(100)).is_ok() {
                                wtel.stage = WifiLinkStage::Scanning;
                            }
                        } else {
                            wtel.stage = WifiLinkStage::Ready;
                            wtel.set_note("Scan complete");
                            if target_ssid.is_some() {
                                next_reconnect_ms = now_ms.saturating_add(6_000);
                            }
                        }
                    }
                    StationEvent::Connected { bssid, channel, aid } => {
                        connect_attempts = 0;
                        next_reconnect_ms = 0;
                        wtel.stage = WifiLinkStage::Associated;
                        wtel.bssid = bssid;
                        wtel.channel = channel;
                        wtel.set_note("Connected - DHCP...");
                        let (self_sta, bss_idx, bss_sta, cfg_sta) = sta.indices_debug();
                        println!(
                            "hoki-wifi: CONNECTED! ssid={:?} bssid={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} ch={channel} aid={aid} idx=(self={self_sta} bss={bss_idx} bss_sta={bss_sta} sta={cfg_sta})",
                            wtel.ssid_str(),
                            bssid[0], bssid[1], bssid[2], bssid[3], bssid[4], bssid[5]
                        );
                        if let Some(ech) = eth_ch
                            && let Ok(wire) = oscar_ethernet::encode(EthPacket::Link(EthLink { up: true, mbps: 54 }))
                        {
                            let _ = sys::channel_write(ech, &wire, &[]);
                        }
                    }
                    StationEvent::Disconnected { reason } => {
                        let (ec, elen, eki, edisc) = sta.last_eapol_debug();
                        let deauth = sta.last_deauth_reason();
                        let hal_err = sta.last_hal_err();
                        let ka = sta.keepalives_sent();
                        let (eok, eerr, derr, lerr) = sta.tx_stats();
                        let diag = sta.dxe_diag(&mut dxe_io);
                        println!(
                            "hoki-wifi: disconnected: {reason} deauth={deauth:?} hal_err={hal_err:?} ka={ka} (eapol rx={ec} len={elen} ki={eki:#06x} disc={edisc:?} tx_eapol={eok}/{eerr} tx_data_err={derr} last_err={lerr:?}) dxe={{int={:#x} en={:#x} err={:#x} txl_st={:#x} if={}/{} h={} t={} ctrl={:#x}}}",
                            diag.int_src, diag.ch_en, diag.ch_err, diag.tx_l_status,
                            diag.tx_l_in_flight, diag.tx_h_in_flight, diag.tx_l_head, diag.tx_l_tail,
                            diag.tx_l_tail_ctrl
                        );
                        wtel.stage = WifiLinkStage::Ready;
                        wtel.set_note(reason);
                        if let Some(ech) = eth_ch
                            && let Ok(wire) = oscar_ethernet::encode(EthPacket::Link(EthLink { up: false, mbps: 0 }))
                        {
                            let _ = sys::channel_write(ech, &wire, &[]);
                        }
                        if target_ssid.is_some() {
                            let backoff_ms = match connect_attempts {
                                0..=2 => 2_500,
                                3..=5 => 5_000,
                                _ => 10_000,
                            };
                            next_reconnect_ms = now_ms.saturating_add(backoff_ms);
                        }
                    }
                    StationEvent::RxEthernet(frame) => {
                        wtel.rx_frames = wtel.rx_frames.wrapping_add(1);
                        if wtel.rx_frames <= 6 {
                            let et = if frame.len() >= 14 {
                                u16::from_be_bytes([frame[12], frame[13]])
                            } else {
                                0
                            };
                            println!("hoki-wifi: RX eth #{} len={} et={et:#06x}", wtel.rx_frames, frame.len());
                        }
                        if let Some(ech) = eth_ch
                            && let Ok(wire) = oscar_ethernet::encode(EthPacket::Frame(&frame))
                        {
                            if rx_to_netd_q.is_empty() {
                                if let Err(Error::ShouldWait) = sys::channel_write(ech, &wire, &[]) {
                                    rx_to_netd_q.push_back(wire);
                                }
                            } else {
                                if rx_to_netd_q.len() >= 64 {
                                    rx_to_netd_q.pop_front();
                                }
                                rx_to_netd_q.push_back(wire);
                            }
                        }
                    }
                    StationEvent::Error(msg) => {
                        println!("hoki-wifi: error: {msg}");
                        wtel.stage = WifiLinkStage::Error;
                        wtel.set_note(msg);
                    }
                    StationEvent::Stopped => {}
                }
            }

            // Log keepalive health once every 12 Null Data frames (~5 min idle).
            let ka = sta.keepalives_sent();
            if ka >= last_ka_logged.saturating_add(12) {
                last_ka_logged = ka;
                println!(
                    "hoki-wifi: link healthy (ka={ka} rx={} tx={})",
                    wtel.rx_frames, wtel.tx_frames
                );
            }

            // 1b. Drive scheduled auto-reconnect scans (never permanently give up).
            if next_reconnect_ms != 0
                && now_ms >= next_reconnect_ms
                && sta.state() == StationState::Ready
                && target_ssid.is_some()
            {
                next_reconnect_ms = 0;
                scanning_5ghz = false;
                if sta.start_scan(CHANNELS_2GHZ, true, None, Some(120)).is_ok() {
                    wtel.stage = WifiLinkStage::Scanning;
                    wtel.set_note("Reconnecting...");
                }
            }

            // 1c. Drain queued RX Ethernet frames -> `unix-netd` without dropping bursts on ShouldWait.
            if let Some(ech) = eth_ch {
                while let Some(wire) = rx_to_netd_q.front() {
                    match sys::channel_write(ech, wire, &[]) {
                        Ok(()) => {
                            rx_to_netd_q.pop_front();
                        }
                        Err(Error::ShouldWait) => break,
                        Err(_) => {
                            rx_to_netd_q.clear();
                            break;
                        }
                    }
                }
            }

            // 2. Drain outbound Ethernet frames from `unix-netd` -> `Wcn36xxStation::tx_ethernet`
            //    with a small retry queue so transient DXE TxRingFull bursts never drop TCP segments.
            if let Some(ech) = eth_ch
                && sta.state() == StationState::Connected
            {
                while tx_from_netd_q.len() < 64
                    && let Ok((n, nh)) = sys::channel_read(ech, &mut eth_buf, &mut hs, 0)
                {
                    for h in &hs[..nh] {
                        let _ = sys::close(*h);
                    }
                    if let Ok(EthPacket::Frame(frame)) = oscar_ethernet::decode(&eth_buf[..n]) {
                        tx_from_netd_q.push_back(frame.to_vec());
                    }
                }
                while let Some(frame) = tx_from_netd_q.front() {
                    match sta.tx_ethernet(&mut dxe_io, frame) {
                        Ok(()) => {
                            let flen = frame.len();
                            let et = if flen >= 14 {
                                u16::from_be_bytes([frame[12], frame[13]])
                            } else {
                                0
                            };
                            tx_from_netd_q.pop_front();
                            wtel.tx_frames = wtel.tx_frames.wrapping_add(1);
                            if wtel.tx_frames <= 6 {
                                println!("hoki-wifi: TX eth #{} len={flen} et={et:#06x}", wtel.tx_frames);
                            }
                        }
                        Err(hoki_hw::wcn36xx::station::StationError::Dxe(hoki_hw::wcn36xx::dxe::DxeError::TxRingFull)) => break,
                        Err(e) => {
                            tx_from_netd_q.pop_front();
                            tx_err_logged = tx_err_logged.saturating_add(1);
                            if tx_err_logged <= 5 || tx_err_logged % 50 == 0 {
                                let diag = sta.dxe_diag(&mut dxe_io);
                                println!(
                                    "hoki-wifi: tx_ethernet err #{tx_err_logged}: {e:?} dxe={{int={:#x} err={:#x} txl_st={:#x} if={} h={} t={} ctrl={:#x}}}",
                                    diag.int_src, diag.ch_err, diag.tx_l_status,
                                    diag.tx_l_in_flight, diag.tx_l_head, diag.tx_l_tail, diag.tx_l_tail_ctrl
                                );
                            }
                        }
                    }
                }
            } else {
                tx_from_netd_q.clear();
            }

            // 3. Receive live HTTP/HTTPS probe report from `hoki-chatd`.
            if let Some(pch) = probe_ch {
                while let Ok((n, nh)) = sys::channel_read(pch, &mut req_buf, &mut hs, 0) {
                    for h in &hs[..nh] {
                        let _ = sys::close(*h);
                    }
                    if n >= 9 && &req_buf[0..4] == b"HPR1" {
                        wtel.http_status = u16::from_le_bytes([req_buf[4], req_buf[5]]);
                        wtel.https_status = u16::from_le_bytes([req_buf[6], req_buf[7]]);
                        let tlen = (req_buf[8] as usize).min(n - 9).min(31);
                        if let Ok(title) = core::str::from_utf8(&req_buf[9..9 + tlen]) {
                            wtel.set_note(title);
                        }
                        if wtel.http_status == 200 {
                            wtel.stage = WifiLinkStage::Online;
                        }
                    }
                }
            }

            // 4. Service `oscar-watch` Wi-Fi UI requests.
            if let Some(wch) = wifi_ch {
                while let Ok((n, nh)) = sys::channel_read(wch, &mut req_buf, &mut hs, 0) {
                    for h in &hs[..nh] {
                        let _ = sys::close(*h);
                    }
                    if n >= WIFI_REQ_BYTES
                        && let Some(req) = WifiRequest::decode(&req_buf[..n])
                    {
                        match req {
                            WifiRequest::GetStatus | WifiRequest::TestHttp => {}
                            WifiRequest::StartScan => {
                                if sta.state() == StationState::Ready {
                                    next_reconnect_ms = 0;
                                    scanning_5ghz = false;
                                    if sta.start_scan(CHANNELS_2GHZ, true, None, Some(120)).is_ok() {
                                        wtel.stage = WifiLinkStage::Scanning;
                                        wtel.set_note("Scanning...");
                                    }
                                }
                            }
                            WifiRequest::Connect { ssid, ssid_len, pass, pass_len } => {
                                let s = core::str::from_utf8(&ssid[..ssid_len as usize]).unwrap_or("");
                                let p = core::str::from_utf8(&pass[..pass_len as usize]).unwrap_or("");
                                target_ssid = Some(String::from(s));
                                target_pass = if p.is_empty() { None } else { Some(String::from(p)) };
                                connect_attempts = 0;
                                next_reconnect_ms = 0;
                                scanning_5ghz = false;
                                if sta.state() == StationState::Connected {
                                    sta.disconnect(&mut dxe_io, "reconnect");
                                } else if sta.state() == StationState::Ready {
                                    let _ = sta.start_scan(CHANNELS_2GHZ, true, None, Some(120));
                                    wtel.stage = WifiLinkStage::Scanning;
                                }
                            }
                            WifiRequest::Disconnect => {
                                target_ssid = None;
                                target_pass = None;
                                sta.disconnect(&mut dxe_io, "user");
                            }
                        }
                        let _ = sys::channel_write(wch, &wtel.encode(), &[]);
                    }
                }
            }

            let wifi_sleep_ms = if !rx_to_netd_q.is_empty() || !tx_from_netd_q.is_empty() { 1 } else { 2 };
            thread::sleep(Duration::from_millis(wifi_sleep_ms));
        }

        // Clean hardware quiesce before thread exit!
        sta.stop(&mut dxe_io);
        for _ in 0..80 {
            let now_ms = sys::clock() / 1_000_000;
            let _ = sta.poll(&mut dxe_io, &mut hal_tx, now_ms);
            if sta.state() == StationState::Stopped {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        sta.force_stop(&mut dxe_io);
        hal_tx.ch.close(&mut hal_tx.smem);
        WIFI_BUSY.store(false, Ordering::Relaxed);
        WIFI_STOPPED.store(true, Ordering::SeqCst);
        println!("hoki-wifi: DXE + WLAN_CTRL quiesced cleanly");
    });
    if let Err(e) = res {
        println!("hoki-wifi: thread::spawn failed: {e:?}");
        WIFI_STOPPED.store(true, Ordering::SeqCst);
    }
}

fn boot_adsp_hardware(boot: &Bootstrap, tel: &mut AudioTelemetry, bt_sco_peer: Option<Handle>) -> Option<AudioHw> {
    let (i2c2_va, tfa_present) = init_i2c2_speaker_and_nfc(boot, tel);
    let pas_h = boot.handle("resource/hoki-adsp-pas")?;
    let sdhc_va = map_physical(boot, "hoki-sdhc1")?;
    let sdcc_clk_va = map_physical(boot, "hoki-sdcc1-clk")?;
    let ipc_va = map_physical(boot, "hoki-apcs-ipc")?;
    let rpm_msg_va = map_physical(boot, "hoki-rpm-msg").unwrap_or(0);
    let lpass_mux_va = map_physical(boot, "hoki-lpass-mux");
    let dig_codec_va = map_physical(boot, "hoki-dig-codec");
    let slimbus_va = map_physical(boot, "hoki-slimbus");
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
    let mut emmc_ok = None;
    for attempt in 1..=3 {
        match emmc.wake_emmc_sdr(2) {
            Ok(r5) => {
                emmc_ok = Some(r5);
                break;
            }
            Err((step, st, pr, e)) => {
                println!("hoki-audiod: eMMC wake_emmc_sdr attempt {attempt}/3 failed: step={step} st={st:#x} pr={pr:#x} err={e:?}");
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
    match emmc_ok {
        Some(r5) => {
            set_sdcc1_apps_clk(sdcc_clk_va, 0x0000, 0, 0, 0); // 19.2 MHz XO SDR (8-bit -> ~19 MB/s)
            println!("hoki-audiod: eMMC 8-bit SDR wake OK (cmd5/ocr={r5:#x}, clk=19.2MHz)");
        }
        None => {
            tel.stage = 1;
            return None;
        }
    }
    if let Ok(parts) = sdhci_emmc::list_gpt_partitions(&mut emmc) {
        let names: Vec<&str> = parts.iter().map(|(n, _, _)| n.as_str()).collect();
        println!("hoki-audiod: eMMC GPT partitions ({}): {:?}", names.len(), names);
        for probe_name in ["bluetooth", "bt_firmware", "dsp", "persist"] {
            if let Some((_, lba, last)) = parts.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(probe_name)) {
                if let Ok(pfat) = Fat16::mount(&mut emmc, *lba) {
                    let root = pfat.list_root_entries(&mut emmc).unwrap_or_default();
                    println!("hoki-audiod: FAT16 '{probe_name}' root={root:?}");
                    if let Ok(img) = pfat.find_in_root(&mut emmc, "IMAGE") {
                        let tlvs = pfat.list_subdir_ext(&mut emmc, img.cluster, "TLV").unwrap_or_default();
                        let bins = pfat.list_subdir_ext(&mut emmc, img.cluster, "BIN").unwrap_or_default();
                        println!("hoki-audiod: '{probe_name}'/IMAGE tlv={tlvs:?} bin={bins:?}");
                    }
                } else {
                    let mut sec0 = [0u8; 512];
                    if sdhci_emmc::BlockReader::read_sectors(&mut emmc, *lba, &mut sec0).is_ok() {
                        println!(
                            "hoki-audiod: part '{probe_name}' lba={lba}..{last} sec0[0..16]={:02x?} sec0[54..62]={:02x?}",
                            &sec0[0..16], &sec0[54..62]
                        );
                    }
                }
            }
        }
    }
    let cache_range = sdhci_emmc::find_gpt_partition(&mut emmc, "cache").ok();
    let (mut watch_cfg, mut watch_cfg_gen) = match cache_range {
        Some((first, last)) => match config_store::load_watch_config(&mut emmc, first, last) {
            Ok((c, g)) => {
                println!(
                    "hoki-audiod: WatchConfig loaded from eMMC cache (gen={g} wifi={} bt={} openai_key_len={} route={})",
                    !c.wifi_ssid.is_empty(),
                    c.bt_peer.is_some(),
                    c.openai_api_key.len(),
                    c.audio_route,
                );
                (c, g)
            }
            Err(e) => {
                println!("hoki-audiod: WatchConfig load err ({e:?}); starting fresh");
                (WatchConfig::default(), 0)
            }
        },
        None => (WatchConfig::default(), 0),
    };
    let mut cfg_dirty = false;
    if let Some(s) = boot.value("wifi-ssid")
        && !s.is_empty()
        && watch_cfg.wifi_ssid != s
    {
        watch_cfg.wifi_ssid = String::from(s);
        cfg_dirty = true;
    }
    if let Some(p) = boot.value("wifi-pass")
        && !p.is_empty()
        && watch_cfg.wifi_pass != p
    {
        watch_cfg.wifi_pass = String::from(p);
        cfg_dirty = true;
    }
    if let Some(s) = boot.value("bt-peer") {
        let mut out = [0u8; 6];
        let mut idx = 0usize;
        let mut ok = true;
        for part in s.split(':') {
            if idx >= 6 {
                ok = false;
                break;
            }
            match u8::from_str_radix(part, 16) {
                Ok(v) => {
                    out[5 - idx] = v;
                    idx += 1;
                }
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && idx == 6 && watch_cfg.bt_peer != Some(out) {
            watch_cfg.bt_peer = Some(out);
            cfg_dirty = true;
        }
    }
    if let Some(s) = boot.value("bt-key")
        && s.len() == 32
    {
        let mut out = [0u8; 16];
        let mut ok = true;
        for i in 0..16 {
            match u8::from_str_radix(&s[i * 2..i * 2 + 2], 16) {
                Ok(v) => out[i] = v,
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && watch_cfg.bt_key != Some(out) {
            watch_cfg.bt_key = Some(out);
            cfg_dirty = true;
        }
    }
    if cfg_dirty && let Some((first, last)) = cache_range {
        match config_store::save_watch_config(&mut emmc, first, last, &watch_cfg, watch_cfg_gen) {
            Ok(g) => {
                watch_cfg_gen = g;
                println!("hoki-audiod: synced bootstrap Wi-Fi/BT config to eMMC cache (gen={g})");
            }
            Err(e) => println!("hoki-audiod: eMMC cache config sync err: {e:?}"),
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
    if let Ok(mdts) = fat.list_subdir_ext(&mut emmc, img_dir.cluster, "MDT") {
        println!("hoki-audiod: /IMAGE/*.MDT = {mdts:?}");
    }
    if let Ok(mbns) = fat.list_subdir_ext(&mut emmc, img_dir.cluster, "MBN") {
        println!("hoki-audiod: /IMAGE/*.MBN = {mbns:?}");
    }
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
        smem: MappedSmem { smem_va, rpm_msg_va, ipc_va },
        lpass_mux_va,
        dig_codec_va,
        slimbus_va,
        i2c2_va,
        dma_va,
        dma_phys: dma_phys as u32,
        smd_apr: None,
        smd_adsp_ipcrtr: None,
        smd_wcnss: None,
        smd_bt: None,
        slim_qmi: None,
        slim_ngd: None,
        wcn_slim: None,
        token: 1,
        asm_map_handle: 0,
        adm_copp_id: 0,
        adm_rx_copp_id: 0,
        afe_started: false,
        afe_rx_started: false,
        asm_open: false,
        asm_rx_open: false,
        lsm_open: false,
        bt_slim_dev_id: AFE_SLIMBUS_DEVICE_1,
        bt_afe_tx_started: false,
        bt_afe_rx_started: false,
        bt_adm_tx_copp_id: 0,
        bt_adm_rx_copp_id: 0,
        bt_asm_tx_open: false,
        bt_asm_rx_open: false,
        bt_sco_tx_open: false,
        bt_sco_rx_open: false,
        bt_read_seq: 0,
        bt_write_seq: 0,
        bt_read_in_flight: false,
        bt_sco_rate: 8_000,
        bt_spk_queue: VecDeque::new(),
        bt_spk_in_flight: 0,
        bt_spk_slot: 0,
        bt_spk_done: 0,
        bt_spk_prebuf_since_ms: 0,
        bt_spk_bypass_prebuf: false,
        tfa_present,
        tfa_spk_active: false,
        spk_queue: VecDeque::new(),
        spk_in_flight: 0,
        spk_slot: 0,
        spk_done: 0,
        spk_last_done_ms: 0,
        wcnss_booted: false,
        read_seq: 0,
        write_seq: 0,
        read_in_flight: false,
        emmc: None,
        cache_range,
        watch_cfg,
        watch_cfg_gen,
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

    // 7. Bring up DMIC0 capture stream + TFA9897 speaker playback stream + ADSP SLIMbus NGD!
    if hw.start_mic_pipeline(boot) {
        tel.mic_live = true;
        tel.stage = 5;
        if hw.start_speaker_pipeline(boot, tel) {
            tel.speaker_live = true;
            // Do not auto-play boot chime; speaker chime is played only on explicit user request.
        }
        hw.issue_next_read();
    }
    hw.init_slimbus_controller();

    // 8. Boot Pronto WCNSS Wi-Fi (`WCNSS.MDT`, pas_id=6) over TZ PAS + SMD!
    boot_wcnss_pronto(boot, &mut emmc, &fat, img_dir.cluster, &mut hw, tel);

    // 9. Boot discrete QCA WCN3990 Bluetooth 5.0 over BLSP2 UART2 (`uart@7af0000`)!
    spawn_bt_worker(boot, &mut emmc, &hw.watch_cfg, bt_sco_peer, tel);

    // 10. Boot Hexagon MPSS Modem / GNSS (`MBA.MBN` + `MODEM.MDT`) + QMI_LOC worker!
    boot_mss_and_spawn_gnss(boot, &mut emmc, &fat, img_dir.cluster, &mut hw);

    // 11. Probe Blackghost QCC1110 over BLSP1 QUP3 SPI (`spi@78b7000`, `GPIO 8..11`).
    probe_blackghost_spi3(boot, &mut emmc, &fat, img_dir.cluster);

    hw.emmc = Some(emmc);
    Some(hw)
}

// ---------------------------------------------------------------------------
// Pass 2: Discrete QCA WCN3990 Bluetooth 5.0 (`uart@7af0000` + `BtWatch`)
// ---------------------------------------------------------------------------

struct MappedUartDm {
    uart_va: u64,
    clk_va: u64,
}

impl UartDmRegs for MappedUartDm {
    fn read32(&mut self, off: u64) -> u32 {
        io::device_fence();
        let v = io::read32(self.uart_va + off);
        io::device_fence();
        v
    }
    fn write32(&mut self, off: u64, val: u32) {
        io::write32(self.uart_va + off, val);
        io::device_fence();
    }
    fn set_baud_clock(&mut self, hz: u32) {
        let Some(cfg) = uartdm::blsp2_uart2_rcg2(hz) else {
            println!("hoki-bt: unsupported UARTDM baud clock {hz} Hz");
            return;
        };
        let off = |r: u64| r & 0xfff;
        io::write32(self.clk_va + off(GCC_BLSP2_UART2_M), cfg.m);
        io::write32(self.clk_va + off(GCC_BLSP2_UART2_N), cfg.n);
        io::write32(self.clk_va + off(GCC_BLSP2_UART2_D), cfg.d);
        io::write32(self.clk_va + off(GCC_BLSP2_UART2_CFG_RCGR), cfg.cfg_rcgr);
        io::device_fence();
        io::write32(self.clk_va + off(GCC_BLSP2_UART2_CMD_RCGR), 1);
        for _ in 0..50_000 {
            if (io::read32(self.clk_va + off(GCC_BLSP2_UART2_CMD_RCGR)) & 1) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        let cbcr = io::read32(self.clk_va + off(GCC_BLSP2_UART2_APPS_CBCR));
        io::write32(self.clk_va + off(GCC_BLSP2_UART2_APPS_CBCR), cbcr | 1);
        for _ in 0..50_000 {
            if (io::read32(self.clk_va + off(GCC_BLSP2_UART2_APPS_CBCR)) & (1 << 31)) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        io::device_fence();
    }
    fn now_ms(&self) -> u64 {
        sys::clock() / 1_000_000
    }
    fn now_us(&self) -> u64 {
        sys::clock() / 1_000
    }
}

fn spawn_bt_worker<R: SdhciRegs>(
    boot: &Bootstrap,
    emmc: &mut SdhciEmmc<R>,
    persisted_cfg: &WatchConfig,
    bt_sco_peer: Option<Handle>,
    tel: &mut AudioTelemetry,
) {
    let Some(uart_va) = map_physical(boot, "hoki-uart6") else {
        println!("hoki-bt: hoki-uart6 grant missing");
        return;
    };
    let Some(clk_va) = map_physical(boot, "hoki-uart6-clk") else {
        println!("hoki-bt: hoki-uart6-clk grant missing");
        return;
    };
    let gpio47 = map_physical(boot, "hoki-gpio47");
    let gpio57 = map_physical(boot, "hoki-gpio57");
    let bt_peer_opt: Option<[u8; 6]> = boot
        .value("bt-peer")
        .and_then(|s| {
            let mut out = [0u8; 6];
            let mut idx = 0usize;
            for part in s.split(':') {
                if idx >= 6 { return None; }
                out[5 - idx] = u8::from_str_radix(part, 16).ok()?;
                idx += 1;
            }
            if idx == 6 { Some(out) } else { None }
        })
        .or(persisted_cfg.bt_peer);
    let bt_key_opt: Option<[u8; 16]> = boot
        .value("bt-key")
        .and_then(|s| {
            if s.len() != 32 { return None; }
            let mut out = [0u8; 16];
            for i in 0..16 {
                out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
            }
            Some(out)
        })
        .or(persisted_cfg.bt_key);

    // Configure BLSP2 UART2 TLMM pins (GPIO 20..23: func=2 blsp_uart6, 2mA, no-pull).
    for pin in ["hoki-gpio20", "hoki-gpio21", "hoki-gpio22", "hoki-gpio23"] {
        if let Some(va) = map_physical(boot, pin) {
            io::write32(va, 2 << 2);
            io::device_fence();
        }
    }

    // Load WCN3990 Apache/Cherokee patch + NVM from eMMC `bluetooth` 4K-FAT16 partition.
    let (patch, mut nvm, patch_name, nvm_name) = match sdhci_emmc::find_gpt_partition(emmc, "bluetooth") {
        Ok((bt_lba, _)) => match Fat16::mount(emmc, bt_lba) {
            Ok(bfat) => match bfat.find_in_root(emmc, "IMAGE") {
                Ok(img) => {
                    let mut found_p = None;
                    for cand in ["APBTFW11.TLV", "CRBTFW21.TLV", "APBTFW10.TLV"] {
                        if let Ok(e) = bfat.find_in_subdir(emmc, img.cluster, cand)
                            && let Ok(b) = bfat.read_cluster_chain(emmc, e.cluster, e.size as usize)
                        {
                            found_p = Some((b, cand));
                            break;
                        }
                    }
                    let mut found_n = None;
                    for cand in ["APNV11.BIN", "CRNV21.BIN", "APNV10.BIN"] {
                        if let Ok(e) = bfat.find_in_subdir(emmc, img.cluster, cand)
                            && let Ok(b) = bfat.read_cluster_chain(emmc, e.cluster, e.size as usize)
                        {
                            found_n = Some((b, cand));
                            break;
                        }
                    }
                    match (found_p, found_n) {
                        (Some((p, pn)), Some((n, nn))) => (p, n, pn, nn),
                        _ => {
                            println!("hoki-bt: WCN3990 TLV/NVM files missing in bluetooth:/IMAGE");
                            return;
                        }
                    }
                }
                Err(e) => {
                    println!("hoki-bt: bluetooth:/IMAGE missing: {e:?}");
                    return;
                }
            },
            Err(e) => {
                println!("hoki-bt: FAT16 mount on bluetooth failed: {e:?}");
                return;
            }
        },
        Err(e) => {
            println!("hoki-bt: GPT bluetooth partition missing: {e:?}");
            return;
        }
    };
    let patch_hdr = PatchHeader::parse(&patch).ok();
    let patch_product = patch_hdr.map_or(0x000a, |h| h.product_id);
    println!(
        "hoki-bt: loaded {patch_name} ({}B, product={patch_product:#06x}, rom={:#06x}, ver={:#06x}) + {nvm_name} ({}B)",
        patch.len(),
        patch_hdr.map_or(0, |h| h.rom_build),
        patch_hdr.map_or(0, |h| h.patch_version),
        nvm.len()
    );
    let mut bt_mac_opt: Option<[u8; 6]> = boot
        .value("bt-mac-override")
        .or_else(|| boot.value("bt-mac"))
        .and_then(|s| {
            let mut out = [0u8; 6];
            let mut idx = 0usize;
            for part in s.split(':') {
                if idx >= 6 { return None; }
                out[5 - idx] = u8::from_str_radix(part, 16).ok()?;
                idx += 1;
            }
            if idx == 6 { Some(out) } else { None }
        });
    // Read factory Bluetooth MAC from `persist:/bluetooth/.bt_nv.bin` (Qualcomm NV format:
    // `[tag=0x01, mode=0x00|0x01, len=0x06, b0, b1, b2, b3, b4, b5]`) when no bootarg override is set.
    if bt_mac_opt.is_none()
        && let Ok((p_start, _)) = sdhci_emmc::find_gpt_partition(emmc, "persist")
        && let Ok(pfs) = Ext4Ro::mount(emmc, p_start)
        && let Ok(nv) = pfs.read_path(emmc, "bluetooth/.bt_nv.bin", 64)
        && nv.len() >= 9
        && nv[0] == 0x01
        && nv[2] == 0x06
    {
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&nv[3..9]);
        println!(
            "hoki-bt: factory BD_ADDR {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} from persist:/bluetooth/.bt_nv.bin",
            mac[5], mac[4], mac[3], mac[2], mac[1], mac[0]
        );
        bt_mac_opt = Some(mac);
    }
    // Patch factory BD_ADDR (Tag #2) in APNV11.BIN so WCN3990 uses the watch's real Bluetooth MAC.
    if let Some(mac) = bt_mac_opt {
        let mut off = if nvm.len() >= 8 && nvm[0] == 4 { 8usize } else { 4usize };
        while off + 12 <= nvm.len() {
            let tag = u16::from_le_bytes([nvm[off], nvm[off + 1]]);
            let tlen = u16::from_le_bytes([nvm[off + 2], nvm[off + 3]]) as usize;
            if off + 12 + tlen > nvm.len() {
                break;
            }
            if tag == 2 && tlen == 6 {
                nvm[off + 12..off + 18].copy_from_slice(&mac);
                break;
            }
            off += 12 + tlen;
        }
    }
    tel.bt_hci_ok = true;

    let bt_ch = boot.handle("bt");
    BT_STOPPED.store(false, Ordering::SeqCst);
    let res = thread::spawn(0, move || {
        // Power-cycle WCN3990 3.3V (GPIO 47) and 1.3V (GPIO 57) enable rails cleanly.
        for g in [gpio47, gpio57].into_iter().flatten() {
            io::write32(g, 1 << 9); // GPIO output, 2mA
            io::write32(g + 4, 0);  // LOW
        }
        io::device_fence();
        thread::sleep(Duration::from_millis(25));
        for g in [gpio47, gpio57].into_iter().flatten() {
            io::write32(g + 4, 2);  // HIGH
        }
        io::device_fence();
        thread::sleep(Duration::from_millis(50));

        let uart = UartDm::new(MappedUartDm { uart_va, clk_va });
        let mut startup = QcaStartup::new(
            uart,
            QcaStartupConfig { patch_product, ..QcaStartupConfig::default() },
        );
        let mut started_ok = false;
        let mut rom_ver = 0u16;
        let mut patch_ver = 0u16;
        let mut nvm_slot = Some(nvm.as_mut_slice());
        let deadline_ms = (sys::clock() / 1_000_000).saturating_add(12_000);
        while !STOP_WORKERS.load(Ordering::SeqCst) && (sys::clock() / 1_000_000) < deadline_ms {
            match startup.step() {
                Ok(QcaStep::Busy) => {}
                Ok(QcaStep::Wait(until_ms)) => {
                    let now = sys::clock() / 1_000_000;
                    let nap = until_ms.saturating_sub(now).clamp(1, 10);
                    thread::sleep(Duration::from_millis(nap));
                }
                Ok(QcaStep::NeedFiles(names)) => {
                    let ver = startup.version();
                    println!(
                        "hoki-bt: WCN3990 ROM detected! ver={ver:?} wants patch={:?} nvm={:?}",
                        names.patch, names.nvm
                    );
                    let Some(nvm_buf) = nvm_slot.take() else {
                        break;
                    };
                    if let Err(e) = startup.provide_files(&patch, nvm_buf) {
                        println!("hoki-bt: provide_files failed: {e:?}");
                        break;
                    }
                }
                Ok(QcaStep::Done) => {
                    if let Some(rep) = startup.report() {
                        rom_ver = rep.version.rom_ver;
                        patch_ver = rep.patch.patch_version;
                        println!(
                            "hoki-bt: WCN3990 READY! rom={rom_ver:#06x} patch={patch_ver:#06x} segs=({}/{}) timings={:?}",
                            rep.patch_segments, rep.nvm_segments, rep.timings
                        );
                    }
                    started_ok = true;
                    break;
                }
                Err(e) => {
                    println!("hoki-bt: WCN3990 startup error: {e:?}");
                    break;
                }
            }
        }

        let mut req_buf = [0u8; 4096];
        let mut hs = [Handle(0); 2];

        if !started_ok {
            let mut fault_tel = BtTelemetry {
                state: BtState::Fault,
                last_error: 2,
                ..BtTelemetry::default()
            };
            while !STOP_WORKERS.load(Ordering::SeqCst) {
                if let Some(ch) = bt_ch {
                    while let Ok((n, nh)) = sys::channel_read(ch, &mut req_buf, &mut hs, 0) {
                        for h in &hs[..nh] {
                            let _ = sys::close(*h);
                        }
                        if n >= BT_REQ_BYTES
                            && let Some(req) = BtRequest::decode(&req_buf[..n])
                        {
                            match req {
                                BtRequest::GetDevice { .. } => {
                                    let _ = sys::channel_write(ch, &BtDeviceInfo::default().encode(), &[]);
                                }
                                _ => {
                                    fault_tel.state = BtState::Fault;
                                    let _ = sys::channel_write(ch, &fault_tel.encode(), &[]);
                                }
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
            startup.port().quiesce();
            for g in [gpio47, gpio57].into_iter().flatten() {
                io::write32(g + 4, 0);
            }
            io::device_fence();
            BT_STOPPED.store(true, Ordering::SeqCst);
            return;
        }

        let mut link = startup.into_link();
        let mut bt = BtWatch::new(ScoFormat::LinearPcm8k);
        bt.set_soc_version(rom_ver, patch_ver);
        bt.seed_rng(sys::clock().max(1));
        if let (Some(peer), Some(key)) = (bt_peer_opt, bt_key_opt) {
            bt.add_classic_bond(peer, key);
        }
        let mut auto_connect_done = false;
        let mut bonded = bt_key_opt.is_some();
        let mut next_auto_retry_ms: u64 = 0;
        let mut auto_retry_count: u32 = 0;
        let mut want_headset_audio = false;
        let mut next_sco_retry_ms: u64 = 0;
        let mut next_sco_keepalive_ms: u64 = 0;
        let now_ms = sys::clock() / 1_000_000;
        if let Err(e) = bt.start(now_ms) {
            println!("hoki-bt: BtWatch::start failed: {e:?}");
        }

        while !STOP_WORKERS.load(Ordering::SeqCst) {
            let now_ms = sys::clock() / 1_000_000;
            if let Some(peer) = bt_peer_opt
                && next_auto_retry_ms != 0
                && now_ms >= next_auto_retry_ms
            {
                if WIFI_BUSY.load(Ordering::Relaxed) {
                    next_auto_retry_ms = now_ms.saturating_add(1_000);
                } else {
                    next_auto_retry_ms = 0;
                    let pair = !bonded;
                    println!(
                        "hoki-bt: retrying headset {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} pair={pair}",
                        peer[5], peer[4], peer[3], peer[2], peer[1], peer[0]
                    );
                    let _ = bt.connect_headset(peer, pair, now_ms);
                }
            }
            if want_headset_audio && now_ms >= next_sco_keepalive_ms {
                next_sco_keepalive_ms = now_ms.saturating_add(15_000);
                let _ = bt.keep_headset_audio_alive(now_ms);
            }
            if want_headset_audio && next_sco_retry_ms != 0 && now_ms >= next_sco_retry_ms {
                next_sco_retry_ms = 0;
                if !bt.has_headset_session() {
                    if bt_peer_opt.is_some() && next_auto_retry_ms == 0 {
                        next_auto_retry_ms = now_ms;
                    }
                } else {
                    let ok = bt.set_headset_audio(true, now_ms);
                    println!("hoki-bt: retry set_headset_audio(true) stage={} -> {ok}", bt.headset_stage());
                    if !ok {
                        next_sco_retry_ms = now_ms.saturating_add(1_500);
                    }
                }
            }
            if let Err(e) = bt.drive_link(&mut link, now_ms) {
                println!("hoki-bt: drive_link error: {e:?}");
                thread::sleep(Duration::from_millis(5));
            }

            while let Some(ev) = bt.poll_event() {
                match ev {
                    BtWatchEvent::Ready { local_addr } => {
                        println!(
                            "hoki-bt: HCI ONLINE! BD_ADDR={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} — starting BR/EDR+BLE scan...",
                            local_addr[5], local_addr[4], local_addr[3], local_addr[2], local_addr[1], local_addr[0]
                        );
                        let _ = bt.start_scan(now_ms);
                    }
                    BtWatchEvent::DiscoveryComplete { count } => {
                        println!("hoki-bt: discovery complete ({count} devices):");
                        for d in bt.devices().iter().take(12) {
                            println!(
                                "  BT {:?}/{:?} {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} rssi={} name={:?}",
                                d.class, d.transport,
                                d.addr[5], d.addr[4], d.addr[3], d.addr[2], d.addr[1], d.addr[0],
                                d.rssi, d.name_str()
                            );
                        }
                        if let Some(peer) = bt_peer_opt
                            && !auto_connect_done
                        {
                            auto_connect_done = true;
                            if WIFI_BUSY.load(Ordering::Relaxed) {
                                // Defer auto-paging until Wi-Fi finishes scanning/handshake.
                                next_auto_retry_ms = now_ms.saturating_add(1_500);
                            } else {
                                let pair = !bonded;
                                println!(
                                    "hoki-bt: auto-connecting headset {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} pair={pair}",
                                    peer[5], peer[4], peer[3], peer[2], peer[1], peer[0]
                                );
                                let _ = bt.connect_headset(peer, pair, now_ms);
                            }
                        }
                    }
                    BtWatchEvent::HeadsetConnected { addr } => {
                        auto_retry_count = 0;
                        next_auto_retry_ms = 0;
                        // Keep HFP SLC ready without opening continuous idle 2.4 GHz eSCO;
                        // eSCO is opened on demand when voice/audio streaming starts.
                        println!(
                            "hoki-bt: HEADSET CONNECTED {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} (HFP SLC ready, want_audio={want_headset_audio})",
                            addr[5], addr[4], addr[3], addr[2], addr[1], addr[0]
                        );
                        if want_headset_audio {
                            let ok = bt.set_headset_audio(true, now_ms);
                            println!("hoki-bt: auto-opening eSCO on connect -> {ok}");
                            if ok {
                                next_sco_retry_ms = 0;
                            } else {
                                next_sco_retry_ms = now_ms.saturating_add(500);
                            }
                        }
                    }
                    BtWatchEvent::HeadsetAudioUp { codec, rate } => {
                        next_sco_retry_ms = 0;
                        println!("hoki-bt: headset SCO audio UP ({codec:?} @ {rate} Hz)");
                        if let Some(sch) = bt_sco_peer {
                            let mut ctl = [0u8; PCM_HEADER_BYTES];
                            ctl[0..4].copy_from_slice(&PCM_MAGIC.to_le_bytes());
                            ctl[4] = PCM_OP_SCO_STATE;
                            ctl[5] = 1;
                            ctl[6..8].copy_from_slice(&(rate as u16).to_le_bytes());
                            let _ = sys::channel_write(sch, &ctl, &[]);
                        }
                    }
                    BtWatchEvent::HeadsetAudioDown => {
                        println!("hoki-bt: headset SCO audio DOWN (want_audio={want_headset_audio})");
                        if let Some(sch) = bt_sco_peer {
                            let mut ctl = [0u8; PCM_HEADER_BYTES];
                            ctl[0..4].copy_from_slice(&PCM_MAGIC.to_le_bytes());
                            ctl[4] = PCM_OP_SCO_STATE;
                            ctl[5] = 0;
                            let _ = sys::channel_write(sch, &ctl, &[]);
                        }
                        if want_headset_audio && bt.has_headset_session() {
                            next_sco_retry_ms = now_ms.saturating_add(1_000);
                        }
                    }
                    BtWatchEvent::HeadsetMicPcm16k(pcm) => {
                        if let Some(sch) = bt_sco_peer {
                            let mut pkt = Vec::with_capacity(PCM_HEADER_BYTES + pcm.len() * 2);
                            pkt.extend_from_slice(&PCM_MAGIC.to_le_bytes());
                            pkt.push(PCM_OP_MIC_FRAME);
                            pkt.push(1);
                            pkt.extend_from_slice(&(pcm.len() as u16).to_le_bytes());
                            for s in pcm {
                                pkt.extend_from_slice(&s.to_le_bytes());
                            }
                            let _ = sys::channel_write(sch, &pkt, &[]);
                        }
                    }
                    BtWatchEvent::HeadsetDisconnected => {
                        println!(
                            "hoki-bt: headset disconnected (stage={} fail={:?})",
                            bt.headset_stage(),
                            bt.last_headset_failure()
                        );
                        if let Some(sch) = bt_sco_peer {
                            let mut ctl = [0u8; PCM_HEADER_BYTES];
                            ctl[0..4].copy_from_slice(&PCM_MAGIC.to_le_bytes());
                            ctl[4] = PCM_OP_SCO_STATE;
                            ctl[5] = 0;
                            let _ = sys::channel_write(sch, &ctl, &[]);
                        }
                        if bt_peer_opt.is_some() {
                            auto_retry_count = auto_retry_count.saturating_add(1);
                            let delay = if want_headset_audio {
                                3_000
                            } else {
                                match auto_retry_count {
                                    1 => 5_000,
                                    2 => 10_000,
                                    _ => 20_000,
                                }
                            };
                            next_auto_retry_ms = now_ms.saturating_add(delay);
                        }
                    }
                    BtWatchEvent::KeyboardConnected { addr, transport } => {
                        println!(
                            "hoki-bt: KEYBOARD CONNECTED ({transport:?}) {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                            addr[5], addr[4], addr[3], addr[2], addr[1], addr[0]
                        );
                    }
                    BtWatchEvent::KeyboardDisconnected => {
                        println!("hoki-bt: keyboard disconnected");
                    }
                    BtWatchEvent::DisplayPasskey(pk) => {
                        println!("hoki-bt: DISPLAY PASSKEY {:06}", pk);
                    }
                    BtWatchEvent::ConfirmPasskey(pk) => {
                        println!("hoki-bt: CONFIRM PASSKEY {:06}", pk);
                    }
                    BtWatchEvent::HidKeyboardReport(rep) => {
                        println!("hoki-bt: HID keyboard report {rep:02x?}");
                    }
                    BtWatchEvent::Trace(msg) => {
                        println!("hoki-bt: {msg}");
                    }
                    BtWatchEvent::ClassicBonded { addr, key_type, .. } => {
                        bonded = true;
                        println!(
                            "hoki-bt: CLASSIC BONDED {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} type={key_type}",
                            addr[5], addr[4], addr[3], addr[2], addr[1], addr[0]
                        );
                    }
                    BtWatchEvent::HidMouseReport { .. }
                    | BtWatchEvent::BleBonded { .. } => {}
                }
            }

            // Bridge outbound 16 kHz speaker PCM + SCO enable from `hoki-audiod` main thread.
            if let Some(sch) = bt_sco_peer {
                while let Ok((n, nh)) = sys::channel_read(sch, &mut req_buf, &mut hs, 0) {
                    for h in &hs[..nh] {
                        let _ = sys::close(*h);
                    }
                    if n >= PCM_HEADER_BYTES
                        && u32::from_le_bytes(req_buf[0..4].try_into().unwrap()) == PCM_MAGIC
                    {
                        match req_buf[4] {
                            PCM_OP_SET_ROUTE => {
                                let bt_selected = req_buf[5] == 1;
                                if bt_selected
                                    && !bt.has_headset_session()
                                    && let Some(peer) = bt_peer_opt
                                {
                                    auto_retry_count = 0;
                                    next_auto_retry_ms = 0;
                                    let pair = !bonded;
                                    println!(
                                        "hoki-bt: BT route selected; connecting headset {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} pair={pair}",
                                        peer[5], peer[4], peer[3], peer[2], peer[1], peer[0]
                                    );
                                    let _ = bt.connect_headset(peer, pair, now_ms);
                                }
                            }
                            PCM_OP_SET_STREAMING => {
                                let active = req_buf[5] != 0;
                                want_headset_audio = active;
                                if active {
                                    if !bt.has_headset_session() {
                                        if let Some(peer) = bt_peer_opt {
                                            auto_retry_count = 0;
                                            next_auto_retry_ms = 0;
                                            let pair = !bonded;
                                            println!(
                                                "hoki-bt: voice requested while idle; connecting headset {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} pair={pair}",
                                                peer[5], peer[4], peer[3], peer[2], peer[1], peer[0]
                                            );
                                            let _ = bt.connect_headset(peer, pair, now_ms);
                                        }
                                    } else {
                                        let ok = bt.set_headset_audio(true, now_ms);
                                        println!(
                                            "hoki-bt: set_headset_audio(active=true) stage={} -> {ok}",
                                            bt.headset_stage()
                                        );
                                        if !ok {
                                            next_sco_retry_ms = now_ms.saturating_add(1_000);
                                        }
                                    }
                                } else {
                                    next_sco_retry_ms = 0;
                                    let ok = bt.set_headset_audio(false, now_ms);
                                    println!("hoki-bt: set_headset_audio(active=false) -> {ok}");
                                }
                            }
                            PCM_OP_SPK_FRAME if n > PCM_HEADER_BYTES => {
                                let raw = &req_buf[PCM_HEADER_BYTES..n];
                                let mut samples = Vec::with_capacity(raw.len() / 2);
                                for pair in raw.chunks_exact(2) {
                                    samples.push(i16::from_le_bytes([pair[0], pair[1]]));
                                }
                                bt.push_speaker_pcm_16k(&samples);
                            }
                            _ => {}
                        }
                    }
                }
            }

            // Service `oscar-watch` Bluetooth UI IPC requests (`@bt=bt`).
            if let Some(ch) = bt_ch {
                while let Ok((n, nh)) = sys::channel_read(ch, &mut req_buf, &mut hs, 0) {
                    for h in &hs[..nh] {
                        let _ = sys::close(*h);
                    }
                    if n >= BT_REQ_BYTES
                        && let Some(req) = BtRequest::decode(&req_buf[..n])
                    {
                        match req {
                            BtRequest::GetDevice { index } => {
                                let info = bt.device(index as usize).unwrap_or_default();
                                let _ = sys::channel_write(ch, &info.encode(), &[]);
                            }
                            other => {
                                match other {
                                    BtRequest::ConnectHeadset { addr, pair } => {
                                        println!(
                                            "hoki-bt: UI request ConnectHeadset {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} pair={pair}",
                                            addr[5], addr[4], addr[3], addr[2], addr[1], addr[0]
                                        );
                                    }
                                    BtRequest::ConnectKeyboard { addr, transport, pair, .. } => {
                                        println!(
                                            "hoki-bt: UI request ConnectKeyboard ({transport:?}) {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} pair={pair}",
                                            addr[5], addr[4], addr[3], addr[2], addr[1], addr[0]
                                        );
                                    }
                                    _ => {}
                                }
                                bt.handle_request(other, now_ms);
                                let _ = sys::channel_write(ch, &bt.telemetry().encode(), &[]);
                            }
                        }
                    }
                }
            }

            thread::sleep(Duration::from_millis(2));
        }

        // Cleanly quiesce UARTDM + power down WCN3990 rails before releasing grants.
        link.port().quiesce();
        for g in [gpio47, gpio57].into_iter().flatten() {
            io::write32(g + 4, 0);
        }
        io::device_fence();
        BT_STOPPED.store(true, Ordering::SeqCst);
        println!("hoki-bt: WCN3990 + UARTDM quiesced cleanly");
    });
    if let Err(e) = res {
        println!("hoki-bt: thread::spawn failed: {e:?}");
        BT_STOPPED.store(true, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// Pass 3: Hexagon MPSS Modem / GNSS (`qcom,mss@4080000` + `QMI_LOC`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct MappedMssRegs {
    q6_va: u64,
    rmb_va: u64,
    halt_va: u64,
    rst_va: u64,
    pas_h: Handle,
}

impl MssRegs for MappedMssRegs {
    fn read_qdsp6(&self, off: usize) -> u32 {
        io::device_fence();
        let v = io::read32(self.q6_va + off as u64);
        io::device_fence();
        v
    }
    fn write_qdsp6(&mut self, off: usize, val: u32) {
        io::write32(self.q6_va + off as u64, val);
        io::device_fence();
    }
    fn read_rmb(&self, off: usize) -> u32 {
        io::device_fence();
        let v = io::read32(self.rmb_va + off as u64);
        io::device_fence();
        v
    }
    fn write_rmb(&mut self, off: usize, val: u32) {
        io::write32(self.rmb_va + off as u64, val);
        io::device_fence();
    }
    fn read_halt_q6(&self, off: usize) -> u32 {
        io::device_fence();
        io::read32(self.halt_va + off as u64)
    }
    fn write_halt_q6(&mut self, off: usize, val: u32) {
        io::write32(self.halt_va + off as u64, val);
        io::device_fence();
    }
    fn read_halt_modem(&self, off: usize) -> u32 {
        io::device_fence();
        io::read32(self.halt_va + 0x1000 + off as u64)
    }
    fn write_halt_modem(&mut self, off: usize, val: u32) {
        io::write32(self.halt_va + 0x1000 + off as u64, val);
        io::device_fence();
    }
    fn read_halt_nc(&self, off: usize) -> u32 {
        io::device_fence();
        io::read32(self.halt_va + 0x2000 + off as u64)
    }
    fn write_halt_nc(&mut self, off: usize, val: u32) {
        io::write32(self.halt_va + 0x2000 + off as u64, val);
        io::device_fence();
    }
    fn read_restart(&self) -> u32 {
        io::device_fence();
        io::read32(self.rst_va)
    }
    fn write_restart(&mut self, val: u32) {
        io::write32(self.rst_va, val);
        io::device_fence();
    }
    fn sleep_ms(&mut self, ms: u32) {
        thread::sleep(Duration::from_millis(ms as u64));
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(u64::from(us).saturating_mul(1_000));
        while sys::clock() < end {
            core::hint::spin_loop();
        }
    }
    fn pas_mem_setup(&mut self, _phys: u64, _size: u64) -> Result<(), ()> {
        sys::secure_firmware(self.pas_h, PAS_OP_MEM_SETUP, PAS_ID_MODEM, 0, 0, 0)
            .map(|_| ())
            .map_err(|_| ())
    }
}

struct MappedRmtfsMem {
    va: u64,
    size: usize,
}

impl RmtfsMemory for MappedRmtfsMem {
    fn begin(&mut self) -> qcom_ipc::Result<()> {
        io::device_fence();
        Ok(())
    }
    fn read(&mut self, offset: usize, out: &mut [u8]) -> qcom_ipc::Result<()> {
        if offset.saturating_add(out.len()) > self.size {
            return Err(qcom_ipc::Error::Range);
        }
        nc_read_bytes(self.va, offset, out);
        Ok(())
    }
    fn write(&mut self, offset: usize, bytes: &[u8]) -> qcom_ipc::Result<()> {
        if offset.saturating_add(bytes.len()) > self.size {
            return Err(qcom_ipc::Error::Range);
        }
        nc_write_bytes(self.va, offset, bytes);
        Ok(())
    }
    fn end(&mut self) -> qcom_ipc::Result<()> {
        io::device_fence();
        Ok(())
    }
}

fn read_emmc_partition_bytes<R: SdhciRegs>(emmc: &mut SdhciEmmc<R>, name: &str, max_bytes: usize) -> Vec<u8> {
    let Ok((first, last)) = sdhci_emmc::find_gpt_partition(emmc, name) else {
        return alloc::vec![0u8; 512];
    };
    let sectors = (last.saturating_sub(first).saturating_add(1) as usize).min(max_bytes / 512).max(1);
    let mut out = alloc::vec![0u8; sectors * 512];
    let mut done = 0usize;
    while done < sectors {
        let take = (sectors - done).min(64);
        if sdhci_emmc::BlockReader::read_sectors(
            emmc,
            first + done as u64,
            &mut out[done * 512..(done + take) * 512],
        )
        .is_err()
        {
            break;
        }
        done += take;
    }
    out
}

fn boot_mss_and_spawn_gnss<R: SdhciRegs>(
    boot: &Bootstrap,
    emmc: &mut SdhciEmmc<R>,
    fat: &Fat16,
    img_cluster: u16,
    hw: &mut AudioHw,
) {
    let (Some(q6_va), Some(rmb_va), Some(halt_va), Some(rst_va)) = (
        map_physical(boot, "hoki-mss-q6"),
        map_physical(boot, "hoki-mss-rmb"),
        map_physical(boot, "hoki-mss-halt"),
        map_physical(boot, "hoki-mss-rst"),
    ) else {
        println!("hoki-gnss: MSS MMIO grants missing");
        return;
    };
    let (Some((mba_va, mba_phys, mba_sz)), Some((modem_va, modem_phys, modem_sz))) = (
        map_memory(boot, "hoki-mba-fw"),
        map_memory(boot, "hoki-modem-fw"),
    ) else {
        println!("hoki-gnss: MBA/Modem firmware memory grants missing");
        return;
    };

    let mba_bytes = match fat.find_in_subdir(emmc, img_cluster, "MBA.MBN")
        .and_then(|e| fat.read_cluster_chain(emmc, e.cluster, e.size as usize))
    {
        Ok(b) => b,
        Err(e) => {
            println!("hoki-gnss: /IMAGE/MBA.MBN read failed: {e:?}");
            return;
        }
    };
    let mdt_bytes = match fat.find_in_subdir(emmc, img_cluster, "MODEM.MDT")
        .and_then(|e| fat.read_cluster_chain(emmc, e.cluster, e.size as usize))
    {
        Ok(b) => b,
        Err(e) => {
            println!("hoki-gnss: /IMAGE/MODEM.MDT read failed: {e:?}");
            return;
        }
    };

    // Prepare Modem SMP2P baseline (item 435 inbound, item 428 outbound) before releasing Q6.
    let smp2p_in = smd::smem_get(&hw.smem, SMEM_HOST_GLOBAL, MODEM_SMP2P_INBOUND_ITEM);
    let smp2p_out = smd::smem_get(&hw.smem, SMEM_HOST_GLOBAL, MODEM_SMP2P_OUTBOUND_ITEM);
    let mut baseline = None;
    if let Some(in_e) = smp2p_in
        && in_e.size >= smp2p::ITEM_BYTES
    {
        let mut raw = [0u8; smp2p::ITEM_BYTES];
        for (i, b) in raw.iter_mut().enumerate() {
            *b = hw.smem.read8(in_e.offset + i);
        }
        baseline = smp2p::Snapshot::parse(&raw).ok();
    }
    if let Some(out_e) = smp2p_out
        && out_e.size >= smp2p::ITEM_BYTES
    {
        let init_img = ModemSmp2p::outbound_initial_image();
        for (i, &b) in init_img.iter().enumerate() {
            hw.smem.write8(out_e.offset + i, b);
        }
        hw.smem.fence();
    }
    let modem_smp2p = unsafe { ModemSmp2p::before_boot(1, baseline.flatten()).ok() };

    let mut regs = MappedMssRegs { q6_va, rmb_va, halt_va, rst_va, pas_h: hw.pas_h };
    println!(
        "hoki-gnss: booting MPSS Q6v5.6 (MBA={}KiB @ {mba_phys:#x}, MODEM.MDT={}B, modem_fw={modem_phys:#x}..+{modem_sz:#x})...",
        mba_bytes.len() / 1024,
        mdt_bytes.len()
    );
    let t0 = sys::clock();
    // SAFETY: Normal-NC reserved regions exclusively owned for this MSS boot.
    let mba_slice = unsafe { core::slice::from_raw_parts_mut(mba_va as *mut u8, mba_sz as usize) };
    let mdata_slice = unsafe { core::slice::from_raw_parts_mut(hw.dma_va as *mut u8, DMA_PCM_OFF) };
    let modem_slice = unsafe { core::slice::from_raw_parts_mut(modem_va as *mut u8, modem_sz as usize) };

    let boot_res = mss_q6v5::q6v5_start(
        &mut regs,
        mba_phys as u32,
        mba_slice,
        &mba_bytes,
        hw.dma_phys,
        mdata_slice,
        modem_phys as u32,
        modem_slice,
        &mdt_bytes,
        |seg_idx, dst| {
            let fname = format!("MODEM.B{:02}", seg_idx);
            let ent = fat
                .find_in_subdir(emmc, img_cluster, &fname)
                .map_err(|_| MssError::SegmentLoadFailed(seg_idx))?;
            let data = fat
                .read_cluster_chain(emmc, ent.cluster, ent.size as usize)
                .map_err(|_| MssError::SegmentLoadFailed(seg_idx))?;
            if data.len() > dst.len() {
                return Err(MssError::SegmentLoadFailed(seg_idx));
            }
            dst[..data.len()].copy_from_slice(&data);
            Ok(data.len())
        },
    );
    let boot_ms = sys::clock().saturating_sub(t0) / 1_000_000;
    let mss_ok = match boot_res {
        Ok(info) => {
            println!(
                "hoki-gnss: MPSS BOOTED in {boot_ms} ms! boot_addr={:#x} segs={} memsz={}KiB",
                info.boot_addr,
                info.segments_loaded,
                info.total_memsz / 1024
            );
            true
        }
        Err(e) => {
            println!("hoki-gnss: MPSS q6v5_start failed after {boot_ms} ms: {e:?}");
            false
        }
    };

    // Load modem EFS partitions (modemst1, modemst2, fsg, fsc) read-only for RMTFS service.
    let rmtfs_grant = map_memory(boot, "hoki-rmtfs-buf");
    let rmtfs_setup = if let Some((rmtfs_va, rmtfs_phys, rmtfs_sz)) = rmtfs_grant {
        let fs1 = read_emmc_partition_bytes(emmc, "modemst1", 2 * 1024 * 1024);
        let fs2 = read_emmc_partition_bytes(emmc, "modemst2", 2 * 1024 * 1024);
        let fsg = read_emmc_partition_bytes(emmc, "fsg", 2 * 1024 * 1024);
        let fsc = read_emmc_partition_bytes(emmc, "fsc", 64 * 1024);
        println!(
            "hoki-gnss: loaded EFS baselines fs1={}KiB fs2={}KiB fsg={}KiB fsc={}B (rmtfs_buf={rmtfs_phys:#x})",
            fs1.len() / 1024, fs2.len() / 1024, fsg.len() / 1024, fsc.len()
        );
        RmtfsGeometry::new(rmtfs_phys)
            .ok()
            .and_then(|g| RmtfsImages::new([fs1, fs2, fsg, fsc]).ok().and_then(|imgs| RmtfsService::new(g, imgs).ok()))
            .map(|svc| (svc, MappedRmtfsMem { va: rmtfs_va, size: rmtfs_sz as usize }))
    } else {
        None
    };

    let gps_ch = boot.handle("gps");
    let smem_va = hw.smem.smem_va;
    let rpm_msg_va = hw.smem.rpm_msg_va;
    let ipc_va = hw.smem.ipc_va;
    let boot_epoch_secs = boot.value_u64("boot-epoch").unwrap_or(1_797_229_106);

    GNSS_STOPPED.store(false, Ordering::SeqCst);
    let res = thread::spawn(0, move || {
        let mut smem = MappedSmem { smem_va, rpm_msg_va, ipc_va };
        let mut req_buf = [0u8; 64];
        let mut hs = [Handle(0); 2];

        if !mss_ok {
            let snap = GpsSnapshot { state: GPS_STATE_FAILED, ..GpsSnapshot::default() };
            while !STOP_WORKERS.load(Ordering::SeqCst) {
                if let Some(ch) = gps_ch {
                    while let Ok((n, nh)) = sys::channel_read(ch, &mut req_buf, &mut hs, 0) {
                        for h in &hs[..nh] {
                            let _ = sys::close(*h);
                        }
                        if n >= GPS_REQ_BYTES && GpsRequest::decode(&req_buf[..n]).is_some() {
                            let _ = sys::channel_write(ch, &snap.encode(), &[]);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
            GNSS_STOPPED.store(true, Ordering::SeqCst);
            return;
        }

        // Poll for Modem SMP2P Ready & SMD `IPCRTR` channel (up to 6s).
        let mut smp2p_rx = modem_smp2p;
        let mut ipcrtr = None;
        for _ in 0..600 {
            if STOP_WORKERS.load(Ordering::SeqCst) {
                break;
            }
            if let (Some(rx), Some(in_e)) = (smp2p_rx.as_mut(), smp2p_in)
                && in_e.size >= smp2p::ITEM_BYTES
            {
                let mut raw = [0u8; smp2p::ITEM_BYTES];
                for (i, b) in raw.iter_mut().enumerate() {
                    *b = smem.read8(in_e.offset + i);
                }
                if let Ok(eff) = rx.observe_bytes(&raw, 0)
                    && let Some(ack_flags) = eff.ack_flags
                    && let Some(out_e) = smp2p_out
                {
                    smem.write32(out_e.offset + 8, ack_flags);
                    smem.fence();
                    smem.ring_ipc(MODEM_SMP2P_IPC_BIT);
                }
            }
            if let Some(ch) = SmdChannel::find(&smem, MODEM_SMEM_HOST, MODEM_SMD_EDGE, MODEM_SMD_IPC_BIT, MODEM_SMD_CHANNEL)
                .or_else(|| SmdChannel::find(&smem, SMEM_HOST_GLOBAL, MODEM_SMD_EDGE, MODEM_SMD_IPC_BIT, MODEM_SMD_CHANNEL))
            {
                ipcrtr = Some(ch);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        let Some(mut ch) = ipcrtr else {
            println!(
                "hoki-gnss: SMD IPCRTR did not appear (modem_chs={:?})",
                SmdChannel::list_channels(&smem, MODEM_SMEM_HOST)
            );
            let snap = GpsSnapshot { state: GPS_STATE_FAILED, ..GpsSnapshot::default() };
            while !STOP_WORKERS.load(Ordering::SeqCst) {
                if let Some(gch) = gps_ch {
                    while let Ok((n, nh)) = sys::channel_read(gch, &mut req_buf, &mut hs, 0) {
                        for h in &hs[..nh] {
                            let _ = sys::close(*h);
                        }
                        if n >= GPS_REQ_BYTES && GpsRequest::decode(&req_buf[..n]).is_some() {
                            let _ = sys::channel_write(gch, &snap.encode(), &[]);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
            mss_q6v5::q6v5_stop(&mut regs);
            GNSS_STOPPED.store(true, Ordering::SeqCst);
            return;
        };

        ch.open(&mut smem);
        let mut opened = false;
        for _ in 0..200 {
            if ch.step_open(&mut smem) {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        println!("hoki-gnss: SMD IPCRTR open={opened} (fifo={}B)", ch.fifo_size);

        let Ok(mut gnss) = GnssClient::new(LOCAL_NODE, LocConfig::default()) else {
            mss_q6v5::q6v5_stop(&mut regs);
            GNSS_STOPPED.store(true, Ordering::SeqCst);
            return;
        };
        let mut rmtfs_mem = if let Some((svc, mem)) = rmtfs_setup {
            let ok = gnss.attach_rmtfs(svc).is_ok();
            println!("hoki-gnss: RMTFS/RFSA host service attached={ok}");
            Some(mem)
        } else {
            None
        };
        if opened {
            let _ = gnss.begin();
        }
        let mut last_state = GPS_STATE_BOOTING;
        let mut last_sats = 0u8;
        let mut last_nmea = 0u32;
        let mut last_loc_rx = 0u32;
        let mut last_gnss_log_ms = 0u64;
        let mut time_injected_once = false;
        let mut loc_logged = false;
        let mut rmtfs_replies = 0usize;

        while !STOP_WORKERS.load(Ordering::SeqCst) {
            let now_ms = sys::clock() / 1_000_000;

            if let Some(mem) = rmtfs_mem.as_mut()
                && let Ok(n) = gnss.poll_rmtfs(mem)
                && n > 0
            {
                rmtfs_replies += n;
                if rmtfs_replies == 1 || rmtfs_replies == 9 || rmtfs_replies % 16 == 0 {
                    println!("hoki-gnss: RMTFS/RFSA served {rmtfs_replies} replies");
                }
            }
            for pkt in gnss.take_tx_smd_packets() {
                let _ = ch.send_packet(&mut smem, &pkt);
            }
            while let Some(rx) = ch.recv_packet(&mut smem) {
                let _ = gnss.recv_smd_packet(&rx, now_ms);
            }
            let _ = gnss.tick(now_ms);
            if gnss.time_requested() || (!time_injected_once && gnss.snapshot().state == GPS_STATE_SEARCHING) {
                time_injected_once = true;
                let utc_ms = boot_epoch_secs.saturating_mul(1_000).saturating_add(now_ms);
                let _ = gnss.inject_time(utc_ms, 5_000, now_ms);
            }

            let snap = gnss.snapshot();
            let (loc_rx, loc_kind, loc_id) = gnss.loc_rx_stats();
            if !loc_logged && gnss.discovered().loc.is_some() {
                loc_logged = true;
                println!("hoki-gnss: QRTR discovered QMI_LOC service (16)! starting GPS tracking...");
            }
            let interval_ms = if snap.fix { 3_000 } else { 30_000 };
            let changed = snap.state != last_state
                || snap.sats_in_view != last_sats
                || ((snap.nmea_count != last_nmea || loc_rx != last_loc_rx)
                    && now_ms.saturating_sub(last_gnss_log_ms) >= interval_ms);
            if changed {
                last_state = snap.state;
                last_sats = snap.sats_in_view;
                last_nmea = snap.nmea_count;
                last_loc_rx = loc_rx;
                last_gnss_log_ms = now_ms;
                println!(
                    "hoki-gnss: state={} fix={} sats={}/{} cn0={}dBHz lat_e7={} lon_e7={} nmea={} loc_rx={}(k={},id={:#06x}) fail={:?}",
                    snap.state, snap.fix, snap.sats_used, snap.sats_in_view,
                    snap.best_cn0, snap.lat_e7, snap.lon_e7, snap.nmea_count,
                    loc_rx, loc_kind, loc_id, gnss.last_failure()
                );
            }

            if let Some(gch) = gps_ch {
                while let Ok((n, nh)) = sys::channel_read(gch, &mut req_buf, &mut hs, 0) {
                    for h in &hs[..nh] {
                        let _ = sys::close(*h);
                    }
                    if n >= GPS_REQ_BYTES
                        && let Some(req) = GpsRequest::decode(&req_buf[..n])
                    {
                        match req {
                            GpsRequest::GetSnapshot => {}
                            GpsRequest::Start => {
                                let _ = gnss.start_loc_session(now_ms);
                            }
                            GpsRequest::Stop => {
                                let _ = gnss.stop_loc_session(now_ms);
                            }
                            GpsRequest::InjectTime { utc_ms, uncertainty_ms } => {
                                let _ = gnss.inject_time(utc_ms, uncertainty_ms, now_ms);
                            }
                        }
                        let cur = gnss.snapshot();
                        let _ = sys::channel_write(gch, &cur.encode(), &[]);
                    }
                }
            }

            thread::sleep(Duration::from_millis(5));
        }

        let _ = gnss.stop_loc_session(sys::clock() / 1_000_000);
        for pkt in gnss.take_tx_smd_packets() {
            let _ = ch.send_packet(&mut smem, &pkt);
        }
        ch.close(&mut smem);
        mss_q6v5::q6v5_stop(&mut regs);
        GNSS_STOPPED.store(true, Ordering::SeqCst);
        println!("hoki-gnss: MPSS Q6v5.6 halted and quiesced cleanly");
    });
    if let Err(e) = res {
        println!("hoki-gnss: thread::spawn failed: {e:?}");
        mss_q6v5::q6v5_stop(&mut regs);
        GNSS_STOPPED.store(true, Ordering::SeqCst);
    }
    let _ = GPS_STATE_OFF;
}

struct MappedQupSpi {
    base: u64,
}

impl QupSpiRegs for MappedQupSpi {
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
    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}

fn probe_blackghost_spi3<R: SdhciRegs>(
    boot: &Bootstrap,
    emmc: &mut SdhciEmmc<R>,
    fat: &Fat16,
    img_cluster: u16,
) {
    for name in ["BG-WEAR.MDT", "BGAPP.MDT", "MODEM.MDT"] {
        if let Ok(ent) = fat.find_in_subdir(emmc, img_cluster, name)
            && let Ok(mdt) = fat.read_cluster_chain(emmc, ent.cluster, ent.size as usize)
            && let Ok((min_pa, span, segs)) = sdhci_emmc::parse_mdt_elf32(&mdt)
        {
            println!(
                "hoki-audiod: {name} min_pa={min_pa:#x} span={span:#x} segs={}",
                segs.len()
            );
        }
    }
    let Some(spi3_va) = map_physical(boot, "hoki-i2c3") else {
        return;
    };
    // Configure TLMM GPIO 8,9,11 (func=1 blsp_spi3, 6mA, no-pull) & GPIO 10 (CS0 func=1, 6mA, pull-up).
    for pin in ["hoki-gpio8", "hoki-gpio9", "hoki-gpio11"] {
        if let Some(va) = map_physical(boot, pin) {
            io::write32(va, (2 << 6) | (1 << 2));
        }
    }
    if let Some(g10) = map_physical(boot, "hoki-gpio10") {
        io::write32(g10, (2 << 6) | (1 << 2) | 3);
    }
    io::device_fence();

    let mut spi = QupSpi::new(MappedQupSpi { base: spi3_va });
    let mut lb_rx = [0u8; 4];
    let lb_ok = spi.transfer(&[0xa5, 0x5a, 0x12, 0x34], &mut lb_rx, true).is_ok()
        && lb_rx == [0xa5, 0x5a, 0x12, 0x34];

    // Raise ap2bg-status (GPIO 61 = 1) and read BG status/IRQ/RSB GPIOs.
    let read_pin = |name: &str| -> u32 {
        map_physical(boot, name).map_or(9, |va| io::read32(va + 4) & 1)
    };
    if let Some(g61) = map_physical(boot, "hoki-gpio61") {
        io::write32(g61, (1 << 9) | (1 << 6)); // output 4mA
        io::write32(g61 + 4, 2); // HIGH (ap2bg-status = active)
        io::device_fence();
        thread::sleep(Duration::from_millis(20));
    }
    let rsb40 = read_pin("hoki-gpio40");
    let irq43 = read_pin("hoki-gpio43");
    let st44 = read_pin("hoki-gpio44");
    let err72 = read_pin("hoki-gpio72");

    // Probe QCC1110 over SPI3 (BGCOM status read 0x05, reg-read 0x41, and dummy read).
    let mut rx1 = [0u8; 8];
    let mut rx2 = [0u8; 8];
    let mut rx3 = [0u8; 8];
    let r1 = spi.transfer(&[0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], &mut rx1, false);
    let r2 = spi.transfer(&[0x41, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00], &mut rx2, false);
    let r3 = spi.transfer(&[0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], &mut rx3, false);
    println!(
        "hoki-audiod: Blackghost SPI3 loopback={lb_ok}({lb_rx:02x?}) gpios[rsb40={rsb40} irq43={irq43} st44={st44} err72={err72}] p05={r1:?}({rx1:02x?}) p41={r2:?}({rx2:02x?}) p80={r3:?}({rx3:02x?})"
    );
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
    let pcm_client = boot.handle("audio-pcm");
    let mut pcm_streaming = false;
    let mut audio_route: u8 = 0; // 0 = Watch DMIC0 + TFA9897, 1 = BT Headset SCO
    let mut bt_streaming_sent = false;
    let mut pcm_buf = [0u8; PERIOD_BYTES];
    let mut bt_pcm_buf = [0u8; PERIOD_BYTES];
    let mut bt_audio_live = false;
    let (bt_sco_local, bt_sco_peer) = match sys::channel_create() {
        Ok((a, b)) => (Some(a), Some(b)),
        Err(_) => (None, None),
    };

    let mut tel = AudioTelemetry {
        capture_on: true,
        listen_armed: true,
        dbfs_neg: 96,
        ..AudioTelemetry::default()
    };

    let mut hw = if boot.handle("resource/hoki-adsp-pas").is_some() {
        boot_adsp_hardware(&boot, &mut tel, bt_sco_peer)
    } else {
        println!("hoki-audiod: run {} (no ADSP grants; QEMU/simulated mic mode)", service.start());
        None
    };
    if let Some(h) = hw.as_ref() {
        audio_route = h.watch_cfg.audio_route;
    }

    let Ok(wake) = sys::notify_create() else {
        return 1;
    };
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP_BIT);
    }
    if let Some(ch) = client {
        let _ = sys::channel_bind(ch, wake, CLIENT_BIT);
    }
    if let Some(pch) = pcm_client {
        let _ = sys::channel_bind(pch, wake, PCM_BIT);
    }
    if let Some(bch) = bt_sco_local {
        let _ = sys::channel_bind(bch, wake, BT_SCO_BIT);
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
                        AudioRequest::PlayChime => {
                            if let Some(h) = hw.as_mut() {
                                if audio_route == 1 && bt_audio_live {
                                    h.play_bt_chime();
                                } else {
                                    h.play_chime(&mut tel);
                                }
                            }
                        }
                    }
                    let _ = sys::channel_write(ch, &tel.encode(), &[]);
                }
            }
        }

        // Handle PCM audio streaming control & playback from `hoki-chatd`.
        if let Some(pch) = pcm_client {
            let mut pbuf = [0u8; 4096];
            let mut hs = [Handle(0); 2];
            while let Ok((n, nh)) = sys::channel_read(pch, &mut pbuf, &mut hs, 0) {
                for h in &hs[..nh] {
                    let _ = sys::close(*h);
                }
                if n >= PCM_HEADER_BYTES
                    && u32::from_le_bytes(pbuf[0..4].try_into().unwrap()) == PCM_MAGIC
                {
                    match pbuf[4] {
                        PCM_OP_SET_STREAMING => {
                            pcm_streaming = pbuf[5] != 0;
                            println!("hoki-audiod: pcm_streaming={pcm_streaming} route={audio_route}");
                            if !pcm_streaming
                                && let Some(h) = hw.as_mut()
                            {
                                h.clear_playback_queues();
                                h.set_tfa_spk_power(false);
                            }
                            let want_bt_stream = pcm_streaming && audio_route == 1;
                            if want_bt_stream != bt_streaming_sent
                                && let Some(bch) = bt_sco_local
                            {
                                bt_streaming_sent = want_bt_stream;
                                let mut ctl = [0u8; PCM_HEADER_BYTES];
                                ctl[0..4].copy_from_slice(&PCM_MAGIC.to_le_bytes());
                                ctl[4] = PCM_OP_SET_STREAMING;
                                ctl[5] = u8::from(want_bt_stream);
                                let _ = sys::channel_write(bch, &ctl, &[]);
                            }
                        }
                        PCM_OP_SET_ROUTE => {
                            audio_route = pbuf[5];
                            println!("hoki-audiod: audio_route={audio_route} streaming={pcm_streaming}");
                            if let Some(h) = hw.as_mut() {
                                h.clear_playback_queues();
                                if audio_route != 0 {
                                    h.set_tfa_spk_power(false);
                                }
                            }
                            if let Some(bch) = bt_sco_local {
                                if audio_route == 1 {
                                    let mut rctl = [0u8; PCM_HEADER_BYTES];
                                    rctl[0..4].copy_from_slice(&PCM_MAGIC.to_le_bytes());
                                    rctl[4] = PCM_OP_SET_ROUTE;
                                    rctl[5] = 1;
                                    let _ = sys::channel_write(bch, &rctl, &[]);
                                }
                                let want_bt_stream = pcm_streaming && audio_route == 1;
                                if want_bt_stream != bt_streaming_sent {
                                    bt_streaming_sent = want_bt_stream;
                                    let mut ctl = [0u8; PCM_HEADER_BYTES];
                                    ctl[0..4].copy_from_slice(&PCM_MAGIC.to_le_bytes());
                                    ctl[4] = PCM_OP_SET_STREAMING;
                                    ctl[5] = u8::from(want_bt_stream);
                                    let _ = sys::channel_write(bch, &ctl, &[]);
                                }
                            }
                        }
                        PCM_OP_SPK_FRAME if n > PCM_HEADER_BYTES => {
                            let is_8k_native = pbuf[5] == 1;
                            if audio_route == 1 {
                                if let Some(h) = hw.as_mut()
                                    && bt_audio_live
                                {
                                    if is_8k_native && h.bt_sco_rate == 8_000 {
                                        h.enqueue_bt_pcm_8k(&pbuf[PCM_HEADER_BYTES..n], true, false);
                                    } else {
                                        h.enqueue_bt_pcm_16k(&pbuf[PCM_HEADER_BYTES..n], true, false);
                                    }
                                }
                            } else if let Some(h) = hw.as_mut() {
                                h.enqueue_spk_pcm_16k(&pbuf[PCM_HEADER_BYTES..n]);
                            }
                        }
                        PCM_OP_FLUSH_SPK => {
                            if let Some(h) = hw.as_mut() {
                                h.clear_playback_queues();
                            }
                        }
                        PCM_OP_CFG_LOAD => {
                            let tlv = hw
                                .as_ref()
                                .map(|h| h.watch_cfg.chat_subset().encode_tlv())
                                .unwrap_or_default();
                            let mut rsp = Vec::with_capacity(PCM_HEADER_BYTES + tlv.len());
                            rsp.extend_from_slice(&PCM_MAGIC.to_le_bytes());
                            rsp.push(PCM_OP_CFG_LOAD);
                            rsp.push(0);
                            rsp.extend_from_slice(&(tlv.len() as u16).to_le_bytes());
                            rsp.extend_from_slice(&tlv);
                            let _ = sys::channel_write(pch, &rsp, &[]);
                        }
                        PCM_OP_CFG_SAVE if n >= PCM_HEADER_BYTES => {
                            if let Some(chat_cfg) = ChatPersistedConfig::decode_tlv(&pbuf[PCM_HEADER_BYTES..n])
                                && let Some(h) = hw.as_mut()
                            {
                                h.watch_cfg.apply_chat_subset(&chat_cfg);
                                audio_route = chat_cfg.audio_route;
                                h.persist_watch_cfg();
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        // Handle BT eSCO link state transitions + legacy HCI SCO mic frames from `bt_thread`.
        if let Some(bch) = bt_sco_local {
            let mut bbuf = [0u8; 2048];
            let mut hs = [Handle(0); 2];
            while let Ok((n, nh)) = sys::channel_read(bch, &mut bbuf, &mut hs, 0) {
                for h in &hs[..nh] {
                    let _ = sys::close(*h);
                }
                if n >= PCM_HEADER_BYTES
                    && u32::from_le_bytes(bbuf[0..4].try_into().unwrap()) == PCM_MAGIC
                {
                    match bbuf[4] {
                        PCM_OP_SCO_STATE => {
                            let up = bbuf[5] != 0;
                            let rate = u32::from(u16::from_le_bytes([bbuf[6], bbuf[7]]));
                            if let Some(h) = hw.as_mut() {
                                if up {
                                    bt_audio_live = h.start_bt_audio_pipeline(rate);
                                    println!("hoki-slim: BT headset audio pipeline live={bt_audio_live} (@ {rate} Hz)");
                                    if bt_audio_live && pcm_streaming && audio_route == 1 {
                                        h.enqueue_bt_ready_chirp();
                                    }
                                } else {
                                    h.stop_bt_audio_pipeline();
                                    bt_audio_live = false;
                                    println!("hoki-slim: BT headset audio pipeline stopped");
                                }
                            }
                        }
                        PCM_OP_MIC_FRAME if pcm_streaming && audio_route == 1 && !bt_audio_live => {
                            if let Some(pch) = pcm_client {
                                let _ = sys::channel_write(pch, &bbuf[..n], &[]);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        // Poll real PCM frames + WRITE_DONE_V2 completions from ADSP Q6ASM, and keep playback rings full.
        let mut fast_poll = false;
        if let Some(h) = hw.as_mut() {
            let want_watch = tel.mic_live && (tel.capture_on || tel.listen_armed || pcm_streaming);
            let want_bt = bt_audio_live;
            let playing = h.spk_in_flight > 0 || !h.spk_queue.is_empty() || h.bt_spk_in_flight > 0 || !h.bt_spk_queue.is_empty();
            if want_watch || want_bt || playing {
                let (watch_m, bt_m) = h.poll_pcm(
                    if pcm_streaming && audio_route == 0 { Some(&mut pcm_buf) } else { None },
                    if want_bt { Some(&mut bt_pcm_buf) } else { None },
                );
                h.pump_spk_tx();
                h.pump_bt_spk_tx();
                if h.spk_in_flight == 0
                    && h.spk_queue.is_empty()
                    && h.tfa_spk_active
                    && (sys::clock() / 1_000_000).saturating_sub(h.spk_last_done_ms) >= 250
                {
                    h.set_tfa_spk_power(false);
                }
                fast_poll = h.spk_in_flight > 0 || !h.spk_queue.is_empty() || h.bt_spk_in_flight > 0 || !h.bt_spk_queue.is_empty() || pcm_streaming;
                if let Some(m) = watch_m {
                    if pcm_streaming && audio_route == 0
                        && let Some(pch) = pcm_client
                    {
                        let mut pkt = Vec::with_capacity(PCM_HEADER_BYTES + PERIOD_BYTES);
                        pkt.extend_from_slice(&PCM_MAGIC.to_le_bytes());
                        pkt.push(PCM_OP_MIC_FRAME);
                        pkt.push(0);
                        pkt.extend_from_slice(&((PERIOD_BYTES / 2) as u16).to_le_bytes());
                        pkt.extend_from_slice(&pcm_buf);
                        let _ = sys::channel_write(pch, &pkt, &[]);
                    }
                    if audio_route == 0 || !bt_audio_live {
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
                    }
                    h.issue_next_read();
                } else if want_watch && !h.read_in_flight {
                    h.issue_next_read();
                }
                if let Some(m) = bt_m {
                    if pcm_streaming && audio_route == 1
                        && let Some(pch) = pcm_client
                    {
                        let mut pkt = Vec::with_capacity(PCM_HEADER_BYTES + PERIOD_BYTES);
                        pkt.extend_from_slice(&PCM_MAGIC.to_le_bytes());
                        pkt.push(PCM_OP_MIC_FRAME);
                        pkt.push(1);
                        pkt.extend_from_slice(&((PERIOD_BYTES / 2) as u16).to_le_bytes());
                        pkt.extend_from_slice(&bt_pcm_buf);
                        let _ = sys::channel_write(pch, &pkt, &[]);
                    }
                    if audio_route == 1 {
                        tel.rms_level = m.rms_level;
                        tel.peak_level = m.peak_level;
                        tel.dbfs_neg = m.dbfs_neg;
                        tel.voice_active = m.voice_active;
                        tel.frame_count = tel.frame_count.wrapping_add(1);
                        push_bar(&mut tel, m.dbfs_neg);
                    }
                    h.issue_next_bt_read();
                } else if want_bt && !h.bt_read_in_flight {
                    h.issue_next_bt_read();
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
        let wait_ns = if fast_poll { 5_000_000 } else { 20_000_000 };
        match sys::notify_wait(wake, sys::clock().saturating_add(wait_ns)) {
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
