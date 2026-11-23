// SPDX-License-Identifier: GPL-2.0-only
//! Fixed A6003 NGD1 discovery after the matched QMI power acknowledgement.
//! R11 drivers/slimbus/slim-msm-ngd.c NGD_BASE_V2, ngd_slim_setup,
//! ngd_slim_rx_msgq_thread, ngd_get_laddr; slim-msm.c msm_send_msg_buf.
//! No codec writes, codec register reads, GPIO, audio channel or BAM use.
use dross_abi::{Error, io};
const SENT: u32 = 1 << 31;
const RX: u32 = 1 << 30;
const ERRORS: u32 = 0x2e00_0000;
struct Port<F> {
    base: u64,
    guard: F,
    until: u64,
}
impl<F: Fn() -> Result<(), Error>> Port<F> {
    fn check(&self) -> Result<(), Error> {
        (self.guard)()?;
        if crate::time::now_ns() >= self.until {
            Err(Error::TimedOut)
        } else {
            Ok(())
        }
    }
    fn read(&self, reg: u64) -> Result<u32, Error> {
        self.check()?;
        Ok(io::read32(self.base + reg))
    }
    fn write(&self, reg: u64, v: u32) -> Result<(), Error> {
        self.check()?;
        io::write32(self.base + reg, v);
        crate::dma_noncached::barrier();
        Ok(())
    }
    fn wait(&self, bits: u32) -> Result<u32, Error> {
        for _ in 0..50_000 {
            let s = self.read(0x14)?;
            if s & ERRORS != 0 {
                return Err(Error::AccessDenied);
            }
            if s & bits == bits {
                return Ok(s);
            }
            core::hint::spin_loop()
        }
        Err(Error::TimedOut)
    }
    fn receive(&self) -> Result<([u8; 32], usize), Error> {
        self.receive_len(None)
    }
    fn receive_len(&self, expected: Option<usize>) -> Result<([u8; 32], usize), Error> {
        self.wait(RX)?;
        let hdr = self.read(0x70)?.to_le_bytes();
        let n = usize::from(hdr[0] & 31);
        if n < 3 || expected.is_some_and(|v| v != n) {
            return Err(Error::InvalidArgs);
        }
        let mut b = [0; 32];
        b[..4].copy_from_slice(&hdr);
        for i in 1..n.div_ceil(4) {
            b[i * 4..i * 4 + 4].copy_from_slice(&self.read(0x70 + 4 * i as u64)?.to_le_bytes());
        }
        self.write(0x18, RX)?;
        Ok((b, n))
    }
    fn send(&self, buf: &[u8]) -> Result<(), Error> {
        if self.read(0x14)? & (RX | SENT | ERRORS) != 0 {
            return Err(Error::Busy);
        }
        for (i, c) in buf.chunks(4).enumerate() {
            let mut w = [0; 4];
            w[..c.len()].copy_from_slice(c);
            self.write(0x30 + i as u64 * 4, u32::from_le_bytes(w))?;
        }
        self.wait(SENT)?;
        self.write(0x18, SENT)
    }
    fn peer(&self, tid: u8, ea: [u8; 6]) -> Result<Option<u8>, Error> {
        let mut query = [0x4a, 0x0d, 0xff, 0, 0, 0, 0, 0, 0, 0];
        query[3] = tid;
        query[4..].copy_from_slice(&ea);
        self.send(&query)?;
        let (r, n) = self.receive_len(Some(11))?;
        if n != 11 || r[0] >> 5 != 6 || r[1] != 0x0e || r[3] != tid {
            return Err(Error::InvalidArgs);
        }
        if r[4..10] == [0; 6] {
            return Ok(None);
        }
        if r[4..10] != ea || r[10] == 0xff {
            return Err(Error::InvalidArgs);
        }
        Ok(Some(r[10]))
    }
}
fn enable<F: Fn() -> Result<(), Error>>(port: &Port<F>) -> Result<(u32, u32), Error> {
    if port.read(0)? != 0 || port.read(4)? != 0x40c || port.read(0x14)? != 0 {
        return Err(Error::Busy);
    }
    let en = port.read(0x10)?;
    let rx = port.read(8)?;
    // Only from a disabled/empty boot generation, and only while the core owner
    // holds the guard. GIC interrupt remains masked. Poll the hardware status.
    port.write(0x10, 0xfe00_0000)?;
    port.write(8, rx | 0x10000)?;
    port.write(0, 1)?;
    let (cap, n) = port.receive()?;
    if cap[0] >> 5 != 6 || cap[1] != 0 {
        return Err(Error::InvalidArgs);
    }
    crate::println!(
        "qcom-ngd: master capability, len={n} status={:#x}",
        port.read(4)?
    );
    port.send(&[0xc7, 1, 0xff, 0xd9, 0xc5, 1, 1])?;
    if port.read(4)? & 2 == 0 {
        return Err(Error::NotFound);
    }
    Ok((en, rx))
}
fn disable<F: Fn() -> Result<(), Error>>(port: &Port<F>, en: u32, rx: u32) -> Result<(), Error> {
    port.write(0, 0)?;
    port.write(0x10, en)?;
    port.write(8, rx)?;
    if port.read(0)? != 0 || port.read(0x10)? != en || port.read(8)? != rx {
        return Err(Error::Busy);
    }
    Ok(())
}
/// No physical or virtual address argument, no raw logical address return. The common Port's
/// guard verifies LPASS watchdog, BT ownership and lifecycle on *every* register access.
/// Only the two devices admitted from the pinned A6003 DT are queried. No channel is created.
#[cfg(feature = "enchilada-wcn-census")]
pub(super) fn wcn(end: u64, guard: impl Fn() -> Result<(), Error>) -> Result<(), Error> {
    guard()?;
    let port = Port {
        base: crate::mem::map_mmio(0x17241000, 4096),
        guard,
        until: end.min(crate::time::now_ns() + 300_000_000),
    };
    let (en, rx) = enable(&port)?;
    let result = (|| {
        let pgd = port.peer(1, [0, 1, 0x20, 2, 0x17, 2])?;
        let ifd = port.peer(2, [0, 0, 0x20, 2, 0x17, 2])?;
        crate::println!(
            "qcom-wcn: devices present PGD={} IFD={}",
            pgd.is_some(),
            ifd.is_some()
        );
        if pgd.is_none() || ifd.is_none() || pgd == ifd {
            return Err(Error::NotFound);
        }
        Ok(())
    })();
    disable(&port, en, rx)?;
    result
}
#[cfg(feature = "enchilada-ngd-enumerate")]
pub(super) fn census(
    base: u64,
    end: u64,
    guard: impl Fn() -> Result<(), Error>,
    #[cfg(feature = "enchilada-bottom-meter")] capture: impl FnOnce(
        &crate::board::qcom_codec_deadline::Lease,
    ) -> Result<(), Error>,
) -> Result<(), Error> {
    let port = Port {
        base,
        guard,
        until: end.min(crate::time::now_ns().saturating_add(
            if cfg!(feature = "enchilada-wake-browser") {
                4_300_000_000
            } else if cfg!(feature = "enchilada-bottom-meter") {
                2_100_000_000
            } else {
                1_000_000_000
            },
        )),
    };
    let (en, rx) = enable(&port)?;
    // Default census never touches GPIO. The powered variant admits the fixed
    // rail, clamps reset before any power operation, and restores the low
    // latch on every return path, even if this transport loses its owner.
    #[cfg(feature = "enchilada-codec-census")]
    let clamp = {
        #[cfg(feature = "enchilada-indicator-check")]
        {
            if !crate::log::mic_banner(true) {
                return Err(Error::NotSupported);
            }
            crate::println!(
                "qcom-cutoff: exclusive A6003 banner written/verified before reset release"
            );
        }
        CodecReset::release(&port)?
    };
    let pgd = port.peer(1, [0, 1, 0x50, 2, 0x17, 2])?;
    let ifd = port.peer(2, [0, 0, 0x50, 2, 0x17, 2])?;
    crate::println!("qcom-ngd: address-query PGD={pgd:?} IFD={ifd:?}");
    if pgd.is_some() && pgd == ifd {
        return Err(Error::InvalidArgs);
    }
    #[cfg(feature = "enchilada-codec-offcheck")]
    let off = offcheck(
        &port,
        pgd.ok_or(Error::NotFound)?,
        ifd.ok_or(Error::NotFound)?,
        #[cfg(feature = "enchilada-bottom-meter")]
        (clamp.0, capture),
    );
    #[cfg(feature = "enchilada-codec-census")]
    {
        #[cfg(all(
            feature = "enchilada-codec-cutoffcheck",
            not(feature = "enchilada-bottom-meter")
        ))]
        if off.is_ok() {
            crate::board::qcom_codec_deadline::test(clamp.0)?;
        }
        clamp.assert_low()?;
        #[cfg(feature = "enchilada-indicator-check")]
        {
            // Never hide on an ambiguous graph/port/DMA shutdown.
            #[cfg(feature = "enchilada-bottom-meter")]
            if off.is_err() {
                return off;
            }
            if !crate::log::mic_banner(false) {
                return Err(Error::Busy);
            }
            crate::println!(
                "qcom-cutoff: banner remained intact until reset readback and was then removed"
            );
        }
    }
    #[cfg(feature = "enchilada-codec-offcheck")]
    off?;
    disable(&port, en, rx)?;
    Ok(())
}

