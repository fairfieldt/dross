// SPDX-License-Identifier: GPL-2.0-only
//! The SLIMbus manager's side of the headset capture: the channel the Bluetooth chip's SCO TX port
//! is connected to, defined, activated, reconfigured and stopped by exactly one owner.
//!
//! The stock driver's sequence, from `drivers/bluetooth/btfm_slim.c` (OnePlus
//! `android_kernel_oneplus_sdm845` commit `1f584f0fefc7a67853f95b00880847a0d4302d1c`, vendored under
//! `reference/`):
//!
//! ```text
//! btfm_slim_dai_set_channel_map   slim_query_ch(slim_pgd, ch, &ch_hdl)       (btfm_slim_codec.c:222-260)
//! btfm_slim_enable_ch             slim_connect_src(slim_pgd, port_hdl, ch_hdl)   (btfm_slim.c:180-200)
//!                                 slim_control_ch(slim_pgd, ch_hdl, SLIM_CH_ACTIVATE, true)  (:208-215)
//!                                 on failure: slim_control_ch(..., SLIM_CH_REMOVE, true)     (:220-226)
//! btfm_slim_disable_ch            slim_control_ch(slim_pgd, ch_hdl, SLIM_CH_REMOVE, true)     (:250-258)
//! ```
//!
//! The channel number is the machine driver's, not this module's: `msm_wcn_init` sets
//! `tx_ch[] = {159, 160, 161}` and the codec driver assigns them to its port table in order, so the
//! SCO TX port (third entry) is channel 161 (`tests/oracle.rs` reads that out of the sources).
//!
//! One owner, one channel: [`Owner`] holds the channel from the query until the remove, refuses a
//! second open, and gives it back only after the remove has been confirmed. The bus is the SLIMbus
//! driver's; this module says which calls to make, in which order, and what a half-done sequence
//! leaves behind.

use crate::{Error, Result};

/// The channel the SCO TX port is connected to, from the stock sources: `msm_wcn_init`'s third TX
/// slot, assigned in port-table order to `SCO_Tx` (see `tests/oracle.rs`).
pub const SCO_TX_CHANNEL: u8 = 161;

/// A step of the channel's life, in the order the stock driver makes them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    /// `slim_query_ch`: define or find the channel and its handle.
    Query,
    /// `slim_connect_src`: connect the port to the channel.
    Connect,
    /// `slim_control_ch(.., SLIM_CH_ACTIVATE, ..)`.
    Activate,
    /// `slim_control_ch(.., SLIM_CH_RECONFIG, ..)` after a rate change.
    Reconfigure,
    /// `slim_control_ch(.., SLIM_CH_REMOVE, ..)`.
    Remove,
    /// `slim_disconnect_ports`: the port is let go.
    Disconnect,
}

/// Opening the channel: query, connect, activate — the stock `enable_ch` order.
pub const SEQUENCE_OPEN: [Step; 3] = [Step::Query, Step::Connect, Step::Activate];
/// Closing it: remove the channel; the port is disconnected separately when the bus needs it.
pub const SEQUENCE_CLOSE: [Step; 1] = [Step::Remove];

/// The SLIMbus manager the driver provides: one call per step, each acknowledged.
pub trait Bus {
    /// `slim_query_ch`: the channel's handle, allocated or found.
    fn query_channel(&mut self, channel: u8) -> Result<u32>;
    /// `slim_connect_src`: the port's handle to the channel's.
    fn connect_src(&mut self, port: u32, channel: u32) -> Result<()>;
    /// `slim_control_ch`.
    fn control(&mut self, channel: u32, step: Step) -> Result<()>;
    /// `slim_disconnect_ports`.
    fn disconnect_ports(&mut self, port: u32) -> Result<()>;
}

/// Where the owner is with its one channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// Nothing allocated.
    Idle,
    /// The channel was queried and connected, and is active.
    Active,
    /// A step failed part-way: the bus may hold the channel still, so nothing reopens.
    Uncertain,
}

/// The one owner of the SCO TX channel.
pub struct Owner<B: Bus> {
    bus: B,
    port: u32,
    state: State,
    channel: Option<u32>,
}

impl<B: Bus> Owner<B> {
    /// An owner for the port's handle, with nothing allocated yet.
    pub fn new(bus: B, port: u32) -> Self {
        Self { bus, port, state: State::Idle, channel: None }
    }

