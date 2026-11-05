//! Pure owner/generation state. The caller holds SERIAL and retains the owner's
//! Weak allocation identity, so a dead owner's address cannot be reused.
use dross_abi::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    Replay,
    Verify,
}
pub struct State {
    generation: u64,
    owner: usize,
    held: bool,
}
impl State {
    pub const fn new() -> Self {
        Self {
            generation: 0,
            owner: 0,
            held: false,
        }
    }
    pub fn hold(&mut self, owner: usize) -> Result<u64, Error> {
        if owner == 0 {
            return Err(Error::InvalidArgs);
        }
        if self.held {
            return if self.owner == owner {
                Ok(self.generation)
            } else {
                Err(Error::Busy)
            };
        }
        let next = self.generation.checked_add(1).ok_or(Error::NoResources)?;
        self.owner = owner;
        self.generation = next;
        self.held = true;
        Ok(next)
    }
    pub fn authorize_release(&self, owner: usize, token: u64) -> Result<Release, Error> {
        if owner == 0 || token == 0 || self.owner != owner || self.generation != token {
            return Err(Error::AccessDenied);
        }
        Ok(if self.held {
            Release::Verify
        } else {
            Release::Replay
        })
    }
    pub fn release(&mut self, owner: usize, token: u64) -> Result<(), Error> {
        self.authorize_release(owner, token)?;
        self.held = false;
        Ok(())
    }
    #[cfg(any(test, feature = "framebuffer-io-test"))]
    pub fn held(&self) -> bool {
        self.held
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn another_owner_and_stale_tokens_never_open_a_hold() {
        let mut state = State::new();
        let a = state.hold(10).unwrap();
        assert_eq!(state.hold(10), Ok(a));
        assert_eq!(state.hold(20), Err(Error::Busy));
        assert_eq!(state.release(20, a), Err(Error::AccessDenied));
        assert_eq!(state.release(10, a + 1), Err(Error::AccessDenied));
        assert!(state.held());
        state.release(10, a).unwrap();
        assert_eq!(state.authorize_release(10, a), Ok(Release::Replay));
        let b = state.hold(10).unwrap();
        assert!(b > a);
        assert_eq!(state.release(10, a), Err(Error::AccessDenied));
        assert!(state.held());
    }
    #[test]
    fn failed_verification_leaves_the_same_epoch_held() {
        let mut state = State::new();
        let token = state.hold(42).unwrap();
        assert_eq!(state.authorize_release(42, token), Ok(Release::Verify));
        // No completion call on failed hardware/display validation.
        assert!(state.held());
        assert_eq!(state.hold(42), Ok(token));
        assert_eq!(state.authorize_release(0, token), Err(Error::AccessDenied));
    }
}
