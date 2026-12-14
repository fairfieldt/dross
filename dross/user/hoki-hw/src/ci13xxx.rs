// SPDX-License-Identifier: GPL-2.0-only
//! Pure, trait-abstracted ChipIdea CI13XXX HS-USB device controller (UDC) driver
//! for Qualcomm SDM429W / Fossil Gen 6 (`usb@78db000`).
//!
//! Exposes a clean USB 2.0 High-Speed vendor-class control device (`1209:0006`,
//! serial `K6F1V42203B2365`) so the host can ping the running Dross OS and
//! trigger a clean reboot directly back into `lk2nd` fastboot (or stock fastboot)
//! over USB without manual button presses.

// ChipIdea / MSM HS-USB MMIO offsets (from lk2nd platform/msm_shared/hsusb.h).
pub const USB_ID: u64 = 0x0000;
pub const USB_SBUSCFG: u64 = 0x0090;
pub const USB_AHB_MODE: u64 = 0x0098;
pub const USB_GENCONFIG_2: u64 = 0x00a0;
pub const USB_USBCMD: u64 = 0x0140;
pub const USB_USBSTS: u64 = 0x0144;
pub const USB_USBINTR: u64 = 0x0148;
pub const USB_DEVICEADDR: u64 = 0x0154;
pub const USB_ENDPOINTLISTADDR: u64 = 0x0158;
pub const USB_ULPI_VIEWPORT: u64 = 0x0170;
pub const USB_PORTSC: u64 = 0x0184;
pub const USB_USBMODE: u64 = 0x01a8;
pub const USB_ENDPTSETUPSTAT: u64 = 0x01ac;
pub const USB_ENDPTPRIME: u64 = 0x01b0;
pub const USB_ENDPTFLUSH: u64 = 0x01b4;
pub const USB_ENDPTSTAT: u64 = 0x01b8;
pub const USB_ENDPTCOMPLETE: u64 = 0x01bc;
pub const USB_ENDPTCTRL0: u64 = 0x01c0;
pub const USB_ENDPTCTRL1: u64 = 0x01c4;

pub const USBCMD_ATTACH: u32 = 1 << 0;
pub const USBCMD_RESET: u32 = 1 << 1;
pub const USBCMD_SUTW: u32 = 1 << 13;
pub const USBCMD_ITC_IMMEDIATE: u32 = 0x0008_0000;
pub const USBCMD_SESS_VLD_CTRL: u32 = 1 << 25;

pub const GEN2_SESS_VLD_CTRL_EN: u32 = 1 << 7;
pub const PORTSC_PTS_ULPI: u32 = 0x8000_0000;
pub const USBMODE_DEVICE: u32 = 0x02;

pub const STS_UI: u32 = 1 << 0;
pub const STS_UEI: u32 = 1 << 1;
pub const STS_PCI: u32 = 1 << 2;
pub const STS_URI: u32 = 1 << 6;
pub const STS_SLI: u32 = 1 << 8;

pub const EPT_RX0: u32 = 1 << 0;
pub const EPT_TX0: u32 = 1 << 16;

pub const CTRL_RXS: u32 = 1 << 0;
pub const CTRL_TXS: u32 = 1 << 16;

pub const ULPI_RUN: u32 = 1 << 30;
pub const ULPI_WRITE: u32 = 1 << 29;
pub const ULPI_MISC_A_SET: u8 = 0x97;
pub const ULPI_MISC_A_CLEAR: u8 = 0x98;
pub const ULPI_MISC_A_VBUSVLDEXTSEL: u8 = 1 << 1;
pub const ULPI_MISC_A_VBUSVLDEXT: u8 = 1 << 0;

// Queue head & transfer descriptor bits.
pub const QH_CONFIG_MAX_PKT_64: u32 = 64 << 16;
pub const QH_CONFIG_ZLT: u32 = 1 << 29;
pub const QH_CONFIG_IOS: u32 = 1 << 15;
pub const TD_TERMINATE: u32 = 1;
pub const TD_INFO_ACTIVE: u32 = 1 << 7;
pub const TD_INFO_IOC: u32 = 1 << 15;

// DMA buffer layout inside the 64 KiB Normal-NC pool (`usb_dma_region@bff70000`).
pub const DMA_POOL_MIN_SIZE: usize = 0x4000;
pub const OFF_QH_LIST: usize = 0x0000; // 32 * 64 = 0x0800 bytes (2 KiB aligned)
pub const OFF_QH_EP0_OUT: usize = 0x0000;
pub const OFF_QH_EP0_IN: usize = 0x0040;
pub const OFF_TD_EP0_IN: usize = 0x1000; // 32 bytes (32-byte aligned)
pub const OFF_TD_EP0_OUT: usize = 0x1040; // 32 bytes (32-byte aligned)
pub const OFF_BUF_TX: usize = 0x2000; // 4 KiB EP0 IN payload buffer
pub const OFF_BUF_RX: usize = 0x3000; // 4 KiB EP0 OUT payload buffer

