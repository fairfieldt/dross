//! The input service and the compositor share the same logical screen geometry.
use crate::input::Purpose;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyboardClass {
    Portrait,
    Landscape,
    Large,
}

impl KeyboardClass {
    pub fn for_screen(width: u32, height: u32) -> Self {
        if height < 500 {
            Self::Landscape
        } else if width < 600 {
            Self::Portrait
        } else {
            Self::Large
        }
    }
    pub fn height(self, purpose: Purpose) -> u32 {
        let base = match self {
            Self::Portrait => 184,
            Self::Landscape => 140,
            Self::Large => return 320,
        };
        base + if matches!(purpose, Purpose::Code | Purpose::Terminal) {
            34
        } else {
            0
        }
    }
    pub fn strip(self, typing: bool) -> u32 {
        if typing && self != Self::Large {
            24
        } else {
            48
        }
    }
}
