#![no_std]
extern crate alloc;

use alloc::vec::Vec;
use dross_abi::telemetry::{HEADER_BYTES, Header, TASK_BYTES, Task};

#[cfg(any(feature = "app", test))]
pub mod window;

/// Cumulative counters from one collection. Keep only the previous sample to compute interval usage.
#[derive(Debug, Eq, PartialEq)]
pub struct Sample {
    pub header: Header,
    pub tasks: Vec<Task>,
}

impl Sample {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let header = Header::decode(bytes)?;
        let mut tasks: Vec<_> = bytes[HEADER_BYTES..]
            .chunks_exact(TASK_BYTES)
            .map(Task::decode)
            .collect::<Option<_>>()?;
        tasks.sort_unstable_by_key(|task| task.pid);
        if tasks.windows(2).any(|pair| pair[0].pid == pair[1].pid) {
            return None;
        }
        Some(Self { header, tasks })
    }

    /// CPU percentages use the entire machine's capacity for both the total and the process rows.
    pub fn usage(&self, previous: Option<&Sample>) -> Usage {
        let interval = previous.and_then(|old| {
            (old.header.cpus == self.header.cpus && old.header.at_ns < self.header.at_ns)
                .then(|| (self.header.at_ns - old.header.at_ns) as u128 * self.header.cpus as u128)
        });
        let percent = |current: u64, before: Option<u64>| {
            let capacity = interval?;
            let delta = current.checked_sub(before?)? as u128;
            Some(((delta * 100 + capacity / 2) / capacity).min(100) as u8)
        };
        Usage {
            cpu: percent(self.header.busy_ns, previous.map(|s| s.header.busy_ns)),
            total_ram: self.header.total_ram,
            free_ram: self.header.free_ram,
            truncated: self.header.truncated,
            tasks: self
                .tasks
                .iter()
                .map(|task| {
                    let before = previous.and_then(|old| {
                        let index = old.tasks.binary_search_by_key(&task.pid, |t| t.pid).ok()?;
                        let prior = &old.tasks[index];
                        (prior.started_ns == task.started_ns).then_some(prior.cpu_ns)
                    });
                    TaskUsage {
                        pid: task.pid,
                        started_ns: task.started_ns,
                        mapped_ram: task.mapped_ram,
                        name: task.name,
                        cpu: percent(task.cpu_ns, before),
                    }
                })
                .collect(),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Usage {
    pub cpu: Option<u8>,
    pub total_ram: u64,
    pub free_ram: u64,
    pub truncated: bool,
    pub tasks: Vec<TaskUsage>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct TaskUsage {
    pub pid: u64,
    pub started_ns: u64,
    pub mapped_ram: u64,
    pub name: [u8; 32],
    pub cpu: Option<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use dross_abi::telemetry::{MAX_BYTES, MAX_TASKS};

    fn header(at_ns: u64, busy_ns: u64) -> Header {
        Header {
            at_ns,
            busy_ns,
            total_ram: 128 << 20,
            free_ram: 22 << 20,
            cpus: 2,
            truncated: false,
        }
    }

    fn task(pid: u64, started_ns: u64, cpu_ns: u64) -> Task {
        Task {
            pid,
            started_ns,
            cpu_ns,
            mapped_ram: 4 << 20,
            ..Task::default()
        }
    }

    #[test]
    fn cpu_uses_actual_elapsed_capacity_and_keeps_only_the_same_process() {
        let old = Sample {
            header: header(1_000, 600),
            tasks: vec![task(4, 100, 200), task(5, 200, 300), task(7, 300, 100)],
        };
        let new = Sample {
            header: header(2_500, 2_100),
            tasks: vec![task(4, 100, 800), task(5, 2_000, 350), task(8, 2_200, 90)],
        };
        let first = new.usage(None);
        assert_eq!(first.cpu, None);
        assert!(first.tasks.iter().all(|task| task.cpu.is_none()));
        assert_eq!(first.free_ram, 22 << 20);
        let usage = new.usage(Some(&old));
        assert_eq!(usage.cpu, Some(50));
        assert_eq!(
            usage
                .tasks
                .iter()
                .map(|task| (task.pid, task.cpu))
                .collect::<Vec<_>>(),
            [(4, Some(20)), (5, None), (8, None)]
        );
        assert_eq!(usage.tasks[0].mapped_ram, 4 << 20);
        assert_eq!(new.usage(Some(&new)).cpu, None);

        let reversed = Sample {
            header: header(3_000, 0),
            tasks: vec![task(4, 100, 1)],
        };
        assert_eq!(reversed.usage(Some(&new)).cpu, None);
        assert_eq!(reversed.usage(Some(&new)).tasks[0].cpu, None);
        let topology_change = Sample {
            header: Header {
                cpus: 1,
                ..reversed.header
            },
            tasks: reversed.tasks,
        };
        assert_eq!(topology_change.usage(Some(&old)).cpu, None);
    }

    #[test]
    fn accepts_only_bounded_complete_snapshots_with_unique_nonzero_pids() {
        let mut bytes = Header {
            truncated: true,
            ..header(1_000, 500)
        }
        .encode()
        .to_vec();
        for pid in (1..=MAX_TASKS as u64).rev() {
            bytes.extend_from_slice(&task(pid, 10, 20).encode());
        }
        assert_eq!(bytes.len(), MAX_BYTES);
        let sample = Sample::decode(&bytes).unwrap();
        assert!(sample.header.truncated);
        assert_eq!(sample.tasks.len(), MAX_TASKS);
        assert_eq!(sample.tasks[0].pid, 1);
        assert!(Sample::decode(&bytes[..MAX_BYTES - 1]).is_none());
        bytes.extend_from_slice(&task(300, 10, 20).encode());
        assert!(Sample::decode(&bytes).is_none());

        bytes.truncate(HEADER_BYTES + TASK_BYTES);
        assert!(Sample::decode(&bytes).is_some());
        bytes.extend_from_slice(&task(MAX_TASKS as u64, 11, 20).encode());
        assert!(Sample::decode(&bytes).is_none());
        bytes.truncate(HEADER_BYTES);
        bytes.extend_from_slice(&task(0, 10, 20).encode());
        assert!(Sample::decode(&bytes).is_none());
        bytes[24..32].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(Header::decode(&bytes).is_none());
    }
}
