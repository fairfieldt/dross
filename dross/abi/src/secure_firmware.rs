// SPDX-License-Identifier: GPL-2.0-only
//! `SECURE_FIRMWARE` and `QCOM_IPC`: the kernel's part of a Qualcomm remote processor that a service starts and
//! serves (unified-architecture §2.1, the SecureFirmware primitive; PHONE-KERNEL-DRIVERS.md 5.3).
//!
//! The kernel keeps what needs EL1 or is global to the SoC: TrustZone's memory assignment, the clocks and reset of
//! the remote's power domain, the IPC doorbell register (shared with the AOP and the ADSP) and the SMEM hardware
//! lock. Everything else - the boot handshake's registers, SMP2P, GLINK, QRTR, QMI and the file servers - runs in
//! the service (driver/qcom-mss, driver/qcom-ipc).
//!
//! A `SecureFirmware` resource (base = peripheral, size 1) opens one session per boot. The session is a handle
//! (READ, WRITE, DUPLICATE, TRANSFER) that a service hands over to its next run (`Service::stopped`): it carries
//! the regions' owners, the power lease and the reset receipt, so the next run resumes the same remote. A session
//! nothing was done with is let go on its last close and may be opened again; once a reset or an assignment has
//! happened, the kernel keeps the session (and every region it gave the remote) until the device restarts, as
//! TrustZone's ownership changes cannot be undone here.

/// The modem (MSS). The SDM845's only peripheral with a session so far; the ADSP (PAS 1) comes with 5.5.
pub const MSS: u64 = 1;
/// WCN3990 (WLAN), whose firmware runs inside the modem's: no session of its own. Its `SecureFirmware` resource
/// (base `WLAN`) takes `WLAN_POWER` and `WLAN_ASSIGN` directly, on the modem's session, while the modem runs. The
/// Wi-Fi service (user/qcom-wland) holds it and drives WLFW itself, through the modem service's QRTR endpoint.
pub const WLAN: u64 = 2;

/// (SecureFirmware resource WRITE, OPEN, metadata bytes) -> session. Needs the caller to hold the peripheral's
/// power lease (`PLATFORM_POWER_ACQUIRE`); the session keeps it. `metadata bytes` (4 KiB multiple, at most 64 KiB)
/// sizes the private buffer the boot authenticator reads the firmware's signed headers from. Busy once a session
/// was opened and touched this boot.
pub const OPEN: u64 = 0;
/// (session WRITE, POWER, step) -> 0. One clock step of the boot sequence under the session's lease, by the lease's
/// current holder (the process that last presented its handle: a resumed service presents the handle its
/// predecessor handed over); AccessDenied for anyone else, the session's opener included.
pub const POWER: u64 = 1;
/// (session WRITE, RESET, phase) -> 0. As `POWER`, by the lease's current holder. The reset sequence (PDC sync bit,
/// alternate reset, MSS restart), split
/// where the host publishes its SMP2P item: `ASSERT` holds the remote in reset; `RELEASE` lets it go and records
/// the reset as done.
pub const RESET: u64 = 2;
/// (session WRITE, CONFIRM) -> 0. With the remote held quiet (its boot register still 0, checked before and
/// between), MBA's region to the remote and back: TrustZone then lets the host write it.
pub const CONFIRM: u64 = 3;
/// (session WRITE, ASSIGN, region, owner) -> 0. One TrustZone assignment of a region from its current owner
/// to `owner`. Any outcome but success leaves the region's owner unknown, and the session refuses further
/// assignments and staging.
pub const ASSIGN: u64 = 4;
/// (session WRITE, STAGE, region, user address, length, region offset) -> 0. Copies up to 1 MiB from the caller
/// into a region the host may write now (MBA owned by the host after `CONFIRM`; MPSS shared; metadata owned by
/// the host). MBA and metadata take one copy at offset 0.
pub const STAGE: u64 = 5;
/// (session WRITE, ZERO, region, length, region offset) -> 0. Zeroes up to 16 MiB of MPSS while it is shared
/// (a segment's BSS).
pub const ZERO: u64 = 6;
/// (session READ, ADDRESS, region) -> the region's address as the remote sees it, for the boot registers and the
/// remote file service's replies.
pub const ADDRESS: u64 = 7;
/// (session WRITE, SHARE) -> Memory (READ, WRITE, MAP, TRANSFER, DUPLICATE). The remote file service's buffer:
/// fresh, uncached, shared read-write with the remote (HLOS and MSS_MSA) and never taken back. Its interior,
/// where the remote's addresses point, starts one page in (`SHARE_INTERIOR_OFFSET`, `SHARE_INTERIOR_BYTES`). Once
/// per session; a later call returns the same buffer.
pub const SHARE: u64 = 8;
/// (session WRITE, REGISTERS, block) -> Memory (READ, WRITE, MAP, TRANSFER, DUPLICATE). The remote's own register
/// page: `QDSP6` or `RMB`. The PDC and restart registers stay the kernel's (`RESET`).
pub const REGISTERS: u64 = 9;
/// (session WRITE, INTERRUPT) -> Irq resource for the remote's watchdog interrupt (MSS: SPI 266, INTID 298).
pub const INTERRUPT: u64 = 10;
/// (session READ, STATE) -> bits: 0 opened by a live process, 1 reset done, 2 MBA confirmed, 3 unknown owner
/// (quarantined), 8..=15 MBA owner, 16..=23 MPSS owner, 24..=31 metadata owner (`OWNER_*`).
pub const STATE: u64 = 11;