#[cfg(feature = "enchilada-codec-census")]
struct CodecReset(u64);
#[cfg(feature = "enchilada-codec-census")]
impl CodecReset {
    fn release<F: Fn() -> Result<(), Error>>(port: &Port<F>) -> Result<Self, Error> {
        port.check()?;
        let pin = Self(crate::mem::map_mmio(0x03940000, 4096));
        let held = || io::read32(pin.0) == 0x201 && io::read32(pin.0 + 4) & 3 == 0;
        if !held() {
            return Err(Error::AccessDenied);
        }
        let wait = |ns| {
            let until = crate::time::now_ns()
                .checked_add(ns)
                .ok_or(Error::TimedOut)?;
            loop {
                port.check()?;
                if crate::time::now_ns() >= until {
                    break;
                }
                core::hint::spin_loop()
            }
            Ok(())
        };
        wait(20_000_000)?;
        if !held() {
            return Err(Error::AccessDenied);
        }
        io::write32(pin.0 + 4, 2);
        io::device_fence();
        wait(20_000_000)?;
        if io::read32(pin.0) != 0x201 || io::read32(pin.0 + 4) & 3 != 3 {
            return Err(Error::AccessDenied);
        }
        Ok(pin)
    }
    fn assert_low(&self) -> Result<(), Error> {
        io::write32(self.0 + 4, 0);
        io::device_fence();
        let ctl = io::read32(self.0);
        let v = io::read32(self.0 + 4);
        let held = qcom_audio::enchilada_off::reset_observed_low(ctl, v);
        crate::println!("qcom-codec-census: held reset after queries={held}");
        if held { Ok(()) } else { Err(Error::Busy) }
    }
}
#[cfg(feature = "enchilada-codec-census")]
impl Drop for CodecReset {
    fn drop(&mut self) {
        io::write32(self.0 + 4, 0);
        io::device_fence();
    }
}

