//! What things look like, by purpose. One theme for now.
use oscar_desktop::theme::Theme as Desktop;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub face: u32,
    pub light: u32,
    pub shadow: u32,
    pub ink: u32,
    pub disabled_ink: u32,
    /// Words that say more about a control that can be used: quieter than `ink`, and not to be taken for disabled.
    pub detail_ink: u32,
    pub paper: u32,
    pub panel: u32,
    pub selection: u32,
    pub selection_ink: u32,
    pub caret: u32,
    /// Default body text size in logical pixels.
    pub text_size: u32,
    pub strong_focus: bool,
    /// Space between controls.
    pub gap: u32,
    pub scrollbar: u32,
    /// The charcoal a title bar is filled with. The same colour the window server uses
    /// ([`oscar_desktop::theme::Theme::TITLE`]), so that a program drawing its own bar — a
    /// phone window has no title bar of the server's to lean on — draws that bar and not a
    /// new one. Words on it are `paper`, as the server draws an inactive title's.
    pub title: u32,
    /// Fixed-width text on a dark ground, as in the terminal.
    pub terminal: u32,
    pub terminal_ink: u32,
    pub accent: u32,
    /// Text that goes somewhere when used. It has to read on the face and on paper, which the accent doesn't.
    pub link: u32,
    pub tooltip: u32,
}
impl Default for Theme {
    fn default() -> Self {
        Self {
            face: Desktop::FACE,
            light: Desktop::LIGHT,
            shadow: Desktop::SHADOW,
            ink: Desktop::INK,
            disabled_ink: 0x6e6e6e,
            detail_ink: 0x383838,
            paper: Desktop::PAPER,
            panel: Desktop::PANEL,
            selection: 0x2b3a55,
            selection_ink: 0xffffff,
            caret: Desktop::INK,
            title: Desktop::TITLE,
            text_size: 13,
            strong_focus: false,
            gap: 8,
            scrollbar: 18,
            terminal: Desktop::TERMINAL,
            terminal_ink: Desktop::TERMINAL_TEXT,
            accent: Desktop::TAB,
            link: 0x1a3f8f,
            tooltip: 0xf7e9b0,
        }
    }
}
