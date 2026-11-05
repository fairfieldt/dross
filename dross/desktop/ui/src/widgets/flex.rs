use crate::{Container, Cx, Dir, PaintCx, Proposal, Rect, Size, Widget};
use alloc::vec::Vec;

/// Where children sit across the axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    /// Fill the axis.
    Stretch,
    /// Share a text baseline. Children without one are centered.
    Baseline,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

struct Flex {
    axis: Axis,
    gap: Option<u32>,
    padding: u32,
    align: Align,
    main_end: bool,
    background: Option<u32>,
    /// A line along the top and bottom edges, as between a toolbar or status bar and the rest.
    rule_top: bool,
    rule_bottom: bool,
}

/// Children in reading order along a line. Mirrors in right-to-left locales.
pub struct Row(Flex);
/// Children top to bottom.
pub struct Column(Flex);

fn main_of(size: Size, axis: Axis) -> u32 {
    if axis == Axis::Horizontal {
        size.width
    } else {
        size.height
    }
}
fn cross_of(size: Size, axis: Axis) -> u32 {
    if axis == Axis::Horizontal {
        size.height
    } else {
        size.width
    }
}
fn propose(axis: Axis, main: Option<u32>, cross: Option<u32>) -> Proposal {
    if axis == Axis::Horizontal {
        Proposal {
            width: main,
            height: cross,
        }
    } else {
        Proposal {
            width: cross,
            height: main,
        }
    }
}

impl Flex {
    fn gap(&self, cx: &Cx) -> u32 {
        self.gap.unwrap_or(cx.theme().gap)
    }

    /// Main-axis sizes after sharing the spare room among flexible children.
    fn sizes(&self, cx: &mut Cx, main: Option<u32>, cross: Option<u32>) -> (Vec<Size>, u32) {
        let children: Vec<u32> = cx.children().to_vec();
        let padding = self.padding * 2;
        let cross = cross.map(|c| c.saturating_sub(padding));
        let gaps = self
            .gap(cx)
            .saturating_mul(children.len().saturating_sub(1) as u32);
        let mut sizes = alloc::vec![Size::default(); children.len()];
        let mut fixed = padding.saturating_add(gaps);
        let mut weights = 0u32;
        for (at, child) in children.iter().enumerate() {
            let flex = cx.child_flex(*child);
            if flex == 0 || main.is_none() {
                sizes[at] = cx.measure_child(*child, propose(self.axis, None, cross));
                fixed = fixed.saturating_add(main_of(sizes[at], self.axis));
            }
            weights += flex as u32;
        }
        if let Some(main) = main.filter(|_| weights > 0) {
            let spare = main.saturating_sub(fixed);
            let mut left = spare;
            let mut weights_left = weights;
            for (at, child) in children.iter().enumerate() {
                let flex = cx.child_flex(*child) as u32;
                if flex == 0 {
                    continue;
                }
                let share = (left as u64 * flex as u64 / weights_left.max(1) as u64) as u32;
                // A child's minimum comes first, out of what the later ones would have had.
                let least = cx.child_min(*child);
                let share = share.max(if self.axis == Axis::Horizontal { least.0 } else { least.1 });
                left = left.saturating_sub(share);
                weights_left -= flex;
                sizes[at] = cx.measure_child(*child, propose(self.axis, Some(share), cross));
                if self.axis == Axis::Horizontal {
                    sizes[at].width = share;
                } else {
                    sizes[at].height = share;
                }
                fixed = fixed.saturating_add(share);
            }
        }
        (sizes, fixed)
    }

    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let (main, cross) = if self.axis == Axis::Horizontal {
            (proposal.width, proposal.height)
        } else {
            (proposal.height, proposal.width)
        };
        let (sizes, total) = self.sizes(cx, main, cross);
        let widest = sizes
            .iter()
            .map(|s| cross_of(*s, self.axis))
            .max()
            .unwrap_or(0);
        let cross_size = self.aligned_cross(cx, &sizes).max(widest) + self.padding * 2;
        let flexible = cx.children().iter().any(|c| cx.child_flex(*c) > 0);
        let main_size = match main {
            Some(main) if flexible => main,
            _ => total,
        };
        if self.axis == Axis::Horizontal {
            Size {
                width: main_size,
                height: cross_size,
            }
        } else {
            Size {
                width: cross_size,
                height: main_size,
            }
        }
    }

    /// Sharing a baseline shifts children, so they can need more room than the tallest alone.
    fn aligned_cross(&self, cx: &Cx, sizes: &[Size]) -> u32 {
        if self.align != Align::Baseline {
            return 0;
        }
        let (mut above, mut below) = (0, 0);
        for (child, size) in cx.children().iter().zip(sizes) {
            if let Some(baseline) = cx.child_baseline(*child) {
                above = above.max(baseline);
                below = below.max(cross_of(*size, self.axis) as i32 - baseline);
            }
        }
        (above + below).max(0) as u32
    }

    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let children: Vec<u32> = cx.children().to_vec();
        let main = main_of(size, self.axis);
        let cross = cross_of(size, self.axis);
        let (sizes, total) = self.sizes(cx, Some(main), Some(cross));
        let inner_cross = cross.saturating_sub(self.padding * 2);
        let gap = self.gap(cx);
        let rtl = cx.direction() == Dir::Rtl;

        let mut baseline = 0;
        if self.align == Align::Baseline {
            for child in &children {
                baseline = baseline.max(cx.child_baseline(*child).unwrap_or(0));
            }
        }
        let mut position = self.padding as i32;
        if self.main_end {
            position += main.saturating_sub(total) as i32;
        }
        for (at, child) in children.iter().enumerate() {
            let child_main = main_of(sizes[at], self.axis);
            let child_cross = cross_of(sizes[at], self.axis);
            let (offset, cross_size) = match self.align {
                Align::Start => (0, child_cross),
                Align::Center => (
                    (inner_cross.saturating_sub(child_cross) / 2) as i32,
                    child_cross,
                ),
                Align::End => (inner_cross.saturating_sub(child_cross) as i32, child_cross),
                Align::Stretch => (0, inner_cross),
                Align::Baseline => match cx.child_baseline(*child) {
                    Some(own) => (baseline - own, child_cross),
                    None => (
                        (inner_cross.saturating_sub(child_cross) / 2) as i32,
                        child_cross,
                    ),
                },
            };
            let across = self.padding as i32 + offset;
            let rect = if self.axis == Axis::Horizontal {
                let x = if rtl {
                    main as i32 - position - child_main as i32
                } else {
                    position
                };
                Rect::new(x, across, child_main, cross_size)
            } else {
                // Across a column, Start and End follow reading direction.
                let x = if rtl {
                    cross as i32 - across - cross_size as i32
                } else {
                    across
                };
                Rect::new(x, position, cross_size, child_main)
            };
            cx.place_child(*child, rect);
            position = position
                .saturating_add(child_main as i32)
                .saturating_add(gap as i32);
        }
    }

    fn paint(&self, cx: &mut PaintCx) {
        if let Some(color) = self.background {
            let (w, h) = (cx.width(), cx.height());
            cx.fill(Rect::new(0, 0, w, h), color);
        }
        let (w, h) = (cx.width(), cx.height());
        let shadow = cx.theme().shadow;
        if self.rule_top {
            cx.fill(Rect::new(0, 0, w, 1), shadow);
        }
        if self.rule_bottom {
            cx.fill(Rect::new(0, h as i32 - 1, w, 1), shadow);
        }
    }
}

