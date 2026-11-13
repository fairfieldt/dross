//! The UART as this crate sees it: bytes in and out, one of a fixed list of line states, whether
//! the transmitter is empty, and a millisecond clock.

/// Line states the start-up uses. "Flow" means hardware flow control: CTS honoured and RTS
/// driven automatically. "NoFlow" ignores CTS and holds RTS deasserted, as
/// `hci_uart_set_flow_control(hu, true)` does on a serdev port.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Line {
    /// Power-off pulse (`0xC0`).
    Boot2400NoFlow,
    /// Power-on pulse (`0xFC`) and the baud-switch command.
    Init115200NoFlow,
    /// Version query.
    Init115200Flow,
    /// Downloads and normal use.
    Run3200000Flow,
}

impl Line {
    pub const fn baud(self) -> u32 {
        match self {
            Self::Boot2400NoFlow => 2400,
            Self::Init115200NoFlow | Self::Init115200Flow => 115_200,
            Self::Run3200000Flow => 3_200_000,
        }
    }

    pub const fn flow(self) -> bool {
        matches!(self, Self::Init115200Flow | Self::Run3200000Flow)
    }
}

pub trait Port {
    type Error;

    /// Queue bytes for transmission. Returns how many were taken; 0 when the FIFO is full.
    fn send(&mut self, bytes: &[u8]) -> Result<usize, Self::Error>;

    /// Copy received bytes into `buf`. Returns how many; 0 when none are waiting.
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error>;

    /// Change baud rate and flow control.
    fn set_line(&mut self, line: Line) -> Result<(), Self::Error>;

    /// True once the last queued bit has left the transmitter.
    fn tx_empty(&mut self) -> Result<bool, Self::Error>;

    /// Drop whatever has not left yet and end an unfinished transmit, as
    /// `serdev_device_write_flush` does (`qca_send_power_pulse` calls it before each power byte).
    fn flush_tx(&mut self) -> Result<(), Self::Error>;

    /// Monotonic time in milliseconds.
    fn now_ms(&mut self) -> u64;

    /// Monotonic time in microseconds, for the wait after the baud command. A port without a
    /// finer clock gives its milliseconds.
    fn now_us(&mut self) -> u64 {
        self.now_ms() * 1000
    }
}
