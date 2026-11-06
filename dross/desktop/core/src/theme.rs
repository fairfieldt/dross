//! The desktop's colors and its raised and pressed edge: what the window server draws its frames with on
//! either renderer, what the terminal's default cell is, and what `oscar-ui`'s theme starts from.
use crate::canvas::{Painter, Rect};

pub struct Theme;
impl Theme {
    pub const FACE: u32 = 0xaaaaaa;
    pub const LIGHT: u32 = 0xf2f2ed;
    pub const SHADOW: u32 = 0x555555;
    pub const INK: u32 = 0x101010;
    pub const PAPER: u32 = 0xeeeeea;
    pub const TITLE: u32 = 0x252525;
    pub const DESKTOP: u32 = 0x5b6469;
    pub const TAB: u32 = 0xf3c54d;
    pub const PANEL: u32 = 0x8f999f;
    pub const TERMINAL: u32 = 0x202526;
    pub const TERMINAL_TEXT: u32 = 0xe2e3d8;
}

pub fn bevel(c: &mut impl Painter, r: Rect, face: u32, pressed: bool) {
    c.fill(r, face);
    let (light, dark) = if pressed {
        (Theme::SHADOW, Theme::LIGHT)
    } else {
        (Theme::LIGHT, Theme::SHADOW)
    };
    if r.w < 2 || r.h < 2 {
        return;
    }
    c.fill(Rect::new(r.x, r.y, r.w, 1), light);
    c.fill(Rect::new(r.x, r.y, 1, r.h), light);
    c.fill(Rect::new(r.x, r.y + r.h as i32 - 1, r.w, 1), dark);
    c.fill(Rect::new(r.x + r.w as i32 - 1, r.y, 1, r.h), dark);
}
