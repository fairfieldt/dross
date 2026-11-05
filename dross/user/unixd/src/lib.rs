#![no_std]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::abi::personality as wire;
use dross_rt::{Error, Handle, sys};

/// UTS namespace owned by this Unix environment, rather than global kernel state.
pub struct Environment {
    hostname: Vec<u8>,
}
impl Default for Environment {
    fn default() -> Self {
        Self {
            hostname: b"dross".to_vec(),
        }
    }
}
pub trait CallMemory {
    fn read(&mut self, address: u64, length: usize) -> Result<Vec<u8>, i64>;
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), i64>;
}
impl Environment {
    pub fn with_hostname(hostname: &[u8]) -> Result<Self, Error> {
        if hostname.len() > 64 || hostname.contains(&0) {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            hostname: hostname.to_vec(),
        })
    }
    /// None means explicitly delegate an unmigrated syscall, before any effects.
    pub fn dispatch(&mut self, req: wire::Request, memory: &mut impl CallMemory) -> Option<i64> {
        Some(match req.number {
            39 => req.pid as i64,
            186 => req.tid as i64,
            63 => {
                let mut out = [0u8; 390];
                for (i, s) in [
                    b"Linux".as_slice(),
                    &self.hostname,
                    b"6.12.0-dross",
                    b"#1 SMP dross",
                    b"x86_64",
                    b"(none)",
                ]
                .iter()
                .enumerate()
                {
                    out[i * 65..i * 65 + s.len()].copy_from_slice(s);
                }
                match memory.write(req.args[0], &out) {
                    Ok(()) => 0,
                    Err(e) => e,
                }
            }
            _ => return None,
        })
    }
}
struct RemoteMemory {
    reply: Handle,
}
fn receive(reply: Handle, max: usize) -> Result<Vec<u8>, i64> {
    let mut out = alloc::vec![0; max];
    let (n, _) =
        sys::channel_read(reply, &mut out, &mut [], sys::after_ms(4000)).map_err(|_| -5)?;
    out.truncate(n);
    Ok(out)
}
impl CallMemory for RemoteMemory {
    fn read(&mut self, address: u64, length: usize) -> Result<Vec<u8>, i64> {
        if length > wire::MAX_COPY {
            return Err(-22);
        }
        sys::channel_write(
            self.reply,
            &wire::header(wire::READ, 0, address, length as u64),
            &[],
        )
        .map_err(|_| -5)?;
        let out = receive(self.reply, 8 + length)?;
        let status = i64::from_le_bytes(out.get(..8).ok_or(-5)?.try_into().map_err(|_| -5)?);
        if status != 0 {
            return Err(status);
        }
        if out.len() != 8 + length {
            return Err(-5);
        }
        Ok(out[8..].to_vec())
    }
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), i64> {
        if bytes.len() > wire::MAX_COPY {
            return Err(-22);
        }
        let mut request = wire::header(wire::WRITE, 0, address, bytes.len() as u64).to_vec();
        request.extend_from_slice(bytes);
        sys::channel_write(self.reply, &request, &[]).map_err(|_| -5)?;
        let out = receive(self.reply, 8)?;
        let status = i64::from_le_bytes(out.as_slice().try_into().map_err(|_| -5)?);
        if status == 0 { Ok(()) } else { Err(status) }
    }
}
/// Serves one environment. Reply channels are closed after every call, including errors.
pub fn run(service: Handle, mut environment: Environment) -> Result<(), Error> {
    loop {
        let mut bytes = [0; wire::REQUEST_BYTES];
        let mut handles = [Handle(0)];
        let (n, nh) = sys::channel_read(service, &mut bytes, &mut handles, u64::MAX)?;
        let req = wire::Request::decode(&bytes[..n]);
        if nh != 1 || req.is_none() {
            for h in &handles[..nh] {
                let _ = sys::close(*h);
            }
            continue;
        }
        let reply = handles[0];
        let result = environment.dispatch(req.unwrap(), &mut RemoteMemory { reply });
        let (op, value) = match result {
            Some(value) => (wire::COMPLETE, value as u64),
            None => (wire::LEGACY, 0),
        };
        let _ = sys::channel_write(reply, &wire::header(op, value, 0, 0), &[]);
        let _ = sys::close(reply);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Memory {
        bytes: Vec<u8>,
        fail: bool,
    }
    impl CallMemory for Memory {
        fn read(&mut self, _: u64, _: usize) -> Result<Vec<u8>, i64> {
            unreachable!()
        }
        fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), i64> {
            assert_eq!(address, 4096);
            if self.fail {
                Err(-14)
            } else {
                self.bytes = bytes.to_vec();
                Ok(())
            }
        }
    }
    #[test]
    fn identity_uts_and_bad_pointer() {
        assert_eq!(
            Environment::with_hostname(&[b'x'; 65]).err(),
            Some(Error::InvalidArgs)
        );
        assert_eq!(
            Environment::with_hostname(b"bad\0name").err(),
            Some(Error::InvalidArgs)
        );
        let mut env = Environment::default();
        let mut mem = Memory {
            bytes: Vec::new(),
            fail: false,
        };
        let mut req = wire::Request {
            number: 63,
            pid: 10,
            tid: 12,
            args: [4096, 0, 0, 0, 0, 0],
        };
        assert_eq!(env.dispatch(req, &mut mem), Some(0));
        assert_eq!(mem.bytes.len(), 390);
        assert_eq!(&mem.bytes[65..71], b"dross\0");
        mem.fail = true;
        assert_eq!(env.dispatch(req, &mut mem), Some(-14));
        req.number = 39;
        assert_eq!(env.dispatch(req, &mut mem), Some(10));
        req.number = 186;
        assert_eq!(env.dispatch(req, &mut mem), Some(12));
        req.number = 9;
        assert_eq!(env.dispatch(req, &mut mem), None);
    }
}
