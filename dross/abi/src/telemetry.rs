//! Read-only CPU and mapped RAM counters. The same little-endian records travel from the kernel to the monitor.

/// Slot zero remains the existing System authority. This slot reaches only SYSTEM_TELEMETRY.
pub const SYSTEM_SLOT: u64 = 1;
pub const SYSTEM_SLOTS: u64 = SYSTEM_SLOT + 1;
pub const SERVICE: &str = "desktop/telemetry";
pub const BOOTSTRAP: &str = "telemetry";
/// The service accepts this request without attachments. An empty reply means the sample failed.
pub const SAMPLE: &[u8; 4] = b"OTM1";
pub const MAX_TASKS: usize = 128;
pub const HEADER_BYTES: usize = 40;
pub const TASK_BYTES: usize = 64;
pub const MAX_BYTES: usize = HEADER_BYTES + MAX_TASKS * TASK_BYTES;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Header {
    pub at_ns: u64,
    pub busy_ns: u64,
    pub total_ram: u64,
    pub free_ram: u64,
    pub cpus: u32,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Task {
    pub pid: u64,
    pub started_ns: u64,
    pub cpu_ns: u64,
    /// Address space mapped to RAM objects. Shared mappings count in each process.
    /// A pager-backed mapping counts its mapped range, including pages it can fault in.
    pub mapped_ram: u64,
    pub name: [u8; 32],
}

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

impl Header {
    pub fn encode(self) -> [u8; HEADER_BYTES] {
        let mut bytes = [0; HEADER_BYTES];
        for (out, word) in
            bytes
                .chunks_exact_mut(8)
                .zip([self.at_ns, self.busy_ns, self.total_ram, self.free_ram])
        {
            out.copy_from_slice(&word.to_le_bytes());
        }
        bytes[32..36].copy_from_slice(&self.cpus.to_le_bytes());
        bytes[36] = u8::from(self.truncated);
        bytes
    }

    /// Accepts a complete snapshot, including its whole, bounded task records.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if !(HEADER_BYTES..=MAX_BYTES).contains(&bytes.len())
            || !(bytes.len() - HEADER_BYTES).is_multiple_of(TASK_BYTES)
            || bytes[36] > 1
            || bytes[37..40] != [0; 3]
        {
            return None;
        }
        let header = Self {
            at_ns: word(bytes, 0),
            busy_ns: word(bytes, 8),
            total_ram: word(bytes, 16),
            free_ram: word(bytes, 24),
            cpus: u32::from_le_bytes(bytes[32..36].try_into().unwrap()),
            truncated: bytes[36] != 0,
        };
        (header.cpus != 0 && header.total_ram != 0 && header.free_ram <= header.total_ram)
            .then_some(header)
    }
}

impl Task {
    pub fn encode(self) -> [u8; TASK_BYTES] {
        let mut bytes = [0; TASK_BYTES];
        for (out, word) in bytes[..32].chunks_exact_mut(8).zip([
            self.pid,
            self.started_ns,
            self.cpu_ns,
            self.mapped_ram,
        ]) {
            out.copy_from_slice(&word.to_le_bytes());
        }
        bytes[32..].copy_from_slice(&self.name);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != TASK_BYTES {
            return None;
        }
        let pid = word(bytes, 0);
        (pid != 0).then(|| Self {
            pid,
            started_ns: word(bytes, 8),
            cpu_ns: word(bytes, 16),
            mapped_ram: word(bytes, 24),
            name: bytes[32..].try_into().unwrap(),
        })
    }
}