// USB identity (pid.codes open-source test VID 0x1209, PID 0x0006 for Fossil Gen 6).
pub const USB_VID: u16 = 0x1209;
pub const USB_PID: u16 = 0x0006;

// Vendor control requests (bmRequestType 0xC0 for IN, 0x40 for OUT).
pub const VENDOR_REQ_PING: u8 = 0x01;
pub const VENDOR_REQ_INFO: u8 = 0x02;
pub const VENDOR_REQ_LOG_INFO: u8 = 0x04;
pub const VENDOR_REQ_LOG_READ: u8 = 0x05;
pub const VENDOR_REQ_REBOOT_LK2ND: u8 = 0x52; // 'R'
pub const VENDOR_REQ_REBOOT_STOCK: u8 = 0x42; // 'B'

pub const PING_REPLY: &[u8] = b"HOKI-DROSS-USB1\0";
pub const INFO_REPLY: &[u8] = b"hoki-usbd v1\n";

/// Standard USB 2.0 Device Descriptor (18 bytes).
pub const DEVICE_DESC: [u8; 18] = [
    18,                 // bLength
    0x01,               // bDescriptorType = DEVICE
    0x00, 0x02,         // bcdUSB = 2.00
    0xff,               // bDeviceClass = Vendor Specific
    0xd0,               // bDeviceSubClass
    0x01,               // bDeviceProtocol
    64,                 // bMaxPacketSize0
    (USB_VID & 0xff) as u8,
    (USB_VID >> 8) as u8,
    (USB_PID & 0xff) as u8,
    (USB_PID >> 8) as u8,
    0x00, 0x01,         // bcdDevice = 1.00
    1,                  // iManufacturer
    2,                  // iProduct
    3,                  // iSerialNumber
    1,                  // bNumConfigurations
];

/// USB 2.0 Device Qualifier Descriptor (10 bytes).
pub const QUALIFIER_DESC: [u8; 10] = [
    10,         // bLength
    0x06,       // bDescriptorType = DEVICE_QUALIFIER
    0x00, 0x02, // bcdUSB = 2.00
    0xff,       // bDeviceClass
    0xd0,       // bDeviceSubClass
    0x01,       // bDeviceProtocol
    64,         // bMaxPacketSize0
    1,          // bNumConfigurations
    0,          // bReserved
];

/// Configuration (9B) + single vendor-specific Interface (9B, EP0-only) = 18 bytes.
pub const CONFIG_DESC: [u8; 18] = [
    // Configuration descriptor
    9,          // bLength
    0x02,       // bDescriptorType = CONFIGURATION
    18, 0,      // wTotalLength = 18
    1,          // bNumInterfaces
    1,          // bConfigurationValue
    0,          // iConfiguration
    0xc0,       // bmAttributes (self-powered)
    250,        // bMaxPower (500 mA)
    // Interface descriptor
    9,          // bLength
    0x04,       // bDescriptorType = INTERFACE
    0,          // bInterfaceNumber
    0,          // bAlternateSetting
    0,          // bNumEndpoints (control EP0 only)
    0xff,       // bInterfaceClass = Vendor Specific
    0xd0,       // bInterfaceSubClass
    0x01,       // bInterfaceProtocol
    0,          // iInterface
];

/// String descriptor 0: Language ID table (en-US = 0x0409).
pub const STRING_LANGID: [u8; 4] = [4, 0x03, 0x09, 0x04];

/// Action requested by the USB host once its EP0 status ACK finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAction {
    RebootLk2nd,
    RebootStock,
}

