//! Same-thread native touch power callbacks. No hardware calls in Paused/Failed.
use super::Dw;
use alloc::vec::Vec;
use deck_input::{Touch, i2c_hid, power};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use oscar_desktop::protocol::{Input, Message, Packet};

pub struct Native<'a> {
    pub dw: &'a mut Dw,
    pub touch: &'a mut Touch,
    pub pending: &'a mut Option<(Handle, Vec<u8>)>,
    pub release_barrier: &'a mut bool,
    pub bootstrap: &'a Bootstrap,
    pub report: &'a mut [u8],
    pub descriptor: [u8; 30],
    pub timing: [u32; 2],
    pub timer: Handle,
}
impl Native<'_> {
    fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.descriptor[at], self.descriptor[at + 1]])
    }
    fn transfer(&mut self, prefix: &[u8], out: &mut [u8]) -> Result<(), i32> {
        self.dw.xfer(prefix, out).map_err(|code| {
            println!("touch: power I2C transfer failed {code:#010x}");
            Error::Busy as i32
        })
    }
    fn retained_controller(&mut self) -> Result<(), i32> {
        let kind = self.dw.r(0xfc);
        let high = self.dw.r(0x1c);
        let low = self.dw.r(0x20);
        if kind != 0x44570140 || [high, low] != self.timing {
            println!(
                "touch: retained controller mismatch type={kind:#x} timing={high}/{low}, expected={:?}",
                self.timing
            );
            return Err(Error::Busy as i32);
        }
        Ok(())
    }
}
impl power::Io for Native<'_> {
    fn retain_release(&mut self) -> Result<(), i32> {
        let had_contacts = self.touch.has_contacts();
        let primary = self.touch.release();
        if had_contacts || primary.is_some() {
            if let Some(seat) = self.bootstrap.handle("seat") {
                let bytes = Packet::new(
                    0,
                    0,
                    Message::Input(Input::TouchFrame {
                        device: 1,
                        time: sys::clock(),
                        count: 0,
                        contacts: [oscar_desktop::protocol::TouchPoint::default(); 16],
                        cancel: true,
                    }),
                )
                .encode()
                .map_err(|_| Error::InvalidArgs as i32)?;
                *self.pending = Some((seat, bytes));
            }
        }
        // Existing pending data after release() is either this up or an earlier up.
        // Mark it as a barrier: no future down can overwrite/pass it after Resume.
        *self.release_barrier = self.pending.is_some();
        if let Some((seat, bytes)) = self.pending.as_ref() {
            match sys::channel_write(*seat, bytes, &[]) {
                Ok(()) => {
                    *self.pending = None;
                    *self.release_barrier = false;
                }
                Err(Error::ShouldWait) => {}
                Err(error) => return Err(error as i32),
            }
        }
        println!(
            "touch: power contact release retained={}",
            *self.release_barrier
        );
        Ok(())
    }
    fn idle(&mut self) -> Result<(), i32> {
        let deadline = sys::after_ms(100);
        loop {
            let status = self.dw.r(0x70);
            let enable = self.dw.r(0x9c);
            let tx = self.dw.r(0x74);
            let rx = self.dw.r(0x78);
            if power::controller_idle(status, enable, tx, rx) {
                return Ok(());
            }
            if sys::clock() >= deadline {
                println!(
                    "touch: power idle timeout status={status:#x} enable={enable:#x} TX={tx} RX={rx}"
                );
                return Err(Error::TimedOut as i32);
            }
            sys::yield_now();
        }
    }
    fn sleep(&mut self) -> Result<(), i32> {
        let command = i2c_hid::power_sleep(self.word(16));
        self.transfer(&command, &mut [])?;
        println!("touch: SET_POWER sleep accepted");
        Ok(())
    }
    fn wake(&mut self) -> Result<(), i32> {
        // Resume is a trusted attestation that firmware/MMIO clocks and routing have
        // been restored. Do not guess new timing or GPIO programming if they differ.
        self.retained_controller()?;
        self.idle()?;
        let command = i2c_hid::power_on(self.word(16));
        self.transfer(&command, &mut [])?;
        let _ = sys::notify_wait(self.timer, sys::after_ms(i2c_hid::POWER_ON_MS));
        let mut descriptor = [0; 30];
        self.transfer(&[0, 0], &mut descriptor)?;
        if descriptor != self.descriptor {
            println!("touch: resume HID identity/layout changed");
            return Err(Error::InvalidArgs as i32);
        }
        let address = self.word(6).to_le_bytes();
        self.dw.xfer(&address, self.report).map_err(|code| {
            println!("touch: resume report descriptor transfer failed {code:#x}");
            Error::Busy as i32
        })?;
        if self.report != deck_input::REPORT_DESCRIPTOR {
            println!("touch: resume report descriptor changed");
            return Err(Error::InvalidArgs as i32);
        }
        let mut feature = [0; 259];
        for (id, length) in [(2, 2), (5, 257)] {
            let command = i2c_hid::get_feature(self.word(16), self.word(18), id)
                .ok_or(Error::InvalidArgs as i32)?;
            self.transfer(&command, &mut feature[..length + 2])?;
            let reply = i2c_hid::feature(&feature[..length + 2], id, length)
                .ok_or(Error::InvalidArgs as i32)?;
            if id == 2 && !(1..=16).contains(&reply[1]) {
                println!("touch: resume ContactMax invalid");
                return Err(Error::InvalidArgs as i32);
            }
        }
        // Linux's default for this FTS is PWR_ON, not RESET_ON_RESUME. Its HID
        // reset_resume releases contacts and applies only advertised mode features.
        // This descriptor has no mode setter; known read-only features are refreshed.
        *self.touch = Touch::default();
        println!("touch: retained POWER_ON/60ms, descriptors/features verified");
        Ok(())
    }
}

