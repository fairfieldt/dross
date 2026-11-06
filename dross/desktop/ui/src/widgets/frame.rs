use crate::{Container, Cx, PaintCx, Proposal, Rect, Size, Widget};

/// A panel around one child: a surface with an edge, pressed in or raised.
pub struct Frame {
    color: Option<u32>,
    sunken: bool,
    padding: u32,
}
impl Frame {
    /// Pressed in, on paper, as text areas are.
    pub fn sunken() -> Self {
        Self {
            color: None,
            sunken: true,
            padding: 2,
        }
    }
    /// Standing up from what's around it, on the window's face, as a group of controls is.
    pub fn raised() -> Self {
        Self {
            color: None,
            sunken: false,
            padding: 2,
        }
    }
    pub fn color(mut self, color: u32) -> Self {
        self.color = Some(color);
        self
    }
    pub fn padding(mut self, padding: u32) -> Self {
        self.padding = padding;
        self
    }
}
impl Widget for Frame {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let edge = self.padding * 2;
        let Some(child) = cx.children().first().copied() else {
            return Size {
                width: edge,
                height: edge,
            };
        };
        let inner = Proposal {
            width: proposal.width.map(|w| w.saturating_sub(edge)),
            height: proposal.height.map(|h| h.saturating_sub(edge)),
        };
        let size = cx.measure_child(child, inner);
        Size {
            width: size.width + edge,
            height: size.height + edge,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let edge = self.padding * 2;
        if let Some(child) = cx.children().first().copied() {
            let rect = Rect::new(
                self.padding as i32,
                self.padding as i32,
                size.width.saturating_sub(edge),
                size.height.saturating_sub(edge),
            );
            cx.place_child(child, rect);
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let color = self.color.unwrap_or(if self.sunken { cx.theme().paper } else { cx.theme().face });
        cx.bevel(Rect::new(0, 0, w, h), color, self.sunken);
    }
}
impl Container for Frame {}
