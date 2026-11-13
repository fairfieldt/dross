//! One spawned touch worker to one trusted OSCR seat. No boundary coalescing.
use dross_abi::Error;
use oscar_desktop::protocol::{Input, TouchPoint};
use qcom_platform::touch_ipc::Receiver;
#[derive(Default)]
pub struct Bridge {
    receiver: Receiver,
    time: u64,
    cancelled: bool,
}
/// Controlled GUI termination is required even when the priority cancel cannot
/// be delivered. The caller retains all owners if stop proof is unavailable.
pub fn end_on_error<E>(
    cancel: Option<Input>,
    mut send: impl FnMut(Input) -> Result<(), E>,
    stop: impl FnOnce() -> Result<u64, E>,
) -> (Option<E>, Result<u64, E>) {
    let cancel_error = cancel.and_then(|input| send(input).err());
    (cancel_error, stop())
}
impl Bridge {
    pub fn accept(&mut self, bytes: &[u8], handles: usize) -> Result<Input, Error> {
        if self.cancelled {
            return Err(Error::AccessDenied);
        }
        let r = self.receiver.accept(bytes, handles)?;
        self.time = r.time_ns;
        let Some(frame) = r.frame else {
            return self.cancel(self.time).ok_or(Error::AccessDenied);
        };
        let mut contacts = [TouchPoint::default(); 16];
        for (p, c) in contacts
            .iter_mut()
            .zip(frame.slots.iter())
            .take(usize::from(frame.count))
        {
            // Kernel snapshots are already physical panel coordinates. Windowd
            // applies its own logical-output scaling exactly once.
            *p = TouchPoint {
                id: u32::from(c.id),
                x: i32::from(c.x),
                y: i32::from(c.y),
            };
        }
        Ok(Input::TouchFrame {
            device: 1,
            time: self.time,
            count: frame.count,
            contacts,
            cancel: false,
        })
    }
    pub fn cancel(&mut self, now: u64) -> Option<Input> {
        if self.cancelled {
            return None;
        }
        self.cancelled = true;
        Some(Input::TouchFrame {
            device: 1,
            time: now.max(self.time).max(1),
            count: 0,
            contacts: [TouchPoint::default(); 16],
            cancel: true,
        })
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use dross_abi::touch::{Contact, Contacts};
    use qcom_platform::touch_ipc::Record;
    fn record(seq: u64, count: u8) -> Record {
        let mut slots = [Contact::default(); 10];
        if count != 0 {
            slots[0] = Contact {
                id: 9,
                x: 1079,
                y: 2279,
                pressure: 9,
            };
        }
        Record {
            sequence: seq,
            epoch: 1,
            time_ns: seq,
            seed: seq == 1,
            frame: Some(Contacts { count, slots }),
        }
    }
    #[test]
    fn seed_boundaries_coordinates_and_terminal_cancel_remain_distinct() {
        let mut b = Bridge::default();
        for (seq, count) in [(1, 0), (2, 1), (3, 0)] {
            let input = b.accept(&record(seq, count).encode().unwrap(), 0).unwrap();
            let Input::TouchFrame {
                device,
                time,
                count: n,
                contacts,
                cancel,
            } = input
            else {
                panic!()
            };
            assert_eq!((device, time, n, cancel), (1, seq, count, false));
            if count != 0 {
                assert_eq!(
                    contacts[0],
                    TouchPoint {
                        id: 9,
                        x: 1079,
                        y: 2279
                    }
                );
            }
            assert!(
                contacts[usize::from(count)..]
                    .iter()
                    .all(|p| *p == TouchPoint::default())
            );
        }
        let end = Record {
            frame: None,
            ..record(4, 0)
        };
        assert!(matches!(
            b.accept(&end.encode().unwrap(), 0).unwrap(),
            Input::TouchFrame {
                count: 0,
                cancel: true,
                ..
            }
        ));
        assert!(b.cancel(9).is_none());
        assert!(b.accept(&record(5, 0).encode().unwrap(), 0).is_err());
    }
    #[test]
    fn worker_death_and_poison_have_one_prioritized_cancel_without_lift() {
        let mut b = Bridge::default();
        b.accept(&record(1, 1).encode().unwrap(), 0).unwrap();
        assert!(b.accept(&record(1, 1).encode().unwrap(), 0).is_err());
        assert!(matches!(
            b.cancel(0),
            Some(Input::TouchFrame {
                time: 1,
                cancel: true,
                ..
            })
        ));
        assert!(b.cancel(100).is_none());
    }
    #[test]
    fn rejected_terminal_cancel_still_closes_lifetime_and_requires_stop_proof() {
        use std::cell::RefCell;
        let order = RefCell::new(Vec::new());
        let cancel = Bridge::default().cancel(1);
        let (failure, stopped) = end_on_error(
            cancel,
            |_| {
                order.borrow_mut().push("cancel");
                Err("full")
            },
            || {
                order.borrow_mut().push("stop");
                Ok(2)
            },
        );
        assert_eq!(order.into_inner(), ["cancel", "stop"]);
        assert_eq!(failure, Some("full"));
        assert_eq!(stopped, Ok(2));
        let (failure, stopped) = end_on_error(cancel, |_| Ok(()), || Err("uncertain"));
        assert_eq!(failure, None);
        assert_eq!(stopped, Err("uncertain"));
        let (_, stopped) =
            end_on_error::<&str>(None, |_| panic!("no worker cancellation"), || Ok(2));
        assert_eq!(stopped, Ok(2));
    }
}
