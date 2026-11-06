//! A window on a window server in this process, as the host has and as tests use. Everything still crosses
//! the wire format, in both directions, so that this exercises what native programs send.
use alloc::{collections::VecDeque, string::String, vec::Vec};
use oscar_desktop::{
    protocol::{HEADER, Input, MAX_PACKET, Message, Packet},
    server::{Delivery, Server},
};
use oscar_ui::{Backend, BackendError, BackendEvent, Rect, TextState};

const CLIENT: u32 = 1;

pub struct LocalWindow {
    pub server: Server,
    /// What `now` says: time moves only when told.
    pub clock: u64,
    window: u32,
    serial: u32,
    in_flight: bool,
    events: VecDeque<BackendEvent>,
}
impl LocalWindow {
    pub fn open(server: Server, width: u32, height: u32, title: &str) -> Result<Self, BackendError> {
        let mut this = Self {
            server,
            clock: 0,
            window: 0,
            serial: 1,
            in_flight: false,
            events: VecDeque::new(),
        };
        this.send(Message::Create { width, height, title: String::from(title) })?;
        if this.window == 0 {
            return Err(BackendError::Protocol);
        }
        Ok(this)
    }
    /// What the seat sends to the window server.
    pub fn input(&mut self, input: Input) -> Result<(), BackendError> {
        let out = self.server.input(input);
        self.receive(out)
    }
    pub fn close(&mut self) -> Result<(), BackendError> {
        self.send(Message::Close)
    }
    fn send(&mut self, message: Message) -> Result<(), BackendError> {
        let packet = Packet::new(self.serial, self.window, message);
        let wire = packet.encode().map_err(|_| BackendError::Protocol)?;
        let packet = Packet::decode(&wire).map_err(|_| BackendError::Protocol)?;
        let out = self.server.request(CLIENT, packet);
        self.receive(out)
    }
    fn receive(&mut self, out: Vec<Delivery>) -> Result<(), BackendError> {
        for delivery in out {
            let wire = delivery.packet.encode().map_err(|_| BackendError::Protocol)?;
            let packet = Packet::decode(&wire).map_err(|_| BackendError::Protocol)?;
            match packet.message {
                Message::Created { .. } => self.window = packet.window,
                Message::FrameDone if packet.serial == self.serial => self.in_flight = false,
                Message::Input(input) => self.events.push_back(BackendEvent::Input(input)),
                Message::Text(text) => self.events.push_back(BackendEvent::Text(text)),
                Message::Preedit(preedit) => self.events.push_back(BackendEvent::Preedit(preedit)),
                Message::Focus(focused) => self.events.push_back(BackendEvent::Focus(focused)),
                Message::CloseRequested => self.events.push_back(BackendEvent::CloseRequested),
                Message::Error(_) => return Err(BackendError::Protocol),
                _ => {}
            }
        }
        Ok(())
    }
}
impl Backend for LocalWindow {
    /// Trash on the host has only its one window.
    fn open_child(&self, _: u32, _: u32, _: &str, _: oscar_ui::Relation) -> Result<(Self, u32, u32), BackendError> {
        Err(BackendError::Disconnected)
    }
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
        Ok(self.events.pop_front())
    }
    fn can_present(&self) -> bool {
        !self.in_flight
    }
    fn present(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError> {
        self.serial = self.serial.checked_add(1).ok_or(BackendError::Protocol)?;
        // Each line in packets that fit a channel's limit.
        let chunk = (MAX_PACKET - HEADER - 4) / 4;
        for rect in damage {
            for y in rect.y..rect.y + rect.h as i32 {
                let start = y as usize * width as usize + rect.x as usize;
                for (i, span) in pixels[start..start + rect.w as usize].chunks(chunk).enumerate() {
                    self.send(Message::Upload { offset: (start + i * chunk) as u32, pixels: span.into() })?;
                }
            }
        }
        self.in_flight = true;
        self.send(Message::Present)
    }
    fn wait(&mut self, _deadline: u64) -> Result<(), BackendError> {
        Ok(())
    }
    fn now(&self) -> u64 {
        self.clock
    }
    fn set_title(&mut self, title: &str) -> Result<(), BackendError> {
        self.send(Message::SetTitle(String::from(title)))
    }
    fn set_text_state(&mut self, state: TextState) -> Result<(), BackendError> {
        self.send(Message::TextState(state))
    }
}
