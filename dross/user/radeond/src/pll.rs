//! The pixel clock PLL (PPLL): a reference clock divided by the reference divider, multiplied by the feedback divider
//! in a VCO, then divided by the post divider. The VCO and the divided reference must stay within the limits the
//! video BIOS gives. Clocks are in kHz.
use crate::Error;

/// The PLL's reference clock and limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub reference: u32,
    /// The reference divider the BIOS uses, which a mode keeps (xf86-video-ati does for a panel).
    pub reference_divider: u32,
    pub vco_min: u32,
    pub vco_max: u32,
    /// Bounds of reference / reference divider.
    pub input_min: u32,
    pub input_max: u32,
}

impl Limits {
    /// xf86-video-ati's for an RV100 whose BIOS gives none (radeon_driver.c, RADEONGetClockInfo).
    pub const DEFAULT: Limits = Limits {
        reference: 27_000, reference_divider: 12, vco_min: 125_000, vco_max: 350_000, input_min: 400, input_max: 5_000,
    };

    pub fn check(&self) -> Result<(), Error> {
        if !(10_000..=100_000).contains(&self.reference) {
            return Err("the reference clock is outside 10-100 MHz");
        }
        if !(2..=0x3ff).contains(&self.reference_divider) {
            return Err("the reference divider is outside 2-1023");
        }
        if self.vco_min == 0 || self.vco_min >= self.vco_max || self.vco_max > 1_000_000 {
            return Err("the VCO range is empty or above 1 GHz");
        }
        if !(self.input_min..=self.input_max).contains(&(self.reference / self.reference_divider)) {
            return Err("the divided reference is outside the input range");
        }
        Ok(())
    }
}

/// Post dividers and their codes in PPLL_DIV_n (xf86-video-ati's post_divs).
const POST: [(u32, u32); 8] = [(1, 0), (2, 1), (4, 2), (8, 3), (3, 4), (16, 5), (6, 6), (12, 7)];
/// The post dividers a search tries, in order: those xf86-video-ati allows a panel (even, at most 12).
const SEARCH: [u32; 5] = [2, 4, 6, 8, 12];
/// How far a clock may be from the mode's, in thousandths.
const TOLERANCE: u64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dividers {
    pub reference: u32,
    pub feedback: u32,
    pub post: u32,
}

impl Dividers {
    /// From PPLL_REF_DIV's field, and a feedback divider and post divider code as PPLL_DIV_n and the BIOS's panel
    /// table hold them. None for a code that is no post divider.
    pub fn from_code(reference: u32, feedback: u32, code: u32) -> Option<Dividers> {
        POST.iter().find(|&&(_, c)| c == code).map(|&(post, _)| Dividers { reference, feedback, post })
    }

    /// From the registers PPLL_REF_DIV and PPLL_DIV_n.
    pub fn read(reference: u32, divider: u32) -> Dividers {
        let code = (divider & crate::reg::PPLL_POST_DIV) >> 16;
        Dividers::from_code(reference & crate::reg::PPLL_REF_DIV_MASK, divider & crate::reg::PPLL_FB_DIV, code).unwrap()
    }

    /// PPLL_DIV_n's feedback and post divider fields.
    pub fn register(&self) -> u32 {
        self.feedback | POST.iter().find(|&&(post, _)| post == self.post).unwrap().1 << 16
    }

    pub fn vco(&self, reference: u32) -> u32 {
        (reference as u64 * self.feedback as u64 / self.reference.max(1) as u64) as u32
    }

    pub fn clock(&self, reference: u32) -> u32 {
        let divisor = (self.reference * self.post).max(1) as u64;
        ((reference as u64 * self.feedback as u64 + divisor / 2) / divisor) as u32
    }

    /// Checks the dividers against their fields and `limits`, and that they give `clock` to within 0.5%.
    pub fn check(&self, limits: &Limits, clock: u32) -> Result<(), Error> {
        if !(2..=0x3ff).contains(&self.reference) || !(4..=0x7ff).contains(&self.feedback) {
            return Err("a divider is outside its field");
        }
        if !(limits.input_min..=limits.input_max).contains(&(limits.reference / self.reference)) {
            return Err("the divided reference is outside the input range");
        }
        if !(limits.vco_min..=limits.vco_max).contains(&self.vco(limits.reference)) {
            return Err("the VCO is outside its range");
        }
        if self.clock(limits.reference).abs_diff(clock) as u64 * 1000 > clock as u64 * TOLERANCE {
            return Err("the clock is more than 0.5% from the mode's");
        }
        Ok(())
    }