#[cfg(feature = "enchilada-codec-offcheck")]
fn offcheck<F: Fn() -> Result<(), Error>>(
    port: &Port<F>,
    pgd: u8,
    ifd: u8,
    #[cfg(feature = "enchilada-bottom-meter")] live: (
        u64,
        impl FnOnce(&crate::board::qcom_codec_deadline::Lease) -> Result<(), Error>,
    ),
) -> Result<(), Error> {
    // Entry is immediately after a real reset and positively matched PGD and
    // IFD address replies in this boot. No other RX/TX producer, DMA or IRQ.
    // The A6003 returns its PGD address in REPLY_VALUE (verified when an
    // earlier receiver correctly rejected the unexpected header, off-113).
    if pgd == ifd {
        return Err(Error::InvalidArgs);
    }
    let byte = |lo: u8, tid: u8| -> Result<u8, Error> {
        let ec = (((0x800 | u16::from(lo)) << 4) | 8).to_le_bytes();
        port.send(&[6, 0x60, pgd, tid, ec[0], ec[1]])?;
        let (r, n) = port.receive()?;
        if n != 5 || r[0] != 5 || r[1] != 0x64 || r[3] != tid || pgd != r[2] {
            crate::println!(
                "qcom-wcd: rejected core header n={n} hdr={:02x?}, expected tid={tid}; no payload logged",
                &r[..4]
            );
            return Err(Error::InvalidArgs);
        }

        Ok(r[4])
    };
    if byte(0, 3)? != 0 {
        return Err(Error::AccessDenied);
    }
    let minor = u16::from_le_bytes([byte(0x21, 4)?, byte(0x22, 5)?]);
    let major = u16::from_le_bytes([byte(0x23, 6)?, byte(0x24, 7)?]);
    crate::println!("qcom-wcd: chip major={major:#x} minor={minor:#x}");
    if major == 0 || major == 0xffff {
        return Err(Error::AccessDenied);
    }
    use qcom_audio::{Error as E, Result as R, enchilada_ngd as ngd};
    struct Io<'a, F> {
        port: &'a Port<F>,
        tid: u8,
    }
    impl<F: Fn() -> Result<(), Error>> ngd::Bus for Io<'_, F> {
        fn load(&mut self, o: u32) -> R<u32> {
            self.port.read(o.into()).map_err(|_| E::Readback)
        }
        fn store(&mut self, o: u32, v: u32) -> R<()> {
            self.port.write(o.into(), v).map_err(|_| E::Readback)
        }
        fn now_us(&self) -> u64 {
            crate::time::now_ns() / 1000
        }
        fn poll(&mut self) {
            core::hint::spin_loop()
        }
        fn fresh_tid(&mut self) -> R<u8> {
            self.tid = self.tid.checked_add(1).ok_or(E::Busy)?;
            Ok(self.tid)
        }
    }
    let mut b = Io { port, tid: 7 };
    let res = ngd::check(&mut b, pgd, crate::time::now_ns() / 1000 + 80_000);
    if let Err(e) = res {
        crate::println!("qcom-wcd: off-check not clear: {e:?}");
        return Err(Error::AccessDenied);
    }
    crate::println!(
        "qcom-wcd: PASS all 20 bias/ADC/decimator/DMIC enable fields off; no sample access"
    );
    #[cfg(feature = "enchilada-codec-clockcheck")]
    {
        if (major, minor) != (0x108, 1) {
            return Err(Error::NotSupported);
        }
        quiet_clock(port, pgd, &mut b.tid)?;
        ngd::check(&mut b, pgd, crate::time::now_ns() / 1000 + 80_000)
            .map_err(|_| Error::AccessDenied)?;
        crate::println!("qcom-wcd: PASS clock bring-up; all 20 capture enables remain off");
        #[cfg(feature = "enchilada-silent-channel")]
        {
            #[cfg(not(feature = "enchilada-bottom-meter"))]
            quiet_channel(port, pgd, || Ok(()))?;
            #[cfg(feature = "enchilada-bottom-meter")]
            {
                let (pin, stream) = live;
                let lease = crate::board::qcom_codec_deadline::Lease::arm(pin)?;
                bottom::run(port, pgd, ifd, &mut b.tid, &lease, || stream(&lease))?;
                // The lease's Drop forces reset. Stop and off-check ran inside it.
                return Ok(());
            }
            crate::println!(
                "qcom-slim-channel: post-remove cfg={:#x} status={:#x} irq={:#x} next_tid={}",
                port.read(0)?,
                port.read(4)?,
                port.read(0x14)?,
                b.tid
            );
            ngd::check(&mut b, pgd, crate::time::now_ns() / 1000 + 80_000).map_err(|e| {
                crate::println!("qcom-slim-channel: post-remove off-check refused {e:?}");
                Error::AccessDenied
            })?;
        }
    }
    Ok(())
}

