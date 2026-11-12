use super::{deadline_after, invalid, NativeError, OsIpcReceiver};
use crate::ipc::IpcMessage;
use dross_rt::abi::{event, EVENT_QUEUE_LIMIT};
use dross_rt::deadline::Deadline;
use dross_rt::events::Events;
use dross_rt::owned::Channel;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum OsTrySelectError {
    #[error("native IPC selection failed: {0}")]
    IoError(#[from] NativeError),
    #[error("no messages or disconnections")]
    Empty,
}

struct Entry {
    channel: Channel,
    subscription: u64,
}

pub struct OsIpcReceiverSet {
    events: Events,
    capacity: usize,
    entries: BTreeMap<u64, Entry>,
    next_id: u64,
}

impl OsIpcReceiverSet {
    pub fn new() -> Result<Self, NativeError> {
        Ok(Self {
            events: Events::new(8)?,
            capacity: 8,
            entries: BTreeMap::new(),
            next_id: 0,
        })
    }

    fn grow(&mut self) -> Result<(), NativeError> {
        let capacity = self.capacity.saturating_mul(2).min(EVENT_QUEUE_LIMIT);
        if capacity <= self.capacity {
            return Err(dross_rt::Error::NoResources.into());
        }
        let mut events = Events::new(capacity)?;
        let mut subscriptions = Vec::new();
        subscriptions
            .try_reserve_exact(self.entries.len())
            .map_err(|_| dross_rt::Error::NoMemory)?;
        for (&key, entry) in &self.entries {
            subscriptions.push(events.watch(
                entry.channel.as_handle(),
                event::READABLE | event::PEER_CLOSED,
                key,
            )?);
        }
        // Failed growth leaves the old queue intact. New level watches observe
        // queued data and closure even if they arose before the queue swap.
        self.events = events;
        self.capacity = capacity;
        for (entry, subscription) in self.entries.values_mut().zip(subscriptions) {
            entry.subscription = subscription;
        }
        Ok(())
    }

    pub fn add(&mut self, receiver: OsIpcReceiver) -> Result<u64, NativeError> {
        let next = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| invalid("native IPC receiver IDs exhausted"))?;
        if self.entries.len() == self.capacity {
            self.grow()?;
        }
        let channel = receiver.into_native_channel()?;
        let id = self.next_id;
        let subscription = self.events.watch(
            channel.as_handle(),
            event::READABLE | event::PEER_CLOSED,
            id,
        )?;
        self.entries.insert(
            id,
            Entry {
                channel,
                subscription,
            },
        );
        self.next_id = next;
        Ok(id)
    }

    fn select_until(
        &mut self,
        deadline: Deadline,
    ) -> Result<Vec<OsIpcSelectionResult>, OsTrySelectError> {
        if self.entries.is_empty() {
            return Err(OsTrySelectError::Empty);
        }
        loop {
            let events = match self.events.wait(deadline) {
                Ok(events) => events.to_vec(),
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {
                    return Err(OsTrySelectError::Empty)
                }
                Err(error) => return Err(NativeError::from(error).into()),
            };
            let mut results = Vec::new();
            results
                .try_reserve_exact(events.len())
                .map_err(|_| NativeError::from(dross_rt::Error::NoMemory))?;
            for event in events {
                let Some(entry) = self.entries.get(&event.key) else {
                    continue;
                };
                match entry.channel.receive(Deadline::IMMEDIATE) {
                    Ok(message) => results.push(OsIpcSelectionResult::DataReceived(
                        event.key,
                        super::wire::decode(message)?,
                    )),
                    Err(dross_rt::Error::PeerClosed) => {
                        let entry = self.entries.remove(&event.key).unwrap();
                        // Cancel while the watched capability is still alive.
                        self.events
                            .forget(entry.subscription)
                            .map_err(NativeError::from)?;
                        results.push(OsIpcSelectionResult::ChannelClosed(event.key));
                    }
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => {}
                    Err(error) => return Err(NativeError::from(error).into()),
                }
            }
            if !results.is_empty() {
                return Ok(results);
            }
            if deadline.has_elapsed() {
                return Err(OsTrySelectError::Empty);
            }
        }
    }

    pub fn select(&mut self) -> Result<Vec<OsIpcSelectionResult>, NativeError> {
        if self.entries.is_empty() {
            return Err(invalid("native IPC receiver set is empty"));
        }
        match self.select_until(Deadline::FOREVER) {
            Ok(results) => Ok(results),
            Err(OsTrySelectError::IoError(error)) => Err(error),
            Err(OsTrySelectError::Empty) => Err(NativeError::Empty),
        }
    }

    pub fn try_select(&mut self) -> Result<Vec<OsIpcSelectionResult>, OsTrySelectError> {
        self.select_until(Deadline::IMMEDIATE)
    }

    pub fn try_select_timeout(
        &mut self,
        duration: Duration,
    ) -> Result<Vec<OsIpcSelectionResult>, OsTrySelectError> {
        if self.entries.is_empty() {
            std::thread::sleep(duration);
            return Err(OsTrySelectError::Empty);
        }
        self.select_until(deadline_after(duration))
    }
}

pub enum OsIpcSelectionResult {
    DataReceived(u64, IpcMessage),
    ChannelClosed(u64),
}

impl OsIpcSelectionResult {
    pub fn unwrap(self) -> (u64, IpcMessage) {
        match self {
            Self::DataReceived(id, message) => (id, message),
            Self::ChannelClosed(id) => panic!("native IPC receiver {id} is closed"),
        }
    }
}