    /// The PLL's gain for this VCO, PPLL_CNTL's PVG field: 7 from 300 MHz, 4 from 180 MHz, 1 below
    /// (legacy_crtc.c, RADEONComputePLLGain).
    pub fn gain(&self, reference: u32) -> u32 {
        match self.vco(reference) {
            300_000.. => 7,
            180_000.. => 4,
            _ => 1,
        }
    }
}

/// Dividers for `clock` with the BIOS's reference divider: for each post divider the nearest feedback divider, the
/// closest result winning and the smaller post divider on a tie, as xf86-video-ati's search picks for a panel.
pub fn search(limits: &Limits, clock: u32) -> Result<Dividers, Error> {
    let reference = limits.reference_divider;
    SEARCH.iter()
        .map(|&post| {
            let divisor = limits.reference as u64;
            let feedback = ((clock as u64 * reference as u64 * post as u64 + divisor / 2) / divisor) as u32;
            Dividers { reference, feedback, post }
        })
        .filter(|dividers| dividers.check(limits, clock).is_ok())
        .min_by_key(|dividers| dividers.clock(limits.reference).abs_diff(clock))
        .ok_or("no dividers give the clock to within 0.5% inside the PLL's limits")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VAIO;

    #[test]
    fn the_vaio_panel_clock() {
        // 65 MHz: 27 MHz / 60 = 450 kHz into the VCO, x 289 = 130.05 MHz, / 2 = 65.025 MHz (0.04% high). Post
        // divider 4 with feedback 578 is as close; the smaller wins, as in xf86-video-ati.
        assert!(VAIO.check().is_ok());
        let dividers = search(&VAIO, 65_000).unwrap();
        assert_eq!(dividers, Dividers { reference: 60, feedback: 289, post: 2 });
        assert_eq!((dividers.vco(VAIO.reference), dividers.clock(VAIO.reference)), (130_050, 65_025));
        assert_eq!((dividers.register(), dividers.gain(VAIO.reference)), (289 | 1 << 16, 1));
        assert_eq!(Dividers::read(60 | 1 << 15, 0x0001_0121), dividers);
    }

    #[test]
    fn without_a_bios() {
        // CVT reduced blanking's 53.25 MHz for 1280x600: 27 MHz / 12 x 142 / 6 is exact.
        let dividers = search(&Limits::DEFAULT, 53_250).unwrap();
        assert_eq!((dividers, dividers.clock(27_000)), (Dividers { reference: 12, feedback: 142, post: 6 }, 53_250));
        assert_eq!(dividers.gain(27_000), 7);
    }

    #[test]
    fn refusals() {
        // Below the lowest clock the VCO reaches with post divider 12, and above the highest with 2.
        assert!(search(&VAIO, 9_000).is_err());
        assert!(search(&VAIO, 180_000).is_err());
        let good = Dividers { reference: 60, feedback: 289, post: 2 };
        assert!(good.check(&VAIO, 65_000).is_ok());
        assert!(good.check(&VAIO, 66_000).is_err());
        assert!(Dividers { feedback: 2, ..good }.check(&VAIO, 900).is_err());
        // 27 MHz / 4 is above the input range, though the VCO and the clock are fine.
        assert!(Dividers { reference: 4, feedback: 20, ..good }.check(&VAIO, 67_500).is_err());
        assert!(Dividers { reference: 0, ..good }.check(&VAIO, 65_000).is_err());
        assert!(Limits { reference_divider: 1, ..VAIO }.check().is_err());
        assert!(Limits { vco_min: 400_000, ..VAIO }.check().is_err());
        assert!(Limits { reference_divider: 600, ..VAIO }.check().is_err());
        assert_eq!(Dividers::from_code(60, 289, 8), None);
    }
}
