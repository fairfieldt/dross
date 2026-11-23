// SPDX-License-Identifier: GPL-2.0-only
//! The headset's own capture source: the AFE `SLIMBUS_7_TX` port, the codec's back-end rate, and
//! the handoff from the HFP control path's `Backend` to the shared read stream.
//!
//! This is the source-specific half of the route in plan `bluetooth-headset-mic.md` §4: the
//! Bluetooth chip decodes the eSCO link and drives the second SLIMbus controller as `bt_sco_tx`;
//! the ADSP's AFE port for that is `SLIMBUS_7_TX` (`0x400F`), configured here as mono s16 at the
//! codec's own rate — 8 kHz for CVSD, 16 kHz for mSBC — and connected to `MultiMedia1` by the mixer
//! path's `MultiMedia1 Mixer SLIM_7_TX`.
//!
//! The read stream itself is the shared capture work's: this module names only what it needs from
//! it, [`Stream`] (open, read a period, close) and [`Mixer`] (the ADM/mixer connect for this one
//! port), so the built-in microphone's path and this one share one stream owner and one lease.
//!
//! Rules kept here:
//! - Only the headset's plan is opened. A plan for any other AFE port, SLIMbus port or rate is
//!   refused: there is no fallback to the built-in microphone, and no substitution of one route for
//!   the other.
//! - The port is configured and started before the stream opens, and stopped before the stream
//!   closes: no reader is ever left on a port that still fills, and no port runs with no reader.
//! - A start or an open that fails closes what was opened, in that order, and reports failure; the
//!   caller's window then ends without audio.
//! - The stream runs at the plan's back-end rate; the voice path wants 16 kHz, so a narrowband back
//!   end is doubled here ([`hfp::pcm::double_rate`]) rather than asked of the DSP.
//!
//! Nothing in this module maps memory, enables a clock, boots the ADSP or touches a radio. It
//! composes payloads and hands them to the APR transport the caller already owns.

use alloc::vec::Vec;

use crate::{
    Error, Result,
    afe::{self, Port, SlimbusConfig},
    apr::{Endpoint, Transport},
};
use hfp::headset::Backend;
use hfp::route::Capture as Plan;

/// The shared capture stream: one ADSP read session at the plan's back-end rate, mono s16. The
/// owner of the DSP path provides it (ASM open-read, the mapped periods, READ/READ_DONE); the
/// headset route asks for nothing else.
pub trait Stream {
    /// Opens the read session at `rate`, one period of `period_bytes`.
    fn open(&mut self, rate: u32, period_bytes: u32) -> Result<()>;
    /// Fills up to `out.len()` bytes of one period. `Ok(0)` means nothing has arrived yet.
    fn read(&mut self, out: &mut [u8]) -> Result<usize>;
    /// Stops and closes the session. False if the DSP did not confirm the stop.
    fn close(&mut self) -> bool;
}

/// The mixer/ADM side: `MultiMedia1 Mixer SLIM_7_TX` connected to the AFE port for a live record.
pub trait Mixer {
    fn connect(&mut self) -> Result<()>;
    fn disconnect(&mut self) -> bool;
}

/// One period of mono s16 at `rate`, in bytes: 20 ms, as the capture plan frames it.
pub const fn period_bytes(rate: u32) -> u32 {
    rate / 50 * 2
}

/// The headset's capture, from the control path's `open` to a block of 16 kHz samples.
pub struct HandsFree<T: Transport, P, S: Stream, M: Mixer> {
    port: Port<T, P>,
    stream: S,
    mixer: M,
    plan: Option<Plan>,
    /// One period of the stream's bytes, and the samples decoded from them.
    bytes: Vec<u8>,
    samples: Vec<i16>,
    doubled: Vec<i16>,
}

impl<T: Transport, P, S: Stream, M: Mixer> HandsFree<T, P, S, M> {
    /// A route over the caller's port, stream and mixer. Nothing is opened or sent here.
    pub fn new(port: Port<T, P>, stream: S, mixer: M) -> Self {
        Self { port, stream, mixer, plan: None, bytes: Vec::new(), samples: Vec::new(), doubled: Vec::new() }
    }

    /// The plan being captured, if any.
    pub fn plan(&self) -> Option<Plan> {
        self.plan
    }

    /// Whether the AFE port has answered its start. The owner's loop polls this while it waits; a
    /// read before the answer is a read of a port that is not running yet, and returns nothing.
    pub fn poll_port(&mut self) -> Result<bool> {
        self.port.poll()
    }

