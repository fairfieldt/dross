//! A machine's row: its cells side by side, each as wide as its weight says, or where that would leave them no room, one
//! above another. A heading of the columns goes away then, as there are no columns.
use alloc::vec::Vec;
use oscar_ui::{Container, Cx, Dir, PaintCx, Proposal, Rect, Size, Widget};

const GAP: u32 = 6;
const PAD: u32 = 3;
/// How much room a row needs for columns.
const LEAST_WIDE: u32 = 420;

pub(super) struct Cells {
    weights: &'static [u16],
    heading: bool,
}

impl Cells {
    pub(super) fn new(weights: &'static [u16]) -> Self {
        Self { weights, heading: false }
    }
    pub(super) fn heading(weights: &'static [u16]) -> Self {
        Self { weights, heading: true }
    }
    /// How wide each column is.
    fn columns(&self, width: u32) -> Vec<u32> {
        let gaps = GAP * self.weights.len().saturating_sub(1) as u32;
        let mut room = width.saturating_sub(PAD * 2 + gaps);
        let mut left: u32 = self.weights.iter().map(|weight| *weight as u32).sum();
        self.weights
            .iter()
            .map(|weight| {
                let share = room * *weight as u32 / left.max(1);
                room -= share;
                left -= *weight as u32;
                share
            })
            .collect()
    }
}

impl Widget for Cells {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let width = proposal.width.unwrap_or(LEAST_WIDE);
        let children = cx.shown_children();
        let mut height = 0;
        if width >= LEAST_WIDE {
            for (child, column) in children.iter().zip(self.columns(width)) {
                height = height.max(cx.measure_child(*child, Proposal { width: Some(column), height: None }).height);
            }
        } else if self.heading {
            return Size { width, height: 0 };
        } else {
            for child in &children {
                height += cx.measure_child(*child, Proposal { width: Some(width.saturating_sub(PAD * 2)), height: None }).height + GAP;
            }
            height = height.saturating_sub(GAP);
        }
        Size { width, height: height + PAD * 2 + 1 }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let children = cx.shown_children();
        let rtl = cx.direction() == Dir::Rtl;
        if size.width >= LEAST_WIDE {
            let mut start = PAD as i32;
            for (child, column) in children.iter().zip(self.columns(size.width)) {
                let height = cx.measure_child(*child, Proposal { width: Some(column), height: None }).height;
                let x = if rtl { size.width as i32 - start - column as i32 } else { start };
                cx.place_child(*child, Rect::new(x, PAD as i32, column, height));
                start += (column + GAP) as i32;
            }
        } else if self.heading {
            for child in &children {
                cx.place_child(*child, Rect::default());
            }
        } else {
            let wide = size.width.saturating_sub(PAD * 2);
            let mut top = PAD as i32;
            for child in &children {
                let height = cx.measure_child(*child, Proposal { width: Some(wide), height: None }).height;
                cx.place_child(*child, Rect::new(PAD as i32, top, wide, height));
                top += (height + GAP) as i32;
            }
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        if h > 0 {
            let shadow = cx.theme().shadow;
            cx.fill(Rect::new(0, h as i32 - 1, w, 1), shadow);
        }
    }
}
impl Container for Cells {}
