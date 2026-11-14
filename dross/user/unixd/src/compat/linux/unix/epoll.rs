//! epoll on a native event queue: each interest is a registration with no source, fired by whatever the file's `poll`
//! registered it with. A wait takes what fired, asks each file what it has now, and registers again.
//! Level-triggered interest that finds something fires itself, so the next wait asks again.
use super::super::fs::{File, Kind};
use super::*;
use crate::events::{EventQueue, Subscription};
use crate::sched::Waiter;
use alloc::collections::BTreeMap;
use core::sync::atomic::{AtomicBool, AtomicU32};
use dross_abi::event::Event;

/// Interests per epoll. Sockets are limited to about this many anyway.
const CAPACITY: usize = 1024;
const EPOLLET: u32 = 1 << 31;
const EPOLLONESHOT: u32 = 1 << 30;

struct Item {
    entry: Arc<Subscription>,
    file: Weak<File>,
    events: AtomicU32,
    data: AtomicU64,
    /// Off after an EPOLLONESHOT report, until EPOLL_CTL_MOD.
    enabled: AtomicBool,
}
impl Waiter for Item {
    fn notify(self: Arc<Self>) {
        if self.enabled.load(Ordering::Acquire) {
            self.entry.fire();
        }
    }
    fn always(&self) -> bool {
        self.events.load(Ordering::Relaxed) & EPOLLET != 0
    }
}
#[derive(Default)]
struct Interests {
    items: BTreeMap<u64, Arc<Item>>,
    /// An interest is in a descriptor and the file it named, as a descriptor can be reused while it lasts.
    keys: BTreeMap<(i32, usize), u64>,
    next: u64,
}
pub struct Epoll {
    queue: Arc<EventQueue>,
    interests: Mutex<Interests>,
}
impl Epoll {
    pub fn poll(&self, me: &Arc<dyn Waiter>) -> u16 {
        self.queue.poll_ready(me)
    }
    pub fn unpoll(&self, me: &Arc<dyn Waiter>) {
        self.queue.unpoll(me);
    }
    fn add(&self, fd: i32, file: &Arc<File>, events: u32, data: u64) -> Result<(), Errno> {
        let identity = (fd, Arc::as_ptr(file) as usize);
        let mut interests = self.interests.lock();
        if interests.keys.contains_key(&identity) {
            return Err(17);
        }
        let key = interests.next;
        let entry = match self.queue.entry(key) {
            Ok(entry) => entry,
            Err(_) => {
                // Those whose files have closed are still here: nothing tells an interest that.
                self.forget_closed(&mut interests);
                self.queue.entry(key).map_err(|_| 28i64)?
            }
        };
        interests.next += 1;
        let item = Arc::new(Item {
            entry: entry.clone(),
            file: Arc::downgrade(file),
            events: AtomicU32::new(events),
            data: AtomicU64::new(data),
            enabled: AtomicBool::new(true),
        });
        interests.items.insert(key, item);
        interests.keys.insert(identity, key);
        drop(interests);
        entry.fire();
        Ok(())
    }
    fn forget_closed(&self, interests: &mut Interests) {
        interests.items.retain(|_, item| {
            let alive = item.file.strong_count() != 0;
            if !alive {
                item.entry.remove();
            }
            alive
        });
        let items = core::mem::take(&mut interests.items);
        interests.keys.retain(|_, key| items.contains_key(key));
        interests.items = items;
    }
    fn change(&self, fd: i32, file: &Arc<File>, events: u32, data: u64) -> Result<(), Errno> {
        let item = {
            let interests = self.interests.lock();
            let key = interests
                .keys
                .get(&(fd, Arc::as_ptr(file) as usize))
                .ok_or(ENOENT)?;
            interests.items[key].clone()
        };
        let waiter: Arc<dyn Waiter> = item.clone();
        file.unpoll(&waiter);
        item.events.store(events, Ordering::Relaxed);
        item.data.store(data, Ordering::Relaxed);
        item.enabled.store(true, Ordering::Release);
        item.entry.arm();
        item.entry.fire();
        Ok(())
    }
    fn remove(&self, fd: i32, file: &Arc<File>) -> Result<(), Errno> {
        let item = {
            let mut interests = self.interests.lock();
            let key = interests
                .keys
                .remove(&(fd, Arc::as_ptr(file) as usize))
                .ok_or(ENOENT)?;
            interests.items.remove(&key).unwrap()
        };
        item.enabled.store(false, Ordering::Release);
        let waiter: Arc<dyn Waiter> = item.clone();
        file.unpoll(&waiter);
        item.entry.remove();
        Ok(())
    }
    /// Reports up to `max`, as they fired, blocking until `deadline` (TSC) for the first.
    fn wait(&self, max: usize, deadline: u64) -> Result<Vec<(u32, u64)>, Errno> {
        let mut reports = Vec::new();
        loop {
            let mut events = [Event::default(); dross_abi::EVENT_BATCH_LIMIT];
            let count = match self.queue.wait_batch(deadline, max, |taken| {
                events[..taken.len()].copy_from_slice(taken);
                Ok(())
            }) {
                Ok(count) => count,
                Err(dross_abi::Error::TimedOut) => return Ok(reports),
                Err(_) => return Err(EINTR),
            };
            for event in &events[..count] {
                let Some(item) = self.interests.lock().items.get(&event.key).cloned() else {
                    continue;
                };
                let Some(file) = item.file.upgrade() else {
                    continue;
                };
                if !item.enabled.load(Ordering::Acquire) {
                    continue;
                }
                let interest = item.events.load(Ordering::Relaxed);
                // Armed first: a change while asking fires it, and the worst of that is asking again.
                item.entry.arm();
                let waiter: Arc<dyn Waiter> = item.clone();
                let found = file.poll(&waiter, interest as u16)
                    & (interest as u16 | super::super::fs::POLLERR | super::super::fs::POLLHUP);
                if found == 0 {
                    continue;
                }
                reports.push((found as u32, item.data.load(Ordering::Relaxed)));
                if interest & EPOLLONESHOT != 0 {
                    item.enabled.store(false, Ordering::Release);
                    file.unpoll(&waiter);
                } else if interest & EPOLLET == 0 {
                    item.entry.fire();
                }
            }
            if !reports.is_empty() {
                return Ok(reports);
            }
        }
    }
}
pub fn dispatch(p: &Arc<Process>, n: u64, a: [u64; 6]) -> Option<R> {
    if !matches!(n, 213 | 232 | 233 | 281 | 291 | 441) {
        return None;
    }
    Some(inner(p, n, a))
}
fn inner(p: &Arc<Process>, n: u64, a: [u64; 6]) -> R {
    match n {
        213 | 291 => {
            if n == 213 && a[0] as i32 <= 0 || n == 291 && a[0] & !0x80000 != 0 {
                return Err(EINVAL);
            }
            let queue = Arc::new(EventQueue::new(CAPACITY).map_err(|_| ENOMEM)?);
            let epoll = Arc::new(Epoll {
                queue,
                interests: Mutex::new(Interests::default()),
            });
            linux(p).files.insert(
                File::new(Kind::Epoll(epoll), 2),
                n == 291 && a[0] & 0x80000 != 0,
            )
        }
        233 => {
            let holder = linux(p).files.get(a[0] as i32)?;
            let Kind::Epoll(epoll) = &holder.kind else {
                return Err(EINVAL);
            };
            let fd = a[2] as i32;
            let file = linux(p).files.get(fd)?;
            let watchable = match &file.kind {
                Kind::Stream(_)
                | Kind::Socket(_)
                | Kind::Listener(_)
                | Kind::Net(_)
                | Kind::Netlink(_)
                | Kind::Tun(_)
                | Kind::Pty(_)
                | Kind::Channel(_)
                | Kind::EventFd(..)
                | Kind::TimerFd(_)
                | Kind::Notify(_) => true,
                // Waiting on an epoll is what poll is for: this keeps cycles of them out.
                Kind::Epoll(_) => return Err(EINVAL),
                _ => false,
            };
            if !watchable {
                return Err(1);
            }
            let event = || -> Result<(u32, u64), Errno> {
                let bytes = read_user(p, a[3], super::super::abi::TARGET.epoll_size() as u64)?;
                super::super::abi::TARGET.decode_epoll(&bytes).ok_or(EINVAL)
            };
            match a[1] {
                1 => {
                    let (events, data) = event()?;
                    epoll.add(fd, &file, events, data)?;
                }
                2 => epoll.remove(fd, &file)?,
                3 => {
                    let (events, data) = event()?;
                    epoll.change(fd, &file, events, data)?;
                }
                _ => return Err(EINVAL),
            }
            Ok(0)
        }
        _ => {
            let holder = linux(p).files.get(a[0] as i32)?;
            let Kind::Epoll(epoll) = &holder.kind else {
                return Err(EINVAL);
            };
            let max = a[2] as i32;
            if max <= 0 {
                return Err(EINVAL);
            }
            let deadline = if n == 441 {
                if a[3] == 0 {
                    u64::MAX
                } else {
                    time::tsc_at_ns(time::now_ns().saturating_add(read_timespec(p, a[3])?))
                }
            } else if a[3] as i32 >= 0 {
                time::tsc_at_ns(
                    time::now_ns().saturating_add((a[3] as i32 as u64).saturating_mul(1_000_000)),
                )
            } else {
                u64::MAX
            };
            if n != 232 && a[4] != 0 {
                super::signals::wait_with_mask(read_u64(p, a[4])?);
            }
            let reports = epoll.wait(max as usize, deadline)?;
            let abi = super::super::abi::TARGET;
            let mut out = Vec::with_capacity(reports.len() * abi.epoll_size());
            for (events, data) in &reports {
                let mut event = [0; 16];
                abi.epoll(*events, *data, &mut event);
                out.extend_from_slice(&event[..abi.epoll_size()]);
            }
            write_user(p, a[1], &out)?;
            Ok(reports.len() as u64)
        }
    }
}
