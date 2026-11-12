// SPDX-License-Identifier: GPL-2.0-or-later
//! Separate all-stream cold commit/closure gate. Never disables a stream,
//! publishes a root, acknowledges an error or returns a map-capable object.
use super::core::{ColdContext, J413, LIMIT_NS, Register};
use crate::{
    board::{aic_bindings::Scope, irqsave::IrqMutex},
    process::Process,
};
use alloc::sync::Arc;
use dross_abi::Error;
pub trait Io: Send {
    fn now(&mut self) -> u64;
    /// Nondestructive masked source levels; not an edge-history guarantee.
    fn pending(&mut self) -> Option<u32>;
    fn read(&mut self, register: Register) -> Result<u32, Error>;
    fn store(&mut self, offset: u16, value: u32) -> Result<(), Error>;
}
const WORDS: [u16; 40] = {
    let mut a = [0; 40];
    a[0] = 0x100;
    a[1] = 0x104;
    a[2] = 0x170;
    a[3] = 0x174;
    a[4] = 0x200;
    a[5] = 0x208;
    a[6] = 0xc00;
    a[7] = 0x80;
    let mut i = 0;
    while i < 16 {
        a[8 + i] = 0x1000 + i as u16 * 4;
        a[24 + i] = 0x1400 + i as u16 * 4;
        i += 1;
    }
    a
};
#[derive(Clone, Copy, Debug)]
pub struct Evidence {
    pub source: u32,
    pub event_ns: u64,
    pub sampled_ns: u64,
    /// Cached prefix from the last normal guard, NOT reads performed at fault.
    pub valid: u64,
    pub raw: [u32; 40],
    pub attempted: usize,
}
struct Binding {
    process: Arc<Process>,
    epoch: u64,
    deadline: u64,
    routes: [u32; 64],
}
struct State<I> {
    io: I,
    binding: Option<Binding>,
    closed: bool,
    last: Option<u64>,
    step: usize,
    attempted: usize,
    valid: u64,
    raw: [u32; 40],
    event: Option<Evidence>,
}
pub struct Controller<I> {
    state: IrqMutex<State<I>>,
    scope: &'static Scope,
}
impl<I: Io> Controller<I> {
    pub fn new(io: I, scope: &'static Scope) -> Self {
        Self {
            state: IrqMutex::new(State {
                io,
                binding: None,
                closed: false,
                last: None,
                step: 0,
                attempted: 0,
                valid: 0,
                raw: [0; 40],
                event: None,
            }),
            scope,
        }
    }
    pub fn closed(&self) -> bool {
        self.state.lock().closed
    }
    /// Cold-only polling, including before bind. No DART/config access. Legacy
    /// CREATE/MAP does not call this observer or change its existing policy.
    pub fn blocked(&self) -> bool {
        let mut s = self.state.lock();
        if s.closed {
            return true;
        }
        if self.scope.poisoned() || s.binding.as_ref().is_some_and(|b| b.process.is_dying()) {
            s.closed = true;
            return true;
        }
        if let Some(source) = s.io.pending() {
            let at = s.io.now();
            Self::fault(&mut s, source, at);
            return true;
        }
        false
    }
    pub fn evidence(&self) -> Option<Evidence> {
        self.state.lock().event
    }
    pub fn cached_fault_word(&self, index: u64) -> Result<u64, Error> {
        let e = self.evidence().ok_or(Error::NotFound)?;
        match index {
            0 => Ok(e.source as u64),
            1 => Ok(e.event_ns),
            2 => Ok(e.sampled_ns),
            3 => Ok(e.valid),
            4 => Ok(e.attempted as u64),
            5..=44 => Ok(e.raw[index as usize - 5] as u64),
            _ => Err(Error::OutOfRange),
        }
    }
    /// No MMIO or cleanup. Caller poisons the reserved AIC scope first.
    pub fn close(&self) {
        self.state.lock().closed = true;
    }
    pub fn event(&self, source: u32, at: u64) {
        let mut s = self.state.lock();
        Self::fault(&mut s, source, at);
    }
    fn fault(s: &mut State<I>, source: u32, at: u64) {
        s.closed = true;
        if s.event.is_none() {
            s.event = Some(Evidence {
                source,
                event_ns: at,
                sampled_ns: s.last.unwrap_or(0),
                valid: s.valid,
                raw: s.raw,
                attempted: s.attempted,
            });
        }
    }
    fn matches(s: &State<I>, c: &ColdContext) -> bool {
        s.binding.as_ref().is_some_and(|b| {
            Arc::as_ptr(&b.process) as u64 == c.owner()
                && b.epoch == c.epoch()
                && b.deadline == c.deadline()
                && b.routes == *c.routes()
        })
    }
    fn tick(s: &mut State<I>, scope: &Scope) -> Result<(), Error> {
        if s.closed {
            return Err(Error::AccessDenied);
        }
        let b = s.binding.as_ref().ok_or(Error::AccessDenied)?;
        if b.process.is_dying() || scope.poisoned() {
            s.closed = true;
            return Err(Error::AccessDenied);
        }
        let deadline = b.deadline;
        let now = s.io.now();
        if s.last.is_some_and(|last| now < last) || now >= deadline {
            s.closed = true;
            return Err(Error::TimedOut);
        }
        s.last = Some(now);
        if let Some(source) = s.io.pending() {
            Self::fault(s, source, now);
            return Err(Error::AccessDenied);
        }
        // A pending-level load can itself consume the remaining caller budget.
        let after = s.io.now();
        if after < now || after >= deadline {
            s.closed = true;
            return Err(Error::TimedOut);
        }
        s.last = Some(after);
        Ok(())
    }
    fn read(s: &mut State<I>, scope: &Scope, r: Register) -> Result<u32, Error> {
        Self::tick(s, scope)?;
        let v = match s.io.read(r) {
            Ok(v) => v,
            Err(e) => {
                s.closed = true;
                return Err(e);
            }
        };
        if let Register::Dart(o) = r {
            if let Some(i) = WORDS.iter().position(|x| *x == o) {
                s.raw[i] = v;
                s.valid |= 1 << i;
            }
        }
        Self::tick(s, scope)?;
        Ok(v)
    }
    fn expect(
        s: &mut State<I>,
        scope: &Scope,
        r: Register,
        value: u32,
        mask: u32,
    ) -> Result<(), Error> {
        let v = Self::read(s, scope, r)?;
        if v & mask != value {
            s.closed = true;
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn guard(s: &mut State<I>, scope: &Scope, denied: bool) -> Result<(), Error> {
        s.valid = 0;
        for o in [0x198, 0x1a8, 0x348, 0x400] {
            Self::expect(
                s,
                scope,
                Register::Power(o),
                255,
                255 | ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)),
            )?;
        }
        for (o, set, clear) in [(0x800, 1, 0), (0x804, 1, 0), (0x814, 1, 0), (0x208, 1, 4)] {
            let v = Self::read(s, scope, Register::Port(o))?;
            if v == u32::MAX || v & set != set || v & clear != 0 {
                s.closed = true;
                return Err(Error::Busy);
            }
        }
        for (rid, id, command) in [
            (0, 0x100c106b, 2),
            (0x100, 0x443314e4, 2),
            (0x101, 0x5f7114e4, 0),
        ] {
            Self::expect(s, scope, Register::Config(rid, 0), id, u32::MAX)?;
            Self::expect(s, scope, Register::Config(rid, 4), command, 0xffff)?;
        }
        for (o, v, mask) in [
            (0x18, 0x010100, 0xff_ffff),
            (0x20, 0xc100c000, u32::MAX),
            (0x24, 0x1fff1, u32::MAX),
            (0x28, 0, u32::MAX),
            (0x2c, 0, u32::MAX),
        ] {
            Self::expect(s, scope, Register::Config(0, o), v, mask)?;
        }
        for (o, v) in [(0x10, 0xc1000004), (0x14, 0), (0x18, 0xc0000004), (0x1c, 0)] {
            Self::expect(s, scope, Register::Config(0x100, o), v, u32::MAX)?;
        }
        for o in [0x124, 0x128, 0x168] {
            Self::expect(s, scope, Register::Port(o), 0, u32::MAX)?;
        }
        for i in 0..64 {
            let v = s.binding.as_ref().unwrap().routes[i];
            Self::expect(s, scope, Register::Port(0x828 + i as u16 * 4), v, u32::MAX)?;
        }
        for (i, v) in J413.params.into_iter().enumerate() {
            Self::expect(s, scope, Register::Dart(i as u16 * 4), v, u32::MAX)?;
        }
        for o in [0x200, 0x208, 0x104] {
            Self::expect(s, scope, Register::Dart(o), 0, u32::MAX)?;
        }
        let error = Self::read(s, scope, Register::Dart(0x100))?;
        if error & (1 << 31) != 0 {
            let at = s.last.unwrap();
            Self::fault(s, 782, at);
            return Err(Error::AccessDenied);
        }
        Self::expect(s, scope, Register::Dart(0x80), 0, 1 << 31)?;
        // FAR words are captured without clearing stale invalid error residue.
        for o in [0x170, 0x174] {
            let _ = Self::read(s, scope, Register::Dart(o))?;
        }
        let enables = Self::read(s, scope, Register::Dart(0xc00))?;
        if !matches!(enables, 0 | 0xffff) || (denied && enables != 0xffff) {
            s.closed = true;
            return Err(Error::Busy);
        }
        for sid in 0..16 {
            let tcr = Self::read(s, scope, Register::Dart(0x1000 + sid * 4))?;
            if tcr > 1 || ((denied || enables != 0) && tcr != 0) {
                s.closed = true;
                return Err(Error::Busy);
            }
            Self::expect(s, scope, Register::Dart(0x1400 + sid * 4), 0, u32::MAX)?;
        }
        Self::tick(s, scope)
    }
    /// Invoked only by the native cold hook after the complete policy snapshot.
    /// Registry exclusivity is checked by that wrapper before entering this gate.
    pub fn prepare(
        &self,
        p: &Arc<Process>,
        c: &ColdContext,
        not_before: u64,
    ) -> Result<u64, Error> {
        if Arc::as_ptr(p) as u64 != c.owner() || c.epoch() != 1 || p.is_dying() {
            return Err(Error::AccessDenied);
        }
        let binding = Binding {
            process: p.clone(),
            epoch: c.epoch(),
            deadline: c.deadline(),
            routes: *c.routes(),
        };
        let mut s = self.state.lock();
        if s.closed || s.binding.is_some() || self.scope.poisoned() {
            return Err(Error::AccessDenied);
        }
        let now = s.io.now();
        if now < not_before || c.deadline() <= now || c.deadline() - now > LIMIT_NS {
            s.closed = true;
            return Err(Error::TimedOut);
        }
        s.last = Some(now);
        s.binding = Some(binding);
        let result = Self::guard(&mut s, self.scope, false);
        if result.is_err() {
            s.closed = true;
        }
        result?;
        Ok(s.last.unwrap())
    }
    pub fn commit(
        &self,
        c: &ColdContext,
        register: Register,
        value: u32,
        not_before: u64,
    ) -> Result<u64, Error> {
        let mut s = self.state.lock();
        if !Self::matches(&s, c) {
            return Err(Error::AccessDenied);
        }
        let expected = match s.step {
            n @ 0..32 => {
                if n % 2 == 0 {
                    (0x1000 + (n / 2) as u16 * 4, 0)
                } else {
                    (0x80, 0x100 + (n / 2) as u32)
                }
            }
            32 => (0xc00, 0xffff),
            n @ 33..49 => (0x80, 0x100 + (n - 33) as u32),
            _ => return Err(Error::AccessDenied),
        };
        if register != Register::Dart(expected.0) || value != expected.1 {
            s.closed = true;
            return Err(Error::AccessDenied);
        }
        s.last = Some(s.last.unwrap_or(0).max(not_before));
        Self::guard(&mut s, self.scope, false)?;
        Self::tick(&mut s, self.scope)?;
        // An admitted commit may issue or complete its stronger deny store
        // before another CPU obtains this gate and linearizes closure. AIC
        // scope poison is not that controller-close linearization point.
        s.attempted += 1;
        let result = s.io.store(expected.0, value);
        if let Err(error) = result {
            s.closed = true;
            return Err(error);
        }
        Self::tick(&mut s, self.scope)?;
        s.step += 1;
        Ok(s.last.unwrap())
    }
    pub fn finish(&self, c: &ColdContext, not_before: u64) -> Result<u64, Error> {
        let mut s = self.state.lock();
        if !Self::matches(&s, c) || s.step != 49 {
            return Err(Error::AccessDenied);
        }
        s.last = Some(s.last.unwrap_or(0).max(not_before));
        let result = Self::guard(&mut s, self.scope, true);
        if result.is_err() {
            s.closed = true;
        }
        result?;
        Ok(s.last.unwrap())
    }
}
