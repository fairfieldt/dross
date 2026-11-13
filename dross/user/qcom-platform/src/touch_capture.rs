//! CPU-only complete-frame accounting for the finite contact checker.
use dross_abi::{
    touch::{Contact, Contacts, Report},
    Error,
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Counts {
    pub polls: u32,
    pub no_frame: u32,
    pub complete: u32,
    pub empty: u32,
    pub down: u32,
    pub moved: u32,
    pub lift: u32,
    pub cancel: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub down: u16,
    pub moved: u16,
    pub lift: u16,
    pub frame: Contacts,
}
pub struct Capture {
    epoch: u64,
    time: u64,
    held: u16,
    slots: [Contact; 10],
    pub counts: Counts,
}
impl Capture {
    pub fn seed(seed: Report) -> Result<(Self, Change), Error> {
        if !seed.seed
            || seed.epoch == 0
            || seed.time_ns == 0
            || seed.frame.is_none()
            || seed.status & 0xc0 != 0
            || seed.status & 15 > 1
        {
            return Err(Error::InvalidArgs);
        }
        let mut s = Self {
            epoch: seed.epoch,
            time: seed.time_ns,
            held: 0,
            slots: [Contact::default(); 10],
            counts: Counts::default(),
        };
        let change = s.frame(seed.frame.unwrap())?;
        Ok((s, change))
    }
    pub fn poll(&mut self, r: Report) -> Result<Option<Change>, Error> {
        if r.seed
            || r.epoch != self.epoch
            || r.time_ns < self.time
            || r.status & 0xc0 != 0
            || r.status & 15 > 1
        {
            return Err(Error::InvalidArgs);
        }
        // Validate the whole frame before changing counters or held state.
        let change = match r.frame {
            Some(frame) => Some(self.frame(frame)?),
            None => None,
        };
        self.time = r.time_ns;
        self.counts.polls += 1;
        if change.is_none() {
            self.counts.no_frame += 1
        }
        Ok(change)
    }
    fn frame(&mut self, frame: Contacts) -> Result<Change, Error> {
        if frame.count > 10 {
            return Err(Error::InvalidArgs);
        }
        let mut held = 0u16;
        let mut slots = [Contact::default(); 10];
        let mut moved = 0;
        for c in &frame.slots[..frame.count as usize] {
            if c.id >= 10 || held & (1 << c.id) != 0 || c.x > 1079 || c.y > 2279 {
                return Err(Error::InvalidArgs);
            }
            let bit = 1 << c.id;
            held |= bit;
            slots[c.id as usize] = *c;
            let old = self.slots[c.id as usize];
            if self.held & bit != 0 && (old.x, old.y) != (c.x, c.y) {
                moved |= bit
            }
        }
        let down = held & !self.held;
        let lift = self.held & !held;
        self.counts.complete += 1;
        self.counts.empty += u32::from(held == 0);
        self.counts.down += down.count_ones();
        self.counts.moved += moved.count_ones();
        self.counts.lift += lift.count_ones();
        self.held = held;
        self.slots = slots;
        Ok(Change {
            down,
            moved,
            lift,
            frame,
        })
    }
    /// Local invalidation only; it is never reported as an observed sensor lift.
    pub fn cancel(&mut self) {
        self.counts.cancel += 1;
        self.held = 0;
        self.slots = [Contact::default(); 10]
    }
    pub fn held(&self) -> u16 {
        self.held
    }
    pub fn complete_gesture(&self) -> bool {
        self.counts.down > 0 && self.counts.moved > 0 && self.counts.lift > 0 && self.held == 0
    }
}