    /// The port's state, for a caller that reports it.
    pub fn port_state(&self) -> afe::State {
        self.port.state()
    }

    /// Configures and starts the port, connects the mixer and opens the stream, in that order.
    fn open_plan(&mut self, plan: Plan) -> bool {
        // Exactly the headset's route: another AFE port, SLIMbus port or rate is not this source.
        if plan.validate().is_err() {
            return false;
        }
        if self.mixer.connect().is_err() {
            return false;
        }
        if self.port.configure_slimbus_and_start(SlimbusConfig::hands_free(plan.backend.rate)).is_err() {
            let _ = self.mixer.disconnect();
            return false;
        }
        let period = period_bytes(plan.backend.rate);
        if self.stream.open(plan.backend.rate, period).is_err() {
            // The port was started: stop it before giving up, so nothing fills a port no one reads.
            let _ = self.port.stop_and_wait();
            let _ = self.mixer.disconnect();
            return false;
        }
        self.bytes = alloc::vec![0u8; period as usize];
        self.samples = alloc::vec![0i16; period as usize / 2];
        self.doubled = Vec::with_capacity(self.samples.len() * 2);
        self.plan = Some(plan);
        true
    }

    /// One block of samples at the plan's stream rate (16 kHz for the voice path). Fewer than
    /// `out.len()` when the stream had less; 0 when it has nothing yet.
    fn read_samples(&mut self, out: &mut [i16]) -> usize {
        let Some(plan) = self.plan else { return 0 };
        let Ok(n) = self.stream.read(&mut self.bytes) else { return 0 };
        let n = n.min(self.bytes.len()) & !1;
        if n == 0 {
            return 0;
        }
        let samples = &mut self.samples[..n / 2];
        for (sample, pair) in samples.iter_mut().zip(self.bytes[..n].chunks_exact(2)) {
            *sample = i16::from_le_bytes([pair[0], pair[1]]);
        }
        if !plan.needs_rate_conversion() {
            let take = samples.len().min(out.len());
            out[..take].copy_from_slice(&samples[..take]);
            return take;
        }
        // A narrowband back end: doubled here, because the plan says the DSP is not asked to.
        if hfp::pcm::double_rate(samples, &mut self.doubled).is_err() {
            return 0;
        }
        let take = self.doubled.len().min(out.len());
        out[..take].copy_from_slice(&self.doubled[..take]);
        take
    }

    /// Stops the port, closes the stream and disconnects the mixer, in that order. False if any of
    /// the three was not confirmed: a route that cannot say it stopped is not a quiet end.
    fn close_plan(&mut self) -> bool {
        if self.plan.take().is_none() {
            return false;
        }
        let port = self.port.stop_and_wait().is_ok();
        let stream = self.stream.close();
        let mixer = self.mixer.disconnect();
        port && stream && mixer
    }
}

impl<T: Transport, P, S: Stream, M: Mixer> Backend for HandsFree<T, P, S, M> {
    fn open(&mut self, plan: Plan) -> bool {
        self.open_plan(plan)
    }

    fn read(&mut self, out: &mut [i16]) -> usize {
        self.read_samples(out)
    }

    fn close(&mut self) -> bool {
        self.close_plan()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apr;
    use hfp::features::Codec;
    use hfp::route;
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        rc::Rc,
    };

    #[derive(Default)]
    struct Wire {
        now: Cell<u64>,
        sent: RefCell<Vec<Vec<u8>>>,
        rx: RefCell<VecDeque<Vec<u8>>>,
    }
    #[derive(Clone)]
    struct Link(Rc<Wire>);
    impl Transport for Link {
        fn now_us(&self) -> u64 {
            self.0.now.get()
        }
        fn send(&mut self, p: &[u8], _: u64) -> Result<()> {
            self.0.sent.borrow_mut().push(p.to_vec());
            Ok(())
        }
        fn receive(&mut self, p: &mut [u8], _: u64) -> Result<Option<usize>> {
            match self.0.rx.borrow_mut().pop_front() {
                None => {
                    // A transport that waits: time moves while nothing arrives, so the endpoint's
                    // deadline can expire instead of spinning forever.
                    self.0.now.set(self.0.now.get() + 1_000);
                    Ok(None)
                }
                Some(x) => {
                    p[..x.len()].copy_from_slice(&x);
                    Ok(Some(x.len()))
                }
            }
        }
    }
    fn endpoint(w: Rc<Wire>) -> apr::Endpoint<Link, ()> {
        unsafe { apr::Endpoint::from_qualified_channel(Link(w), ()) }
    }

