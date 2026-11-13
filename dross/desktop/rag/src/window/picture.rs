//! The picture window (1.7): one picture as large as the room allows, Escape closes it, and
//! Left and Right — or the buttons beside it — step through a gallery's pictures, each of
//! which is fetched only when it's shown.
//!
//! The decoded pictures live here rather than in the model because they are pixels, not
//! state: the reading pane and this window show the same picture and must not fetch it twice.

use crate::m;
use alloc::{collections::VecDeque, string::String, sync::Arc, vec::Vec};
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Align, Button, Column, Image, Picture, Row},
};

/// The most room all the pictures shown in a session may take, in bytes of pixels (2.7).
const MOST: usize = 24 << 20;
/// What one pixel costs once it's decoded.
const PER_PIXEL: usize = 4;
/// The room left around a picture in the window (1.7).
pub const ROOM: u32 = 8;
/// The height the row of buttons takes, for a window sized to its picture.
pub const BUTTONS: u32 = 40;

/// The decoded pictures, least recently shown first out (2.7). What a person has just looked
/// at is what they'll look at again, and a picture that's off the end of the list costs one
/// more fetch and nothing else.
#[derive(Default)]
pub struct Cache {
    /// Newest first.
    kept: VecDeque<(String, Arc<Picture>)>,
    /// What the pixels in `kept` weigh.
    bytes: usize,
}

/// What a picture of this size costs to keep.
fn cost(picture: &Picture) -> usize {
    picture.width() as usize * picture.height() as usize * PER_PIXEL
}

impl Cache {
    /// The picture decoded from this address, if it's here. Asking is what makes it the most
    /// recent, so the one being shown is the last to be dropped.
    pub fn get(&mut self, url: &str) -> Option<Arc<Picture>> {
        let at = self.kept.iter().position(|(at, _)| at == url)?;
        let (_, picture) = self.kept.remove(at)?;
        self.kept.push_front((url.into(), picture.clone()));
        Some(picture)
    }

    /// Keeps a decoded picture, and lets go of the oldest ones until there's room for it. A
    /// picture larger than the whole cache isn't kept at all: it would leave nothing else.
    pub fn put(&mut self, url: &str, picture: Arc<Picture>) {
        let size = cost(&picture);
        if size > MOST {
            return;
        }
        self.drop_to(MOST - size);
        self.drop(url);
        self.kept.push_front((url.into(), picture));
        self.bytes += size;
    }

    /// That it isn't there — a picture that failed to decode has nothing to keep.
    pub fn drop(&mut self, url: &str) {
        while let Some(at) = self.kept.iter().position(|(at, _)| at == url) {
            if let Some((_, picture)) = self.kept.remove(at) {
                self.bytes -= cost(&picture);
            }
        }
    }

    /// Takes the least recently shown out until what's left weighs no more than this.
    fn drop_to(&mut self, most: usize) {
        while self.bytes > most {
            let Some((_, picture)) = self.kept.pop_back() else {
                break;
            };
            self.bytes -= cost(&picture);
        }
    }

    /// What's being kept, newest first. For the tests that check what stayed.
    pub fn kept(&self) -> impl Iterator<Item = &str> {
        self.kept.iter().map(|(url, _)| url.as_str())
    }

    /// What the kept pictures weigh, in bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// The picture window, while it's open (1.7).
pub struct Window {
    image: Id<Image>,
    previous: Option<Id<Button>>,
    next: Option<Id<Button>>,
    /// The pictures of the post, in order, and which of them is showing.
    urls: Vec<String>,
    at: usize,
    /// That Escape or the close box was used. The driver is what drops the window.
    pub closed: bool,
}

impl Window {
    /// Builds it into a window of its own. Which picture is showing is said by the buttons
    /// being there at all: with one picture there's nothing to step between.
    pub fn build<B: Backend>(window: &mut Ui<B>, urls: Vec<String>, at: usize) -> Self {
        let column = window.add(
            window.root(),
            Column::new().padding(ROOM).gap(8).align(Align::Center),
        );
        window.set_flex(column, 1);
        // Without a picture yet it says what's on its way, in the words a picture's place
        // uses (1.7).
        let image = window.add(column, Image::new(m::picture_loading()));
        window.set_flex(image, 1);
        let (previous, next) = if urls.len() > 1 {
            let buttons = window.add(column, Row::new().at_end().gap(8));
            (
                Some(window.add(buttons, Button::new(m::previous()).cancel())),
                Some(window.add(buttons, Button::new(m::next()).cancel())),
            )
        } else {
            (None, None)
        };
        Self {
            image,
            previous,
            next,
            urls,
            at,
            closed: false,
        }
    }

    /// Which pictures this window shows, in order.
    pub fn urls(&self) -> &[String] {
        &self.urls
    }

    /// The one that's showing.
    pub fn current(&self) -> Option<&str> {
        self.urls.get(self.at).map(String::as_str)
    }

    /// What to show when a person goes `on` pictures along, or nothing when they're at the
    /// end of them. The first and the last stay where they are: there's nothing to wrap to.
    pub fn step(&mut self, on: isize) -> Option<&str> {
        let wanted = self.at as isize + on;
        if wanted < 0 || wanted as usize >= self.urls.len() {
            return None;
        }
        self.at = wanted as usize;
        self.current()
    }

    /// Shows this picture, or the words that say what's on its way.
    pub fn show<B: Backend>(&self, window: &mut Ui<B>, picture: &Option<Arc<Picture>>) {
        let picture = picture.clone();
        window.update(self.image, |image, _| image.set_picture(picture));
    }

    /// Which button, if any, this event was.
    pub fn button(&self, event: &Event) -> Option<isize> {
        let Event::Activated(id) = *event else {
            return None;
        };
        if self.previous.map(AnyId::from) == Some(id) {
            Some(-1)
        } else if self.next.map(AnyId::from) == Some(id) {
            Some(1)
        } else {
            None
        }
    }
}
