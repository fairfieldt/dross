//! The block protocol usbd and virtiod serve: INFO=0, READ=1, WRITE=2, FLUSH=3, through one shared window.
//! See user/fsd/README.md. Answers are errnos, as the protocol has them.
use crate::controller::{Controller, Error, Hw};
use crate::partition::Range;

pub const EIO: i64 = -5;
pub const EINVAL: i64 = -22;
pub const EROFS: i64 = -30;

#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// Status zero, then the block size and count, sending the window with the first.
    Info { block_bytes: u32, blocks: u64 },
    Status(i64),
}

pub struct Service {
    pub writable: bool,
    /// The partition clients see as the whole device; none for the whole namespace.
    pub range: Option<Range>,
    /// The last failure, for the log.
    pub last_error: Option<Error>,
}

impl Service {
    pub fn answer<H: Hw>(&mut self, controller: &mut Controller<H>, request: &[u8]) -> Reply {
        let result = match (request.len(), request.first()) {
            (1, Some(0)) => {
                let blocks = self.range.map_or(controller.identity.blocks, |range| range.blocks);
                return Reply::Info { block_bytes: controller.identity.block_bytes, blocks };
            }
            (13, Some(&operation @ (1 | 2))) => {
                let lba = u64::from_le_bytes(request[1..9].try_into().unwrap());
                let count = u32::from_le_bytes(request[9..13].try_into().unwrap());
                let bytes = count as u64 * controller.identity.block_bytes as u64;
                let (first, blocks) = self.range.map_or((0, controller.identity.blocks), |range| (range.first, range.blocks));
                if count == 0 || bytes > controller.window_bytes() || lba.checked_add(count as u64).is_none_or(|end| end > blocks)
                    || first + blocks > controller.identity.blocks {
                    return Reply::Status(EINVAL);
                }
                if operation == 1 {
                    controller.read(first + lba, count)
                } else if !self.writable || !controller.can_write() {
                    return Reply::Status(EROFS);
                } else {
                    controller.write(first + lba, count)
                }
            }
            (1, Some(3)) => {
                // Nothing a read-only client did is left to commit.
                if self.writable { controller.flush() } else { Ok(()) }
            }
            _ => return Reply::Status(EINVAL),
        };
        Reply::Status(match result {
            Ok(()) => 0,
            Err(error) => {
                self.last_error = Some(error);
                EIO
            }
        })
    }
}