/// No microphone powers or ports. The *master* analog bias below is not
/// MICBIAS1-4. Linux v6.12 wcd934x_bring_up and
/// wcd934x_enable_ana_bias_and_sysclk, pinned adc218676e. Masked readbacks
/// after each write; only the selector or the current fixed field is touched.
#[cfg(feature = "enchilada-codec-clockcheck")]
fn quiet_clock<F: Fn() -> Result<(), Error>>(
    port: &Port<F>,
    pgd: u8,
    tid: &mut u8,
) -> Result<(), Error> {
    let read = |lo: u8, tid: &mut u8| -> Result<u8, Error> {
        *tid = tid.checked_add(1).ok_or(Error::Busy)?;
        let e = (((0x800 | u16::from(lo)) << 4) | 8).to_le_bytes();
        port.send(&[6, 0x60, pgd, *tid, e[0], e[1]])?;
        let (r, n) = port.receive()?;
        if n != 5 || r[..4] != [5, 0x64, pgd, *tid] {
            return Err(Error::InvalidArgs);
        }
        Ok(r[4])
    };
    let write = |lo: u8, val: u8| {
        let e = (((0x800 | u16::from(lo)) << 4) | 8).to_le_bytes();
        port.send(&[6, 0x68, pgd, e[0], e[1], val])
    };
    let mut page = None;
    let mut steps = 0;
    for &(reg, mask, value, delay_us) in &[
        (0x0009u16, 0xff, 1, 0),
        (0x071b, 0xff, 0x19, 0),
        (0x071c, 0xff, 0x15, 1100),
        (0x0011, 0xff, 5, 0),
        (0x0011, 0xff, 7, 0),
        (0x0009, 0xff, 3, 0),
        (0x0009, 0xff, 7, 0),
        (0x0011, 0xff, 3, 0),
        (0x0601, 0x80, 0x80, 0),
        (0x0601, 0x40, 0x40, 1100),
        (0x0601, 0x40, 0, 0),
        (0x0601, 0x20, 0, 0),
        (0x0711, 0x80, 0x80, 0),
        (0x0711, 0x30, 0x10, 0),
        (0x0711, 2, 0, 0),
        (0x0711, 1, 1, 0),
        (0x0d42, 1, 1, 0),
        (0x0d41, 1, 1, 0),
        (0x0002, 3, 0, 15),
        (0x0603, 0x80, 0x80, 110),
    ] {
        let high = (reg >> 8) as u8;
        if page != Some(high) {
            write(0, high)?;
            if read(0, tid)? != high {
                return Err(Error::AccessDenied);
            }
            page = Some(high);
        }
        let lo = reg as u8;
        let next = if mask == 0xff {
            value
        } else {
            (read(lo, tid)? & !mask) | value
        };
        write(lo, next)?;
        let got = read(lo, tid)?;
        if got & mask != value {
            crate::println!(
                "qcom-wcd: clock field readback mismatch at {reg:#x}: {got:#x} vs {value:#x} mask {mask:#x}"
            );
            return Err(Error::AccessDenied);
        }
        steps += 1;
        if delay_us != 0 {
            let until = crate::time::now_ns() + 1000 * delay_us;
            while crate::time::now_ns() < until {
                port.check()?;
                core::hint::spin_loop()
            }
        }
    }
    crate::println!("qcom-wcd: {steps} fixed MFD/SYSCLK field writes verified");
    Ok(())
}

