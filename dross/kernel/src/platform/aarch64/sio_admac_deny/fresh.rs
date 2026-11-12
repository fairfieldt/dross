// SPDX-License-Identifier: GPL-2.0-only
//! Fixed post-wake capture: no store/barrier/map API. Every device load has
//! live fault/owner/clock checks on both sides; DART loads have two full headers.
use super::empty_guard::{Bound, Fault, post_deny};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register {
    Power(u16),
    Shutdown,
    Dart(u16),
}
pub fn register(i: usize) -> Register {
    match i {
        0..=8 => Register::Power(
            [
                0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
            ][i],
        ),
        9 => Register::Shutdown,
        10..=21 => Register::Dart(
            [
                0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
            ][i - 10],
        ),
        22..=37 => Register::Dart(0x1000 + (i as u16 - 22) * 4),
        38..=53 => Register::Dart(0x1400 + (i as u16 - 38) * 4),
        _ => unreachable!(),
    }
}
pub trait ReadIo {
    fn now(&mut self) -> u64;
    /// Recheck the clock after any source/IRQ preparation, immediately before
    /// the selected volatile load. Floors/deadlines come from this held session.
    fn read(&mut self, r: Register, floor: u64, deadline: u64) -> Result<u32, Fault>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    pub generation: u64,
    pub previous_end: u64,
    pub started: u64,
    pub finished: u64,
    pub loads: u64,
    pub words: [u32; 54],
}
#[derive(Clone, Copy)]
pub struct Watermark {
    pub bound: Bound,
    pub generation: u64,
    pub end: u64,
    fault: Option<Fault>,
}
impl Watermark {
    pub fn new(bound: Bound, end: u64) -> Self {
        Self {
            bound,
            generation: 0,
            end,
            fault: None,
        }
    }
    pub fn capture(
        &mut self,
        io: &mut impl ReadIo,
        cached: &[u32; 54],
        mut live: impl FnMut() -> Result<(), Fault>,
    ) -> Result<Capture, Fault> {
        if let Some(f) = self.fault {
            return Err(f);
        }
        let result = self.capture_inner(io, cached, &mut live);
        if let Err(f) = result {
            self.fault = Some(f);
        }
        result
    }
    fn capture_inner(
        &mut self,
        io: &mut impl ReadIo,
        cached: &[u32; 54],
        mut live: impl FnMut() -> Result<(), Fault>,
    ) -> Result<Capture, Fault> {
        if self.generation >= 2 {
            return Err(Fault::Reused);
        }
        let previous_end = self.end;
        let mut loads = 0;
        fn tick(
            io: &mut impl ReadIo,
            b: &mut Bound,
            live: &mut impl FnMut() -> Result<(), Fault>,
        ) -> Result<u64, Fault> {
            live()?;
            let now = io.now();
            b.tick(now)?;
            live()?;
            // A lock-backed liveness check may itself consume the bound.
            let final_now = io.now();
            b.tick(final_now)?;
            Ok(final_now)
        }
        fn load(
            io: &mut impl ReadIo,
            b: &mut Bound,
            live: &mut impl FnMut() -> Result<(), Fault>,
            r: Register,
            loads: &mut u64,
        ) -> Result<u32, Fault> {
            tick(io, b, live)?;
            let v = match io.read(r, b.last(), b.deadline()) {
                Ok(v) => v,
                Err(f) => {
                    live()?;
                    return Err(f);
                }
            };
            *loads += 1;
            tick(io, b, live)?;
            Ok(v)
        }
        fn header(
            io: &mut impl ReadIo,
            b: &mut Bound,
            live: &mut impl FnMut() -> Result<(), Fault>,
            cached: &[u32; 54],
            loads: &mut u64,
        ) -> Result<[u32; 10], Fault> {
            let mut h = [0; 10];
            for i in 0..10 {
                h[i] = load(io, b, live, register(i), loads)?;
            }
            let mut image = *cached;
            image[..10].copy_from_slice(&h);
            post_deny(cached, &image)?;
            Ok(h)
        }
        let started = tick(io, &mut self.bound, &mut live)?;
        if started < previous_end {
            return Err(Fault::Clock);
        }
        let h = header(io, &mut self.bound, &mut live, cached, &mut loads)?;
        let mut words = [0; 54];
        words[..10].copy_from_slice(&h);
        for i in 10..54 {
            if header(io, &mut self.bound, &mut live, cached, &mut loads)? != h {
                return Err(Fault::Guard);
            }
            words[i] = load(io, &mut self.bound, &mut live, register(i), &mut loads)?;
            if words[i] != cached[i] {
                return Err(Fault::Guard);
            }
            if header(io, &mut self.bound, &mut live, cached, &mut loads)? != h {
                return Err(Fault::Guard);
            }
        }
        if header(io, &mut self.bound, &mut live, cached, &mut loads)? != h {
            return Err(Fault::Guard);
        }
        post_deny(cached, &words)?;
        let finished = tick(io, &mut self.bound, &mut live)?;
        if finished < started {
            return Err(Fault::Clock);
        }
        self.generation = self.generation.checked_add(1).ok_or(Fault::Reused)?;
        self.end = finished;
        Ok(Capture {
            generation: self.generation,
            previous_end,
            started,
            finished,
            loads,
            words,
        })
    }
}
