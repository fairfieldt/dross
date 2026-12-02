//! The controls, in an arena. A handle names a slot and a generation, so a stale handle finds
//! nothing instead of the wrong control.
use crate::{Rect, Size, Widget, widget::Proposal};
use alloc::{boxed::Box, vec::Vec};
use core::{
    marker::PhantomData,
    sync::atomic::{AtomicU32, Ordering},
};

/// A typed handle. Copy it freely; it stops working when the control is removed.
pub struct Id<T: ?Sized> {
    pub(crate) index: u32,
    pub(crate) generation: u32,
    marker: PhantomData<fn() -> T>,
}
impl<T: ?Sized> Clone for Id<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T: ?Sized> Copy for Id<T> {}
impl<T: ?Sized> core::fmt::Debug for Id<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "Id({}.{})", self.index, self.generation)
    }
}
impl<T: ?Sized> PartialEq for Id<T> {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.generation == other.generation
    }
}
impl<T: ?Sized> Eq for Id<T> {}

/// A handle to a control of any type, as events report them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnyId {
    pub(crate) index: u32,
    pub(crate) generation: u32,
}
impl<T: ?Sized> From<Id<T>> for AnyId {
    fn from(id: Id<T>) -> Self {
        AnyId {
            index: id.index,
            generation: id.generation,
        }
    }
}
impl<T: ?Sized> PartialEq<Id<T>> for AnyId {
    fn eq(&self, other: &Id<T>) -> bool {
        self.index == other.index && self.generation == other.generation
    }
}
impl<T: ?Sized> PartialEq<AnyId> for Id<T> {
    fn eq(&self, other: &AnyId) -> bool {
        self.index == other.index && self.generation == other.generation
    }
}

pub(crate) fn typed<T: ?Sized>(index: u32, generation: u32) -> Id<T> {
    Id {
        index,
        generation,
        marker: PhantomData,
    }
}

/// How a parent should treat a child.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Params {
    pub flex: u16,
    pub min_width: u32,
    pub min_height: u32,
}

pub(crate) struct Node {
    pub generation: u32,
    /// Taken while one of its own methods runs.
    pub widget: Option<Box<dyn Widget>>,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// Relative to the parent, in logical pixels.
    pub rect: Rect,
    pub params: Params,
    pub measures: [Option<(Proposal, Size)>; 2],
    pub needs_arrange: bool,
    pub enabled: bool,
    /// False if the program hid it: no room, no input, and its state kept.
    pub visible: bool,
    /// Whether the program wants to hear when focus comes and goes.
    pub reports_focus: bool,
    pub timer: Option<u64>,
    pub live: bool,
}

/// Tells windows apart in generations, so that a handle from one window is never one in another.
static WINDOWS: AtomicU32 = AtomicU32::new(0);

pub(crate) struct Tree {
    pub nodes: Vec<Node>,
    free: Vec<u32>,
    first_generation: u32,
}
impl Tree {
    pub fn for_a_window() -> Self {
        Self {
            nodes: Vec::new(),
            free: Vec::new(),
            first_generation: WINDOWS.fetch_add(1, Ordering::Relaxed) << 16,
        }
    }
    pub fn insert(&mut self, widget: Box<dyn Widget>, parent: Option<u32>) -> (u32, u32) {
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                self.nodes.push(Node {
                    generation: self.first_generation,
                    widget: None,
                    parent: None,
                    children: Vec::new(),
                    rect: Rect::default(),
                    params: Params::default(),
                    measures: [None, None],
                    needs_arrange: true,
                    enabled: true,
                    visible: true,
                    reports_focus: false,
                    timer: None,
                    live: false,
                });
                self.nodes.len() as u32 - 1
            }
        };
        let node = &mut self.nodes[index as usize];
        node.generation = node.generation.wrapping_add(1);
        node.widget = Some(widget);
        node.parent = parent;
        node.children.clear();
        node.rect = Rect::default();
        node.params = Params::default();
        node.measures = [None, None];
        node.needs_arrange = true;
        node.enabled = true;
        node.visible = true;
        node.reports_focus = false;
        node.timer = None;
        node.live = true;
        let generation = node.generation;
        if let Some(parent) = parent {
            self.nodes[parent as usize].children.push(index);
        }
        (index, generation)
    }

    pub fn valid(&self, id: AnyId) -> bool {
        self.nodes
            .get(id.index as usize)
            .is_some_and(|n| n.live && n.generation == id.generation)
    }

    pub fn any_id(&self, index: u32) -> AnyId {
        AnyId {
            index,
            generation: self.nodes[index as usize].generation,
        }
    }

    /// Frees a control and everything inside it.
    pub fn remove(&mut self, index: u32) {
        if let Some(parent) = self.nodes[index as usize].parent {
            self.nodes[parent as usize].children.retain(|c| *c != index);
        }
        let mut pending = alloc::vec![index];
        while let Some(index) = pending.pop() {
            let node = &mut self.nodes[index as usize];
            pending.append(&mut node.children);
            node.widget = None;
            node.parent = None;
            node.live = false;
            self.free.push(index);
        }
    }

    /// Forgets every measurement, so the next layout visits every control, as after the scale changes.
    pub fn forget_measures(&mut self) {
        for node in &mut self.nodes {
            node.measures = [None, None];
            node.needs_arrange = true;
        }
    }

    /// Forgets measurements from here to the root, so the next layout visits this path.
    pub fn invalidate(&mut self, mut index: u32) {
        loop {
            let node = &mut self.nodes[index as usize];
            node.measures = [None, None];
            node.needs_arrange = true;
            match node.parent {
                Some(parent) => index = parent,
                None => return,
            }
        }
    }

    /// Position of a control in the window, in logical pixels.
    pub fn origin(&self, mut index: u32) -> (i32, i32) {
        let (mut x, mut y) = (0i32, 0i32);
        loop {
            let node = &self.nodes[index as usize];
            x = x.saturating_add(node.rect.x);
            y = y.saturating_add(node.rect.y);
            match node.parent {
                Some(parent) => index = parent,
                None => return (x, y),
            }
        }
    }
}
