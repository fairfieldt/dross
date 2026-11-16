//! The compositor's completed-presentation receipt (oscar-windowd-gpu's `ready` channel), for a check that
//! starts touch only once the panel shows something. Touch frames themselves go from qcom-touchd to the seat.
use dross_abi::Error;
/// The OnePlus 6's 1080x2280 panel and the 6T's 1080x2340, as their touch sensors' maxima (the last pixel).
const PANELS: [(u16, u16); 2] = [(1079, 2279), (1079, 2339)];

/// Private compositor receipt, produced only in its completed-presentation callback. The size is one of the
/// panels touch reports for, in pixels.
pub fn ready_record(width: u32, height: u32, presents: u64) -> Result<[u8; 24], Error> {
    let panel = PANELS.iter().any(|&(x, y)| (width, height) == (u32::from(x) + 1, u32::from(y) + 1));
    if !panel || presents == 0 {
        return Err(Error::InvalidArgs);
    }
    let mut b = [0; 24];
    b[..4].copy_from_slice(b"CPRD");
    b[4..8].copy_from_slice(&1u32.to_le_bytes());
    b[8..12].copy_from_slice(&width.to_le_bytes());
    b[12..16].copy_from_slice(&height.to_le_bytes());
    b[16..24].copy_from_slice(&presents.to_le_bytes());
    Ok(b)
}
pub fn accept_ready(b: &[u8], handles: usize) -> Result<u64, Error> {
    if b.len() != 24 || handles != 0 || &b[..4] != b"CPRD" || b[4..8] != 1u32.to_le_bytes() {
        return Err(Error::InvalidArgs);
    }
    let width = u32::from_le_bytes(b[8..12].try_into().unwrap());
    let height = u32::from_le_bytes(b[12..16].try_into().unwrap());
    let presents = u64::from_le_bytes(b[16..24].try_into().unwrap());
    ready_record(width, height, presents)?;
    Ok(presents)
}
