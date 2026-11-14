//! The block protocol's server side over a slice of memory. The protocol is the one usbd and virtiod serve and fsd
//! reads (user/fsd/README.md): one request a message, INFO=0, READ=1, WRITE=2, FLUSH=3, and data in a shared window.
//! A real device's driver answers the same four requests, so what is tested against this is tested against the
//! interface, not against RAM.
#![cfg_attr(not(test), no_std)]

/// The window a client and the device share: at most this much moves in one READ or WRITE.
pub const WINDOW: usize = 1 << 20;
pub const BLOCK: u32 = 512;
pub const INFO: u8 = 0;
pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
pub const FLUSH: u8 = 3;
const EINVAL: i64 = -22;

/// What to send back. `Info` goes with the window's memory the first time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Info { block_size: u32, blocks: u64 },
    Status(i64),
}
impl Reply {
    /// The reply's bytes and how many of them there are: a status, and for INFO the geometry after it.
    pub fn encode(self) -> ([u8; 20], usize) {
        let mut bytes = [0u8; 20];
        match self {
            Reply::Status(status) => {
                bytes[..8].copy_from_slice(&status.to_le_bytes());
                (bytes, 8)
            }
            Reply::Info { block_size, blocks } => {
                bytes[8..12].copy_from_slice(&block_size.to_le_bytes());
                bytes[12..20].copy_from_slice(&blocks.to_le_bytes());
                (bytes, 20)
            }
        }
    }
}

/// One request against the disk's bytes and the shared window.
pub fn serve(disk: &mut [u8], window: &mut [u8], request: &[u8]) -> Reply {
    let blocks = (disk.len() / BLOCK as usize) as u64;
    match (request.len(), request.first()) {
        (1, Some(&INFO)) => Reply::Info { block_size: BLOCK, blocks },
        (13, Some(&operation @ (READ | WRITE))) => {
            let lba = u64::from_le_bytes(request[1..9].try_into().unwrap());
            let count = u32::from_le_bytes(request[9..13].try_into().unwrap()) as u64;
            let bytes = count * BLOCK as u64;
            if count == 0 || bytes > window.len() as u64 || lba.checked_add(count).is_none_or(|end| end > blocks) {
                return Reply::Status(EINVAL);
            }
            let (at, bytes) = ((lba * BLOCK as u64) as usize, bytes as usize);
            if operation == READ {
                window[..bytes].copy_from_slice(&disk[at..at + bytes]);
            } else {
                disk[at..at + bytes].copy_from_slice(&window[..bytes]);
            }
            Reply::Status(0)
        }
        // Memory has nothing to flush to.
        (1, Some(&FLUSH)) => Reply::Status(0),
        _ => Reply::Status(EINVAL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(operation: u8, lba: u64, count: u32) -> Vec<u8> {
        let mut bytes = vec![operation];
        bytes.extend_from_slice(&lba.to_le_bytes());
        bytes.extend_from_slice(&count.to_le_bytes());
        bytes
    }
    #[test]
    fn what_is_written_is_read_back_and_nothing_else_moves() {
        let mut disk = vec![0u8; 64 * 512];
        let mut window = vec![0u8; WINDOW];
        assert_eq!(serve(&mut disk, &mut window, &[INFO]), Reply::Info { block_size: 512, blocks: 64 });
        assert_eq!(Reply::Info { block_size: 512, blocks: 64 }.encode().1, 20);
        for (i, byte) in window[..1024].iter_mut().enumerate() {
            *byte = i as u8 ^ 0x5a;
        }
        let written = window[..1024].to_vec();
        assert_eq!(serve(&mut disk, &mut window, &request(WRITE, 3, 2)), Reply::Status(0));
        assert!(disk[..3 * 512].iter().all(|b| *b == 0) && disk[5 * 512..].iter().all(|b| *b == 0));
        window.fill(0xff);
        assert_eq!(serve(&mut disk, &mut window, &request(READ, 3, 2)), Reply::Status(0));
        assert_eq!(window[..1024], written[..]);
        assert_eq!(window[1024], 0xff);
        assert_eq!(serve(&mut disk, &mut window, &[FLUSH]), Reply::Status(0));
        assert_eq!(Reply::Status(-22).encode(), ({
            let mut b = [0u8; 20];
            b[..8].copy_from_slice(&(-22i64).to_le_bytes());
            b
        }, 8));
    }
    #[test]
    fn requests_past_the_end_too_large_or_malformed_are_refused_and_change_nothing() {
        let mut disk = vec![7u8; 64 * 512];
        let mut window = vec![9u8; WINDOW];
        for bad in [
            request(READ, 64, 1),
            request(WRITE, 63, 2),
            request(READ, 0, 0),
            request(WRITE, u64::MAX, 2),
            request(READ, 0, (WINDOW / 512 + 1) as u32),
            vec![READ],
            vec![FLUSH, 0],
            vec![9],
            vec![],
        ] {
            assert_eq!(serve(&mut disk, &mut window, &bad), Reply::Status(-22), "{bad:?}");
        }
        assert!(disk.iter().all(|b| *b == 7) && window.iter().all(|b| *b == 9));
        // The last block is reachable.
        assert_eq!(serve(&mut disk, &mut window, &request(WRITE, 63, 1)), Reply::Status(0));
    }
}
