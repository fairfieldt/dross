//! Firmware and QEMU leave NOP tokens where they delete from a device tree, and the `fdt` crate can't walk past them.
//! Closes them up in place, before the crate sees the tree.
use crate::fdt_seed::{Invalid, align, end, word};

const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROPERTY: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;

/// The caller owns this mutable tree exclusively, and hasn't made another view of it yet.
pub fn strip(blob: &mut [u8]) -> Result<(), Invalid> {
    if word(blob, 0)? != 0xd00dfeed || blob.len() < 40 {
        return Err(Invalid);
    }
    let base = word(blob, 8)? as usize;
    let size = word(blob, 36)? as usize;
    let finish = end(base, size, blob.len())?;
    let (mut from, mut to) = (base, base);
    loop {
        let token = word(&blob[..finish], from)?;
        let next = match token {
            BEGIN_NODE => {
                let name = from + 4;
                let length = blob.get(name..finish).ok_or(Invalid)?.iter().position(|&b| b == 0).ok_or(Invalid)?;
                align(name + length + 1, finish)?
            }
            PROPERTY => {
                let length = word(&blob[..finish], from + 4)? as usize;
                align(end(from + 12, length, finish)?, finish)?
            }
            END_NODE | NOP | END => from + 4,
            _ => return Err(Invalid),
        };
        if token != NOP {
            blob.copy_within(from..next, to);
            to += next - from;
        }
        from = next;
        if token == END {
            break;
        }
    }
    blob[36..40].copy_from_slice(&((to - base) as u32).to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    /// A tree with one property in the root, in a child, then an empty sibling, and `nop` tokens at each place one can go.
    fn tree(nop: bool) -> Vec<u8> {
        let mut body = Vec::new();
        let word = |body: &mut Vec<u8>, value: u32| body.extend_from_slice(&value.to_be_bytes());
        let maybe_nop = |body: &mut Vec<u8>| {
            if nop {
                body.extend_from_slice(&NOP.to_be_bytes());
            }
        };
        word(&mut body, BEGIN_NODE);
        body.extend_from_slice(&[0; 4]);
        maybe_nop(&mut body);
        word(&mut body, PROPERTY);
        word(&mut body, 3);
        word(&mut body, 0);
        body.extend_from_slice(b"ab\0\0");
        maybe_nop(&mut body);
        word(&mut body, BEGIN_NODE);
        body.extend_from_slice(b"cpu@0\0\0\0");
        word(&mut body, PROPERTY);
        word(&mut body, 8);
        word(&mut body, 0);
        body.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        maybe_nop(&mut body);
        word(&mut body, END_NODE);
        maybe_nop(&mut body);
        word(&mut body, END_NODE);
        maybe_nop(&mut body);
        word(&mut body, END);
        let mut blob = Vec::new();
        for value in [0xd00dfeedu32, 0, 40, (40 + body.len()) as u32, 0, 17, 16, 0, 4, body.len() as u32] {
            blob.extend_from_slice(&value.to_be_bytes());
        }
        blob.extend_from_slice(&body);
        blob.extend_from_slice(b"reg\0");
        let total = blob.len() as u32;
        blob[4..8].copy_from_slice(&total.to_be_bytes());
        blob
    }

    fn structure(blob: &[u8]) -> &[u8] {
        let size = u32::from_be_bytes(blob[36..40].try_into().unwrap()) as usize;
        &blob[40..40 + size]
    }

    #[test]
    fn closes_up_nops_everywhere_and_keeps_the_rest_exactly() {
        let clean = tree(false);
        let mut blob = tree(true);
        assert_ne!(structure(&blob), structure(&clean));
        strip(&mut blob).unwrap();
        assert_eq!(structure(&blob), structure(&clean));
    }

    #[test]
    fn leaves_a_tree_without_nops_alone() {
        let clean = tree(false);
        let mut blob = clean.clone();
        strip(&mut blob).unwrap();
        assert_eq!(blob, clean);
    }

    #[test]
    fn refuses_a_malformed_tree() {
        let mut blob = tree(false);
        blob[40..44].copy_from_slice(&7u32.to_be_bytes());
        assert_eq!(strip(&mut blob), Err(Invalid));
        let mut short = tree(false);
        short[36..40].copy_from_slice(&8u32.to_be_bytes());
        assert_eq!(strip(&mut short), Err(Invalid));
        let mut unterminated = tree(false);
        let at = 40 + 4 + 4 + 12 + 4 + 4;
        unterminated[at..at + 8].copy_from_slice(b"cpucpucp");
        unterminated.truncate(at + 8);
        assert_eq!(strip(&mut unterminated), Err(Invalid));
    }
}
