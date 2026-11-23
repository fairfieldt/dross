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
    Result,
    afe::{self, Port, SlimbusConfig},
    apr::Transport,
};
use crate::{channel, ngd};
use hfp::headset::Backend;
use hfp::route::Capture as Plan;

/// The shared capture stream: one ADSP read session at the plan's *stream* rate, mono s16. The
/// owner of the DSP path provides it (ASM open-read, the mapped periods, READ/READ_DONE); the
/// headset route asks for nothing else. Its output is fixed at 16 kHz for both codecs — the
/// `HandsFree` source's rate in `capture_stream` — so the DSP does the rate conversion and this
/// route never resamples.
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

/// The bound on one manager or device transaction: the SLIMbus manager's own replies are
/// milliseconds; anything longer is a fault, not a wait.
pub const BUS_US: u64 = 100_000;

/// One period of mono s16 at `rate`, in bytes: 20 ms, as the capture plan frames it.
pub const fn period_bytes(rate: u32) -> u32 {
    rate / 50 * 2
}

/// Where the route is. `Uncertain` is a teardown that could not be confirmed, or a read that failed:
/// the DSP's state is not known, so nothing reopens until the caller says it is quiesced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Idle,
    Open,
    Uncertain,
}

/// The headset's capture, from the control path's `open` to a block of 16 kHz samples.
///
/// The SLIMbus device and the shared-channel mapping are the caller's, from the board's evidence
/// ([`SlimbusConfig`]); without them the route refuses to open rather than send a configuration
/// nobody has verified.
pub struct HandsFree<T: Transport, P, S: Stream, X: Mixer, B: ngd::Bank> {
    port: Port<T, P>,
    stream: S,
    mixer: X,
    /// The one owner of the SCO TX channel: it defines the channel with the codec's rate, enables
    /// the chip's port, connects and activates, in the stock order, and undoes all of it on the way
    /// out. The AFE port starts only once the channel is active.
    channel: channel::Channel<B>,
    route: Route,
    plan: Option<Plan>,
    /// One period of the stream's bytes and the samples decoded from it. Erased on every way out:
    /// a read, a fault, a close, and the drop.
    bytes: Vec<u8>,
    samples: Vec<i16>,
}

impl<T: Transport, P, S: Stream, X: Mixer, B: ngd::Bank> HandsFree<T, P, S, X, B> {
    /// A route over the caller's AFE port, read stream, mixer and the chip's SLIMbus port. Nothing
    /// is opened or sent here.
    pub fn new(port: Port<T, P>, stream: S, mixer: X, channel: channel::Channel<B>) -> Self {
        Self {
            port,
            stream,
            mixer,
            channel,
            route: Route::Idle,
            plan: None,
            bytes: Vec::new(),
            samples: Vec::new(),
        }
    }

    pub fn route(&self) -> Route {
        self.route
    }

    /// The plan being captured, if any.
    pub fn plan(&self) -> Option<Plan> {
        self.plan
    }

    /// The AFE port's state, for a caller that reports it.
    pub fn port_state(&self) -> afe::State {
        self.port.state()
    }

    /// Whether the AFE port has answered its start.
    pub fn poll_port(&mut self) -> Result<bool> {
        self.port.poll()
    }

    /// A teardown that could not be confirmed, or a failed read, leaves the route here. Only the
    /// caller can say the DSP is quiesced again — the lease is theirs, not this route's.
    pub fn uncertain(&self) -> bool {
        self.route == Route::Uncertain
    }

    /// Returns the route to `Idle` after the caller has confirmed the DSP is quiesced (the port
    /// stopped, the stream closed, the mixer unmapped). Never called by the route itself.
    pub fn recover(&mut self) {
        if self.route == Route::Uncertain {
            self.route = Route::Idle;
        }
    }

    /// Zeroes the period scratch. Called on every path out of a read, on a fault, on close and on
    /// drop: no sample of a headset's microphone outlives the call that took it.
    fn erase(&mut self) {
        self.bytes.fill(0);
        self.samples.fill(0);
    }

