//! Linux LP64 wire layouts. RV64 and AArch64 use asm-generic stat and naturally aligned
//! epoll_event; x86-64 retains its historical stat and packed epoll_event.
//! Sources: Linux UAPI asm-generic/{stat,statfs,fcntl,termbits}.h and
//! linux/eventpoll.h; musl arch/{generic,x86_64,riscv64,aarch64}/bits and sys/socket.h.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abi {
    X86_64,
    Riscv64,
}
#[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
pub const TARGET: Abi = Abi::Riscv64;
// 32-bit x86 programs get their own ILP32 structures from the conversion at the call boundary (i386), which takes
// the x86-64 forms from the shared handlers; epoll_event is the same packed one on both.
#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
pub const TARGET: Abi = Abi::X86_64;

pub const STAT_MAX_BYTES: usize = 144;
pub const STATFS_BYTES: usize = 120;
pub const MSGHDR_BYTES: usize = 56;
pub const CMSGHDR_BYTES: usize = 16;
pub const CMSG_ALIGN: usize = 8;
pub const FLOCK_BYTES: usize = 32;
pub const KERNEL_TERMIOS_BYTES: usize = 36;
pub const WINSIZE_BYTES: usize = 8;
pub const DIRENT64_NAME: usize = 19;

#[derive(Default)]
pub struct Stat {
    pub device: u64,
    pub inode: u64,
    pub links: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub rdev: u64,
    pub size: u64,
    pub block_size: u64,
    pub blocks: u64,
    /// Access, modification and change times in nanoseconds since the epoch.
    pub times: [u64; 3],
}
fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn put64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}
impl Abi {
    pub const fn stat_size(self) -> usize {
        match self {
            Self::X86_64 => 144,
            Self::Riscv64 => 128,
        }
    }
    pub fn stat(self, value: &Stat, out: &mut [u8; STAT_MAX_BYTES]) {
        out.fill(0);
        put64(out, 0, value.device);
        put64(out, 8, value.inode);
        match self {
            Self::X86_64 => {
                put64(out, 16, value.links);
                put32(out, 24, value.mode);
                put32(out, 28, value.uid);
                put32(out, 32, value.gid);
                put64(out, 40, value.rdev);
                put64(out, 56, value.block_size);
            }
            Self::Riscv64 => {
                put32(out, 16, value.mode);
                put32(out, 20, value.links as u32);
                put32(out, 24, value.uid);
                put32(out, 28, value.gid);
                put64(out, 32, value.rdev);
                put32(out, 56, value.block_size as u32);
            }
        }
        put64(out, 48, value.size);
        put64(out, 64, value.blocks);
        for (at, time) in [72, 88, 104].into_iter().zip(value.times) {
            put64(out, at, time / 1_000_000_000);
            put64(out, at + 8, time % 1_000_000_000);
        }
    }
    pub const fn epoll_size(self) -> usize {
        match self {
            Self::X86_64 => 12,
            Self::Riscv64 => 16,
        }
    }
    const fn epoll_data(self) -> usize {
        match self {
            Self::X86_64 => 4,
            Self::Riscv64 => 8,
        }
    }
    pub fn decode_epoll(self, bytes: &[u8]) -> Option<(u32, u64)> {
        if bytes.len() != self.epoll_size() {
            return None;
        }
        let data = self.epoll_data();
        Some((
            u32::from_le_bytes(bytes[..4].try_into().ok()?),
            u64::from_le_bytes(bytes[data..data + 8].try_into().ok()?),
        ))
    }
    pub fn epoll(self, events: u32, data: u64, out: &mut [u8; 16]) {
        out.fill(0);
        put32(out, 0, events);
        put64(out, self.epoll_data(), data);
    }
}

/// Both supported LP64 ABIs use Linux's 64-bit user_msghdr. Musl exposes some
/// lengths as 32-bit fields followed by padding; its syscall wrappers clear it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageHeader {
    pub name: u64,
    pub name_len: u32,
    pub iov: u64,
    pub iov_len: u64,
    pub control: u64,
    pub control_len: u64,
    pub flags: u32,
}
impl MessageHeader {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != MSGHDR_BYTES {
            return None;
        }
        let word = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        Some(Self {
            name: word(0),
            name_len: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            iov: word(16),
            iov_len: word(24),
            control: word(32),
            control_len: word(40),
            flags: u32::from_le_bytes(bytes[48..52].try_into().unwrap()),
        })
    }
}

