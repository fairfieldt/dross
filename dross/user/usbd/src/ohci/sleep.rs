//! S3 is an in-process bus disconnect. pcid retains the BAR and shared IRQ route; our schedule and
//! HCCA remain pinned, but no DMA, interrupt source, TD or device address crosses the sleep boundary.
use super::*;
use dross_rt::protocol::vaio_sleep::{Op, Request, Status};

#[derive(Default)]
pub(super) struct Snapshot {
    ports: usize,
    // Path, whole device descriptor and the bound functions, not the previous USB address.
    devices: Vec<(u8, u32, [u8; 18], usize, bool, bool)>,
    channels: Vec<Option<crate::nic::Session>>,
}

impl Usb {
    fn snapshot(&self) -> Snapshot {
        let mut devices: Vec<_> = self
            .devices
            .iter()
            .enumerate()
            .filter_map(|(a, d)| {
                let d = d.as_ref()?;
                Some((
                    d.path.root,
                    d.path.route,
                    d.descriptor,
                    d.inputs,
                    d.hub,
                    self.storage.as_ref().is_some_and(|s| s.address() as usize == a),
                ))
            })
            .collect();
        devices.sort_unstable();
        Snapshot {
            ports: self.e.ports,
            devices,
            channels: self.channels.iter().map(network::Channel::identity).collect(),
        }
    }

    fn can_park(&self, block: bool) -> bool {
        // A USB disk exported to a block client would need a gate at that client.
        // Don't disrupt a radio, switch its power, or try to reconstruct a live HCI session.
        !block
            && !(1..ADDRESSES).any(|a| self.bluetooth_at(a as u8))
            && self.e.dead.is_none()
            && self.pci.config_read(4, 2).is_ok_and(|cmd| cmd & 6 == 6)
            && self.e.owns_running_bus()
    }

    fn park_controller(&mut self) -> bool {
        let reset = self.pci.config_read(4, 2).is_ok_and(|cmd| cmd & 2 != 0) && self.e.stop();
        let master_off = self
            .pci
            .config_read(4, 2)
            .and_then(|cmd| self.pci.config_write(4, 2, cmd & !4))
            .and_then(|_| self.pci.config_read(4, 2))
            .is_ok_and(|cmd| cmd & 6 == 2);
        reset && master_off && self.e.irq.ack().is_ok()
    }

    fn reenumerate(&mut self, old: &Snapshot, deadline: u64) -> bool {
        if self.e.restart(&self.pci).is_err() || self.e.ports != old.ports {
            return false;
        }
        self.root_connected.fill(false);
        self.root_ports(true);
        if self.snapshot().devices != old.devices {
            return false;
        }
        // Before declaring either controller ready, require every previously bound OETH driver
        // to come back with its original MAC on its original channel, including previous carrier.
        loop {
            self.e.service();
            while let Some(d) = self.deferred.pop_front().or_else(|| self.e.done.pop_front()) {
                self.dispatch(d, false);
            }
            self.looked.clear();
            self.watch_root_ports();
            if self.e.root_changed {
                self.root_ports(false);
            }
            self.network_poll();
            if self.e.dead.is_some() || sys::clock() >= deadline {
                return false;
            }
            if self
                .channels
                .iter()
                .zip(&old.channels)
                .all(|(ch, old)| crate::nic::restored(*old, ch.identity()))
            {
                return self.snapshot().devices == old.devices && self.can_park(false);
            }
            let _ = self.e.irq.wait(sys::after_ms(20).min(deadline));
        }
    }

    pub(super) fn sleep_request(&mut self, r: Request, saved: &mut Snapshot, block: bool) -> Status {
        let status = match r.op {
            Op::Check | Op::Park if !self.can_park(block) => Status::Refused,
            Op::Check => Status::Done,
            Op::Park => {
                *saved = self.snapshot();
                // No block endpoint on this graph, hence no client writes to this disk or its cache.
                // Shut down both network functions before severing the bus and clearing their queues.
                let drained = self.channels.iter().all(|c| c.discard_tx(r.deadline));
                let network = self.network_stop();
                let quiet = self.park_controller();
                let mut removed = true;
                if quiet {
                    for a in 1..ADDRESSES {
                        if self.devices[a].is_some() {
                            removed &= self.remove_device(a as u8);
                        }
                    }
                    self.deferred.clear();
                    self.looked.clear();
                }
                if drained && quiet && network && removed && sys::clock() < r.deadline {
                    Status::Done
                } else {
                    Status::Uncertain
                }
            }
            Op::Cancel | Op::Wake => {
                if self.reenumerate(saved, r.deadline) {
                    Status::Done
                } else {
                    // A failed restore is not an operating bus. Don't free anything on this path.
                    let _ = self.park_controller();
                    Status::Uncertain
                }
            }
        };
        println!("{}: S3 {:?} epoch {}: {status:?}", self.name, r.op, r.epoch);
        status
    }
}
