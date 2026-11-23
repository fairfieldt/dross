//! The muted SDM845 owner uses its existing AdspRunning handle with WRITE.
//! All arguments other than those specified for an operation are zero.

pub const BEGIN: u64 = 0; // -> absolute nanosecond deadline
pub const RX_CAPACITY: u64 = 1; // -> 0 until the peer FIFO is present
pub const RX_AVAILABLE: u64 = 2; // -> bytes
pub const RX_PEEK: u64 = 3; // user destination, byte count -> 0
pub const RX_CONSUME: u64 = 4; // byte count -> 0
pub const TX: u64 = 5; // user source, byte count -> 0
pub const TX_NOTIFY: u64 = 6; // fixed GLINK backpressure notification -> 0
pub const RX_KICK: u64 = 7; // fixed GLINK doorbell after RX_READ_NOTIF -> 0
pub const PCM: u64 = 8; // user source, byte count, PCM byte offset -> 0, before first TX
pub const FINISH: u64 = 9; // stop accepting traffic, retain PAS/SMEM/SMMU -> 0
pub const RETAINED: u64 = 10; // AdspStart resource READ instead of Running -> 0 or 1

pub const FRAME_MAX: u64 = 528;
pub const PCM_CHUNK_MAX: u64 = 4096;

pub fn valid_args(a: [u64; 6]) -> bool {
    if a[5] != 0 || a[4] != 0 && a[1] != PCM {
        return false;
    }
    match a[1] {
        BEGIN | RX_CAPACITY | RX_AVAILABLE | TX_NOTIFY | RX_KICK | FINISH | RETAINED => {
            a[2] == 0 && a[3] == 0
        }
        RX_PEEK => a[2] != 0 && (4..=FRAME_MAX).contains(&a[3]) && a[3] & 3 == 0,
        RX_CONSUME => (8..=FRAME_MAX).contains(&a[2]) && a[2] & 7 == 0 && a[3] == 0,
        TX => a[2] != 0 && (8..=FRAME_MAX).contains(&a[3]) && a[3] & 7 == 0,
        PCM => a[2] != 0 && (4..=PCM_CHUNK_MAX).contains(&a[3]) && (a[3] | a[4]) & 3 == 0,
        _ => false,
    }
}