/// statfs is shared by x86-64 and asm-generic LP64, including the 8-byte fsid.
pub fn statfs(kind: u64, block_size: u64, stats: [u64; 4], device: u64) -> [u8; STATFS_BYTES] {
    let [blocks, free, files, free_files] = stats;
    let mut out = [0; STATFS_BYTES];
    for (i, value) in [
        kind, block_size, blocks, free, free, files, free_files, device, 255, block_size,
    ]
    .into_iter()
    .enumerate()
    {
        put64(&mut out, i * 8, value);
    }
    out
}

pub fn dirent64_size(name_len: usize) -> usize {
    (DIRENT64_NAME + name_len + 1).next_multiple_of(8)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn word(bytes: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
    }
    fn dword(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }
    #[test]
    fn stat_layouts_match_linux_uapi_without_overwriting_rv_tail() {
        let value = Stat {
            device: 0x1122334455667788,
            inode: 0x8877665544332211,
            links: 7,
            mode: 0o100640,
            uid: 1001,
            gid: 1002,
            rdev: 0x12345678,
            size: 0x1122334455,
            block_size: 4096,
            blocks: 17,
            times: [1_000_000_123, 2_000_000_456, 3_000_000_789],
        };
        let mut bytes = [0xa5; STAT_MAX_BYTES];
        Abi::Riscv64.stat(&value, &mut bytes);
        assert_eq!(Abi::Riscv64.stat_size(), 128);
        assert_eq!(
            (
                dword(&bytes, 16),
                dword(&bytes, 20),
                dword(&bytes, 24),
                dword(&bytes, 28)
            ),
            (0o100640, 7, 1001, 1002)
        );
        assert_eq!(word(&bytes, 32), value.rdev);
        assert_eq!(&bytes[40..48], &[0; 8]);
        assert_eq!((dword(&bytes, 56), dword(&bytes, 60)), (4096, 0));
        assert_eq!(&bytes[120..], &[0; 24]);
        for (at, sec, ns) in [(72, 1, 123), (88, 2, 456), (104, 3, 789)] {
            assert_eq!((word(&bytes, at), word(&bytes, at + 8)), (sec, ns));
        }
        Abi::X86_64.stat(&value, &mut bytes);
        assert_eq!(Abi::X86_64.stat_size(), 144);
        assert_eq!(word(&bytes, 16), 7);
        assert_eq!(
            (dword(&bytes, 24), dword(&bytes, 28), dword(&bytes, 32)),
            (0o100640, 1001, 1002)
        );
        assert_eq!(word(&bytes, 40), value.rdev);
        assert_eq!(word(&bytes, 48), value.size);
        assert_eq!(&bytes[120..], &[0; 24]);
    }
    #[test]
    fn epoll_records_preserve_full_u64_data_at_each_architecture_stride() {
        for abi in [Abi::X86_64, Abi::Riscv64] {
            let mut bytes = [0xa5; 16];
            abi.epoll(0x80000001, 0xfedcba9876543210, &mut bytes);
            assert_eq!(
                abi.decode_epoll(&bytes[..abi.epoll_size()]),
                Some((0x80000001, 0xfedcba9876543210))
            );
            if abi == Abi::Riscv64 {
                assert_eq!(&bytes[4..8], &[0; 4]);
            }
            assert!(abi.decode_epoll(&bytes[..abi.epoll_size() - 1]).is_none());
        }
    }
    #[test]
    fn shared_lp64_headers_keep_padding_and_counts_distinct() {
        let mut bytes = [0; MSGHDR_BYTES];
        for (at, value) in [(0, 0x1000), (16, 0x2000), (24, 2), (32, 0x3000), (40, 24)] {
            put64(&mut bytes, at, value);
        }
        put32(&mut bytes, 8, 16);
        put32(&mut bytes, 12, 0xdeadbeef);
        put32(&mut bytes, 48, 0x20);
        let header = MessageHeader::decode(&bytes).unwrap();
        assert_eq!(
            (
                header.name_len,
                header.iov_len,
                header.control_len,
                header.flags
            ),
            (16, 2, 24, 0x20)
        );
        assert_eq!(
            (
                CMSGHDR_BYTES,
                CMSG_ALIGN,
                FLOCK_BYTES,
                KERNEL_TERMIOS_BYTES,
                WINSIZE_BYTES
            ),
            (16, 8, 32, 36, 8)
        );
        let filesystem = statfs(0xef53, 4096, [100, 50, 20, 10], 0x12345678);
        assert_eq!(
            (
                filesystem.len(),
                word(&filesystem, 56),
                word(&filesystem, 64),
                word(&filesystem, 72)
            ),
            (120, 0x12345678, 255, 4096)
        );
        assert_eq!(&filesystem[80..], &[0; 40]);
        assert_eq!(
            (dirent64_size(0), dirent64_size(4), dirent64_size(5)),
            (24, 24, 32)
        );
    }
}