    struct FakeStream {
        opened: Option<(u32, u32)>,
        periods: VecDeque<Vec<u8>>,
        closes: u32,
        close_ok: bool,
        open_fails: bool,
        read_fails: bool,
    }
    impl FakeStream {
        fn new() -> Self {
            Self { opened: None, periods: VecDeque::new(), closes: 0, close_ok: true, open_fails: false, read_fails: false }
        }
    }
    impl Stream for FakeStream {
        fn open(&mut self, rate: u32, period: u32) -> Result<()> {
            if self.open_fails {
                return Err(Error::Unsupported);
            }
            self.opened = Some((rate, period));
            Ok(())
        }
        fn read(&mut self, out: &mut [u8]) -> Result<usize> {
            if self.read_fails {
                return Err(Error::Timeout);
            }
            let Some(period) = self.periods.pop_front() else { return Ok(0) };
            let n = period.len().min(out.len());
            out[..n].copy_from_slice(&period[..n]);
            Ok(n)
        }
        fn close(&mut self) -> bool {
            self.closes += 1;
            self.close_ok
        }
    }

    #[derive(Default)]
    struct FakeMixer {
        connects: u32,
        disconnects: u32,
        connect_fails: bool,
        disconnect_ok: bool,
    }
    impl Mixer for FakeMixer {
        fn connect(&mut self) -> Result<()> {
            if self.connect_fails {
                return Err(Error::Unsupported);
            }
            self.connects += 1;
            Ok(())
        }
        fn disconnect(&mut self) -> bool {
            self.disconnects += 1;
            self.disconnect_ok || self.disconnects == 1
        }
    }

    fn open_route(
        w: Rc<Wire>,
        stream: FakeStream,
        mixer: FakeMixer,
    ) -> HandsFree<Link, (), FakeStream, FakeMixer> {
        HandsFree::new(Port::new(endpoint(w), afe::SLIMBUS_7_TX).unwrap(), stream, mixer)
    }

    /// The answers a configure-then-start waits for, in order.
    fn port_answers(w: &Rc<Wire>) {
        let mut rx = w.rx.borrow_mut();
        for (token, command) in [(1u32, afe::SET_PARAM_V2), (2, afe::DEVICE_START)] {
            let mut p = alloc::vec![0u8; 28];
            apr::Header::encode_command(apr::BASIC_RESULT, token, 28, &mut p).unwrap();
            p[1] = 1;
            p[5] = 4;
            p[9] = 5;
            p[20..24].copy_from_slice(&command.to_le_bytes());
            p[24..28].copy_from_slice(&0u32.to_le_bytes());
            rx.push_back(p);
        }
    }

    /// The answer a stop waits for.
    fn stop_answer(w: &Rc<Wire>, token: u32) {
        let mut p = alloc::vec![0u8; 28];
        apr::Header::encode_command(apr::BASIC_RESULT, token, 28, &mut p).unwrap();
        p[1] = 1;
        p[5] = 4;
        p[9] = 5;
        p[20..24].copy_from_slice(&afe::DEVICE_STOP.to_le_bytes());
        w.rx.borrow_mut().push_back(p);
    }

    fn period(rate: u32) -> Vec<u8> {
        (0..period_bytes(rate) / 2).flat_map(|i| (i as i16).to_le_bytes()).collect()
    }

