//! Host side of Qualcomm in-band sleep (IBS), after `hci_qca.c`.
//!
//! Two independent states, both asleep at start (`qca_open`): the transmit side (may the host
//! send?) and the receive side (has the controller said it is awake?). The controller must be
//! woken with `0xFD` before the host sends; the host holds packets until `0xFC` comes back and
//! repeats `0xFD` every 100 ms meanwhile. After 2 s without a new packet the host sends `0xFE`.
//! The host answers every controller `0xFD` with `0xFC`. Times are passed in; there is no clock.
//!
//! Linux's clock votes, work queues and suspend handling have no counterpart: their effect on
//! the wire is the bytes returned here, in the same order.

use crate::h4::{IBS_SLEEP, IBS_WAKE, IBS_WAKE_ACK, IbsByte};

/// `IBS_WAKE_RETRANS_TIMEOUT_MS`.
pub const WAKE_RETRANSMIT_MS: u64 = 100;
/// `IBS_HOST_TX_IDLE_TIMEOUT_MS`.
pub const HOST_TX_IDLE_MS: u64 = 2000;
/// `IBS_BTSOC_TX_IDLE_TIMEOUT_MS`: defined but unused by Linux; the fake controller uses it.
pub const CONTROLLER_TX_IDLE_MS: u64 = 200;

/// `enum tx_ibs_states`; the discriminants are Linux's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tx {
    Asleep,
    Waking { retransmit_at: u64 },
    Awake { idle_at: u64 },
}

impl Tx {
    pub const fn linux_value(self) -> u8 {
        match self {
            Self::Asleep => 0,
            Self::Waking { .. } => 1,
            Self::Awake { .. } => 2,
        }
    }
}

/// `enum rx_states`; the discriminants are Linux's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rx {
    Asleep = 0,
    Awake = 1,
}

/// The `ibs_*` counters of `struct qca_data`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counters {
    pub sent_wakes: u32,
    pub sent_wake_acks: u32,
    pub sent_sleeps: u32,
    pub received_wakes: u32,
    pub received_wake_acks: u32,
    pub received_sleeps: u32,
    /// Wake acknowledgements received while the transmit side was asleep (Linux logs these).
    pub spurious_wake_acks: u32,
}

/// What to do with a packet the host wants to send.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Enqueue {
    /// Send the packet now; otherwise hold it until [`Received::release`].
    pub send_now: bool,
    /// Sleep byte to send before anything that is held.
    pub ibs: Option<u8>,
}

/// Result of a sleep byte from the controller.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Received {
    /// Byte to send, after anything already queued for sending.
    pub reply: Option<u8>,
    /// Held packets may now be sent, after anything already queued.
    pub release: bool,
}

#[derive(Clone, Debug)]
pub struct Ibs {
    tx: Tx,
    rx: Rx,
    counters: Counters,
}

impl Default for Ibs {
    fn default() -> Self {
        Self::new()
    }
}

impl Ibs {
    /// Both sides asleep, as `qca_open` assumes ("extra wakes OK").
    pub const fn new() -> Self {
        Self {
            tx: Tx::Asleep,
            rx: Rx::Asleep,
            counters: Counters {
                sent_wakes: 0,
                sent_wake_acks: 0,
                sent_sleeps: 0,
                received_wakes: 0,
                received_wake_acks: 0,
                received_sleeps: 0,
                spurious_wake_acks: 0,
            },
        }
    }

    pub fn tx(&self) -> Tx {
        self.tx
    }

    pub fn rx(&self) -> Rx {
        self.rx
    }

    pub fn counters(&self) -> Counters {
        self.counters
    }

    /// `qca_enqueue` with IBS enabled.
    pub fn enqueue(&mut self, now: u64) -> Enqueue {
        match self.tx {
            Tx::Awake { .. } => {
                self.tx = Tx::Awake { idle_at: now + HOST_TX_IDLE_MS };
                Enqueue { send_now: true, ibs: None }
            }
            Tx::Asleep => {
                // qca_wq_awake_device: send the wake and start the retransmit timer.
                self.tx = Tx::Waking { retransmit_at: now + WAKE_RETRANSMIT_MS };
                self.counters.sent_wakes += 1;
                Enqueue { send_now: false, ibs: Some(IBS_WAKE) }
            }
            Tx::Waking { .. } => Enqueue { send_now: false, ibs: None },
        }
    }

    /// A sleep byte from the controller: `device_want_to_wakeup`, `device_want_to_sleep`,
    /// `device_woke_up`.
    pub fn received(&mut self, byte: IbsByte, now: u64) -> Received {
        match byte {
            IbsByte::Wake => {
                self.counters.received_wakes += 1;
                // Asleep: qca_wq_awake_rx marks the receive side awake; both states acknowledge.
                self.rx = Rx::Awake;
                self.counters.sent_wake_acks += 1;
                Received { reply: Some(IBS_WAKE_ACK), release: false }
            }
            IbsByte::Sleep => {
                self.counters.received_sleeps += 1;
                self.rx = Rx::Asleep;
                Received::default()
            }
            IbsByte::WakeAck => {
                self.counters.received_wake_acks += 1;
                match self.tx {
                    Tx::Waking { .. } => {
                        self.tx = Tx::Awake { idle_at: now + HOST_TX_IDLE_MS };
                        Received { reply: None, release: true }
                    }
                    // Expected once when two wakes were sent.
                    Tx::Awake { .. } => Received::default(),
                    Tx::Asleep => {
                        self.counters.spurious_wake_acks += 1;
                        Received::default()
                    }
                }
            }
        }
    }

    /// Earliest time [`Ibs::poll`] has something to do.
    pub fn deadline(&self) -> Option<u64> {
        match self.tx {
            Tx::Asleep => None,
            Tx::Waking { retransmit_at } => Some(retransmit_at),
            Tx::Awake { idle_at } => Some(idle_at),
        }
    }

    /// Timers: `hci_ibs_wake_retrans_timeout` and `hci_ibs_tx_idle_timeout`. Returns the byte to
    /// send, after anything already queued.
    pub fn poll(&mut self, now: u64) -> Option<u8> {
        match self.tx {
            Tx::Waking { retransmit_at } if now >= retransmit_at => {
                self.counters.sent_wakes += 1;
                self.tx = Tx::Waking { retransmit_at: now + WAKE_RETRANSMIT_MS };
                Some(IBS_WAKE)
            }
            Tx::Awake { idle_at } if now >= idle_at => {
                self.counters.sent_sleeps += 1;
                self.tx = Tx::Asleep;
                Some(IBS_SLEEP)
            }
            _ => None,
        }
    }
}
