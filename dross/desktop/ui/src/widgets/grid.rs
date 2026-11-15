//! Rows and columns of controls, as a form's labels and fields are.
use crate::{Container, Cx, Dir, Proposal, Rect, Size, Widget};
use alloc::{vec, vec::Vec};

/// Children in rows across a set number of columns, in reading order. A column is as wide as the widest
/// thing in it, so labels and fields line up without anyone saying how wide they are. A column with
/// a flexible child shares the room left over, and that child fills its cell. Each row shares a text
/// baseline. It mirrors in right-to-left locales. What's hidden with `Ui::set_visible` takes no cell, so
/// to hide a row, hide all of it. In one column, as a narrow window has a form's labels above their controls, what
/// has nothing to show (the empty label of a control that names itself) takes no row either.
pub struct Grid {
    columns: usize,
    gap: Option<u32>,
    padding: u32,
}

/// Where things go, worked out for a width.
struct Plan {
    columns: Vec<u32>,
    /// Each row's height, and how far down it the baseline runs.
    rows: Vec<(u32, i32)>,
    sizes: Vec<Size>,
    gap: u32,
}
impl Plan {
    fn width(&self) -> u32 {
        let gaps = self.gap * self.columns.len().saturating_sub(1) as u32;
        self.columns.iter().sum::<u32>() + gaps
    }
    fn height(&self) -> u32 {
        let gaps = self.gap * self.rows.len().saturating_sub(1) as u32;
        self.rows.iter().map(|row| row.0).sum::<u32>() + gaps
    }
}

impl Grid {
    pub fn new(columns: usize) -> Self {
        Self {
            columns: columns.max(1),
            gap: None,
            padding: 0,
        }
    }
    /// Space between cells, both ways. Defaults to the theme's.
    pub fn gap(mut self, gap: u32) -> Self {
        self.gap = Some(gap);
        self
    }
    pub fn padding(mut self, padding: u32) -> Self {
        self.padding = padding;
        self
    }
    /// Lays the children out across this many columns from now on: one puts a form's labels above their controls.
    pub fn set_columns(&mut self, cx: &mut Cx, columns: usize) {
        if self.columns != columns.max(1) {
            self.columns = columns.max(1);
            cx.relayout();
        }
    }
    pub fn columns(&self) -> usize {
        self.columns
    }
    /// The children that take a cell.
    fn cells(&self, cx: &mut Cx) -> Vec<u32> {
        let mut children = cx.shown_children();
        if self.columns == 1 {
            children.retain(|child| cx.measure_child(*child, Proposal::default()).width > 0);
        }
        children
    }
    fn plan(&self, cx: &mut Cx, width: Option<u32>) -> Plan {
        let children = self.cells(cx);
        let gap = self.gap.unwrap_or(cx.theme().gap);
        let count = self.columns.min(children.len().max(1));
        let mut columns = vec![0u32; count];
        let mut weights = vec![0u32; count];
        for (at, child) in children.iter().enumerate() {
            let column = at % self.columns;
            let natural = cx.measure_child(*child, Proposal::default());
            let flex = cx.child_flex(*child) as u32;
            columns[column] = columns[column].max(natural.width);
            weights[column] = weights[column].max(flex);
        }
        if let Some(width) = width {
            let room = width.saturating_sub(self.padding * 2 + gap * (count as u32 - 1));
            let fixed: u32 = columns.iter().zip(&weights).filter(|(_, w)| **w == 0).map(|(c, _)| *c).sum();
            let total: u32 = weights.iter().sum();
            if total > 0 {
                // What's flexible shares what's left, however little that is.
                let (mut spare, mut left) = (room.saturating_sub(fixed), total);
                for (column, weight) in columns.iter_mut().zip(&weights).filter(|(_, w)| **w > 0) {
                    let share = (spare as u64 * *weight as u64 / left.max(1) as u64) as u32;
                    *column = share;
                    spare -= share;
                    left -= weight;
                }
            } else if let Some(last) = columns.last_mut() {
                // What won't fit comes off the last column, whose words can wrap.
                let others = fixed - *last;
                *last = (*last).min(room.saturating_sub(others));
            }
        }
        let mut sizes = Vec::with_capacity(children.len());
        let mut rows = Vec::new();
        for chunk in children.chunks(self.columns) {
            let (mut above, mut below, mut tall) = (0i32, 0i32, 0u32);
            for (at, child) in chunk.iter().enumerate() {
                let proposal = Proposal { width: Some(columns[at]), height: None };
                let size = cx.measure_child(*child, proposal);
                sizes.push(size);
                tall = tall.max(size.height);
                if let Some(baseline) = cx.child_baseline(*child) {
                    above = above.max(baseline);
                    below = below.max(size.height as i32 - baseline);
                }
            }
            rows.push((tall.max((above + below).max(0) as u32), above));
        }
        Plan { columns, rows, sizes, gap }
    }
}
impl Widget for Grid {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let plan = self.plan(cx, proposal.width);
        let edge = self.padding * 2;
        Size {
            width: proposal.width.unwrap_or(plan.width() + edge),
            height: plan.height() + edge,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        for child in cx.shown_children() {
            cx.place_child(child, Rect::new(0, 0, 0, 0));
        }
        let children = self.cells(cx);
        let plan = self.plan(cx, Some(size.width));
        let rtl = cx.direction() == Dir::Rtl;
        let mut top = self.padding as i32;
        for (row, chunk) in children.chunks(self.columns).enumerate() {
            let (height, baseline) = plan.rows[row];
            let mut start = self.padding as i32;
            for (at, child) in chunk.iter().enumerate() {
                let measured = plan.sizes[row * self.columns + at];
                let column = plan.columns[at];
                // A flexible child fills its cell. Others keep to the end of it they read from.
                let wide = if cx.child_flex(*child) > 0 { column } else { measured.width.min(column) };
                let x = if rtl { size.width as i32 - start - wide as i32 } else { start };
                let down = match cx.child_baseline(*child) {
                    Some(own) => baseline - own,
                    None => (height.saturating_sub(measured.height) / 2) as i32,
                };
                cx.place_child(*child, Rect::new(x, top + down, wide, measured.height));
                start += (column + plan.gap) as i32;
            }
            top += (height + plan.gap) as i32;
        }
    }
}
impl Container for Grid {}
