// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact factory slot/Resource/Process binding around the real Group. No I/O
//! under handle or binding locks. Diagnostics never renew or check a deadline.
use super::{
    core::{Backend, SCOPE},
    owner::{ColdDenyOnlyV1, Group},
};
use crate::{
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, pcie_cold_deny as abi, rights};
use spin::{Mutex, Once};
struct Binding {
    process: Arc<Process>,
    resource: Arc<Resource>,
    slot: u32,
    deadline: u64,
}
pub struct Controller<B: Backend + 'static> {
    group: &'static Group<B>,
    started: AtomicBool,
    lost: AtomicBool,
    binding: Once<Binding>,
    view: Mutex<Option<ColdDenyOnlyV1<B>>>,
}
impl<B: Backend + 'static> Controller<B> {
    pub fn new(group: &'static Group<B>) -> Self {
        Self {
            group,
            started: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            binding: Once::new(),
            view: Mutex::new(None),
        }
    }
    fn resource(e: &Entry, need: u32) -> Result<Arc<Resource>, Error> {
        if e.rights & need != need {
            return Err(Error::AccessDenied);
        }
        let Object::Resource(r) = &e.object else {
            return Err(Error::WrongType);
        };
        if r.kind != Kind::PcieColdDeny {
            return Err(Error::WrongType);
        }
        if r.base != abi::SCOPE || r.size != 1 {
            return Err(Error::AccessDenied);
        }
        Ok(r.clone())
    }
    fn lookup(&self, p: &Arc<Process>, h: u32, need: u32) -> Result<&Binding, Error> {
        let r = {
            let t = p.handles.lock();
            Self::resource(t.get(h)?, need)?
        };
        let b = self.binding.get().ok_or(Error::AccessDenied)?;
        if !Arc::ptr_eq(p, &b.process) || !Arc::ptr_eq(&r, &b.resource) || h != b.slot {
            return Err(Error::AccessDenied);
        }
        Ok(b)
    }
    pub fn request(
        &self,
        p: &Arc<Process>,
        h: u32,
        op: u64,
        epoch: u64,
        arg: u64,
        index: u64,
        floor: u64,
    ) -> Result<u64, Error> {
        if op != abi::BEGIN && op != abi::TOPOLOGY && op != abi::PASSIVE1 && floor != 0 {
            return Err(Error::InvalidArgs);
        }
        // The current syscall principal, never a caller-supplied Process tag.
        if !crate::sched::try_current_process().is_some_and(|current| Arc::ptr_eq(&current, p)) {
            return Err(Error::AccessDenied);
        }
        if op == abi::BEGIN {
            if epoch != 0 || index != 0 {
                return Err(Error::InvalidArgs);
            }
            if p.is_dying() {
                return Err(Error::PeerClosed);
            }
            {
                let mut t = p.handles.lock();
                let e = t.get_mut(h)?;
                let resource = Self::resource(e, rights::READ | rights::WRITE)?;
                self.started
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .map_err(|_| Error::Busy)?;
                // No duplication right was ever issued. Strip transfer before
                // publication; slot removal after this point cancels admission.
                e.rights &= !rights::TRANSFER;
                self.binding.call_once(|| Binding {
                    process: p.clone(),
                    resource,
                    slot: h,
                    deadline: arg,
                });
            }
            if self.lost.load(Ordering::Acquire) {
                return Err(Error::PeerClosed);
            }
            let result =
                ColdDenyOnlyV1::consume_cancellable(self.group, p, SCOPE, arg, &self.lost, floor);
            let view = match result {
                Ok(v) => v,
                Err(e) => return Err(e),
            };
            if self.lost.load(Ordering::Acquire) || p.is_dying() {
                view.close_for(p);
                return Err(Error::PeerClosed);
            }
            // Copy the successful policy's last checked sample; no fresh
            // clock history, deadline rebase or additional hardware access.
            let watermark = self.group.cached_info(p, 8)?;
            *self.view.lock() = Some(view);
            // Repair a close racing the publication above; no hardware access.
            if self.lost.load(Ordering::Acquire) || p.is_dying() {
                self.group.cold_handle_lost(p);
                return Err(Error::PeerClosed);
            }
            return Ok(watermark);
        }
        let b = self.lookup(
            p,
            h,
            if op == abi::CHECK || op == abi::TOPOLOGY || op == abi::PASSIVE1 {
                rights::WRITE
            } else {
                rights::READ
            },
        )?;
        if epoch != abi::EPOCH {
            return Err(Error::AccessDenied);
        }
        match op {
            abi::CHECK => {
                if arg != 0 || index != 0 {
                    return Err(Error::InvalidArgs);
                }
                if self.lost.load(Ordering::Acquire) {
                    return Err(Error::AccessDenied);
                }
                let view = self.view.lock();
                view.as_ref().ok_or(Error::AccessDenied)?.check(p)
            }
            abi::TOPOLOGY => {
                if arg != 0 || index != 0 { return Err(Error::InvalidArgs); }
                if self.lost.load(Ordering::Acquire) { return Err(Error::AccessDenied); }
                let view = self.view.lock();
                view.as_ref().ok_or(Error::AccessDenied)?.topology(p, floor)
            }
            abi::PASSIVE1=>{
                if arg!=0||index!=0{return Err(Error::InvalidArgs)}
                if self.lost.load(Ordering::Acquire){return Err(Error::AccessDenied)}
                let view=self.view.lock();
                view.as_ref().ok_or(Error::AccessDenied)?.passive1(p,floor)
            }
            abi::PASSIVE_WORD=>{
                if arg!=0{return Err(Error::InvalidArgs)}
                self.group.cached_passive_word(p,index)
            }
            abi::TOPOLOGY_WORD => {
                if arg != 0 { return Err(Error::InvalidArgs); }
                self.group.cached_topology_word(p, index)
            }
            abi::INFO => {
                if arg != 0 {
                    return Err(Error::InvalidArgs);
                }
                if index == 3 {
                    Ok(b.deadline)
                } else {
                    self.group.cached_info(p, index)
                }
            }
            abi::WORD => self.group.cached_word(p, arg, index),
            abi::FAULT => {
                if arg != 0 {
                    return Err(Error::InvalidArgs);
                }
                self.group.cached_fault(p, index)
            }
            _ => Err(Error::InvalidArgs),
        }
    }
    pub fn handle_closed(&self, p: &Process, h: u32, e: &Entry) {
        let Object::Resource(r) = &e.object else {
            return;
        };
        if self.binding.get().is_some_and(|b| {
            core::ptr::eq(p, &*b.process) && Arc::ptr_eq(r, &b.resource) && h == b.slot
        }) {
            self.lost.store(true, Ordering::Release);
            self.group.cold_handle_lost(p);
        }
        // An unconsumed factory owns no hardware. Dropping its unique last
        // transferable slot destroys that authority without disturbing legacy.
    }
}
