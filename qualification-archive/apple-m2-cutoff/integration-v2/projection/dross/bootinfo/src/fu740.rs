//! Decode a read-only FU740 PRCI snapshot. No clock policy or register writes.
//! WRPLL formula and HFPCLK divider follow Linux sifive-prci.c/wrpll-cln28hpc.c.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rates {
    pub peripheral: Option<u64>,
    pub gem: Option<u64>,
}
pub fn pll(hf: u64, cfg: u32, out: u32) -> Option<u64> {
    if hf == 0 || hf > 100_000_000 || out & (1 << 31) == 0 {
        return None;
    }
    if cfg & (1 << 24) != 0 {
        return Some(hf);
    }
    if cfg & (1 << 31) == 0 {
        return None;
    }
    let r = (cfg & 63) as u64 + 1;
    let f = ((cfg >> 6) & 511) as u64 + 1;
    let q = (cfg >> 15) & 7;
    hf.checked_mul(2)?.checked_mul(f).map(|n| (n / r) >> q)
}
pub fn rates(
    hf: u64,
    gem_cfg: u32,
    gem_out: u32,
    reset: u32,
    pclk_cfg: u32,
    pclk_out: u32,
    select: u32,
    divider: u32,
) -> Rates {
    let peripheral = (if select & 1 != 0 {
        Some(hf)
    } else {
        pll(hf, pclk_cfg, pclk_out)
    })
    .and_then(|hz| hz.checked_div(divider as u64 + 2))
    .filter(|&hz| hz > 0);
    let gem = if reset & (1 << 5) != 0 {
        pll(hf, gem_cfg, gem_out)
    } else {
        None
    };
    Rates { peripheral, gem }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_unlocked_and_bypass_are_distinct() {
        assert_eq!(pll(26_000_000, 0, 1 << 31), None);
        assert_eq!(pll(26_000_000, 1 << 24, 0), None);
        assert_eq!(pll(26_000_000, 1 << 24, 1 << 31), Some(26_000_000));
        assert_eq!(pll(0, u32::MAX, u32::MAX), None);
    }
    #[test]
    fn pll_dividers_and_reset_follow_live_snapshot() {
        let cfg = 1 << 31 | 76 << 6 | 5 << 15;
        assert_eq!(pll(26_000_000, cfg, 1 << 31), Some(125_125_000));
        let r = rates(26_000_000, cfg, 1 << 31, 1 << 5, cfg, 1 << 31, 0, 3);
        assert_eq!(
            r,
            Rates {
                peripheral: Some(25_025_000),
                gem: Some(125_125_000)
            }
        );
        assert_eq!(
            rates(26_000_000, cfg, 1 << 31, 0, cfg, 1 << 31, 1, 0).gem,
            None
        );
        assert_eq!(
            rates(26_000_000, cfg, 1 << 31, 0, cfg, 1 << 31, 1, 0).peripheral,
            Some(13_000_000)
        );
    }
}