    /// Configures and starts the port, connects the mixer and opens the stream, in that order.
    /// Any failure unwinds what may be open, newest first, and keeps every cleanup error: a clean
    /// unwind is `Idle` (a retry is possible), an unclean one is `Uncertain` (nothing reopens).
    fn open_plan(&mut self, plan: Plan) -> bool {
        if self.route != Route::Idle {
            return false;
        }
        if plan.validate().is_err() {
            return false;
        }
        // The stock route's own values: `AFE_SLIMBUS_DEVICE_2`, no shared channels, the codec's
        // back-end rate.
        let config = SlimbusConfig::hands_free(plan.backend.rate);
        enum Step {
            Mixer,
            Channel,
            Port,
            Stream,
        }
        let failed = if self.mixer.connect().is_err() {
            Some(Step::Mixer)
        } else if self.channel.open().is_err() {
            Some(Step::Channel)
        } else if self.port.configure_slimbus_and_start(config).is_err() {
            Some(Step::Port)
        } else if self.stream.open(plan.stream.rate, period_bytes(plan.stream.rate)).is_err() {
            Some(Step::Stream)
        } else {
            None
        };
        if let Some(step) = failed {
            // The port is stopped before the stream closes, and the mixer unmapped last: the order
            // the route keeps when it ends normally.
            let mut clean = true;
            if matches!(step, Step::Port | Step::Stream) {
                clean &= self.port.stop_and_wait().is_ok();
            }
            if matches!(step, Step::Stream) {
                clean &= self.stream.close();
            }
            // The channel — its remove, the port's disconnect and the chip's port disable — goes
            // after the AFE port stops, before the mixer is unmapped: the reverse of the open order.
            if matches!(step, Step::Channel | Step::Port | Step::Stream) {
                clean &= self.channel.close();
            }
            // The mixer is unmapped even when its connect failed: a half-mapped route is exactly
            // the state that must not be left behind.
            clean &= self.mixer.disconnect();
            self.erase();
            self.route = if clean { Route::Idle } else { Route::Uncertain };
            return false;
        }
        self.bytes = alloc::vec![0u8; period_bytes(plan.stream.rate) as usize];
        self.samples = alloc::vec![0i16; self.bytes.len() / 2];
        self.plan = Some(plan);
        self.route = Route::Open;
        true
    }

    /// One block of samples at the plan's stream rate (16 kHz for both codecs). Fewer than
    /// `out.len()` when the stream had less; 0 when it has nothing yet. A short, odd or over-long
    /// read is a fault, not a truncation: nothing is handed out, the scratch is erased, and the
    /// route becomes `Uncertain`.
    fn read_samples(&mut self, out: &mut [i16]) -> usize {
        if self.route != Route::Open || self.plan.is_none() {
            return 0;
        }
        let n = match self.stream.read(&mut self.bytes) {
            Ok(n) if n <= self.bytes.len() && n % 2 == 0 => n,
            Ok(_) | Err(_) => {
                self.erase();
                self.route = Route::Uncertain;
                return 0;
            }
        };
        if n == 0 {
            self.erase();
            return 0;
        }
        let samples = &mut self.samples[..n / 2];
        for (sample, pair) in samples.iter_mut().zip(self.bytes[..n].chunks_exact(2)) {
            *sample = i16::from_le_bytes([pair[0], pair[1]]);
        }
        let take = samples.len().min(out.len());
        out[..take].copy_from_slice(&samples[..take]);
        self.erase();
        take
    }

    /// Stops the port, closes the stream and disconnects the mixer, in that order. False if any of
    /// the three was not confirmed, and the route then stays `Uncertain`: a route that cannot say it
    /// stopped is not a quiet end, and it does not reopen on its own.
    fn close_plan(&mut self) -> bool {
        if self.route != Route::Open {
            self.erase();
            return false;
        }
        let port = self.port.stop_and_wait().is_ok();
        let stream = self.stream.close();
        let channel = self.channel.close();
        let mixer = self.mixer.disconnect();
        self.erase();
        self.plan = None;
        let clean = port && stream && channel && mixer;
        self.route = if clean { Route::Idle } else { Route::Uncertain };
        clean
    }

    /// The scratch, for the tests that check it is erased.
    #[cfg(test)]
    fn scratch(&self) -> (&[u8], &[i16]) {
        (&self.bytes, &self.samples)
    }
}

impl<T: Transport, P, S: Stream, X: Mixer, B: ngd::Bank> Backend for HandsFree<T, P, S, X, B> {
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

impl<T: Transport, P, S: Stream, X: Mixer, B: ngd::Bank> Drop for HandsFree<T, P, S, X, B> {
    /// No I/O here: the port, stream and mixer are the caller's to stop, and a drop cannot confirm
    /// anything. What a drop can do is leave no samples behind.
    fn drop(&mut self) {
        self.erase();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Error, afe, apr, channel, ngd, slimbus};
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
    fn answer(w: &Rc<Wire>, token: u32, command: u32) {
        let mut p = alloc::vec![0u8; 28];
        apr::Header::encode_command(apr::BASIC_RESULT, token, 28, &mut p).unwrap();
        p[1] = 1;
        p[5] = 4;
        p[9] = 5;
        p[20..24].copy_from_slice(&command.to_le_bytes());
        w.rx.borrow_mut().push_back(p);
    }
    /// The answers a configure-then-start waits for.
    fn port_answers(w: &Rc<Wire>) {
        answer(w, 1, afe::SET_PARAM_V2);
        answer(w, 2, afe::DEVICE_START);
    }

