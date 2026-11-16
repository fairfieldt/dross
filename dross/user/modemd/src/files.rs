//! The modem's files, from the process that owns UFS (phone-modemd today; ufsd once Phase 4.2 splits it): the
//! MBA, the modem bundle and wlanmdsp from the active slot's modem partition, each sealed by the kernel to a pinned
//! file, and the four NV partitions (modemst1, modemst2, fsg, fsc) the remote file service starts from.
//!
//! On the init channel between them (`files` here, `modem-files` there): this side writes [`REQUEST`]; the owner
//! answers [`READY`] with seven handles, in [`NAMES`] order, each READ and MAP, or [`REFUSED`] and a reason with
//! none. The owner reads UFS for each request; this side asks once per modem run (a run handed over needs none).
use alloc::vec::Vec;

pub const REQUEST: &[u8] = b"modem-files?";
pub const READY: &[u8] = b"modem-files 1";
pub const REFUSED: &[u8] = b"modem-files refused: ";
pub const NAMES: [&str; 7] = ["mba", "modem-bundle", "wlanmdsp", "modemst1", "modemst2", "fsg", "fsc"];
/// The NV images' sizes, as the remote file service holds them (`qcom_rmtfs` IMAGE_BYTES).
pub const NV_BYTES: [u64; 4] = [2097152, 2097152, 2097152, 131072];

/// What an answer says.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer<'a> {
    Ready,
    Refused(&'a str),
}
pub fn parse(bytes: &[u8], handles: usize) -> Option<Answer<'_>> {
    if bytes == READY && handles == NAMES.len() {
        return Some(Answer::Ready);
    }
    if handles == 0 && bytes.starts_with(REFUSED) {
        return core::str::from_utf8(&bytes[REFUSED.len()..]).ok().map(Answer::Refused);
    }
    None
}
pub fn refused(reason: &str) -> Vec<u8> {
    let mut b = REFUSED.to_vec();
    b.extend_from_slice(reason.as_bytes());
    b
}

#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub use native::*;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
mod native {
    use super::*;
    use dross_abi::vm;
    use dross_rt::{Handle, println, sys};

    struct Mapped {
        memory: Handle,
        at: u64,
        len: usize,
    }
    impl Mapped {
        fn new(memory: Handle) -> Result<Self, &'static str> {
            let size = sys::mem_size(memory).map_err(|_| "file size")?;
            let at = sys::vm_map(memory, 0, size, 0, vm::READ).map_err(|_| "file not mapped")?;
            Ok(Self { memory, at, len: size as usize })
        }
        fn bytes(&self) -> &[u8] {
            // SAFETY: mapped readable for `len` bytes for as long as this lives.
            unsafe { core::slice::from_raw_parts(self.at as *const u8, self.len) }
        }
    }
    impl Drop for Mapped {
        fn drop(&mut self) {
            let _ = sys::vm_unmap(self.at, self.len as u64);
            let _ = sys::close(self.memory);
        }
    }

    /// The firmware, mapped, for start-up and the file servers. wlanmdsp stays for as long as the modem runs: its
    /// TFTP server reads it when the modem's Wi-Fi user PD asks.
    pub struct Firmware {
        mba: Mapped,
        bundle: Mapped,
        pub wlan: (Handle, u64, usize),
        nv: [Mapped; 4],
    }
    impl Firmware {
        pub fn mba(&self) -> &[u8] {
            self.mba.bytes()
        }
        pub fn bundle(&self) -> &[u8] {
            self.bundle.bytes()
        }
        /// The NV images as the remote file service's baselines.
        pub fn nv(&self) -> Result<[Vec<u8>; 4], &'static str> {
            let mut out: [Vec<u8>; 4] = Default::default();
            for (i, image) in self.nv.iter().enumerate() {
                let want = NV_BYTES[i] as usize;
                if image.len < want {
                    return Err("NV image short");
                }
                out[i].try_reserve_exact(want).map_err(|_| "NV memory")?;
                out[i].extend_from_slice(&image.bytes()[..want]);
            }
            Ok(out)
        }
        /// Unmap what start-up needed and only it: MBA, the bundle, the NV copies. wlanmdsp stays.
        pub fn release_boot(self) -> (Handle, u64, usize) {
            self.wlan
        }
    }

    /// Ask the UFS owner for the files and wait at most `limit_ns` for them.
    pub fn request(channel: Handle, limit_ns: u64) -> Result<Firmware, &'static str> {
        sys::channel_write(channel, REQUEST, &[]).map_err(|_| "files channel")?;
        let mut bytes = alloc::vec![0u8; 256];
        let mut handles = [Handle(0); 8];
        let deadline = sys::clock().saturating_add(limit_ns);
        let (n, nh) = sys::channel_read(channel, &mut bytes, &mut handles, deadline).map_err(|_| "no files answer")?;
        match parse(&bytes[..n], nh) {
            Some(Answer::Ready) => {}
            Some(Answer::Refused(reason)) => {
                println!("modemd: files refused: {reason}");
                return Err("files refused");
            }
            None => {
                for h in &handles[..nh] {
                    let _ = sys::close(*h);
                }
                return Err("files answer malformed");
            }
        }
        let wlan_size = sys::mem_size(handles[2]).map_err(|_| "wlanmdsp size")?;
        let wlan_at = sys::vm_map(handles[2], 0, wlan_size, 0, vm::READ).map_err(|_| "wlanmdsp not mapped")?;
        Ok(Firmware {
            mba: Mapped::new(handles[0])?,
            bundle: Mapped::new(handles[1])?,
            wlan: (handles[2], wlan_at, wlan_size as usize),
            nv: [Mapped::new(handles[3])?, Mapped::new(handles[4])?, Mapped::new(handles[5])?, Mapped::new(handles[6])?],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn answers_parse_only_with_their_handle_counts() {
        assert_eq!(parse(READY, 7), Some(Answer::Ready));
        assert_eq!(parse(READY, 6), None);
        assert_eq!(parse(&refused("no modem partition"), 0), Some(Answer::Refused("no modem partition")));
        assert_eq!(parse(&refused("x"), 1), None);
        assert_eq!(parse(b"modem-files 2", 7), None);
    }
}
