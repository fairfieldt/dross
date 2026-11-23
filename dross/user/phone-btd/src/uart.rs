//! The process-owned SDM845 UART behind the HCI transport.
use dross_rt::{
    Error, Handle,
    abi::{bt_uart, io},
    owned::OwnedHandle,
    println, sys,
};
use qcom_geni::uart::{self, LineState, Oversampling, Port};

const POLLS: u32 = 1000;
const PIN_CTL: [u32; 4] = [4, 5, 7, 4]; // GPIO45–48: qup6, 2 mA, stock pulls.
const RX_READY: u64 = 1;

struct Mapping {
    base: u64,
    len: u64,
}
impl Mapping {
    fn new(resource: Handle, lease: Handle, op: u64, len: u64) -> Result<Self, Error> {
        sys::bt_uart_control(resource, lease, op).map(|base| Self { base, len })
    }
    fn read(&self, offset: u64) -> u32 {
        debug_assert!(offset + 4 <= self.len);
        io::read32(self.base + offset)
    }
    fn write(&self, offset: u64, value: u32) {
        debug_assert!(offset + 4 <= self.len);
        io::write32(self.base + offset, value);
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.base, self.len);
    }
}
impl qcom_geni::Registers for Mapping {
    fn read32(&self, offset: u32) -> qcom_geni::Result<u32> {
        Ok(self.read(u64::from(offset)))
    }
    fn write32(&mut self, offset: u32, value: u32) -> qcom_geni::Result<()> {
        self.write(u64::from(offset), value);
        Ok(())
    }
    fn now_us(&self) -> u64 {
        sys::clock() / 1000
    }
    fn pause(&mut self) {
        let until = sys::clock().saturating_add(1000);
        while sys::clock() < until {
            core::hint::spin_loop();
        }
    }
}

fn error(e: qcom_geni::Error) -> Error {
    use qcom_geni::Error as G;
    match e {
        G::Busy | G::Poisoned => Error::Busy,
        G::Timeout => Error::TimedOut,
        G::BadRequest => Error::InvalidArgs,
        G::Unsupported | G::Mapping => Error::NotSupported,
        G::Malformed | G::Nack | G::Arbitration | G::Bus | G::Incomplete | G::DeviceReset => Error::OutOfRange,
    }
}

pub(super) struct Engine {
    resource: Handle,
    lease: Handle,
    oversampling: Oversampling,
    fifo_bytes: usize,
    clock: Option<u64>,
    broken: bool,
    irq: Option<OwnedHandle>,
    wake: OwnedHandle,
    pending: bool,
    irq_wakes: u64,
    irq_bytes: u64,
    port: Port<Mapping>,
    pins: Mapping,
}
impl Engine {
    pub(super) fn attach(resource: Handle, lease: Handle) -> Result<Self, Error> {
        let until = sys::clock() + 3_000_000_000;
        loop {
            match sys::bt_uart_control(resource, lease, bt_uart::BEGIN) {
                Ok(_) => break,
                Err(Error::ShouldWait) if sys::clock() < until => {
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
                }
                Err(e) => return Err(e),
            }
        }
        let engine = Mapping::new(resource, lease, bt_uart::MAP_ENGINE, bt_uart::ENGINE_BYTES)?;
        let pins = Mapping::new(resource, lease, bt_uart::MAP_PINS, bt_uart::PINS_BYTES)?;
        let wrapper = Mapping::new(resource, lease, bt_uart::MAP_WRAPPER, bt_uart::WRAPPER_BYTES)?;
        let snapshot = || -> Result<_, Error> {
            let pads = core::array::from_fn::<_, 4, _>(|i| {
                let at = i as u64 * 4096;
                [pins.read(at), pins.read(at + 4)]
            });
            Ok((uart::inventory(&engine).map_err(error)?, wrapper.read(4), pads))
        };
        let (found, version, pads) = snapshot()?;
        if snapshot()? != (found, version, pads) {
            println!("bt-uart: SE6 inventory changed");
            return Err(Error::Busy);
        }
        uart::check_handoff(&found).map_err(|e| {
            println!("bt-uart: SE6 inventory refused {e:?}: {found:?}");
            error(e)
        })?;
        if found.secondary_active() {
            println!("bt-uart: SE6 read sequencer already active");
            return Err(Error::Busy);
        }
        let before = pads.map(|[ctl, _]| ctl);
        let mut after = before;
        for (i, (&old, &ctl)) in before.iter().zip(&PIN_CTL).enumerate() {
            let at = i as u64 * 4096;
            let want = old & !0x1ff | ctl;
            if old != want {
                pins.write(at, want);
            }
            after[i] = pins.read(at);
            if after[i] & 0x3ff != want & 0x3ff {
                println!("bt-uart: GPIO{} mux readback {:x}, expected {want:x}", 45 + i, after[i]);
                return Err(Error::Busy);
            }
        }
        // SAFETY: these are newly created handles, each closed by its sole owner.
        let wake = unsafe { OwnedHandle::from_raw(sys::notify_create()?) };
        let mut port = Port::attach(engine, POLLS).map_err(error)?;
        port.route_rx_interrupt().map_err(error)?;
        let irq =
            unsafe { OwnedHandle::from_raw(sys::irq_bind(resource, bt_uart::IRQ, wake.as_handle().as_raw(), RX_READY, 0)?) };
        println!(
            "bt-uart: user SE6 attached IRQ {} fw {:x}, wrapper {version:x}, FIFO {} words, DFS off; pins {:x?} -> {:x?}",
            bt_uart::IRQ,
            found.fw_revision,
            found.rx_depth(),
            before,
            after
        );
        Ok(Self {
            resource,
            lease,
            oversampling: Oversampling::from_wrapper_version(version),
            fifo_bytes: usize::from(found.tx_depth()) * 4,
            clock: None,
            broken: false,
            irq: Some(irq),
            wake,
            pending: false,
            irq_wakes: 0,
            irq_bytes: 0,
            port,
            pins,
        })
    }