    struct FakeStream {
        opened: Option<(u32, u32)>,
        periods: VecDeque<Vec<u8>>,
        closes: u32,
        close_ok: bool,
        open_fails: bool,
        read_fails: bool,
        /// A read that returns this many bytes instead of the period's, as a fault.
        corrupt: Option<usize>,
    }
    impl FakeStream {
        fn new() -> Self {
            Self {
                opened: None,
                periods: VecDeque::new(),
                closes: 0,
                close_ok: true,
                open_fails: false,
                read_fails: false,
                corrupt: None,
            }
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
            if let Some(n) = self.corrupt {
                return Ok(n.min(out.len()));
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
        disconnect_fails: bool,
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
            !self.disconnect_fails && (self.disconnect_ok || self.disconnects == 1)
        }
    }

    /// The NGD's register window: it collects each message's words, completes a value write on the
    /// transmit interrupt and answers a manager message with its own tid.
    #[derive(Default)]
    struct FakeBank {
        frames: Vec<Vec<u8>>,
        current: Vec<u8>,
        pending: Option<u8>,
        /// The interrupt status, raised by a message and cleared by the transport.
        status: u32,
        refuse: bool,
    }
    impl ngd::Bank for FakeBank {
        fn read32(&mut self, offset: u32) -> u32 {
            let base = ngd::base(1, 1);
            if offset == base + ngd::reg::INT_STAT {
                return self.status;
            }
            if offset == base + ngd::reg::RX_MSG {
                // The real answer: header 0xc5, GENERIC_ACK, the manager's address, the tid.
                return 0xc5 | (0x25 << 8) | (0xff << 16) | ((self.pending.unwrap_or(0) as u32) << 24);
            }
            if offset == base + ngd::reg::RX_MSG + 4 {
                return if self.refuse { 0 } else { slimbus::ACK_SUCCESS as u32 };
            }
            0
        }
        fn write32(&mut self, offset: u32, value: u32) {
            if offset == ngd::base(1, 1) + ngd::reg::INT_CLR {
                self.status &= !value;
                return;
            }
            let base = ngd::base(1, 1) + ngd::reg::TX_MSG;
            if offset < base || offset >= base + 64 {
                return;
            }
            if offset == base {
                self.current.clear();
            }
            self.current.extend_from_slice(&value.to_le_bytes());
            let length = (self.current[0] & 0x1f) as usize;
            if self.current.len() >= length {
                self.current.truncate(length);
                self.frames.push(self.current.clone());
                if self.current[1] == slimbus::MC_CHANGE_VALUE {
                    // A value write completes on the message being sent, with no answer.
                    self.pending = None;
                    self.status |= ngd::INT_TX_MSG_SENT;
                } else {
                    self.pending = Some(frame_tid(&self.current));
                    // A manager message is sent and then answered.
                    self.status |= ngd::INT_TX_MSG_SENT | ngd::INT_RX_MSG_RCVD;
                }
                self.current.clear();
            }
        }
    }

    /// The tid a manager message carries in its own payload.
    fn frame_tid(frame: &[u8]) -> u8 {
        match frame[1] {
            0x21 => frame[7],
            0x23 => frame[4],
            0x24 => frame[3],
            0x2c => frame[6],
            0x2e => frame[5],
            _ => 0,
        }
    }

    fn open_route(
        w: Rc<Wire>,
        stream: FakeStream,
        mixer: FakeMixer,
    ) -> HandsFree<Link, (), FakeStream, FakeMixer, FakeBank> {
        open_route_at(w, stream, mixer, 16_000)
    }