/// (WLAN resource WRITE, WLAN_POWER) -> 0. WLAN's rails and reference clock (ath10k_hw_power_on), voted once
/// WLFW's FW_READY asks for them; held until the device restarts, so a second call (a restarted service) is Ok.
/// ShouldWait while the modem isn't running. Until then, the WLAN block can't be mapped nor its SMMU domain made.
pub const WLAN_POWER: u64 = 12;
/// (WLAN resource WRITE, WLAN_ASSIGN, base, bytes, secure) -> 0. One MSA subregion WLFW's MSA_INFO returned,
/// inside the fixed WLAN MSA reservation, from HLOS to MSS_MSA+WLAN (`secure` 1) or also WLAN_CE (0), as
/// ath10k_qmi_map_msa_permission. Never given back; the same region again is Ok, an overlapping one refused.
pub const WLAN_ASSIGN: u64 = 13;

/// `POWER` steps, in the order a boot takes them.
pub const PROXY_CLOCKS: u64 = 0;
pub const RESET_CLOCKS: u64 = 1;
pub const ACTIVE_CLOCKS: u64 = 2;
/// After the remote's handover (SMP2P bit 2): the proxy votes become the retained boot floors.
pub const RELEASE_PROXY: u64 = 3;

/// `RESET` phases.
pub const ASSERT: u64 = 0;
pub const RELEASE: u64 = 1;

/// Regions.
pub const REGION_MBA: u64 = 0;
pub const REGION_MPSS: u64 = 1;
pub const REGION_METADATA: u64 = 2;
/// Only for `ADDRESS`: the shared file-service buffer's interior.
pub const REGION_SHARE: u64 = 3;

/// Owners, for `ASSIGN` and `STATE`.
pub const OWNER_HLOS: u64 = 0;
pub const OWNER_REMOTE: u64 = 1;
pub const OWNER_SHARED: u64 = 2;
pub const OWNER_UNKNOWN: u64 = 0xff;

/// `REGISTERS` blocks.
pub const QDSP6: u64 = 0;
pub const RMB: u64 = 1;

/// The shared buffer: one guard page, the interior the remote uses, one guard page.
pub const SHARE_INTERIOR_OFFSET: u64 = 4096;
pub const SHARE_INTERIOR_BYTES: u64 = 0x20_0000;

/// `QCOM_IPC` on a `QcomIpc` resource, whose base is the remote's SMEM host (1, the modem).
pub mod ipc {
    /// (resource WRITE, RING, bit) -> 0. Interrupts the remote on one bit of the APCS IPC register: for the
    /// modem, 12 (GLINK) or 14 (SMP2P).
    pub const RING: u64 = 0;
    /// (resource WRITE, ALLOCATE, item) -> the item's SMEM offset. Finds or allocates one of the host's items in
    /// the pair partition under the SMEM hardware lock: for the modem 428 (SMP2P, 340 bytes), 478 (GLINK
    /// descriptor, 32) or 479 (GLINK TX FIFO, 16384). An item that exists is returned as it is.
    pub const ALLOCATE: u64 = 1;
    /// (resource WRITE, WINDOW, part) -> Memory (uncached). SMEM's header page and table page (READ, MAP) and the
    /// pair partition with the remote (READ, WRITE, MAP); TRANSFER and DUPLICATE on all three.
    pub const WINDOW: u64 = 2;
    /// (resource WRITE, INTERRUPT) -> Irq resource for the remote's GLINK interrupt (the modem: SPI 449, INTID 481).
    pub const INTERRUPT: u64 = 3;

    /// `WINDOW` parts, and where they are in SMEM.
    pub const HEADER: u64 = 0;
    pub const TABLE: u64 = 1;
    pub const PAIR: u64 = 2;
    pub const HEADER_OFFSET: u64 = 0;
    pub const TABLE_OFFSET: u64 = 0x1f_f000;
    pub const PAIR_OFFSET: u64 = 0xb_9000;
    pub const PAIR_BYTES: u64 = 0x7_c000;
}