    /// The bus underneath, for a caller that reports what it did (and for the tests).
    pub fn bus(&self) -> &B {
        &self.bus
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn channel(&self) -> Option<u32> {
        self.channel
    }

    /// Defines and connects the SCO TX channel and activates it, in the stock order. A failure
    /// undoes what was done — remove the channel if it was queried — and leaves the owner
    /// `Uncertain` if that undo could not be confirmed.
    pub fn open(&mut self) -> Result<u32> {
        if self.state != State::Idle {
            return Err(Error::Busy);
        }
        let channel = match self.bus.query_channel(SCO_TX_CHANNEL) {
            Ok(handle) => handle,
            Err(e) => return Err(e),
        };
        self.channel = Some(channel);
        if let Err(e) = self.bus.connect_src(self.port, channel) {
            return Err(self.unwind(e));
        }
        if let Err(e) = self.bus.control(channel, Step::Activate) {
            return Err(self.unwind(e));
        }
        self.state = State::Active;
        Ok(channel)
    }

    /// Reconfigures the active channel, after the codec's rate changed.
    pub fn reconfigure(&mut self) -> Result<()> {
        match (self.state, self.channel) {
            (State::Active, Some(channel)) => self.bus.control(channel, Step::Reconfigure),
            _ => Err(Error::Invalid),
        }
    }

    /// Removes the channel and lets the port go. The owner returns to `Idle` only when both are
    /// confirmed; otherwise it stays `Uncertain` and refuses to reopen.
    pub fn close(&mut self) -> bool {
        let Some(channel) = self.channel else { return false };
        let removed = self.bus.control(channel, Step::Remove).is_ok();
        let disconnected = self.bus.disconnect_ports(self.port).is_ok();
        self.channel = None;
        if removed && disconnected {
            self.state = State::Idle;
            true
        } else {
            self.state = State::Uncertain;
            false
        }
    }

    /// Returns the owner to `Idle` after the caller has confirmed the bus is quiet.
    pub fn recover(&mut self) {
        if self.state == State::Uncertain {
            self.state = State::Idle;
            self.channel = None;
        }
    }

    /// Removes what was allocated and reports the original error; the owner is `Uncertain` if the
    /// removal could not be confirmed.
    fn unwind(&mut self, error: Error) -> Error {
        let clean = match self.channel {
            Some(channel) => self.bus.control(channel, Step::Remove).is_ok(),
            None => true,
        };
        self.channel = None;
        self.state = if clean { State::Idle } else { State::Uncertain };
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[derive(Default)]
    struct Fake {
        calls: Vec<(Step, u32)>,
        queries: Vec<u8>,
        fails: Vec<Step>,
        query_fails: bool,
    }
    impl Fake {
        fn step(&self, step: Step) -> Result<()> {
            if self.fails.contains(&step) { Err(Error::Timeout) } else { Ok(()) }
        }
    }
    impl Bus for Fake {
        fn query_channel(&mut self, channel: u8) -> Result<u32> {
            if self.query_fails {
                return Err(Error::Unsupported);
            }
            self.queries.push(channel);
            self.calls.push((Step::Query, channel as u32));
            Ok(0x40)
        }
        fn connect_src(&mut self, port: u32, channel: u32) -> Result<()> {
            self.step(Step::Connect)?;
            self.calls.push((Step::Connect, port ^ channel));
            Ok(())
        }
        fn control(&mut self, channel: u32, step: Step) -> Result<()> {
            self.step(step)?;
            self.calls.push((step, channel));
            Ok(())
        }
        fn disconnect_ports(&mut self, port: u32) -> Result<()> {
            self.step(Step::Disconnect)?;
            self.calls.push((Step::Disconnect, port));
            Ok(())
        }
    }

    #[test]
    fn the_channel_is_161_and_the_order_is_the_stock_one() {
        let mut owner = Owner::new(Fake::default(), 7);
        assert_eq!(owner.open(), Ok(0x40));
        let fake = &owner.bus;
        assert_eq!(fake.queries, [SCO_TX_CHANNEL]);
        assert_eq!(SCO_TX_CHANNEL, 161);
        let steps: Vec<Step> = fake.calls.iter().map(|(step, _)| *step).collect();
        assert_eq!(steps, [Step::Query, Step::Connect, Step::Activate]);
        assert_eq!(owner.state(), State::Active);
        // A second open is refused while this one holds the channel.
        assert_eq!(owner.open(), Err(Error::Busy));
        assert!(owner.close());
        assert_eq!(owner.state(), State::Idle);
        assert_eq!(owner.bus.calls.last().map(|(step, _)| *step), Some(Step::Disconnect));
    }

    #[test]
    fn a_failed_step_removes_the_channel_and_a_failed_remove_leaves_it_uncertain() {
        for step in [Step::Connect, Step::Activate] {
            let fake = Fake { fails: alloc::vec![step], ..Fake::default() };
            let mut owner = Owner::new(fake, 7);
            assert_eq!(owner.open(), Err(Error::Timeout));
            // The remove was attempted, so the channel is not left defined.
            assert!(owner.bus.calls.iter().any(|(s, _)| *s == Step::Remove), "{step:?}");
            assert_eq!(owner.state(), State::Idle, "a confirmed remove is retryable");
        }
        // A step that fails and a remove that fails too: the bus may still hold the channel, so the
        // owner stays uncertain.
        let fake = Fake { fails: alloc::vec![Step::Connect, Step::Remove], ..Fake::default() };
        let mut owner = Owner::new(fake, 7);
        assert_eq!(owner.open(), Err(Error::Timeout));
        assert_eq!(owner.state(), State::Uncertain);
        assert_eq!(owner.open(), Err(Error::Busy), "nothing reopens until it is quiet");
        owner.recover();
        assert_eq!(owner.state(), State::Idle);
    }

    #[test]
    fn a_stop_that_is_not_confirmed_keeps_the_owner_uncertain() {
        let mut owner = Owner::new(Fake::default(), 7);
        assert_eq!(owner.open(), Ok(0x40));
        owner.bus.fails = alloc::vec![Step::Remove];
        assert!(!owner.close());
        assert_eq!(owner.state(), State::Uncertain);
        assert_eq!(owner.open(), Err(Error::Busy));
    }

    #[test]
    fn a_reconfigure_only_happens_while_the_channel_is_active() {
        let mut owner = Owner::new(Fake::default(), 7);
        assert_eq!(owner.reconfigure(), Err(Error::Invalid));
        assert_eq!(owner.open(), Ok(0x40));
        assert_eq!(owner.reconfigure(), Ok(()));
        assert_eq!(owner.bus.calls.last().map(|(step, _)| *step), Some(Step::Reconfigure));
        assert!(owner.close());
        assert_eq!(owner.reconfigure(), Err(Error::Invalid));
    }

    #[test]
    fn a_query_that_fails_allocates_nothing() {
        let fake = Fake { query_fails: true, ..Fake::default() };
        let mut owner = Owner::new(fake, 7);
        assert_eq!(owner.open(), Err(Error::Unsupported));
        assert_eq!(owner.state(), State::Idle);
        assert!(owner.bus.calls.is_empty());
    }
}