macro_rules! flex_widget {
    ($name:ident, $axis:expr, $align:expr) => {
        impl $name {
            pub fn new() -> Self {
                Self(Flex {
                    axis: $axis,
                    gap: None,
                    padding: 0,
                    align: $align,
                    main_end: false,
                    background: None,
                    rule_top: false,
                    rule_bottom: false,
                })
            }
            /// A line along the top edge, as above a status bar.
            pub fn rule_top(mut self) -> Self {
                self.0.rule_top = true;
                self
            }
            /// A line along the bottom edge, as below a toolbar.
            pub fn rule_bottom(mut self) -> Self {
                self.0.rule_bottom = true;
                self
            }
            /// Space between children. Defaults to the theme's.
            pub fn gap(mut self, gap: u32) -> Self {
                self.0.gap = Some(gap);
                self
            }
            pub fn padding(mut self, padding: u32) -> Self {
                self.0.padding = padding;
                self
            }
            pub fn align(mut self, align: Align) -> Self {
                self.0.align = align;
                self
            }
            /// Put spare room before the children, so they sit at the end.
            pub fn at_end(mut self) -> Self {
                self.0.main_end = true;
                self
            }
            pub fn background(mut self, color: u32) -> Self {
                self.0.background = Some(color);
                self
            }
        }
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
        impl Widget for $name {
            fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
                self.0.measure(cx, proposal)
            }
            fn arrange(&mut self, cx: &mut Cx, size: Size) {
                self.0.arrange(cx, size);
            }
            fn paint(&self, cx: &mut PaintCx) {
                self.0.paint(cx);
            }
        }
        impl Container for $name {}
    };
}
flex_widget!(Row, Axis::Horizontal, Align::Baseline);
flex_widget!(Column, Axis::Vertical, Align::Stretch);
