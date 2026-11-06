use crate::{Container, Cx, Dir, PaintCx, Proposal, Rect, Size, Widget};
use alloc::vec::Vec;
use core::ops::Range;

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
    /// Children go onto more lines when they don't fit on one.
    wrap: bool,
    /// The most room its children have across it, in the middle of what it's given.
    most_across: Option<u32>,
}

/// One line of a row that wraps: which children, and how much room they take.
struct FlowLine {
    children: Range<usize>,
    width: u32,
    height: u32,
    /// How far down the line the children's shared text baseline is.
    baseline: i32,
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

    /// Breaks the children into lines for this width, with no limit on how many. A child wider than
    /// the room has a line of its own, and is offered the room, so that text in it can wrap.
    fn flow(&self, cx: &mut Cx, width: Option<u32>) -> (Vec<u32>, Vec<Size>, Vec<FlowLine>) {
        let children = cx.shown_children();
        let room = width.map(|w| w.saturating_sub(self.padding * 2));
        let gap = self.gap(cx);
        let mut sizes = Vec::with_capacity(children.len());
        for child in &children {
            sizes.push(cx.measure_child(*child, Proposal { width: room, height: None }));
        }
        let mut lines = Vec::new();
        let (mut start, mut reach) = (0, 0u32);
        for at in 0..children.len() {
            let wide = sizes[at].width;
            if at > start && room.is_some_and(|room| reach + gap + wide > room) {
                lines.push(self.flow_line(cx, &children, &sizes, start..at, reach));
                (start, reach) = (at, 0);
            }
            reach = if at == start { wide } else { reach + gap + wide };
        }
        if start < children.len() {
            lines.push(self.flow_line(cx, &children, &sizes, start..children.len(), reach));
        }
        (children, sizes, lines)
    }

    fn flow_line(&self, cx: &Cx, children: &[u32], sizes: &[Size], range: Range<usize>, width: u32) -> FlowLine {
        let tallest = sizes[range.clone()].iter().map(|s| s.height).max().unwrap_or(0);
        let (mut above, mut below) = (0, 0);
        if self.align == Align::Baseline {
            for at in range.clone() {
                if let Some(baseline) = cx.child_baseline(children[at]) {
                    above = above.max(baseline);
                    below = below.max(sizes[at].height as i32 - baseline);
                }
            }
        }
        FlowLine {
            children: range,
            width,
            height: tallest.max((above + below).max(0) as u32),
            baseline: above,
        }
    }

    fn measure_flow(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let (_, _, lines) = self.flow(cx, proposal.width);
        let gap = self.gap(cx);
        let tall: u32 = lines.iter().map(|line| line.height).sum();
        let gaps = gap * (lines.len() as u32).saturating_sub(1);
        let wide = lines.iter().map(|line| line.width).max().unwrap_or(0);
        Size {
            width: wide + self.padding * 2,
            height: tall + gaps + self.padding * 2,
        }
    }

    fn arrange_flow(&mut self, cx: &mut Cx, size: Size) {
        let (children, sizes, lines) = self.flow(cx, Some(size.width));
        let room = size.width.saturating_sub(self.padding * 2);
        let gap = self.gap(cx);
        let rtl = cx.direction() == Dir::Rtl;
        let mut y = self.padding as i32;
        for line in &lines {
            let mut along = self.padding as i32;
            if self.main_end {
                along += room.saturating_sub(line.width) as i32;
            }
            for at in line.children.clone() {
                let child = children[at];
                let wide = sizes[at].width.min(room);
                let tall = sizes[at].height;
                let (down, tall) = match self.align {
                    Align::Start => (0, tall),
                    Align::Center => ((line.height.saturating_sub(tall) / 2) as i32, tall),
                    Align::End => (line.height.saturating_sub(tall) as i32, tall),
                    Align::Stretch => (0, line.height),
                    Align::Baseline => match cx.child_baseline(child) {
                        Some(own) => (line.baseline - own, tall),
                        None => ((line.height.saturating_sub(tall) / 2) as i32, tall),
                    },
                };
                let x = if rtl { size.width as i32 - along - wide as i32 } else { along };
                cx.place_child(child, Rect::new(x, y + down, wide, tall));
                along += wide as i32 + gap as i32;
            }
            y += line.height as i32 + gap as i32;
        }
    }

    /// Main-axis sizes after sharing the spare room among flexible children.
    fn sizes(&self, cx: &mut Cx, main: Option<u32>, cross: Option<u32>) -> (Vec<Size>, u32) {
        let children = cx.shown_children();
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
        if self.wrap {
            return self.measure_flow(cx, proposal);
        }
        let (main, cross) = if self.axis == Axis::Horizontal {
            (proposal.width, proposal.height)
        } else {
            (proposal.height, proposal.width)
        };
        let (sizes, total) = self.sizes(cx, main, cross.map(|cross| self.limited(cross)));
        let widest = sizes
            .iter()
            .map(|s| cross_of(*s, self.axis))
            .max()
            .unwrap_or(0);
        let cross_size = self.aligned_cross(cx, &sizes).max(widest) + self.padding * 2;
        let flexible = cx.shown_children().iter().any(|c| cx.child_flex(*c) > 0);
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
        for (child, size) in cx.shown_children().iter().zip(sizes) {
            if let Some(baseline) = cx.child_baseline(*child) {
                above = above.max(baseline);
                below = below.max(cross_of(*size, self.axis) as i32 - baseline);
            }
        }
        (above + below).max(0) as u32
    }

    /// As much of this room across it as its children may have.
    fn limited(&self, cross: u32) -> u32 {
        self.most_across.map_or(cross, |most| cross.min(most + self.padding * 2))
    }

    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        if self.wrap {
            self.arrange_flow(cx, size);
            return;
        }
        let children = cx.shown_children();
        let main = main_of(size, self.axis);
        let cross = cross_of(size, self.axis);
        let room = self.limited(cross);
        let (sizes, total) = self.sizes(cx, Some(main), Some(room));
        let inner_cross = room.saturating_sub(self.padding * 2);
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
            let across = ((cross - room) / 2 + self.padding) as i32 + offset;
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
                    wrap: false,
                    most_across: None,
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
impl Row {
    /// Children that don't fit go onto more lines, with the gap between lines too, and the row is as
    /// tall as that makes it at the width it's given. Flex weights count for nothing here: a child
    /// that takes all it's offered, as a field does, has a line to itself.
    pub fn wrap(mut self) -> Self {
        self.0.wrap = true;
        self
    }
}
impl Column {
    /// Its children have no more width than this, in the middle of what it's given, as lines kept to a length are.
    pub fn most_width(mut self, width: u32) -> Self {
        self.0.most_across = Some(width);
        self
    }
}
flex_widget!(Row, Axis::Horizontal, Align::Baseline);
flex_widget!(Column, Axis::Vertical, Align::Stretch);
