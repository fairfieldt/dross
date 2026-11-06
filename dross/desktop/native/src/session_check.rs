//! Bounded private PTY acceptance codec. No device access or production option.
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
pub const INTERACTION_MS: u64 = 30_000;
pub const CLEANUP_MS: u64 = 10_000;
pub const PROBE_MS: u64 = 250;
pub const MAX_RELAY: usize = 64 * 1024;
pub const MAX_TOTAL: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    UnexpectedInput,
    State,
    OutputLimit,
}
/// Compare real terminal input and real PTY output. The expected response is
/// absent from the injected source text, so TTY command echo cannot pass.
pub struct Check {
    command: Vec<u8>,
    response: Vec<u8>,
    pub focused: bool,
    pub command_queued: bool,
    command_at: usize,
    pub replied: bool,
    pub response_forwarded: bool,
    pub exit_queued: bool,
    exit_at: usize,
    line: Vec<u8>,
    long_line: bool,
    total: usize,
}
impl Check {
    pub fn new(nonce: [u8; 16]) -> Self {
        let mut hex = String::new();
        for byte in nonce {
            hex.push_str(&format!("{byte:02x}"));
        }
        let command = format!("printf 'DROSS-PTY-%s-%s\\n' '{hex}' \"$((19+23))\"\r").into_bytes();
        let response = format!("DROSS-PTY-{hex}-42").into_bytes();
        Self {
            command,
            response,
            focused: false,
            command_queued: false,
            command_at: 0,
            replied: false,
            response_forwarded: false,
            exit_queued: false,
            exit_at: 0,
            line: Vec::new(),
            long_line: false,
            total: 0,
        }
    }
    pub fn command(&self) -> &[u8] {
        &self.command
    }
    pub fn command_complete(&self) -> bool {
        self.command_at == self.command.len()
    }
    pub fn queue_command(&mut self) -> Result<(), Fault> {
        if !self.focused || self.command_queued {
            return Err(Fault::State);
        }
        self.command_queued = true;
        Ok(())
    }
    pub fn app(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        for &byte in bytes {
            if !self.command_queued {
                if byte != b'\r' {
                    return Err(Fault::UnexpectedInput);
                }
                self.focused = true;
            } else if !self.command_complete() {
                // Already queued readiness probes precede the sole command.
                if self.command_at == 0 && byte == b'\r' {
                    continue;
                }
                if self.command[self.command_at] != byte {
                    return Err(Fault::UnexpectedInput);
                }
                self.command_at += 1;
            } else {
                if !self.exit_queued || self.exit_at == 5 || b"exit\r"[self.exit_at] != byte {
                    return Err(Fault::UnexpectedInput);
                }
                self.exit_at += 1;
            }
        }
        Ok(())
    }
    pub fn pty(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        self.total = self
            .total
            .checked_add(bytes.len())
            .filter(|n| *n <= MAX_TOTAL)
            .ok_or(Fault::OutputLimit)?;
        for &byte in bytes {
            if byte == b'\n' {
                if !self.long_line
                    && self.line.strip_suffix(b"\r").unwrap_or(&self.line) == self.response
                {
                    if !self.command_complete() {
                        return Err(Fault::State);
                    }
                    self.replied = true;
                }
                self.line.clear();
                self.long_line = false;
            } else if self.line.len() < 512 {
                self.line.push(byte);
            } else {
                self.long_line = true;
            }
        }
        Ok(())
    }
    /// Called only after every queued PTY byte has reached the actual app.
    pub fn queue_exit(&mut self) -> Result<(), Fault> {
        if !self.replied || self.exit_queued {
            return Err(Fault::State);
        }
        self.response_forwarded = true;
        self.exit_queued = true;
        Ok(())
    }
    pub fn eof(&self) -> Result<(), Fault> {
        if self.replied && self.response_forwarded && self.exit_at == 5 {
            Ok(())
        } else {
            Err(Fault::State)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn armed() -> Check {
        let mut c = Check::new([0xa5; 16]);
        c.app(b"\r\r").unwrap();
        c.queue_command().unwrap();
        c
    }
    #[test]
    fn single_fresh_command_echo_cannot_substitute_for_shell_response() {
        let mut c = armed();
        let command = c.command().to_vec();
        assert!(!command.windows(c.response.len()).any(|w| w == c.response));
        for chunk in command.chunks(3) {
            c.app(chunk).unwrap();
        }
        c.pty(&command).unwrap();
        c.pty(b"\n").unwrap();
        assert!(!c.replied);
        let mut wrong = c.response.clone();
        *wrong.last_mut().unwrap() = b'3';
        wrong.extend_from_slice(b"\r\n");
        c.pty(&wrong).unwrap();
        assert!(!c.replied);
        let mut response = c.response.clone();
        response.extend_from_slice(b"\r\n");
        for chunk in response.chunks(2) {
            c.pty(chunk).unwrap();
        }
        assert!(c.replied);
        assert!(c.eof().is_err());
        c.queue_exit().unwrap();
        c.app(b"ex").unwrap();
        assert!(c.eof().is_err());
        c.app(b"it\r").unwrap();
        c.eof().unwrap();
        assert!(c.queue_exit().is_err());
        assert!(c.app(b"exit\r").is_err());
    }
    #[test]
    fn missing_out_of_order_stale_or_extra_input_never_passes() {
        let mut c = Check::new([1; 16]);
        assert!(c.queue_command().is_err());
        assert!(c.eof().is_err());
        assert!(c.app(b"a").is_err());
        let mut c = armed();
        assert!(c.queue_command().is_err());
        assert!(c.queue_exit().is_err());
        assert!(c.app(b"wrong").is_err());
        let mut c = armed();
        let response = c.response.clone();
        assert_eq!(
            c.pty(&[response.as_slice(), b"\n"].concat()),
            Err(Fault::State)
        );
        let mut c = armed();
        let command = c.command().to_vec();
        c.app(&command).unwrap();
        let stale = Check::new([2; 16]).response;
        c.pty(&[stale.as_slice(), b"\n"].concat()).unwrap();
        assert!(!c.replied);
        assert!(c.eof().is_err());
        assert!(c.app(b"\r").is_err());
    }
    #[test]
    fn line_total_bounds_and_child_deadlines_are_finite() {
        let mut c = armed();
        let command = c.command().to_vec();
        c.app(&command).unwrap();
        c.pty(&[b'x'; 512]).unwrap();
        let response = c.response.clone();
        c.pty(&[response.as_slice(), b"\n"].concat()).unwrap();
        assert!(!c.replied);
        assert!(c.pty(&alloc::vec![0;MAX_TOTAL]).is_err());
        assert_eq!(INTERACTION_MS + CLEANUP_MS, 40_000);
        const { assert!(MAX_RELAY < MAX_TOTAL) };
    }
}
