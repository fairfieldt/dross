//! Oscar's GUI toolkit. The toolkit keeps a tree of controls; the application owns the loop,
//! pulling [`Event`]s with [`Ui::wait`], so its state stays its own and no callbacks run.
//! `no_std + alloc`: the same code runs natively, in Linux programs and in tests.
//!
//! To ask the user something, see [`Alert`] and [`Dialog`].
//!
//! All coordinates in the API are logical pixels: physical pixels divided by a [`Scale`], which may be fractional.
//! Text is never passed as a bare string that came from the program: `Label::new` takes a [`Msg`],
//! and `Label::plain` is for content that isn't the program's own words.
#![no_std]

extern crate alloc;
pub use oscar_desktop::input;

pub mod backend;
mod dialog;
mod file_dialog;
mod paint;
mod scale;
mod theme;
mod tree;
mod ui;
mod widget;
pub mod widgets;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub use backend::{Backend, BackendError, BackendEvent, Headless, HeadlessPopup, Relation, ShortcutKey};
pub use dialog::{Alert, Answer, Dialog, OpenDialog};
pub use file_dialog::{FileChoice, FileDialog, FileEntry};
pub use oscar_desktop::canvas::Rect;
pub use oscar_desktop::protocol::{ContentType, Cursor, Input, Key, KeyState, Mods, Preedit, PreeditSegment, TextState};
pub use oscar_intl::{Dir, Intl, Msg};
pub use oscar_text::TextSystem;
pub use paint::{Art, PaintCx};
pub use scale::{SCALE_UNIT, Scale};
pub use theme::Theme;
pub use tree::{AnyId, Id};
pub use ui::{AnyWindow, Event, Info, Ui, UiOptions};
pub use widget::{
    Action, Anchor, Container, Cx, DefaultRole, Handled, InputEvent, Item, Proposal, Role, Semantics, Size,
    State, TextInput, Widget,
};
