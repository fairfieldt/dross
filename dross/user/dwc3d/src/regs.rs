//! DWC_usb3 registers as offsets from the core's base. Names and bits come from Linux's `drivers/usb/dwc3/core.h` and
//! `gadget.h`; the Synopsys databook isn't public.

pub const GCTL: u32 = 0xc110;
pub const GUCTL1: u32 = 0xc11c;
pub const GSNPSID: u32 = 0xc120;
pub const GHWPARAMS3: u32 = 0xc14c;
pub const GUCTL2: u32 = 0xc19c;
pub const GUSB2PHYCFG: u32 = 0xc200;
pub const GUSB3PIPECTL: u32 = 0xc2c0;
pub const GEVNTADRLO: u32 = 0xc400;
pub const GEVNTADRHI: u32 = 0xc404;
pub const GEVNTSIZ: u32 = 0xc408;
pub const GEVNTCOUNT: u32 = 0xc40c;
pub const DCFG: u32 = 0xc700;
pub const DCTL: u32 = 0xc704;
pub const DEVTEN: u32 = 0xc708;
pub const DSTS: u32 = 0xc70c;
pub const DALEPENA: u32 = 0xc720;
pub const DEV_IMOD: u32 = 0xca00;

pub const fn depcmdpar2(ep: u8) -> u32 {
    0xc800 + ep as u32 * 0x10
}
pub const fn depcmdpar1(ep: u8) -> u32 {
    depcmdpar2(ep) + 4
}
pub const fn depcmdpar0(ep: u8) -> u32 {
    depcmdpar2(ep) + 8
}
pub const fn depcmd(ep: u8) -> u32 {
    depcmdpar2(ep) + 12
}

pub const IP_DWC3: u32 = 0x5533;
pub const IP_DWC31: u32 = 0x3331;
/// DWC_usb3 2.90a, written as GSNPSID reads.
pub const REVISION_290A: u32 = 0x5533_290a;
/// DWC_usb3 3.00a.
pub const REVISION_300A: u32 = 0x5533_300a;
/// DWC_usb3 3.10a.
pub const REVISION_310A: u32 = 0x5533_310a;

pub const GCTL_SCALEDOWN_MASK: u32 = 3 << 4;
pub const GCTL_DISSCRAMBLE: u32 = 1 << 3;
pub const GCTL_DSBLCLKGTNG: u32 = 1 << 0;
pub const GCTL_PRTCAP_MASK: u32 = 3 << 12;
pub const GCTL_PRTCAP_DEVICE: u32 = 2 << 12;

pub const GUCTL1_DEV_FORCE_20_CLK_FOR_30_CLK: u32 = 1 << 26;

pub const GUCTL2_RST_ACTBITLATER: u32 = 1 << 14;

pub const GUSB3PIPECTL_SUSPHY: u32 = 1 << 17;
pub const GUSB3PIPECTL_UX_EXIT_PX: u32 = 1 << 27;

pub const GUSB2PHYCFG_SUSPHY: u32 = 1 << 6;
pub const GUSB2PHYCFG_ENBLSLPM: u32 = 1 << 8;

pub const GEVNTSIZ_INTMASK: u32 = 1 << 31;
pub const GEVNTCOUNT_MASK: u32 = 0xfffc;

pub const DCFG_SPEED_MASK: u32 = 7;
pub const DCFG_HIGHSPEED: u32 = 0;
pub const DCFG_DEVADDR_SHIFT: u32 = 3;
pub const DCFG_DEVADDR_MASK: u32 = 0x7f << DCFG_DEVADDR_SHIFT;
pub const DCFG_LPM_CAP: u32 = 1 << 22;

pub const DCTL_RUN_STOP: u32 = 1 << 31;
pub const DCTL_CSFTRST: u32 = 1 << 30;
pub const DCTL_KEEP_CONNECT: u32 = 1 << 19;
/// Writing a nonzero value here asks for a link state change, so read-modify-writes of DCTL must clear it.
pub const DCTL_ULSTCHNGREQ_MASK: u32 = 0xf << 5;

pub const DEVTEN_EVNTOVERFLOW: u32 = 1 << 11;
pub const DEVTEN_CMDCMPLT: u32 = 1 << 10;
pub const DEVTEN_ERRTICERR: u32 = 1 << 9;
pub const DEVTEN_U3L2L1SUSP: u32 = 1 << 6;
pub const DEVTEN_WKUP: u32 = 1 << 4;
pub const DEVTEN_CONNECTDONE: u32 = 1 << 2;
pub const DEVTEN_USBRST: u32 = 1 << 1;
pub const DEVTEN_DISCONN: u32 = 1 << 0;

pub const DSTS_DEVCTRLHLT: u32 = 1 << 22;
pub const DSTS_CONNECTSPD_MASK: u32 = 7;
pub const DSTS_HIGHSPEED: u32 = 0;

pub const DEPCMD_CMDACT: u32 = 1 << 10;
pub const DEPCMD_CMDIOC: u32 = 1 << 8;
pub const DEPCMD_HIPRI_FORCERM: u32 = 1 << 11;
pub const DEPCMD_PARAM_SHIFT: u32 = 16;
pub const DEPCMD_STATUS_SHIFT: u32 = 12;
pub const DEPCMD_RESOURCE_MASK: u32 = 0x7f;
pub const DEPCMD_CMD_MASK: u32 = 0xf;
pub const DEPCMD_SETEPCONFIG: u32 = 1;
pub const DEPCMD_SETTRANSFRESOURCE: u32 = 2;
pub const DEPCMD_SETSTALL: u32 = 4;
pub const DEPCMD_CLEARSTALL: u32 = 5;
pub const DEPCMD_STARTTRANSFER: u32 = 6;
pub const DEPCMD_UPDATETRANSFER: u32 = 7;
pub const DEPCMD_ENDTRANSFER: u32 = 8;
pub const DEPCMD_DEPSTARTCFG: u32 = 9;

pub const DEPCFG_ACTION_INIT: u32 = 0;
pub const DEPCFG_ACTION_MODIFY: u32 = 2 << 30;
pub const DEPCFG_XFER_COMPLETE: u32 = 1 << 8;
pub const DEPCFG_XFER_IN_PROGRESS: u32 = 1 << 9;
pub const DEPCFG_XFER_NOT_READY: u32 = 1 << 10;
pub const TYPE_CONTROL: u32 = 0;
pub const TYPE_BULK: u32 = 2;
pub const TYPE_INTERRUPT: u32 = 3;

/// In an event word: set for a device event, clear for an endpoint event.
pub const EVENT_DEVICE: u32 = 1;
pub const EVENT_XFERCOMPLETE: u8 = 1;
pub const EVENT_XFERINPROGRESS: u8 = 2;
pub const EVENT_XFERNOTREADY: u8 = 3;
pub const STATUS_BUSERR: u8 = 1;
pub const STATUS_SHORT: u8 = 2;
pub const STATUS_IOC: u8 = 4;
pub const STATUS_CONTROL_DATA: u8 = 1;
pub const STATUS_CONTROL_STATUS: u8 = 2;

pub const DEVICE_DISCONNECT: u8 = 0;
pub const DEVICE_RESET: u8 = 1;
pub const DEVICE_CONNECT_DONE: u8 = 2;
pub const DEVICE_WAKEUP: u8 = 4;
pub const DEVICE_SUSPEND: u8 = 6;
pub const DEVICE_OVERFLOW: u8 = 11;
pub const LINK_U3: u32 = 3;
