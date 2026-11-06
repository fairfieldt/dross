use crate::{Cx, Msg, PaintCx, Proposal, Role, Semantics, Size, Widget};
use alloc::string::String;
use oscar_text::{Align as TextAlign, TextLayout, Truncate, clean};

/// Text for display: the program's own words, or content from elsewhere.
#[derive(Clone)]
pub enum Text {
    Message(Msg),
    Plain(String),
}
impl From<Msg> for Text {
    fn from(message: Msg) -> Self {
        Self::Message(message)
    }
}
impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}
impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self::Plain(String::from(text))
    }
}

/// Text that wraps, or truncates on one line.
pub struct Label {
    source: Text,
    size: Option<u32>,
    color: Option<u32>,
    truncate: Option<Truncate>,
    align: TextAlign,
    family: oscar_text::Family,
    resolved: Option<String>,
    layout: Option<TextLayout>,
    laid_out_width: Option<u32>,
}
impl Label {
    /// The program's own words, in the user's language.
    pub fn new(message: Msg) -> Self {
        Self::with(Text::Message(message))
    }
    /// Content that isn't the program's, which keeps its own direction. Controls and bidi
    /// overrides from outside stay harmless.
    pub fn plain(text: impl Into<String>) -> Self {
        Self::with(Text::Plain(text.into()))
    }
    fn with(source: Text) -> Self {
        Self {
            source,
            size: None,
            color: None,
            truncate: None,
            align: TextAlign::Start,
            family: oscar_text::Family::Sans,
            resolved: None,
            layout: None,
            laid_out_width: None,
        }
    }
    pub fn size(mut self, size: u32) -> Self {
        self.size = Some(size);
        self
    }
    pub fn color(mut self, color: u32) -> Self {
        self.color = Some(color);
        self
    }
    /// One line, with an ellipsis if it doesn't fit.
    pub fn truncate(mut self, mode: Truncate) -> Self {
        self.truncate = Some(mode);
        self
    }
    /// In the fixed-width font, as code is.
    pub fn mono(mut self) -> Self {
        self.family = oscar_text::Family::Mono;
        self
    }
    pub fn center(mut self) -> Self {
        self.align = TextAlign::Center;
        self
    }
    /// At the end of the room it has.
    pub fn end(mut self) -> Self {
        self.align = TextAlign::End;
        self
    }
    /// Replaces the text. Call through `Ui::update`.
    pub fn set_message(&mut self, message: Msg) {
        self.source = Text::Message(message);
        self.invalidate();
    }
    /// Replaces the content. Call through `Ui::update`.
    pub fn set_plain(&mut self, text: impl Into<String>) {
        self.source = Text::Plain(text.into());
        self.invalidate();
    }
    /// Adds to plain content, as a streaming reply does. Call through `Ui::update`.
    pub fn push_plain(&mut self, text: &str) {
        if let Text::Plain(content) = &mut self.source {
            content.push_str(text);
        }
        self.invalidate();
    }
    fn invalidate(&mut self) {
        self.resolved = None;
        self.layout = None;
        self.laid_out_width = None;
    }

    fn lay_out(&mut self, cx: &mut Cx, width: Option<u32>) {
        let size = self.size.unwrap_or(cx.theme().text_size);
        if self.resolved.is_none() {
            self.resolved = Some(match &self.source {
                Text::Message(message) => cx.format(message),
                Text::Plain(text) => String::from(clean::display(text)),
            });
        }
        let physical = width.map(|w| cx.to_physical(w));
        if self.layout.is_some() && self.laid_out_width == physical {
            return;
        }
        let (text, base) = match self.source {
            Text::Message(_) => cx.interface_text(size),
            Text::Plain(_) => cx.content_text(size),
        };
        let style = oscar_text::Style {
            family: self.family,
            align: self.align,
            ..base
        };
        let (resolved, truncate) = (self.resolved.as_deref().unwrap_or(""), self.truncate);
        match (truncate, physical) {
            (Some(mode), Some(limit)) => {
                self.layout = Some(text.layout_truncated(resolved, &style, limit, mode).0);
            }
            _ => match &mut self.layout {
                // Rewrapping keeps the shaping, which is the expensive part.
                Some(layout) if truncate.is_none() => layout.rewrap(physical),
                _ => self.layout = Some(text.layout(resolved, &style, physical)),
            },
        }
        self.laid_out_width = physical;
    }
}
impl Widget for Label {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.lay_out(cx, proposal.width);
        let layout = self.layout.as_ref().unwrap();
        Size {
            width: cx.to_logical(layout.width()),
            height: cx.to_logical(layout.height()),
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        // Alignment needs the final width.
        self.lay_out(cx, Some(size.width));
    }
    fn paint(&self, cx: &mut PaintCx) {
        if let Some(layout) = &self.layout {
            let color = self.color.unwrap_or(cx.ink());
            cx.text(layout, 0, 0, color);
        }
    }
    fn baseline(&self) -> Option<i32> {
        self.layout.as_ref().map(|l| l.baseline())
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Label,
            name: self.resolved.clone().unwrap_or_default(),
            value: String::new(),
            ..Semantics::default()
        }
    }
}