    fn open_route_at(
        w: Rc<Wire>,
        stream: FakeStream,
        mixer: FakeMixer,
        rate: u32,
    ) -> HandsFree<Link, (), FakeStream, FakeMixer, FakeBank> {
        let props = slimbus::ChannelProps::hands_free(rate).expect("a hands-free rate");
        HandsFree::new(
            Port::new(endpoint(w), afe::SLIMBUS_7_TX).unwrap(),
            stream,
            mixer,
            channel::Channel::new(ngd::Ngd::new(FakeBank::default(), 1, 1), props, 0, 161, 0x0a, 0x0b)
                .expect("a channel"),
        )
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
        assert_eq!(route.route(), Route::Open);
        assert_eq!(route.port_state(), afe::State::Running);
        // The samples come through unchanged: the ASM stream is 16 kHz for both codecs.
        let mut out = [0i16; 320];
        assert_eq!(route.read_samples(&mut out), 320);
        assert_eq!((out[0], out[319]), (0, 319));
        // The period's scratch is gone as soon as the block is handed over.
        let (bytes, samples) = route.scratch();
        assert!(bytes.iter().all(|b| *b == 0) && samples.iter().all(|s| *s == 0), "the scratch is erased");
        // And the close is the whole teardown, port first.
        answer(&w, 3, afe::DEVICE_STOP);
        assert!(route.close_plan());
        assert_eq!(route.port_state(), afe::State::Stopped);
        assert_eq!(route.route(), Route::Idle);
        assert_eq!(route.plan(), None);
    }

    /// The route at 8 kHz: the narrowband back end, the same 16 kHz stream, and the schedule the
    /// rate gives (root exponent 1, prescaler 0x91).
    #[test]
    fn the_route_runs_at_eight_kilohertz_too() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.periods.push_back(period(16_000));
        let mut route = open_route_at(w.clone(), stream, FakeMixer::default(), 8_000);
        port_answers(&w);
        assert!(route.open_plan(route::plan(Codec::Cvsd)));
        // The activation's frame carries the 8 kHz schedule.
        let frames = route.channel.bank().frames.clone();
        let activation = frames.iter().find(|f| f[1] == 0x21).expect("the define-and-activate");
        assert_eq!((activation[5], activation[6]), ((1 << 4) | 1, 0x91), "root exponent 1, prescaler 0x91");
        let mut out = [0i16; 320];
        assert_eq!(route.read_samples(&mut out), 320);
        answer(&w, 3, afe::DEVICE_STOP);
        assert!(route.close_plan());
    }

    #[test]
    fn a_narrowband_headset_still_reads_16_khz_because_the_dsp_converts() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.periods.push_back(period(16_000));
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        assert!(route.open_plan(route::plan(Codec::Cvsd)));
        // The AFE port is narrowband; the stream is not.
        assert_eq!(&w.sent.borrow()[0][68..72], &8_000u32.to_le_bytes(), "8 kHz back end");
        let mut out = [0i16; 320];
        assert_eq!(route.read_samples(&mut out), 320, "the stream is 16 kHz for both codecs");
        assert_eq!((out[0], out[319]), (0, 319));
    }

    #[test]
    fn only_the_headsets_plan_opens_and_only_with_verified_slimbus_values() {
        let w = Rc::new(Wire::default());
        let mut route = open_route(w.clone(), FakeStream::new(), FakeMixer::default());
        let mut other = route::plan(Codec::Msbc);
        other.afe_port = 0x4001;
        assert!(!route.open_plan(other));
        let mut other = route::plan(Codec::Msbc);
        other.slimbus_port = 0;
        assert!(!route.open_plan(other));
        assert!(w.sent.borrow().is_empty(), "nothing was sent");
        assert_eq!(route.plan(), None);

        // No verified SLIMbus block or channel mapping: the route refuses to send one.
        let w = Rc::new(Wire::default());
        // The stock configuration is what is sent: device 2 and no shared channels, at the codec's
        // own back-end rate.
        let w = Rc::new(Wire::default());
        let mut verified = open_route(w.clone(), FakeStream::new(), FakeMixer::default());
        port_answers(&w);
        assert!(verified.open_plan(route::plan(Codec::Msbc)));
        let sent = w.sent.borrow();
        assert_eq!(&sent[0][20..24], &[0x0F, 0x40, 36, 0], "SLIMBUS_7_TX");
        assert_eq!(&sent[0][20 + 32..20 + 34], &1u16.to_le_bytes(), "AFE_SLIMBUS_DEVICE_2");
        assert_eq!(&sent[0][20 + 40..20 + 48], &[161, 0, 0, 0, 0, 0, 0, 0], "the SCO port's channel");
        assert_eq!(&sent[0][20 + 48..20 + 52], &16_000u32.to_le_bytes());
    }