pub fn flush_pending(
    pending: &mut Option<(Handle, Vec<u8>)>,
    barrier: &mut bool,
) -> Result<(), Error> {
    if let Some((seat, bytes)) = pending.as_ref() {
        match sys::channel_write(*seat, bytes, &[]) {
            Ok(()) => {
                *pending = None;
                *barrier = false;
            }
            Err(Error::ShouldWait) => {}
            Err(error) => return Err(error),
        }
    } else {
        *barrier = false;
    }
    Ok(())
}

pub fn quarantine(session: &mut power::Session, pending: &mut Option<[u8; power::REPLY_LEN]>) {
    session.fail();
    if let Some(bytes) = pending.as_mut() {
        if let Some(failed) = power::quarantine_reply(bytes) {
            *bytes = failed;
        }
    }
}

/// At most one request per same-thread pass. Never invokes device callbacks for
/// malformed/stale/replayed messages. Reply backpressure retains the exact bytes.
pub fn service(
    channel: &mut Option<Handle>,
    pending: &mut Option<[u8; power::REPLY_LEN]>,
    session: &mut power::Session,
    io: &mut Native<'_>,
) {
    let Some(ch) = *channel else {
        return;
    };
    if pending.is_none() {
        let mut bytes = [0; 64];
        let mut handles = [Handle(0); 64];
        match sys::channel_read(ch, &mut bytes, &mut handles, 0) {
            Ok((n, count)) => {
                for &h in &handles[..count] {
                    let _ = sys::close(h);
                }
                let reply = session.handle(&bytes[..n], count, io);
                if let Some(r) = power::Reply::decode(&reply) {
                    println!(
                        "touch: power op={} sequence={} status={} state={:?}",
                        r.op, r.sequence, r.status, r.state
                    );
                }
                *pending = Some(reply);
            }
            Err(Error::TimedOut | Error::ShouldWait) => return,
            Err(Error::PeerClosed) if session.peer_closed(false) => {
                println!(
                    "touch: healthy Running power peer closed; endpoint detached, input retained"
                );
                *channel = None;
                let _ = sys::close(ch);
                return;
            }
            Err(error) => {
                println!("touch: private power channel failed {error:?}; owner quarantined");
                quarantine(session, pending);
                *channel = None;
                let _ = sys::close(ch);
                return;
            }
        }
    }
    if let Some(bytes) = pending.as_ref() {
        match sys::channel_write(ch, bytes, &[]) {
            Ok(()) => *pending = None,
            Err(Error::ShouldWait) => {}
            Err(error) => {
                println!("touch: private power reply failed {error:?}; owner quarantined");
                session.fail();
                *pending = None;
                *channel = None;
                let _ = sys::close(ch);
            }
        }
    }
}
