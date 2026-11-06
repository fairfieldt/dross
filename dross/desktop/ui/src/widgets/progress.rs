//! How far along something is.
use crate::{Cx, Dir, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size, Widget};
use alloc::{format, string::String};

const HEIGHT: u32 = 14;
/// How wide it is if nothing says, and how often the moving block moves, in nanoseconds, and how far.
const NATURAL_WIDTH: u32 = 160;
const STEP_AFTER: u64 = 100_000_000;
const STEP: u32 = 6;

/// A bar that fills the way the window reads. If nobody knows how far along it is, a block goes along
/// it instead, and only while it's drawn: hidden or scrolled away, it does no work.
pub struct ProgressBar {
    label: Msg,
    name: String,
    /// How much of how much is done. `None` if nobody knows.
    progress: Option<(u64, u64)>,
    /// How many steps the moving block has taken.
    phase: u32,
    rtl: bool,
}
impl ProgressBar {
    /// `label` names it for tests and assistive technology. It starts empty.
    pub fn new(label: Msg) -> Self {
        Self {
            label,
            name: String::new(),
            progress: Some((0, 1)),
            phase: 0,
            rtl: false,
        }
    }
    /// Starts out not knowing how far along it is.
    pub fn indeterminate(mut self) -> Self {
        self.progress = None;
        self
    }
    /// Says how much of how much is done. Call through `Ui::update`.
    pub fn set_progress(&mut self, done: u64, total: u64) {
        self.progress = Some((done.min(total), total));
    }
    /// Says nobody knows how far along it is. Call through `Ui::update`.
    pub fn set_indeterminate(&mut self) {
        self.progress = None;
    }
    pub fn progress(&self) -> Option<(u64, u64)> {
        self.progress
    }
}
impl Widget for ProgressBar {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.rtl = cx.direction() == Dir::Rtl;
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
        }
        Size {
            width: proposal.width.unwrap_or(NATURAL_WIDTH),
            height: HEIGHT,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let (panel, fill) = (cx.theme().panel, if cx.enabled() { cx.theme().selection } else { cx.theme().disabled_ink });
        cx.bevel(Rect::new(0, 0, w, h), panel, true);
        let inner = w.saturating_sub(2);
        let (start, length) = match self.progress {
            Some((done, total)) => {
                let shown = if total == 0 { 0 } else { (inner as u128 * done as u128 / total as u128) as u32 };
                (0, shown)
            }
            None => {
                // A block slides in from the start, along, and out at the end.
                let block = (inner / 4).max(1);
                let travel = inner + block;
                let at = (self.phase.wrapping_mul(STEP) % travel.max(1)) as i32 - block as i32;
                if cx.enabled() {
                    cx.call_timer_after(STEP_AFTER);
                }
                let clipped = at.max(0);
                (clipped as u32, (at + block as i32 - clipped).clamp(0, inner as i32 - clipped) as u32)
            }
        };
        let x = if self.rtl { inner - start - length } else { start };
        cx.fill(Rect::new(x as i32 + 1, 1, length, h.saturating_sub(2)), fill);
    }
    fn timer(&mut self, cx: &mut Cx) {
        if self.progress.is_none() {
            self.phase = self.phase.wrapping_add(1);
            cx.repaint();
        }
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::ProgressBar,
            name: self.name.clone(),
            value: self.progress.map_or(String::new(), |(done, total)| format!("{done}/{total}")),
            ..Semantics::default()
        }
    }
}