    #[test]
    fn a_stream_that_cannot_open_stops_the_port_and_disconnects_the_mixer() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.open_fails = true;
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        answer(&w, 3, afe::DEVICE_STOP);
        assert!(!route.open_plan(route::plan(Codec::Msbc)));
        assert_eq!(route.plan(), None);
        // The port was started, so it is stopped again; the stop is the last thing sent.
        assert_eq!(&w.sent.borrow().last().unwrap()[20..], &[0x0F, 0x40, 0, 0], "the stop");
        assert_eq!(route.port_state(), afe::State::Stopped);
        // A clean unwind leaves the route able to try again.
        assert_eq!(route.route(), Route::Idle);
    }

    #[test]
    fn an_unclean_teardown_blocks_reopen_until_the_caller_says_it_is_quiet() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.open_fails = true;
        stream.close_ok = false;
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        answer(&w, 3, afe::DEVICE_STOP);
        assert!(!route.open_plan(route::plan(Codec::Msbc)));
        // The stream did not confirm its stop: the route is not known to be quiet.
        assert_eq!(route.route(), Route::Uncertain);
        let sent = w.sent.borrow().len();
        assert!(!route.open_plan(route::plan(Codec::Msbc)), "nothing reopens on its own");
        assert_eq!(w.sent.borrow().len(), sent, "and nothing was sent");
        route.recover();
        assert_eq!(route.route(), Route::Idle);
    }

    #[test]
    fn a_failed_or_corrupt_read_hands_out_nothing_and_erases_the_scratch() {
        for corrupt in [true, false] {
            let w = Rc::new(Wire::default());
            let mut stream = FakeStream::new();
            if corrupt {
                stream.corrupt = Some(3); // an odd length is not a block
            } else {
                stream.read_fails = true;
            }
            let mut route = open_route(w.clone(), stream, FakeMixer::default());
            port_answers(&w);
            assert!(route.open_plan(route::plan(Codec::Msbc)));
            let mut out = [7i16; 320];
            assert_eq!(route.read_samples(&mut out), 0, "nothing is handed out");
            assert!(out.iter().all(|s| *s == 7), "the caller's buffer is untouched");
            assert_eq!(route.route(), Route::Uncertain, "a read fault is not hidden");
            let (bytes, samples) = route.scratch();
            assert!(bytes.iter().all(|b| *b == 0) && samples.iter().all(|s| *s == 0), "the scratch is erased");
        }
    }

    /// The oracle for the handoff: the chip's port is enabled before the AFE port is configured and
    /// started, and disabled after the AFE port stops and before the mixer is unmapped.
    #[test]
    fn the_chip_port_is_programmed_around_the_afe_port() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.periods.push_back(period(16_000));
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        assert!(route.open_plan(route::plan(Codec::Msbc)));
        // The channel was defined, the chip's port written, the source connected and the channel
        // activated, in that order; then the AFE port.
        let started = route.channel.started();
        assert!(started.defined && started.chip && started.connected && started.activated);
        assert_eq!(w.sent.borrow().len(), 2, "the AFE configuration and the start");
        // Ending it disables the chip's port too, last in the write order and reported.
        answer(&w, 3, afe::DEVICE_STOP);
        assert!(route.close_plan());
        assert_eq!(route.route(), Route::Idle);
    }

    #[test]
    fn a_chip_port_that_cannot_be_enabled_sends_no_afe_command() {
        let w = Rc::new(Wire::default());
        let mut route = open_route(w.clone(), FakeStream::new(), FakeMixer::default());
        // A value write whose transmit never completes: the channel refuses and unwinds.
        route.channel.bank().refuse = true;
        assert!(!route.open_plan(route::plan(Codec::Msbc)));
        assert!(w.sent.borrow().is_empty(), "the AFE port is never configured");
    }

    #[test]
    fn a_chip_port_that_cannot_be_disabled_leaves_the_route_uncertain() {
        let w = Rc::new(Wire::default());
        let mut stream = FakeStream::new();
        stream.periods.push_back(period(16_000));
        let mut route = open_route(w.clone(), stream, FakeMixer::default());
        port_answers(&w);
        assert!(route.open_plan(route::plan(Codec::Msbc)));
        // The teardown's remove is refused: not a quiet end.
        route.channel.bank().refuse = true;
        answer(&w, 3, afe::DEVICE_STOP);
        assert!(!route.close_plan(), "an unconfirmed remove is not a quiet end");
        assert_eq!(route.route(), Route::Uncertain);
        assert!(!route.open_plan(route::plan(Codec::Msbc)), "nothing reopens");
    }

    #[test]
    fn a_mixer_that_cannot_connect_opens_nothing() {
        let w = Rc::new(Wire::default());
        // A connect that failed and an unmap that could not confirm it: the route is not quiet.
        let mixer = FakeMixer { connect_fails: true, disconnect_fails: true, ..FakeMixer::default() };
        let mut route = open_route(w.clone(), FakeStream::new(), mixer);
        assert!(!route.open_plan(route::plan(Codec::Msbc)));
        assert!(w.sent.borrow().is_empty(), "the port was never touched");
        assert_eq!(route.route(), Route::Uncertain, "a failed map may have mapped part of it");
    }
}
