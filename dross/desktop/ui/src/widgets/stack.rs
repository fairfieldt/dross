use crate::{Container, Cx, Proposal, Rect, Size, Widget};

/// Children on top of one another, one showing. The hidden ones have no room, so they take
/// no input and aren't drawn.
pub struct Stack {
    active: usize,
}
impl Stack {
    pub fn new() -> Self {
        Self { active: 0 }
    }
    /// Which child shows, by position. Call through `Ui::update`.
    pub fn show(&mut self, index: usize) {
        self.active = index;
    }
    pub fn showing(&self) -> usize {
        self.active
    }
}
impl Default for Stack {
    fn default() -> Self {
        Self::new()
    }
}
impl Widget for Stack {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        match cx.children().get(self.active).copied() {
            Some(child) => cx.measure_child(child, proposal),
            None => Size::default(),
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let children = cx.children().to_vec();
        for (index, child) in children.into_iter().enumerate() {
            let rect = if index == self.active {
                Rect::new(0, 0, size.width, size.height)
            } else {
                Rect::default()
            };
            cx.place_child(child, rect);
        }
    }
}
impl Container for Stack {}