    #[test]
    fn a_wideband_headset_captures_16_khz_through_the_slimbus_port() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.periods.push_back(period(16_000));
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        assert!(route.open_plan(route::plan(Codec::Msbc)));
        // The port was configured at the codec's rate, started, and the stream opened after it.
        {
            let sent = w.sent.borrow();
            assert_eq!(&sent[0][20..24], &[0x0F, 0x40, 36, 0], "SLIMBUS_7_TX, a SLIMbus configuration");
            assert_eq!(&sent[0][68..72], &16_000u32.to_le_bytes(), "16 kHz back end");
            assert_eq!(&sent[1][20..], &[0x0F, 0x40, 0, 0], "the device start");
        }
        assert_eq!(route.plan().unwrap().stream.rate, 16_000);
        assert_eq!(route.port_state(), afe::State::Running);
        // The samples come through unchanged: the two ends agree.
        let mut out = [0i16; 320];
        assert_eq!(route.read_samples(&mut out), 320);
        assert_eq!((out[0], out[319]), (0, 319));
        // And the close is the whole teardown, port first.
        stop_answer(&w, 3);
        assert!(route.close_plan());
        assert_eq!(route.port_state(), afe::State::Stopped);
        assert_eq!(route.plan(), None);
    }

    #[test]
    fn a_narrowband_back_end_is_doubled_here_not_by_the_dsp() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.periods.push_back(period(8_000));
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        assert!(route.open_plan(route::plan(Codec::Cvsd)));
        assert_eq!(&w.sent.borrow()[0][68..72], &8_000u32.to_le_bytes(), "8 kHz back end");
        let mut out = [0i16; 640];
        // One 20 ms period at 8 kHz is 160 samples; doubled, 320.
        assert_eq!(route.read_samples(&mut out), 320, "8 kHz doubled to 16 kHz");
        assert_eq!((out[0], out[1]), (0, 0));
    }

    #[test]
    fn only_the_headsets_plan_opens() {
        let w = Rc::new(Wire::default());
        let mut route = open_route(w.clone(), FakeStream::new(), FakeMixer::default());
        // The built-in microphone's port is not this source, and nothing is substituted for it.
        let mut other = route::plan(Codec::Msbc);
        other.afe_port = 0x4001;
        assert!(!route.open_plan(other));
        let mut other = route::plan(Codec::Msbc);
        other.slimbus_port = 0;
        assert!(!route.open_plan(other));
        assert!(w.sent.borrow().is_empty(), "nothing was sent");
        assert_eq!(route.plan(), None);
        assert_eq!(route.read_samples(&mut [0i16; 16]), 0);
        assert!(!route.close_plan(), "nothing to close");
    }

    #[test]
    fn a_stream_that_cannot_open_stops_the_port_and_disconnects_the_mixer() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.open_fails = true;
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        stop_answer(&w, 3);
        assert!(!route.open_plan(route::plan(Codec::Msbc)));
        assert_eq!(route.plan(), None);
        // The port was started, so it is stopped again; the stop is the last thing sent.
        assert_eq!(&w.sent.borrow().last().unwrap()[20..], &[0x0F, 0x40, 0, 0], "the stop");
        assert_eq!(route.port_state(), afe::State::Stopped);
    }

    #[test]
    fn a_close_that_is_not_confirmed_is_not_a_quiet_end() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.close_ok = false;
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        assert!(route.open_plan(route::plan(Codec::Msbc)));
        // The stop's own answer, so the close waits for it rather than timing out.
        {
            let mut rx = w.rx.borrow_mut();
            let mut p = alloc::vec![0u8; 28];
            apr::Header::encode_command(apr::BASIC_RESULT, 3, 28, &mut p).unwrap();
            p[1] = 1;
            p[5] = 4;
            p[9] = 5;
            p[20..24].copy_from_slice(&afe::DEVICE_STOP.to_le_bytes());
            rx.push_back(p);
        }
        assert!(!route.close_plan(), "the stream did not confirm its stop");
        assert_eq!(route.plan(), None);
        // A stream that fails a read is "nothing yet", not a poisoned route.
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.read_fails = true;
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        assert!(route.open_plan(route::plan(Codec::Msbc)));
        {
            let mut rx = w.rx.borrow_mut();
            let mut p = alloc::vec![0u8; 28];
            apr::Header::encode_command(apr::BASIC_RESULT, 3, 28, &mut p).unwrap();
            p[1] = 1;
            p[5] = 4;
            p[9] = 5;
            p[20..24].copy_from_slice(&afe::DEVICE_STOP.to_le_bytes());
            rx.push_back(p);
        }
        assert_eq!(route.read_samples(&mut [0i16; 8]), 0);
        assert!(route.close_plan());
    }

    #[test]
    fn a_mixer_that_cannot_connect_opens_nothing() {
        let w = Rc::new(Wire::default());
        let mixer = FakeMixer { connect_fails: true, ..FakeMixer::default() };
        let mut route = open_route(w.clone(), FakeStream::new(), mixer);
        assert!(!route.open_plan(route::plan(Codec::Msbc)));
        assert!(w.sent.borrow().is_empty(), "the port was never touched");
    }
}
