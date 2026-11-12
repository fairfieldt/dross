// SPDX-License-Identifier: GPL-2.0-or-later
//! Trusted init inventory for the first terminal Apple backend. This does not
//! certify an arbitrary desktop: only a closed RAM-only three-process graph
//! with no filesystem, DMA/device owner or dynamic launcher can pass.
extern crate alloc;
use crate::restart::{self, Reply, Request, Route, Status};
use alloc::vec::Vec;
use core::mem::ManuallyDrop;
use dross_rt::{Error, Handle, owned::Process, sys};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    Platform,
    Agx,
    Filesystem,
    Owner,
    Dynamic,
    Duplicate,
    Missing,
    Startup,
    Authority,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Smc = 0,
    Power = 1,
    Requester = 2,
}
impl Role {
    pub fn program(name: &str) -> Option<Self> {
        match name {
            "apple-smc" => Some(Self::Smc),
            "powerd" => Some(Self::Power),
            "power-restartcheck" => Some(Self::Requester),
            _ => None,
        }
    }
    pub const fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// Native private inventory owner shared by init and the CPU qualification.
/// Every supplied Process is retained independently of normal startup handles.
pub struct Service {
    inventory: Inventory,
    server: Handle,
    processes: ManuallyDrop<Vec<(Role, Process)>>,
}
impl Service {
    pub fn new(server: Handle, inventory: Inventory) -> Result<Self, Error> {
        restart::check_channel(server)?;
        Ok(Self {
            inventory,
            server,
            processes: ManuallyDrop::new(Vec::new()),
        })
    }
    pub fn inventory(&mut self) -> &mut Inventory {
        &mut self.inventory
    }
    pub fn record(&mut self, role: Role, process: Handle) {
        if self.inventory.sealed() {
            return;
        }
        if let Ok(copy) = sys::dup(process, dross_abi::rights::ALL) {
            let mut info = [0u64; 6];
            if sys::raw(
                dross_abi::sys::OBJECT_INFO,
                [copy.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
            )
            .is_err()
                || info[0] != 4
                || info[1] & dross_abi::rights::WAIT as u64 == 0
            {
                let _ = sys::close(copy);
                self.inventory.block(Blocker::Authority);
                return;
            }
            // SAFETY: OBJECT_INFO verified Process type and WAIT, and dup
            // allocated this unique owned slot. Known Process is Send/Sync.
            self.processes
                .push((role, unsafe { Process::from_raw(copy) }));
        } else {
            self.inventory.block(Blocker::Authority);
        }
    }
    pub fn step(&mut self) {
        if self.inventory.sealed() {
            return;
        }
        let mut bytes = [0; restart::REQUEST_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let mut received_at = 0;
        let request = match sys::channel_read(self.server, &mut bytes, &mut handles, 0) {
            Err(Error::ShouldWait | Error::TimedOut) => return,
            Ok((n, h)) => {
                for handle in &handles[..h] {
                    let _ = sys::close(*handle);
                }
                received_at = sys::clock();
                Request::decode(&bytes[..n], h, Route::Inventory, received_at)
            }
            Err(_) => None,
        };
        let Some(request) = request else {
            sys::log("init: terminal inventory invalid request or peer closed");
            let _ = self.inventory.seal();
            return;
        };
        let mut status = match self.inventory.seal() {
            Ok(()) => Status::CommandAcknowledged,
            Err(blocker) => {
                restart::receipt(format_args!("init: terminal inventory refused {blocker:?}"));
                Status::Unsupported
            }
        };
        let mut seen = 0u8;
        let mut last = received_at;
        if status == Status::CommandAcknowledged {
            for (role, process) in self.processes.iter() {
                let now = sys::clock();
                if now < last || now >= request.deadline || seen & role.bit() != 0 {
                    status = Status::Busy;
                    break;
                }
                last = now;
                seen |= role.bit();
                let alive = sys::process_wait(process.as_handle().as_raw(), 0);
                if alive != Err(Error::TimedOut) {
                    restart::receipt(format_args!("init: terminal child {role:?} unavailable {alive:?}"));
                    status = Status::Busy;
                    break;
                }
            }
            if seen != 7 {
                status = Status::Busy;
            }
            let now = sys::clock();
            if now < last || now >= request.deadline {
                status = Status::TimedOut;
            }
        }
        restart::receipt(format_args!("init: terminal inventory status={status:?} epoch={}", request.epoch));
        let _ = sys::channel_write(
            self.server,
            &Reply {
                status,
                epoch: request.epoch,
            }
            .encode(Route::Inventory),
            &[],
        );
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        if !self.inventory.sealed() {
            unsafe {
                ManuallyDrop::drop(&mut self.processes);
            }
            let _ = sys::close(self.server);
        }
    }
}
#[derive(Clone, Copy)]
pub struct Environment {
    pub apple_j413: bool,
    pub unixd: bool,
    pub automatic_pcid: bool,
    pub selftest_or_tests: bool,
}
pub struct Inventory {
    blocker: Option<Blocker>,
    planned: u8,
    launched: u8,
    ready: bool,
    sealed: bool,
}
impl Inventory {
    pub fn inspect(conf: &str, env: Environment) -> Self {
        let mut value = Self {
            blocker: None,
            planned: 0,
            launched: 0,
            ready: false,
            sealed: false,
        };
        if !env.apple_j413 {
            value.block(Blocker::Platform);
        }
        // A Unix personality can create mounts or hosted processes independently
        // of the static conf. Its current unmount_all() logs failure and returns
        // (), so neither read-only nor successful SYNC is an unmount proof.
        if env.unixd {
            value.block(Blocker::Filesystem);
        }
        if env.automatic_pcid || env.selftest_or_tests {
            value.block(Blocker::Owner);
        }
        for line in conf.lines() {
            let mut words = line.split_whitespace();
            let Some(first) = words.next() else {
                continue;
            };
            if first.starts_with('#') {
                continue;
            }
            match first {
                "native" => {
                    let Some(program) = words.next() else {
                        value.block(Blocker::Owner);
                        continue;
                    };
                    if program.rsplit('/').next() == Some("apple-agxd") {
                        value.block(Blocker::Agx);
                        continue;
                    }
                    let Some(role) = Role::program(program) else {
                        value.block(Blocker::Owner);
                        continue;
                    };
                    if value.planned & role.bit() != 0 {
                        value.block(Blocker::Duplicate);
                    }
                    value.planned |= role.bit();
                    // No positional mode, alternate executable or dynamic file
                    // is accepted in this fixed minimal graph.
                    if words.any(|w| !w.starts_with('@') && !w.starts_with('%')) {
                        value.block(Blocker::Authority);
                    }
                }
                "channel" => {
                    if words.next().is_none() || words.next().is_some() {
                        value.block(Blocker::Authority);
                    }
                }
                "wait" => {
                    if words.next().is_none() {
                        value.block(Blocker::Startup);
                    }
                    if let Some(ms) = words.next() {
                        if !ms.parse::<u64>().ok().is_some_and(|v| v > 0 && v <= 5000) {
                            value.block(Blocker::Startup);
                        }
                    }
                    if words.next().is_some() {
                        value.block(Blocker::Startup);
                    }
                }
                "root" | "mount" => value.block(Blocker::Filesystem),
                "include" | "start" | "check" | "native-check" | "broker" => {
                    value.block(Blocker::Dynamic)
                }
                _ => value.block(Blocker::Owner),
            }
        }
        if value.planned != 7 {
            value.block(Blocker::Missing);
        }
        value
    }
    fn block(&mut self, reason: Blocker) {
        if self.blocker.is_none() {
            self.blocker = Some(reason);
        }
    }
    pub const fn blocker(&self) -> Option<Blocker> {
        self.blocker
    }
    pub const fn sealed(&self) -> bool {
        self.sealed
    }
    /// These are the actual resolved launch arguments, not a caller-supplied
    /// claim. Init supplies the extra private supervisor end itself.
    pub fn launch<'a>(
        &mut self,
        program: &str,
        handles: impl Iterator<Item = &'a str>,
        values: impl Iterator<Item = (&'a str, &'a str)>,
        pci: bool,
    ) -> bool {
        if self.sealed || self.ready {
            return false;
        }
        let Some(role) = Role::program(program) else {
            self.block(Blocker::Owner);
            return true;
        };
        if self.launched & role.bit() != 0 {
            self.block(Blocker::Duplicate);
        }
        self.launched |= role.bit();
        if pci {
            self.block(Blocker::Owner);
        }
        let mut required = match role {
            Role::Smc => 0b111111u16,
            Role::Power => 0b111u16,
            Role::Requester => 1u16,
        };
        let allowed: &[&str] = match role {
            Role::Smc => &["mailbox", "sram", "gpio", "power", "restart", "ready"],
            Role::Power => &["smc", "transition", "smc-restart", "ready", "status"],
            Role::Requester => &["control"],
        };
        let mut seen = 0u16;
        for h in handles {
            if let Some(index) = allowed.iter().position(|&n| n == h) {
                let bit = 1 << index;
                if seen & bit != 0 {
                    self.block(Blocker::Authority);
                }
                seen |= bit;
                required &= !bit;
            } else {
                self.block(Blocker::Authority);
            }
        }
        if required != 0 {
            self.block(Blocker::Authority);
        }
        for (key, _) in values {
            if role != Role::Smc
                || ![
                    "chip",
                    "board",
                    "mailbox-base",
                    "mailbox-size",
                    "sram-base",
                    "sram-size",
                ]
                .contains(&key)
            {
                self.block(Blocker::Authority);
            }
        }
        true
    }
    pub fn startup_finished(&mut self, ok: bool) {
        self.ready = true;
        if !ok {
            self.block(Blocker::Startup);
        }
    }
    /// Init must additionally observe all three retained Process handles alive
    /// within the caller's original deadline immediately before replying.
    pub fn seal(&mut self) -> Result<(), Blocker> {
        if self.sealed {
            return Err(Blocker::Startup);
        }
        self.sealed = true;
        if let Some(reason) = self.blocker {
            return Err(reason);
        }
        if !self.ready || self.planned != 7 || self.launched != 7 {
            return Err(Blocker::Missing);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