/// 48k mono TX0: linux v6.12 stream.c (presence-rate table[3], ISO=0),
/// qcom-ngd-ctrl.c root=24576000/8, superfreq=4000, 48k/4k=3*2^2.
/// No interface port/ADC/decimator is enabled and no AFE or ASM is started.
#[cfg(feature = "enchilada-silent-channel")]
fn quiet_channel<F: Fn() -> Result<(), Error>>(
    port: &Port<F>,
    pgd: u8,
    run: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    let xfer = |frame: &[u8], tid: u8| -> Result<(), Error> {
        port.send(frame)?;
        let (r, n) = port.receive()?;
        if n != 5 || r[..4] != [0xc5, 0x25, 0xff, tid] || r[4] & 0x20 == 0 {
            crate::println!(
                "qcom-slim-channel: refused MC={:#x} n={n} header={:02x?} status={:#x}",
                frame[1],
                &r[..4],
                r[4]
            );
            return Err(Error::AccessDenied);
        }
        if frame[1] == 0x24 {
            // RECONFIG_NOW: this is its own completion, not a stale RX/TX interrupt.
            const DONE: u32 = 1 << 24;
            let bits = port.wait(DONE)?;
            if bits != DONE {
                return Err(Error::Busy);
            }
            port.write(0x18, DONE)?;
        }
        Ok(())
    };
    // Reserve a distinct high TID range for the manager, away from register reads.
    xfer(&[0x47, 0x2c, 0xff, pgd, 0, 128, 240], 240)?;
    xfer(&[0x49, 0x21, 0xff, pgd, 0x24, 0x20, 0x83, 241, 128], 241)?;
    xfer(&[0x45, 0x24, 0xff, 242, pgd], 242)?;
    run()?;
    xfer(&[0x46, 0x23, 0xff, 0x80 | (pgd & 31), 243, 128], 243)?;
    xfer(&[0x45, 0x24, 0xff, 244, pgd], 244)?;
    xfer(&[0x46, 0x2e, 0xff, pgd, 0, 245], 245)?;
    crate::println!(
        "qcom-slim-channel: PASS WCD TX0 ch128 48k/16 connect/define/commit/remove/commit/disconnect, all six ACKs; no input"
    );
    Ok(())
}

#[cfg(feature = "enchilada-bottom-meter")]
#[path = "qcom_bottom_live.rs"]
mod bottom;
