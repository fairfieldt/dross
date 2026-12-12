//! ac97-check: audiod's AC'97 codec layer (audiod::ac97), the one the VAIO's M5451 engine drives, against a codec this
//! repository didn't model: QEMU's AC97 device (`-device AC97`, an Intel ICH 8086:2415 with a SigmaTel STAC9700's
//! registers), on the 32-bit x86 kernel through pcid (user/audiod/test-m5451-qemu.py, case `codec`). The ICH maps the
//! codec's registers straight onto its mixer ports, so the M5451's AC-link handshake isn't in this; the host model
//! (src/m5451/model.rs) checks that. What is checked here is the codec's side: reset and ready, the vendor ID, the
//! volume registers' steps, every volume level as the codec keeps it (no bit it drops, quieter at every lower level),
//! mute, the converters and the record gain on only while recording, and a second open as a restart does it. Ends 0
//! when all of it holds.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    // I/O ports are a PC's: elsewhere there is nothing to check.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    let result = ich::run(boot);
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    let result: dross_rt::sys::Result<alloc::vec::Vec<alloc::string::String>> = {
        let _ = boot;
        Err(dross_rt::Error::NotSupported)
    };
    match result {
        Ok(failures) if failures.is_empty() => {
            println!("ac97-check: ok");
            0
        }
        Ok(failures) => {
            for failure in &failures {
                println!("ac97-check: FAIL {failure}");
            }
            1
        }
        Err(error) => {
            println!("ac97-check: FAIL {error:?}");
            1
        }
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod ich {
    use alloc::{format, string::String, vec::Vec};
    use audiod::ac97::{self, Codec, Link};
    use audiod::stream::Volume;
    use dross_rt::{Error, Handle, bootstrap::Bootstrap, deadline::Deadline, pci::Pci, port::Ports, println, sys, thread};

    /// The ICH's mixer ports (BAR 0): codec register N at N.
    struct Mixer(Ports);

    impl Link for Mixer {
        fn read(&mut self, register: u8) -> Result<u16, Error> {
            Ok(self.0.read16(register as u16))
        }
        fn write(&mut self, register: u8, value: u16) -> Result<(), Error> {
            self.0.write16(register as u16, value);
            Ok(())
        }
        fn pause(&mut self, us: u32) {
            thread::sleep_until(Deadline::at_monotonic_ns(sys::clock() + us as u64 * 1_000));
        }
    }

    /// The bus master ports (BAR 1): global control and status.
    const GLOBAL_CONTROL: u16 = 0x2c;
    const GLOBAL_STATUS: u16 = 0x30;
    /// Global control: the AC-link out of cold reset.
    const COLD_RESET_OFF: u32 = 1 << 1;
    /// Global status: the primary codec is ready.
    const PRIMARY_READY: u32 = 1 << 8;

    pub fn run(boot: Handle) -> sys::Result<Vec<String>> {
        let b = Bootstrap::read(boot)?;
        let pci = Pci::with_timeout(b.handle("pci").ok_or(Error::BadHandle)?, 5_000);
        let bdf = pci.find(0x8086, 0x2415, 0)?;
        let device = pci.open(bdf)?;
        let command = device.config_read(4, 2)?;
        device.config_write(4, 2, command | 1)?;
        let mut link = Mixer(device.io_bar(0)?);
        let bus = device.io_bar(1)?;
        bus.write32(GLOBAL_CONTROL, COLD_RESET_OFF);
        let mut tries = 0;
        while bus.read32(GLOBAL_STATUS) & PRIMARY_READY == 0 {
            tries += 1;
            if tries > 100 {
                return Err(Error::TimedOut);
            }
            link.pause(5_000);
        }
        let mut failures = Vec::new();

        let mut codec = Codec::open(&mut link, Volume::DEFAULT)?;
        println!("ac97-check: codec {:08x} ({}) at {}, capabilities {:#06x}, extended {:#06x}, master {} steps, headphone {:?}, \
                  ready {}", codec.vendor, ac97::name(codec.vendor), dross_rt::pci::bdf_string(bdf), codec.capabilities,
                 codec.extended, codec.master_steps, codec.headphone_steps, codec.ready);
        expect(&mut failures, "vendor ID 1", (codec.vendor >> 16) as u16, 0x8384);
        expect(&mut failures, "vendor ID 2", codec.vendor as u16, 0x7600);
        expect(&mut failures, "master steps", codec.master_steps as u16, 63);
        expect(&mut failures, "ready", codec.ready as u16, 1);
        // QEMU's codec keeps the master's 6 bits, PCM out's 5 and the record gain's 4, and drops the rest. It doesn't
        // emulate the microphone, mono and headphone registers (they read 0 whatever is written), so the microphone kept
        // out of the mix and mono muted are the host model's to check (src/ac97.rs).
        expect(&mut failures, "record select", link.read(ac97::RECORD_SELECT)?, 0);
        expect(&mut failures, "record gain", link.read(ac97::RECORD_GAIN)?, ac97::MUTE);
        expect(&mut failures, "converters off", link.read(ac97::POWERDOWN)? & ac97::ADC_OFF, ac97::ADC_OFF);
        expect(&mut failures, "variable rate", link.read(ac97::EXTENDED_STATUS)? & 1, 0);

        // Every level as the codec keeps it: what was written stays (`set_volume` reads nothing back), both sides alike,
        // and no level louder than the one above it.
        let both = |steps: u16| steps << 8 | steps;
        let mut last = 0u16;
        for level in (1..=100u8).rev() {
            let volume = Volume { level, muted: false };
            codec.set_volume(&mut link, volume)?;
            let (master, pcm) = (link.read(ac97::MASTER)?, link.read(ac97::PCM_OUT)?);
            let steps = ac97::attenuation(volume, 63 + 0x1f - ac97::PCM_0DB as u8).unwrap_or(0) as u16;
            let (on_master, on_pcm) = (steps.min(63), steps - steps.min(63));
            expect(&mut failures, &format!("master at {level}"), master, both(on_master));
            expect(&mut failures, &format!("PCM out at {level}"), pcm, both(ac97::PCM_0DB + on_pcm));
            let total = (master & 0x3f) + (pcm & 0x1f) - ac97::PCM_0DB;
            if total < last {
                failures.push(format!("level {level} is louder than level {}: {total} steps, not at least {last}", level + 1));
            }
            last = total;
        }
        codec.set_volume(&mut link, Volume { level: 100, muted: false })?;
        expect(&mut failures, "master at 100", link.read(ac97::MASTER)?, 0);
        expect(&mut failures, "PCM out at 100", link.read(ac97::PCM_OUT)?, both(ac97::PCM_0DB));
        for volume in [Volume { level: 60, muted: true }, Volume { level: 0, muted: false }] {
            codec.set_volume(&mut link, volume)?;
            expect(&mut failures, &format!("master mute at {volume:?}"), link.read(ac97::MASTER)? & ac97::MUTE, ac97::MUTE);
            expect(&mut failures, &format!("PCM out mute at {volume:?}"), link.read(ac97::PCM_OUT)? & ac97::MUTE, ac97::MUTE);
        }
        println!("ac97-check: levels 100 to 1 reach {last} steps of 1.5 dB; mute and level 0 mute both");

        codec.capture(&mut link, true)?;
        expect(&mut failures, "converters on", link.read(ac97::POWERDOWN)? & ac97::ADC_OFF, 0);
        expect(&mut failures, "record gain on", link.read(ac97::RECORD_GAIN)?, 0);
        expect(&mut failures, "capturing", codec.capturing as u16, 1);
        codec.capture(&mut link, false)?;
        expect(&mut failures, "converters off again", link.read(ac97::POWERDOWN)? & ac97::ADC_OFF, ac97::ADC_OFF);
        expect(&mut failures, "record gain off again", link.read(ac97::RECORD_GAIN)?, ac97::MUTE);
        codec.quiet(&mut link)?;
        expect(&mut failures, "quiet master", link.read(ac97::MASTER)? & ac97::MUTE, ac97::MUTE);
        expect(&mut failures, "quiet PCM out", link.read(ac97::PCM_OUT)? & ac97::MUTE, ac97::MUTE);

        // A next run opens it again from whatever this one left.
        let again = Codec::open(&mut link, Volume { level: 70, muted: false })?;
        expect(&mut failures, "vendor after a second open", (again.vendor >> 16) as u16, 0x8384);
        expect(&mut failures, "master steps after a second open", again.master_steps as u16, 63);
        expect(&mut failures, "master unmuted after a second open", link.read(ac97::MASTER)? & ac97::MUTE, 0);
        println!("ac97-check: capture on and off, quiet, and a second open done; {} failures", failures.len());
        Ok(failures)
    }

    fn expect(failures: &mut Vec<String>, what: &str, got: u16, wanted: u16) {
        if got != wanted {
            failures.push(format!("{what}: {got:#06x}, not {wanted:#06x}"));
        }
    }
}