    pub(super) fn set_line(&mut self, line: LineState) -> Result<(), Error> {
        if self.broken || !self.port.tx_state().map_err(error)?.idle {
            return Err(Error::Busy);
        }
        let (clock, hz) =
            if line == LineState::Run3200000Flow { (bt_uart::CLOCK_RUN, 102_400_000) } else { (bt_uart::CLOCK_INIT, 7_372_800) };
        uart::divider(hz, line.baud(), self.oversampling).map_err(error)?;
        if self.clock != Some(clock) {
            self.port.stop_read(POLLS).map_err(error)?;
            if let Err(e) = sys::bt_uart_control(self.resource, self.lease, clock) {
                self.broken = true;
                return Err(e);
            }
            self.clock = Some(clock);
        }
        self.port.set_line(line, hz, self.oversampling, POLLS).map_err(error)
    }

    pub(super) fn send(&mut self, bytes: &[u8]) -> Result<usize, Error> {
        if self.broken {
            return Err(Error::Busy);
        }
        let tx = self.port.tx_state().map_err(error)?;
        if bytes.is_empty() || !tx.idle {
            return Ok(0);
        }
        let count = self.fifo_bytes.min(bytes.len());
        self.port.send(&bytes[..count], POLLS).map_err(error)?;
        Ok(count)
    }

    pub(super) fn receive(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        let n = self.port.receive(out, 0).map_err(error)?;
        if self.pending {
            self.irq_bytes += n as u64;
            if let Some(irq) = &self.irq {
                io::device_fence();
                sys::irq_ack(irq.as_handle().as_raw())?;
            }
            self.pending = false;
        }
        Ok(n)
    }

    /// Receive drains and clears the GENI status before rearming the GIC.
    pub(super) fn wait_rx(&mut self, deadline: u64) {
        if sys::notify_wait(self.wake.as_handle().as_raw(), deadline).is_ok_and(|bits| bits & RX_READY != 0) {
            self.pending = true;
            self.irq_wakes += 1;
        }
    }

    pub(super) fn state(&self) -> Result<u64, Error> {
        let tx = self.port.tx_state().map_err(error)?;
        let ios = self.port.line_inputs().map_err(error)?;
        let pads = (0..4).fold(0, |word, i| word | u64::from(self.pins.read(i * 4096 + 4) & 1) << i);
        Ok(u64::from(tx.idle) << 32 | u64::from(tx.fifo_empty) << 33 | u64::from(ios & 3) << 34 | pads << 36)
    }

    pub(super) fn flush(&mut self) -> Result<(), Error> {
        self.port.flush_tx(POLLS).map(|_| ()).map_err(error)
    }

    pub(super) fn counters(&self) -> u64 {
        let c = self.port.counters();
        let sat = |v: u32, bits: u32| u64::from(v.min((1 << bits) - 1));
        sat(c.overrun, 16)
            | sat(c.framing, 16) << 16
            | sat(c.brk, 16) << 32
            | sat(c.parity, 8) << 48
            | sat(c.tx_cancelled, 7) << 56
            | u64::from(self.port.poisoned()) << 63
    }

    pub(super) fn irq_counts(&self) -> (u64, u64) {
        (self.irq_wakes, self.irq_bytes)
    }

    pub(super) fn finish(&mut self) -> Result<(), Error> {
        let stopped = self.port.quiesce(POLLS);
        io::device_fence();
        drop(self.irq.take());
        stopped.map_err(error)?;
        sys::bt_uart_control(self.resource, self.lease, bt_uart::QUIESCED)?;
        println!("bt-uart: SE6 stopped, FIFO and IRQ quiesced");
        Ok(())
    }
}
