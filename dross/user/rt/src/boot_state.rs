//! Bounded, non-secret installation identity and settings on a supplied Files directory.
//! The caller must be the sole writer. No private keys, clock values or disk selection are inferred.
use alloc::vec::Vec;
use crate::{deadline::Deadline, protocol::filesystem::{Directory, FileError, open_flags}};
const NAME: &str = "bootstrap.state";
const PENDING: &str = "bootstrap.pending";
const MAGIC: &[u8; 8] = b"DROSSST1";
pub const MAX_SETTINGS: usize = 4096;
const HEADER: usize = 44;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State { identity: [u8; 32], settings: Vec<u8> }
impl State {
    pub fn identity(&self) -> &[u8; 32] { &self.identity }
    pub fn settings(&self) -> &[u8] { &self.settings }
    pub fn decode(bytes: &[u8]) -> Result<Self, FileError> {
        if bytes.len() < HEADER || &bytes[..8] != MAGIC { return Err(FileError::Invalid); }
        let identity: [u8; 32] = bytes[8..40].try_into().unwrap();
        let size = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        if identity == [0; 32] || size > MAX_SETTINGS || bytes.len() != HEADER + size { return Err(FileError::Invalid); }
        Ok(Self {identity, settings: bytes[HEADER..].to_vec()})
    }
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + self.settings.len());
        out.extend_from_slice(MAGIC);out.extend_from_slice(&self.identity);
        out.extend_from_slice(&(self.settings.len() as u32).to_le_bytes());out.extend_from_slice(&self.settings);out
    }
}
pub fn load(directory: &mut Directory, deadline: Deadline) -> Result<State, FileError> {
    let mut file = directory.open(NAME, open_flags::READ, deadline)?;
    State::decode(&file.read_to_end(HEADER + MAX_SETTINGS, deadline)?)
}
fn commit(directory: &mut Directory, state: &State, deadline: Deadline) -> Result<(), FileError> {
    // An uncertain/stale pending file blocks mutation; never silently delete it or regenerate identity.
    let mut file = directory.open(PENDING, open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE, deadline)?;
    file.set_permissions(0o600, deadline)?;
    file.write_all(0, &state.encode(), deadline)?;
    file.sync(deadline)?;drop(file);
    let mut check = directory.open(PENDING, open_flags::READ, deadline)?;
    if State::decode(&check.read_to_end(HEADER + MAX_SETTINGS, deadline)?)? != *state { return Err(FileError::Failed); }
    drop(check);
    directory.rename(PENDING, NAME, deadline)?;
    // A sync error means outcome uncertain. Callers must stop, then reopen rather than inventing success.
    directory.sync(deadline)
}
pub fn load_or_create(directory: &mut Directory, deadline: Deadline,
                      entropy: impl FnOnce(&mut [u8; 32]) -> Result<(), FileError>) -> Result<State, FileError> {
    match load(directory, deadline) {
        Ok(state) => Ok(state),
        Err(FileError::NotFound) => {
            let mut identity = [0; 32];entropy(&mut identity)?;
            if identity == [0; 32] { return Err(FileError::Invalid); }
            let state = State {identity, settings: Vec::new()};
            commit(directory, &state, deadline)?;Ok(state)
        }
        Err(error) => Err(error),
    }
}
pub fn save_settings(directory: &mut Directory, state: &mut State, settings: &[u8], deadline: Deadline) -> Result<(), FileError> {
    if settings.len() > MAX_SETTINGS { return Err(FileError::TooLarge); }
    if load(directory, deadline)? != *state { return Err(FileError::Busy); }
    let next = State {identity: state.identity, settings: settings.to_vec()};
    commit(directory, &next, deadline)?;*state = next;Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn bounded_version_and_lengths() {
        let state = State {identity:[7;32],settings:alloc::vec![9;MAX_SETTINGS]};
        let bytes = state.encode();assert_eq!(State::decode(&bytes),Ok(state));
        for size in 0..bytes.len() { assert_eq!(State::decode(&bytes[..size]),Err(FileError::Invalid)); }
        for (at,value) in [(0,b'X'),(7,b'2'),(40,0xff),(41,0xff)] {
            let mut bad=bytes.clone();bad[at]=value;assert_eq!(State::decode(&bad),Err(FileError::Invalid));
        }
        let mut bad=bytes.clone();bad[8..40].fill(0);assert_eq!(State::decode(&bad),Err(FileError::Invalid));
        let mut bad=bytes;bad.push(0);assert_eq!(State::decode(&bad),Err(FileError::Invalid));
    }
}
