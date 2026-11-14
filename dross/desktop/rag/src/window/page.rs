//! Which layout a size means, and the pages a small screen walks through (1.13).
//!
//! The program never asks which device it is on: a phone and a desktop window the same
//! size are the same window. What follows is only about the size it was given.

use alloc::{collections::BTreeMap, vec, vec::Vec};

/// Below this width, or below `COMPACT_HEIGHT`, the window is compact (1.13). Neither
/// number names a device: the phone is 360 units wide, and a desktop window dragged
/// under 640 is the same shape and gets the same layout.
pub const COMPACT_WIDTH: u32 = 640;
/// The height the same rule works down to. The phone is 732 with the keyboard down and
/// 472 with it up; the second is under this, and the layout is the same either way,
/// which is the point of asking for the smaller one.
pub const COMPACT_HEIGHT: u32 = 480;

/// The top bar and the thumb bar, both 44 (1.13).
pub const BAR: u32 = 44;
/// The least a thumb has to be aimed at (1.13).
pub const TARGET: u32 = 44;
/// The least height a row of the post list gets, so that a thumb lands in it (1.13).
pub const ROW: u32 = 56;
/// The thread page's own padding (1.13).
pub const PAD: u32 = 12;
/// One level of indent on the thread page, and how many levels it goes to before it
/// stops and starts saying whom a comment answers instead (1.13).
pub const INDENT: u32 = 10;
pub const DEEPEST: u8 = 4;

/// Which layout a size is given (1.13). A `Configure` that crosses the line changes the
/// layout and nothing else, so this is asked whenever the size is, and never stored.
pub fn compact(width: u32, height: u32) -> bool {
    width < COMPACT_WIDTH || height < COMPACT_HEIGHT
}

/// A page of the small layout. `Groups`, `Posts` and `Thread` are the three the person
/// walks through; the rest are what the desktop opens as a second window, and are pages
/// here so that a phone has one window and one way back (1.13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Page {
    Groups,
    Posts,
    Thread,
    /// An answer being written (1.8).
    Reply,
    /// A post being written (1.8).
    NewPost,
    /// The row above the desktop's post list, which is a page here (1.10).
    Search,
    /// Where to go (1.4).
    GoTo,
    /// Where qoi is (1.11).
    Server,
    /// The address of a picture or a link, which says nothing else (1.7).
    Link,
    /// A picture of its own (1.7).
    Picture,
}

impl Page {
    /// How deep this page sits in the walk: Groups under everything, Posts under it,
    /// Thread under Posts. `None` is a page that opens over whatever is showing, which
    /// is what Back is for (1.13).
    fn depth(self) -> Option<usize> {
        match self {
            Self::Groups => Some(0),
            Self::Posts => Some(1),
            Self::Thread => Some(2),
            _ => None,
        }
    }

    /// Whether the page is one of the three the person reads through, as opposed to one
    /// that opened over them. The bottom bar belongs to Posts and Thread only (1.13).
    pub fn reading(self) -> bool {
        self.depth().is_some()
    }

    /// Whether the page has anywhere to go back to. Groups is the bottom of the walk
    /// and says so by having no Back at all (1.13).
    pub fn backed(self) -> bool {
        self != Self::Groups
    }
}

/// The pages the person has walked through, newest last, and where each of them was
/// scrolled when it went behind (1.13). Groups is always underneath: Back takes the top
/// page off and stops there.
#[derive(Clone)]
pub struct Stack {
    pages: Vec<Page>,
    /// Where each page was scrolled, in the rows or lines it was showing. Kept by page
    /// and not by what's on it: coming back to Posts means coming back to the same
    /// group's list.
    places: BTreeMap<Page, u32>,
}

impl Default for Stack {
    fn default() -> Self {
        Self::new()
    }
}

impl Stack {
    /// Where anyone starts: the groups they read (1.4).
    pub fn new() -> Self {
        Self {
            pages: vec![Page::Groups],
            places: BTreeMap::new(),
        }
    }

    /// The page that is showing.
    pub fn top(&self) -> Page {
        *self.pages.last().unwrap_or(&Page::Groups)
    }

    /// What the page below is, if Back would reach one (1.13).
    pub fn back(&self) -> Option<Page> {
        if self.pages.len() > 1 {
            Some(self.pages[self.pages.len() - 2])
        } else {
            None
        }
    }

    /// Shows a page (1.13).
    ///
    /// Going to one of the three is walking the path to it, not piling up copies: from
    /// a thread, choosing another group leaves Groups and that group's Posts, and the
    /// thread is gone — it isn't behind the new group's list. A page that opens over
    /// another goes on top of whatever is showing, which is what its Back comes back to.
    pub fn show(&mut self, page: Page) {
        if let Some(depth) = page.depth() {
            self.pages.truncate(depth);
        }
        if self.top() != page {
            self.pages.push(page);
        }
    }

    /// Back (1.13): the top page comes off, and the one under it is what's showing
    /// again. On Groups there is nothing to come off, and this says so.
    pub fn back_to(&mut self) -> Option<Page> {
        if self.pages.len() > 1 {
            self.pages.pop();
            self.top_page()
        } else {
            None
        }
    }

    /// The same as `back_to`, for the caller that only needs to know whether anything
    /// moved.
    pub fn at_bottom(&self) -> bool {
        self.pages.len() == 1
    }

    fn top_page(&mut self) -> Option<Page> {
        self.pages.last().copied()
    }

    /// Where a page was left scrolled (1.13). A page never seen before starts at the
    /// top, which is 0.
    pub fn place(&self, page: Page) -> u32 {
        self.places.get(&page).copied().unwrap_or(0)
    }

    /// Where a page is scrolled now, said so it can be come back to (1.13).
    pub fn leave(&mut self, page: Page, at: u32) {
        self.places.insert(page, at);
    }
}