/// Hardware register + Normal-NC DMA pool abstraction for host unit testing.
pub trait Ci13xxxHw {
    fn read32(&mut self, offset: u64) -> u32;
    fn write32(&mut self, offset: u64, value: u32);
    fn dma_phys(&self) -> u32;
    fn dma_read32(&self, offset: usize) -> u32;
    fn dma_write32(&mut self, offset: usize, value: u32);
    fn dma_write_bytes(&mut self, offset: usize, data: &[u8]);
    fn dma_zero(&mut self, offset: usize, len: usize);
    fn delay_ms(&mut self, ms: u32);
    /// Optional live console ring metadata `(start, size, capacity)` for USB `--log`.
    fn log_info(&self) -> Option<(u32, u32, u32)> {
        None
    }
    /// Optional read from live console ring starting at chronological byte `offset` into `out`.
    fn read_log(&self, _offset: u32, _out: &mut [u8]) -> usize {
        0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ep0Stage {
    Idle,
    DataIn,
    StatusIn,
    StatusOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupPacket {
    pub bm_request_type: u8,
    pub b_request: u8,
    pub w_value: u16,
    pub w_index: u16,
    pub w_length: u16,
}

impl SetupPacket {
    pub fn from_words(w0: u32, w1: u32) -> Self {
        Self {
            bm_request_type: (w0 & 0xff) as u8,
            b_request: ((w0 >> 8) & 0xff) as u8,
            w_value: ((w0 >> 16) & 0xffff) as u16,
            w_index: (w1 & 0xffff) as u16,
            w_length: ((w1 >> 16) & 0xffff) as u16,
        }
    }
}

pub struct Ci13xxxUdc<H: Ci13xxxHw> {
    hw: H,
    config_value: u8,
    high_speed: bool,
    ep0_stage: Ep0Stage,
    pending_action: Option<HostAction>,
    ready_action: Option<HostAction>,
    setup_count: u32,
}

impl<H: Ci13xxxHw> Ci13xxxUdc<H> {
    pub fn new(hw: H) -> Self {
        Self {
            hw,
            config_value: 0,
            high_speed: false,
            ep0_stage: Ep0Stage::Idle,
            pending_action: None,
            ready_action: None,
            setup_count: 0,
        }
    }

    pub fn config_value(&self) -> u8 {
        self.config_value
    }

    pub fn high_speed(&self) -> bool {
        self.high_speed
    }

    pub fn setup_count(&self) -> u32 {
        self.setup_count
    }

    pub fn pending_action(&self) -> Option<HostAction> {
        self.pending_action
    }

    pub fn take_ready_action(&mut self) -> Option<HostAction> {
        self.ready_action.take()
    }

    pub fn chip_id(&mut self) -> u32 {
        self.hw.read32(USB_ID)
    }

    fn ulpi_write(&mut self, reg: u8, val: u8) -> bool {
        let cmd = ULPI_RUN | ULPI_WRITE | ((reg as u32) << 16) | (val as u32);
        self.hw.write32(USB_ULPI_VIEWPORT, cmd);
        for _ in 0..50_000 {
            if (self.hw.read32(USB_ULPI_VIEWPORT) & ULPI_RUN) == 0 {
                return true;
            }
        }
        false
    }

    /// Initialize the ChipIdea CI13XXX HS-USB device controller and attach to the bus
    /// (exact sequence proven on SDM429W by `lk2nd` `platform/msm_shared/hsusb.c` + `target/msm8952/init.c`).
    pub fn init_and_attach(&mut self) -> bool {
        // 1. Reset controller.
        self.hw.write32(USB_USBCMD, USBCMD_ITC_IMMEDIATE | USBCMD_RESET);
        self.hw.delay_ms(20);
        let mut reset_done = false;
        for _ in 0..50_000 {
            if (self.hw.read32(USB_USBCMD) & USBCMD_RESET) == 0 {
                reset_done = true;
                break;
            }
        }
        if !reset_done {
            return false;
        }

        // 2. Select ULPI PHY.
        self.hw.write32(USB_PORTSC, PORTSC_PTS_ULPI);

        // 3. Target-specific SDM429W/MSM8952 PHY VBUS session-valid setup.
        self.ulpi_write(
            ULPI_MISC_A_SET,
            ULPI_MISC_A_VBUSVLDEXTSEL | ULPI_MISC_A_VBUSVLDEXT,
        );
        let gen2 = self.hw.read32(USB_GENCONFIG_2);
        self.hw.write32(USB_GENCONFIG_2, gen2 | GEN2_SESS_VLD_CTRL_EN);
        let cmd = self.hw.read32(USB_USBCMD);
        self.hw.write32(USB_USBCMD, cmd | USBCMD_SESS_VLD_CTRL);

        // 4. AHB burst / HPROT configuration.
        self.hw.write32(USB_SBUSCFG, 0x0);
        self.hw.write32(USB_AHB_MODE, 0x08);

        // 5. Initialize 2 KiB Endpoint Queue Head table in Normal-NC DMA pool.
        self.hw.dma_zero(OFF_QH_LIST, 0x0800);
        self.hw.dma_zero(OFF_TD_EP0_IN, 0x0080);

        // EP0 OUT: 64-byte max packet, ZLT, IOS (interrupt on setup).
        self.hw.dma_write32(
            OFF_QH_EP0_OUT,
            QH_CONFIG_MAX_PKT_64 | QH_CONFIG_ZLT | QH_CONFIG_IOS,
        );
        self.hw.dma_write32(OFF_QH_EP0_OUT + 8, TD_TERMINATE);
        // EP0 IN: 64-byte max packet, ZLT.
        self.hw.dma_write32(OFF_QH_EP0_IN, QH_CONFIG_MAX_PKT_64 | QH_CONFIG_ZLT);
        self.hw.dma_write32(OFF_QH_EP0_IN + 8, TD_TERMINATE);

        let qh_phys = self.hw.dma_phys().wrapping_add(OFF_QH_LIST as u32);
        self.hw.write32(USB_ENDPOINTLISTADDR, qh_phys);

        // 6. Select Device mode and flush all endpoints.
        self.hw.write32(USB_USBMODE, USBMODE_DEVICE);
        self.hw.write32(USB_ENDPTFLUSH, 0xffff_ffff);
        self.hw.delay_ms(20);

        // Clear any stale status/setup/complete bits and mask IRQs (we poll cleanly).
        self.hw.write32(USB_USBINTR, 0);
        let sts = self.hw.read32(USB_USBSTS);
        self.hw.write32(USB_USBSTS, sts);
        let st = self.hw.read32(USB_ENDPTSETUPSTAT);
        self.hw.write32(USB_ENDPTSETUPSTAT, st);
        let cmp = self.hw.read32(USB_ENDPTCOMPLETE);
        self.hw.write32(USB_ENDPTCOMPLETE, cmp);

        self.config_value = 0;
        self.ep0_stage = Ep0Stage::Idle;
        self.pending_action = None;
        self.ready_action = None;

        // 7. Attach pull-up (Run/Stop = 1) to enumerate on the host.
        let run = self.hw.read32(USB_USBCMD);
        self.hw.write32(USB_USBCMD, run | USBCMD_ITC_IMMEDIATE | USBCMD_ATTACH);
        true
    }

    /// Cleanly detach from USB, stop DMA, clear ULPI VBUS override, and reset controller.
    /// Called before reboot and on every `Service` stop so the driver is cleanly restartable.
    pub fn stop(&mut self) {
        self.hw.write32(USB_ENDPTFLUSH, 0xffff_ffff);
        let cmd = self.hw.read32(USB_USBCMD);
        self.hw.write32(USB_USBCMD, cmd & !USBCMD_ATTACH);
        self.hw.write32(USB_USBINTR, 0);
        self.ulpi_write(
            ULPI_MISC_A_CLEAR,
            ULPI_MISC_A_VBUSVLDEXTSEL | ULPI_MISC_A_VBUSVLDEXT,
        );
        self.hw.write32(USB_USBCMD, USBCMD_RESET);
        for _ in 0..50_000 {
            if (self.hw.read32(USB_USBCMD) & USBCMD_RESET) == 0 {
                break;
            }
        }
        self.config_value = 0;
        self.ep0_stage = Ep0Stage::Idle;
    }

    /// Poll USB controller status, SETUP packets, and EP0 completions.
    /// Returns `true` if any USB event was processed (caller may poll again immediately).
    pub fn poll(&mut self) -> bool {
        let mut active = false;
        let sts = self.hw.read32(USB_USBSTS);
        let masked = sts & (STS_URI | STS_SLI | STS_PCI | STS_UI | STS_UEI);
        if masked != 0 {
            self.hw.write32(USB_USBSTS, masked);
            active = true;
        }

        if (masked & STS_URI) != 0 {
            let cmp = self.hw.read32(USB_ENDPTCOMPLETE);
            self.hw.write32(USB_ENDPTCOMPLETE, cmp);
            let setup = self.hw.read32(USB_ENDPTSETUPSTAT);
            self.hw.write32(USB_ENDPTSETUPSTAT, setup);
            self.hw.write32(USB_ENDPTFLUSH, 0xffff_ffff);
            self.hw.write32(USB_ENDPTCTRL1, 0);
            self.hw.write32(USB_DEVICEADDR, 0);
            self.config_value = 0;
            self.ep0_stage = Ep0Stage::Idle;
            self.pending_action = None;
            return true;
        }

        if (masked & STS_PCI) != 0 {
            let spd = (self.hw.read32(USB_PORTSC) >> 26) & 3;
            self.high_speed = spd == 2;
        }

        // Check EP0 SETUP directly (even if STS_UI was already acked earlier).
        let setup_stat = self.hw.read32(USB_ENDPTSETUPSTAT);
        if (setup_stat & EPT_RX0) != 0 {
            active = true;
            let pkt = self.read_setup_packet();
            self.handle_setup(pkt);
        }

        // Check EP0 transfer completions.
        let complete = self.hw.read32(USB_ENDPTCOMPLETE);
        if complete != 0 {
            self.hw.write32(USB_ENDPTCOMPLETE, complete);
            active = true;
            if (complete & EPT_TX0) != 0 {
                match self.ep0_stage {
                    Ep0Stage::DataIn => {
                        // Data IN stage done -> prime EP0 OUT for the 0-byte status stage.
                        self.ep0_stage = Ep0Stage::StatusOut;
                        self.queue_ep0_out(0);
                    }
                    Ep0Stage::StatusIn => {
                        self.ep0_stage = Ep0Stage::Idle;
                        if let Some(action) = self.pending_action.take() {
                            self.ready_action = Some(action);
                        }
                    }
                    _ => {
                        self.ep0_stage = Ep0Stage::Idle;
                    }
                }
            }
            if (complete & EPT_RX0) != 0 && self.ep0_stage == Ep0Stage::StatusOut {
                self.ep0_stage = Ep0Stage::Idle;
            }
        }

        active
    }

    fn read_setup_packet(&mut self) -> SetupPacket {
        // Clear SETUPSTAT bit first, then copy 8-byte setup buffer under ChipIdea SUTW tripwire.
        self.hw.write32(USB_ENDPTSETUPSTAT, EPT_RX0);
        let mut w0 = 0u32;
        let mut w1 = 0u32;
        for _ in 0..8 {
            let cmd = self.hw.read32(USB_USBCMD);
            self.hw.write32(USB_USBCMD, cmd | USBCMD_SUTW);
            w0 = self.hw.dma_read32(OFF_QH_EP0_OUT + 40);
            w1 = self.hw.dma_read32(OFF_QH_EP0_OUT + 44);
            if (self.hw.read32(USB_USBCMD) & USBCMD_SUTW) != 0 {
                break;
            }
        }
        let cmd = self.hw.read32(USB_USBCMD);
        self.hw.write32(USB_USBCMD, cmd & !USBCMD_SUTW);
        for _ in 0..1_000 {
            if (self.hw.read32(USB_ENDPTSETUPSTAT) & EPT_RX0) == 0 {
                break;
            }
        }
        SetupPacket::from_words(w0, w1)
    }

    fn queue_ep0_in(&mut self, data: &[u8], stage: Ep0Stage) {
        let len = data.len().min(4096);
        if len > 0 {
            self.hw.dma_write_bytes(OFF_BUF_TX, &data[..len]);
        }
        let buf_phys = self.hw.dma_phys().wrapping_add(OFF_BUF_TX as u32);
        self.hw.dma_write32(OFF_TD_EP0_IN + 0, TD_TERMINATE);
        self.hw.dma_write32(
            OFF_TD_EP0_IN + 4,
            ((len as u32) << 16) | TD_INFO_IOC | TD_INFO_ACTIVE,
        );
        self.hw.dma_write32(OFF_TD_EP0_IN + 8, buf_phys);
        self.hw.dma_write32(OFF_TD_EP0_IN + 12, (buf_phys & !0xfff).wrapping_add(0x1000));
        self.hw.dma_write32(OFF_TD_EP0_IN + 16, (buf_phys & !0xfff).wrapping_add(0x2000));
        self.hw.dma_write32(OFF_TD_EP0_IN + 20, (buf_phys & !0xfff).wrapping_add(0x3000));
        self.hw.dma_write32(OFF_TD_EP0_IN + 24, (buf_phys & !0xfff).wrapping_add(0x4000));

        let td_phys = self.hw.dma_phys().wrapping_add(OFF_TD_EP0_IN as u32);
        self.hw.dma_write32(OFF_QH_EP0_IN + 8, td_phys);
        self.hw.dma_write32(OFF_QH_EP0_IN + 12, 0);
        self.ep0_stage = stage;
        self.hw.write32(USB_ENDPTPRIME, EPT_TX0);
    }

    fn queue_ep0_out(&mut self, len: usize) {
        let len = len.min(4096);
        let buf_phys = self.hw.dma_phys().wrapping_add(OFF_BUF_RX as u32);
        self.hw.dma_write32(OFF_TD_EP0_OUT + 0, TD_TERMINATE);
        self.hw.dma_write32(
            OFF_TD_EP0_OUT + 4,
            ((len as u32) << 16) | TD_INFO_IOC | TD_INFO_ACTIVE,
        );
        self.hw.dma_write32(OFF_TD_EP0_OUT + 8, buf_phys);
        self.hw.dma_write32(OFF_TD_EP0_OUT + 12, (buf_phys & !0xfff).wrapping_add(0x1000));
        self.hw.dma_write32(OFF_TD_EP0_OUT + 16, (buf_phys & !0xfff).wrapping_add(0x2000));
        self.hw.dma_write32(OFF_TD_EP0_OUT + 20, (buf_phys & !0xfff).wrapping_add(0x3000));
        self.hw.dma_write32(OFF_TD_EP0_OUT + 24, (buf_phys & !0xfff).wrapping_add(0x4000));

        let td_phys = self.hw.dma_phys().wrapping_add(OFF_TD_EP0_OUT as u32);
        self.hw.dma_write32(OFF_QH_EP0_OUT + 8, td_phys);
        self.hw.dma_write32(OFF_QH_EP0_OUT + 12, 0);
        self.hw.write32(USB_ENDPTPRIME, EPT_RX0);
    }

    fn setup_tx(&mut self, data: &[u8], max_len: u16) {
        let n = data.len().min(max_len as usize);
        self.queue_ep0_in(&data[..n], Ep0Stage::DataIn);
    }

    fn setup_ack(&mut self) {
        self.queue_ep0_in(&[], Ep0Stage::StatusIn);
    }

    fn stall_ep0(&mut self) {
        self.ep0_stage = Ep0Stage::Idle;
        let ctrl = self.hw.read32(USB_ENDPTCTRL0);
        self.hw.write32(USB_ENDPTCTRL0, ctrl | CTRL_TXS | CTRL_RXS);
    }

    fn send_string_desc(&mut self, ascii: &str, max_len: u16) {
        let mut buf = [0u8; 64];
        let chars = ascii.as_bytes().len().min(30);
        let total = 2 + chars * 2;
        buf[0] = total as u8;
        buf[1] = 0x03;
        for (i, &b) in ascii.as_bytes()[..chars].iter().enumerate() {
            buf[2 + i * 2] = b;
            buf[2 + i * 2 + 1] = 0;
        }
        self.setup_tx(&buf[..total], max_len);
    }

    fn handle_setup(&mut self, s: SetupPacket) {
        self.setup_count = self.setup_count.wrapping_add(1);
        match (s.bm_request_type, s.b_request) {
            // Standard GET_STATUS (device / interface / endpoint)
            (0x80 | 0x81 | 0x82, 0x00) => {
                // Device is self-powered (bit 0 = 1) for device status; 0 for iface/ep.
                let status = if s.bm_request_type == 0x80 { [1u8, 0] } else { [0u8, 0] };
                self.setup_tx(&status, s.w_length);
            }
            // Standard SET_ADDRESS (delayed via USBADRA bit 24)
            (0x00, 0x05) => {
                let addr = (s.w_value as u32) & 0x7f;
                self.hw.write32(USB_DEVICEADDR, (addr << 25) | (1 << 24));
                self.setup_ack();
            }
            // Standard GET_DESCRIPTOR
            (0x80, 0x06) => {
                let desc_type = (s.w_value >> 8) as u8;
                let desc_idx = (s.w_value & 0xff) as u8;
                match (desc_type, desc_idx) {
                    (0x01, 0) => self.setup_tx(&DEVICE_DESC, s.w_length),
                    (0x02, 0) => self.setup_tx(&CONFIG_DESC, s.w_length),
                    (0x06, 0) => self.setup_tx(&QUALIFIER_DESC, s.w_length),
                    (0x03, 0) => self.setup_tx(&STRING_LANGID, s.w_length),
                    (0x03, 1) => self.send_string_desc("Dross OS", s.w_length),
                    (0x03, 2) => self.send_string_desc("Fossil Gen 6 (hoki)", s.w_length),
                    (0x03, 3) => self.send_string_desc("K6F1V42203B2365", s.w_length),
                    _ => self.stall_ep0(),
                }
            }
            // Standard GET_CONFIGURATION
            (0x80, 0x08) => {
                let val = [self.config_value];
                self.setup_tx(&val, s.w_length);
            }
            // Standard SET_CONFIGURATION
            (0x00, 0x09) => {
                self.config_value = (s.w_value & 0xff) as u8;
                self.setup_ack();
            }
            // Standard GET_INTERFACE
            (0x81, 0x0a) => {
                self.setup_tx(&[0u8], s.w_length);
            }
            // Standard CLEAR_FEATURE / SET_FEATURE (no-op ack for halt/wake)
            (0x00 | 0x01 | 0x02, 0x01 | 0x03) => {
                self.setup_ack();
            }
            // Vendor IN: PING -> "HOKI-DROSS-USB1\0"
            (0xc0, VENDOR_REQ_PING) => {
                self.setup_tx(PING_REPLY, s.w_length);
            }
            // Vendor IN: INFO
            (0xc0, VENDOR_REQ_INFO) => {
                self.setup_tx(INFO_REPLY, s.w_length);
            }
            // Vendor IN: LOG_INFO -> [start(u32 LE), size(u32 LE), cap(u32 LE)]
            (0xc0, VENDOR_REQ_LOG_INFO) => {
                let (st, sz, cap) = self.hw.log_info().unwrap_or((0, 0, 0));
                let mut reply = [0u8; 12];
                reply[0..4].copy_from_slice(&st.to_le_bytes());
                reply[4..8].copy_from_slice(&sz.to_le_bytes());
                reply[8..12].copy_from_slice(&cap.to_le_bytes());
                self.setup_tx(&reply, s.w_length);
            }
            // Vendor IN: LOG_READ (offset = (wIndex << 16) | wValue, max 2048B per transfer)
            (0xc0, VENDOR_REQ_LOG_READ) => {
                let off = (u32::from(s.w_index) << 16) | u32::from(s.w_value);
                let want = usize::from(s.w_length).min(2048);
                let mut chunk = [0u8; 2048];
                let got = self.hw.read_log(off, &mut chunk[..want]);
                self.setup_tx(&chunk[..got], s.w_length);
            }
            // Vendor OUT: REBOOT TO LK2ND FASTBOOT
            (0x40, VENDOR_REQ_REBOOT_LK2ND) => {
                self.pending_action = Some(HostAction::RebootLk2nd);
                self.setup_ack();
            }
            // Vendor OUT: REBOOT TO STOCK FASTBOOT
            (0x40, VENDOR_REQ_REBOOT_STOCK) => {
                self.pending_action = Some(HostAction::RebootStock);
                self.setup_ack();
            }
            _ => self.stall_ep0(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct FakeHw {
        regs: BTreeMap<u64, u32>,
        dma: [u8; DMA_POOL_MIN_SIZE],
        phys: u32,
        ulpi_writes: std::vec::Vec<(u8, u8)>,
    }

    impl FakeHw {
        fn new() -> Self {
            Self {
                regs: BTreeMap::new(),
                dma: [0; DMA_POOL_MIN_SIZE],
                phys: 0xbff7_0000,
                ulpi_writes: std::vec::Vec::new(),
            }
        }

        fn inject_setup(&mut self, bm: u8, req: u8, val: u16, idx: u16, len: u16) {
            let w0 = (bm as u32) | ((req as u32) << 8) | ((val as u32) << 16);
            let w1 = (idx as u32) | ((len as u32) << 16);
            self.dma_write32(OFF_QH_EP0_OUT + 40, w0);
            self.dma_write32(OFF_QH_EP0_OUT + 44, w1);
            self.regs.insert(USB_USBSTS, STS_UI);
            self.regs.insert(USB_ENDPTSETUPSTAT, EPT_RX0);
        }

        fn complete_ep0_in(&mut self) {
            self.regs.insert(USB_USBSTS, STS_UI);
            self.regs.insert(USB_ENDPTCOMPLETE, EPT_TX0);
        }

        fn complete_ep0_out(&mut self) {
            self.regs.insert(USB_USBSTS, STS_UI);
            self.regs.insert(USB_ENDPTCOMPLETE, EPT_RX0);
        }

        fn tx_len(&self) -> usize {
            ((self.dma_read32(OFF_TD_EP0_IN + 4) >> 16) & 0x7fff) as usize
        }

        fn tx_bytes(&self) -> &[u8] {
            let n = self.tx_len();
            &self.dma[OFF_BUF_TX..OFF_BUF_TX + n]
        }
    }

    impl Ci13xxxHw for FakeHw {
        fn read32(&mut self, offset: u64) -> u32 {
            *self.regs.get(&offset).unwrap_or(&0)
        }

        fn write32(&mut self, offset: u64, value: u32) {
            match offset {
                USB_USBCMD => {
                    // Simulate self-clearing RESET bit.
                    self.regs.insert(offset, value & !USBCMD_RESET);
                }
                USB_ULPI_VIEWPORT => {
                    if (value & ULPI_WRITE) != 0 {
                        self.ulpi_writes
                            .push((((value >> 16) & 0xff) as u8, (value & 0xff) as u8));
                    }
                    // Simulate self-clearing ULPI_RUN.
                    self.regs.insert(offset, value & !ULPI_RUN);
                }
                USB_USBSTS | USB_ENDPTSETUPSTAT | USB_ENDPTCOMPLETE => {
                    // W1C registers.
                    let cur = self.read32(offset);
                    self.regs.insert(offset, cur & !value);
                }
                _ => {
                    self.regs.insert(offset, value);
                }
            }
        }

        fn dma_phys(&self) -> u32 {
            self.phys
        }

        fn dma_read32(&self, offset: usize) -> u32 {
            u32::from_le_bytes(self.dma[offset..offset + 4].try_into().unwrap())
        }

        fn dma_write32(&mut self, offset: usize, value: u32) {
            self.dma[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        fn dma_write_bytes(&mut self, offset: usize, data: &[u8]) {
            self.dma[offset..offset + data.len()].copy_from_slice(data);
        }

        fn dma_zero(&mut self, offset: usize, len: usize) {
            self.dma[offset..offset + len].fill(0);
        }

        fn delay_ms(&mut self, _ms: u32) {}
    }

    #[test]
    fn init_and_attach_matches_msm8952_sequence() {
        let mut udc = Ci13xxxUdc::new(FakeHw::new());
        assert!(udc.init_and_attach());
        assert_eq!(udc.hw.read32(USB_PORTSC), PORTSC_PTS_ULPI);
        assert_eq!(udc.hw.read32(USB_USBMODE), USBMODE_DEVICE);
        assert_eq!(udc.hw.read32(USB_ENDPOINTLISTADDR), 0xbff7_0000);
        assert_eq!(udc.hw.read32(USB_AHB_MODE), 0x08);
        assert_eq!(
            udc.hw.ulpi_writes,
            std::vec![(ULPI_MISC_A_SET, ULPI_MISC_A_VBUSVLDEXTSEL | ULPI_MISC_A_VBUSVLDEXT)]
        );
        assert_ne!(udc.hw.read32(USB_USBCMD) & USBCMD_ATTACH, 0);
        assert_ne!(udc.hw.read32(USB_USBCMD) & USBCMD_SESS_VLD_CTRL, 0);
        assert_ne!(udc.hw.read32(USB_GENCONFIG_2) & GEN2_SESS_VLD_CTRL_EN, 0);
    }

    #[test]
    fn enumerate_ping_and_reboot_flow() {
        let mut udc = Ci13xxxUdc::new(FakeHw::new());
        assert!(udc.init_and_attach());

        // GET_DESCRIPTOR(DEVICE)
        udc.hw.inject_setup(0x80, 0x06, 0x0100, 0, 18);
        assert!(udc.poll());
        assert_eq!(udc.hw.tx_bytes(), &DEVICE_DESC);
        assert_eq!(udc.hw.read32(USB_ENDPTPRIME), EPT_TX0);
        udc.hw.complete_ep0_in();
        assert!(udc.poll());
        // Should have primed EP0 OUT status stage.
        assert_eq!(udc.hw.read32(USB_ENDPTPRIME), EPT_RX0);
        udc.hw.complete_ep0_out();
        assert!(udc.poll());

        // SET_ADDRESS(7)
        udc.hw.inject_setup(0x00, 0x05, 7, 0, 0);
        assert!(udc.poll());
        assert_eq!(udc.hw.read32(USB_DEVICEADDR), (7 << 25) | (1 << 24));
        udc.hw.complete_ep0_in();
        assert!(udc.poll());

        // GET_DESCRIPTOR(STRING, 3 = serial)
        udc.hw.inject_setup(0x80, 0x06, 0x0303, 0x0409, 64);
        assert!(udc.poll());
        assert_eq!(udc.hw.tx_bytes()[0], 2 + 15 * 2);
        assert_eq!(udc.hw.tx_bytes()[1], 0x03);
        assert_eq!(udc.hw.tx_bytes()[2], b'K');
        udc.hw.complete_ep0_in();
        assert!(udc.poll());
        udc.hw.complete_ep0_out();
        assert!(udc.poll());

        // SET_CONFIGURATION(1)
        udc.hw.inject_setup(0x00, 0x09, 1, 0, 0);
        assert!(udc.poll());
        assert_eq!(udc.config_value(), 1);
        udc.hw.complete_ep0_in();
        assert!(udc.poll());

        // Vendor PING
        udc.hw.inject_setup(0xc0, VENDOR_REQ_PING, 0, 0, 16);
        assert!(udc.poll());
        assert_eq!(udc.hw.tx_bytes(), PING_REPLY);
        udc.hw.complete_ep0_in();
        assert!(udc.poll());
        udc.hw.complete_ep0_out();
        assert!(udc.poll());

        // Vendor REBOOT_LK2ND -> pending until status IN ACK completes!
        udc.hw.inject_setup(0x40, VENDOR_REQ_REBOOT_LK2ND, 0, 0, 0);
        assert!(udc.poll());
        assert_eq!(udc.pending_action(), Some(HostAction::RebootLk2nd));
        assert_eq!(udc.take_ready_action(), None);
        udc.hw.complete_ep0_in();
        assert!(udc.poll());
        assert_eq!(udc.take_ready_action(), Some(HostAction::RebootLk2nd));
    }

    #[test]
    fn stop_detaches_and_clears_ulpi_vbus() {
        let mut udc = Ci13xxxUdc::new(FakeHw::new());
        assert!(udc.init_and_attach());
        udc.stop();
        assert_eq!(udc.hw.read32(USB_USBCMD) & USBCMD_ATTACH, 0);
        assert_eq!(
            *udc.hw.ulpi_writes.last().unwrap(),
            (ULPI_MISC_A_CLEAR, ULPI_MISC_A_VBUSVLDEXTSEL | ULPI_MISC_A_VBUSVLDEXT)
        );
    }
}
