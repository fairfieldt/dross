//! The Webb section, with Notes and Scouts under it: PARITY.md section 3. It only has its page so far.
use alloc::vec::Vec;
use super::{Shared, list::Row};
use crate::{net::News, route::Route};
use oscar_ui::{Backend, Event, Id, Ui, widgets::{Column, Stack}};

pub(super) struct Webb {}

impl Webb {
    /// Whether links here open this section. Until then they're copied.
    pub(super) const READY: bool = false;

    /// Adds the section's page.
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>) -> Self {
        ui.add(pages, Column::new());
        Self {}
    }
    /// `route` has become the place on show.
    pub(super) fn show<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _route: &Route) {}
    /// Whether the event was this section's.
    pub(super) fn handle<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _event: Event) -> bool {
        false
    }
    pub(super) fn news<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _news: &News) {}
    /// What the list beside the page shows for this route.
    pub(super) fn rows<B: Backend>(&self, _ui: &Ui<B>, _shared: &Shared, _route: &Route) -> Vec<Row> {
        Vec::new()
    }
    /// When `tick` should run, on the backend's clock.
    pub(super) fn wake_at(&self) -> Option<u64> {
        None
    }
    pub(super) fn tick<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _now: u64) {}
}
