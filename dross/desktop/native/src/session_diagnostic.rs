//! Fixed-size, payload-free fixture diagnostics. Never logs during startup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Site {
    #[default]
    Unknown,
    BridgeChannels,
    BridgeImage,
    BridgeSend,
    BridgeSpawn,
    AppChannels,
    SeatChannels,
    SessionCapabilities,
    SessionImage,
    SessionSend,
    SessionSpawn,
    AppEndpoint,
    BridgeEndpoint,
    SeatEndpoint,
    PhysicalEndpoint,
    Entropy,
    TimerCreate,
    BindApp,
    BindBridge,
    BindPhysical,
    Deadline,
    PhysicalRead,
    PhysicalDecode,
    PhysicalQueue,
    AppRead,
    AppCheck,
    AppQueue,
    BridgeRead,
    BridgeCheck,
    BridgeQueue,
    BridgeWrite,
    AppWrite,
    ArmCommand,
    CommandKeys,
    ProbeKeys,
    ArmExit,
    ExitKeys,
    SeatWrite,
    NotificationWait,
}
impl Site {
    pub fn bridge_transport(self) -> bool {
        matches!(self, Self::BridgeRead | Self::BridgeWrite)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub child: u32,
    pub second_child: u32,
    pub image: u32,
    pub bootstrap: u32,
    pub process: u32,
    pub last: Site,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    pub root_bootstrap: u32,
    pub root_close_status: i64,
    pub unused_pci: u32,
    pub pci_close_status: i64,
    pub physical: u32,
    pub bridge_peer: u32,
    pub app_peer: u32,
    pub seat_writer: u32,
    pub bridge: Launch,
    pub session: Launch,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub physical_packets: u64,
    pub app_bytes: u64,
    pub pty_bytes: u64,
    pub probes: u64,
    pub commands: u64,
    pub exits: u64,
    pub queued_bytes: [usize; 3],
    pub queued_packets: [usize; 3],
    pub focused: bool,
    pub command_queued: bool,
    pub command_complete: bool,
    pub replied: bool,
    pub response_forwarded: bool,
    pub exit_queued: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub site: Site,
    pub handle: u32,
    pub propagated: i64,
    pub source: i64,
    pub trace: Trace,
    pub snapshot: Snapshot,
}
#[derive(Default)]
pub struct Diagnostic {
    pub site: Site,
    pub handle: u32,
    pub source: Option<i64>,
    pub trace: Trace,
    pub snapshot: Snapshot,
    pub first: Option<Failure>,
}
impl Diagnostic {
    pub fn at(&mut self, site: Site, handle: u32) {
        self.site = site;
        self.handle = handle;
        self.source = None;
    }
    pub fn fail(&mut self, status: i64) -> Option<Failure> {
        if self.first.is_some() {
            return None;
        }
        let frame = Failure {
            site: self.site,
            handle: self.handle,
            propagated: status,
            source: self.source.unwrap_or(status),
            trace: self.trace,
            snapshot: self.snapshot,
        };
        self.first = Some(frame);
        Some(frame)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_first_error_freezes_actual_peer_launch_and_queue_context() {
        let mut d = Diagnostic::default();
        d.trace.bridge.process = 7;
        d.snapshot.app_bytes = 1;
        d.snapshot.queued_bytes = [1, 0, 0];
        d.snapshot.focused = true;
        d.at(Site::BridgeWrite, 4);
        assert!(d.first.is_none());
        let first = d.fail(-12).unwrap();
        assert_eq!(first.site, Site::BridgeWrite);
        assert_eq!(first.handle, 4);
        assert_eq!(first.trace.bridge.process, 7);
        assert_eq!(first.snapshot.app_bytes, 1);
        assert_eq!(first.snapshot.queued_bytes, [1, 0, 0]);
        d.at(Site::PhysicalRead, 9);
        d.trace.bridge.process = 99;
        d.snapshot.app_bytes = 50;
        assert!(d.fail(-5).is_none());
        assert_eq!(d.first, Some(first));
    }
    #[test]
    fn bridge_poll_is_permitted_only_for_actual_read_or_write_origin() {
        for site in [Site::BridgeRead, Site::BridgeWrite] {
            assert!(site.bridge_transport());
        }
        for site in [
            Site::BridgeSend,
            Site::BridgeSpawn,
            Site::BridgeCheck,
            Site::BridgeQueue,
            Site::AppRead,
            Site::PhysicalRead,
            Site::SeatWrite,
            Site::NotificationWait,
        ] {
            assert!(!site.bridge_transport());
        }
        let mut d = Diagnostic::default();
        d.at(Site::BridgeRead, 4);
        d.source = Some(-12);
        let f = d.fail(-8).unwrap();
        assert_eq!((f.propagated, f.source), (-8, -12));
    }
    #[test]
    fn memory_and_failure_output_are_bounded_without_payload_fields() {
        assert!(core::mem::size_of::<Diagnostic>() <= 1024);
        let mut d = Diagnostic::default();
        d.snapshot.app_bytes = u64::MAX;
        d.snapshot.queued_bytes = [usize::MAX; 3];
        assert!(format!("{:?}", d.fail(i64::MIN).unwrap()).len() < 2048);
    }
}
