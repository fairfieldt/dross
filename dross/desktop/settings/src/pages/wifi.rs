//! Wi-Fi: the panel the tray uses, over the program's `wifi/control` connection. The panel asks the service
//! itself, so its events need the connection.
use super::Frame;
use crate::{ROW, m};
use oscar_panels::wifi::{Wifi, WifiPanel};
use oscar_ui::{Backend, Event, Ui, widgets::Stack};

pub struct WifiPage {
    pub frame: Frame,
    pub panel: WifiPanel,
}

impl WifiPage {
    /// `operations` is what the service's Describe says the radio does.
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: oscar_ui::Id<Stack>, operations: u32) -> Self {
        let frame = Frame::filling(ui, stack, m::page_wifi());
        let panel = WifiPanel::build_sized(ui, frame.body, operations, ROW);
        Self { frame, panel }
    }
    pub fn refresh<B: Backend>(&mut self, ui: &mut Ui<B>, wifi: &mut dyn Wifi, now: u64) {
        self.panel.refresh(ui, wifi, now);
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, wifi: &mut dyn Wifi, event: Event, now: u64) {
        // The panel's Outcome is for the tray's popup; here the page stays.
        let _ = self.panel.handle(ui, wifi, event, now);
    }
}
