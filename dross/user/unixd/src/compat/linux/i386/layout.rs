//! The structures a 32-bit x86 program passes to Linux, beside the forms the shared handlers take (x86-64's): where
//! each field is in both, and how wide. `dross/linux/i386-layout.c` states the same sizes and offsets and is compiled
//! against the headers of both kinds of program; the tests here read it and hold these tables to it.
use super::super::{EINVAL, Errno};
use alloc::vec::Vec;

/// A value that doesn't fit the program's structure, where Linux says so instead of cutting it short.
pub const EOVERFLOW: Errno = 75;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An unsigned integer. One too large for the narrower form becomes the largest that fits.
    Unsigned,
    /// A signed integer, kept within the narrower form's range in the same way.
    Signed,
    /// An unsigned integer that has to fit: narrowing one that doesn't fails with EOVERFLOW.
    Exact,
    /// A signed integer that has to fit.
    SignedExact,
    /// Bytes that are the same in both.
    Bytes,
}

/// One field: its offset and width in the program's structure, then in the shared one.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub kind: Kind,
    pub guest: (usize, usize),
    pub shared: (usize, usize),
}

/// One structure in both forms.
pub struct Layout {
    /// The size of the program's structure.
    pub guest: usize,
    /// The size of the shared one.
    pub shared: usize,
    pub fields: &'static [Field],
}

const fn field(kind: Kind, guest: (usize, usize), shared: (usize, usize)) -> Field {
    Field { kind, guest, shared }
}
/// An `unsigned long`, a `size_t` or a pointer.
const fn word(guest: usize, shared: usize) -> Field {
    field(Kind::Unsigned, (guest, 4), (shared, 8))
}
/// A `long`.
const fn long(guest: usize, shared: usize) -> Field {
    field(Kind::Signed, (guest, 4), (shared, 8))
}
/// An `unsigned long` that has to fit.
const fn exact(guest: usize, shared: usize) -> Field {
    field(Kind::Exact, (guest, 4), (shared, 8))
}
const fn bytes(guest: usize, shared: usize, length: usize) -> Field {
    field(Kind::Bytes, (guest, length), (shared, length))
}
/// `N` consecutive `long`s.
const fn longs<const N: usize>() -> [Field; N] {
    let mut fields = [long(0, 0); N];
    let mut index = 0;
    while index < N {
        fields[index] = long(index * 4, index * 8);
        index += 1;
    }
    fields
}

fn load(bytes: &[u8], (at, width): (usize, usize), signed: bool) -> u64 {
    let mut raw = [0; 8];
    raw[..width].copy_from_slice(&bytes[at..at + width]);
    let value = u64::from_le_bytes(raw);
    let unused = 64 - 8 * width as u32;
    if signed { ((value << unused) as i64 >> unused) as u64 } else { value }
}

/// Stores as much of `value` as the field holds, and says whether that was all of it.
fn store(bytes: &mut [u8], (at, width): (usize, usize), signed: bool, value: u64) -> bool {
    let unused = 64 - 8 * width as u32;
    let kept = if signed {
        (value as i64).clamp(i64::MIN >> unused, i64::MAX >> unused) as u64
    } else {
        value.min(u64::MAX >> unused)
    };
    bytes[at..at + width].copy_from_slice(&kept.to_le_bytes()[..width]);
    kept == value
}

impl Layout {
    /// One form from the other, and whether every `Exact` field fit.
    fn convert(&self, input: &[u8], narrow: bool) -> (Vec<u8>, bool) {
        let mut output = alloc::vec![0; if narrow { self.guest } else { self.shared }];
        let mut exact = true;
        for field in self.fields {
            let (from, to) = if narrow { (field.shared, field.guest) } else { (field.guest, field.shared) };
            if field.kind == Kind::Bytes {
                output[to.0..to.0 + to.1].copy_from_slice(&input[from.0..from.0 + from.1]);
                continue;
            }
            let signed = matches!(field.kind, Kind::Signed | Kind::SignedExact);
            let fit = store(&mut output, to, signed, load(input, from, signed));
            exact &= fit || matches!(field.kind, Kind::Unsigned | Kind::Signed);
        }
        (output, exact)
    }
    /// The shared form of a program's structure.
    pub fn widen(&self, guest: &[u8]) -> Vec<u8> {
        self.convert(guest, false).0
    }
    /// The program's form of a shared structure.
    pub fn narrow(&self, shared: &[u8]) -> Result<Vec<u8>, Errno> {
        match self.convert(shared, true) {
            (guest, true) => Ok(guest),
            _ => Err(EOVERFLOW),
        }
    }
}

/// A time as two `long`s: the old `timespec` and `timeval`.
pub const OLD_TIME: Layout = Layout { guest: 8, shared: 16, fields: &longs::<2>() };
/// Two of those: the old `itimerval` and `itimerspec`, and the pairs `utimes` and `utimensat` take.
pub const OLD_TIMES: Layout = Layout { guest: 16, shared: 32, fields: &longs::<4>() };
/// A 64-bit `timespec` as a program gives it. A 32-bit kernel takes the low half of the nanoseconds as a `long`:
/// the other half is padding in the program's own structure, which it need not have cleared.
pub const TIME64: Layout =
    Layout { guest: 16, shared: 16, fields: &[bytes(0, 0, 8), field(Kind::Signed, (8, 4), (8, 8))] };
/// Two of those: a 64-bit `itimerspec`, and `utimensat`'s pair.
pub const TIMES64: Layout = Layout {
    guest: 32,
    shared: 32,
    fields: &[
        bytes(0, 0, 8),
        field(Kind::Signed, (8, 4), (8, 8)),
        bytes(16, 16, 8),
        field(Kind::Signed, (24, 4), (24, 8)),
    ],
};
/// `utime`'s access and modification times, as the seconds of the two `timeval`s `utimes` takes.
pub const UTIMBUF: Layout = Layout { guest: 8, shared: 32, fields: &[long(0, 0), long(4, 16)] };
/// `rusage`: two `timeval`s, then fourteen `long`s.
pub const RUSAGE: Layout = Layout { guest: 72, shared: 144, fields: &longs::<18>() };
pub const RLIMIT: Layout = Layout { guest: 8, shared: 16, fields: &[word(0, 0), word(4, 8)] };
pub const TMS: Layout = Layout { guest: 16, shared: 32, fields: &longs::<4>() };
pub const SYSINFO: Layout = Layout {
    guest: 64,
    shared: 112,
    fields: &[
        long(0, 0),
        word(4, 8),
        word(8, 16),
        word(12, 24),
        word(16, 32),
        word(20, 40),
        word(24, 48),
        word(28, 56),
        word(32, 64),
        word(36, 72),
        bytes(40, 80, 2),
        word(44, 88),
        word(48, 96),
        bytes(52, 104, 4),
    ],
};
/// Which of `SYSINFO`'s fields count memory, and which is the unit they count in.
const SYSINFO_MEMORY: [usize; 8] = [4, 5, 6, 7, 8, 9, 11, 12];
const SYSINFO_UNIT: usize = 13;

/// The program's `sysinfo`. Where a count of memory doesn't fit 32 bits, every count is in pages instead, as Linux
/// gives them to a 32-bit program (`compat_sysinfo`).
pub fn sysinfo(shared: &[u8]) -> Result<Vec<u8>, Errno> {
    let count = |index: usize| load(shared, SYSINFO.fields[index].shared, false);
    let most = SYSINFO_MEMORY.into_iter().map(count).max().unwrap_or(0);
    let unit = count(SYSINFO_UNIT).max(1);
    let shift = if most > u32::MAX as u64 && unit < 4096 { 12 - unit.ilog2().min(12) } else { 0 };
    let mut scaled = shared.to_vec();
    for index in SYSINFO_MEMORY {
        store(&mut scaled, SYSINFO.fields[index].shared, false, count(index) >> shift);
    }
    store(&mut scaled, SYSINFO.fields[SYSINFO_UNIT].shared, false, count(SYSINFO_UNIT) << shift);
    SYSINFO.narrow(&scaled)
}

/// `stat64`, from the shared `stat`. Its first inode field is the low half of the number.
pub const STAT64: Layout = Layout {
    guest: 96,
    shared: 144,
    fields: &[
        bytes(0, 0, 8),
        bytes(12, 8, 4),
        bytes(16, 24, 4),
        word(20, 16),
        bytes(24, 28, 4),
        bytes(28, 32, 4),
        bytes(32, 40, 8),
        bytes(44, 48, 8),
        word(52, 56),
        bytes(56, 64, 8),
        word(64, 72),
        word(68, 80),
        word(72, 88),
        word(76, 96),
        word(80, 104),
        word(84, 112),
        bytes(88, 8, 8),
    ],
};
/// The `stat` of the calls before `stat64`. Linux refuses an inode number or link count that doesn't fit, and a
/// size of 2 GiB or more (`OLD_STAT_SIZE`).
pub const OLD_STAT: Layout = Layout {
    guest: 64,
    shared: 144,
    fields: &[
        word(0, 0),
        exact(4, 8),
        field(Kind::Unsigned, (8, 2), (24, 4)),
        field(Kind::Exact, (10, 2), (16, 8)),
        field(Kind::Unsigned, (12, 2), (28, 4)),
        field(Kind::Unsigned, (14, 2), (32, 4)),
        word(16, 40),
        word(20, 48),
        word(24, 56),
        word(28, 64),
        word(32, 72),
        word(36, 80),
        word(40, 88),
        word(44, 96),
        word(48, 104),
        word(52, 112),
    ],
};
/// Which of `OLD_STAT`'s fields is the size.
const OLD_STAT_SIZE: usize = 7;

/// The program's old `stat`.
pub fn old_stat(shared: &[u8]) -> Result<Vec<u8>, Errno> {
    if load(shared, OLD_STAT.fields[OLD_STAT_SIZE].shared, false) > i32::MAX as u64 {
        return Err(EOVERFLOW);
    }
    OLD_STAT.narrow(shared)
}

/// `statfs` with 32-bit counts. Linux refuses block counts and sizes that don't fit; a count of files may be -1.
pub const OLD_STATFS: Layout = Layout {
    guest: 64,
    shared: 120,
    fields: &[
        word(0, 0),
        exact(4, 8),
        exact(8, 16),
        exact(12, 24),
        exact(16, 32),
        word(20, 40),
        word(24, 48),
        bytes(28, 56, 8),
        word(36, 64),
        exact(40, 72),
        word(44, 80),
    ],
};
pub const STATFS64: Layout = Layout {
    guest: 84,
    shared: 120,
    fields: &[
        word(0, 0),
        word(4, 8),
        bytes(8, 16, 8),
        bytes(16, 24, 8),
        bytes(24, 32, 8),
        bytes(32, 40, 8),
        bytes(40, 48, 8),
        bytes(48, 56, 8),
        word(56, 64),
        word(60, 72),
        word(64, 80),
    ],
};
/// What `rt_sigaction` takes: the handler, the flags, the restorer, then the 64-bit set.
pub const SIGACTION: Layout =
    Layout { guest: 20, shared: 32, fields: &[word(0, 0), word(4, 8), word(8, 16), bytes(12, 24, 8)] };
/// What `sigaction` takes: the handler, a 32-bit set (the first 32 signals of the whole set), the flags, then the
/// restorer.
pub const OLD_SIGACTION: Layout =
    Layout { guest: 16, shared: 32, fields: &[word(0, 0), bytes(4, 24, 4), word(8, 8), word(12, 16)] };
pub const STACK: Layout = Layout { guest: 12, shared: 24, fields: &[word(0, 0), bytes(4, 8, 4), word(8, 16)] };
/// A `siginfo` as the shared handlers fill it in: after the three common fields, the sender's process and user, then
/// a child's status (or the low half of a queued value) and its times.
pub const SIGINFO: Layout = Layout {
    guest: 128,
    shared: 128,
    fields: &[
        bytes(0, 0, 4),
        bytes(4, 4, 4),
        bytes(8, 8, 4),
        bytes(12, 16, 4),
        bytes(16, 20, 4),
        bytes(20, 24, 4),
        long(24, 32),
        long(28, 40),
    ],
};
pub const IOVEC: Layout = Layout { guest: 8, shared: 16, fields: &[word(0, 0), word(4, 8)] };
/// `flock` with 32-bit offsets. Linux refuses a lock that starts past them, and cuts its length short.
pub const FLOCK: Layout = Layout {
    guest: 16,
    shared: 32,
    fields: &[
        bytes(0, 0, 2),
        bytes(2, 2, 2),
        field(Kind::SignedExact, (4, 4), (8, 8)),
        long(8, 16),
        bytes(12, 24, 4),
    ],
};
pub const FLOCK64: Layout = Layout {
    guest: 24,
    shared: 32,
    fields: &[bytes(0, 0, 2), bytes(2, 2, 2), bytes(4, 8, 8), bytes(12, 16, 8), bytes(20, 24, 4)],
};
/// `msghdr`. What its pointers lead to is converted apart (`socket`).
pub const MSGHDR: Layout = Layout {
    guest: 28,
    shared: 56,
    fields: &[word(0, 0), bytes(4, 8, 4), word(8, 16), word(12, 24), word(16, 32), word(20, 40), bytes(24, 48, 4)],
};
/// `ifreq`: the name, then what the request is about. No request served here uses more of that than a program has.
pub const IFREQ: Layout = Layout { guest: 32, shared: 40, fields: &[bytes(0, 0, 16), bytes(16, 16, 16)] };
/// A `long` passed by reference: `sendfile`'s offset, and the time `time` stores.
pub const LONG: Layout = Layout { guest: 4, shared: 8, fields: &[long(0, 0)] };
/// The signal set of the calls before the real-time signals: the first 32 of the whole set.
pub const SIGSET32: Layout = Layout { guest: 4, shared: 8, fields: &[bytes(0, 0, 4)] };
/// `pselect6`'s last argument: where the mask is, and its size.
pub const SIGMASK: Layout = Layout { guest: 8, shared: 16, fields: &[word(0, 0), word(4, 8)] };

/// Control messages: for a program a 32-bit length, the level and the type before the data, each message starting
/// on a 4-byte boundary; a 64-bit length and 8-byte boundaries in the shared form.
pub const GUEST_CMSG: usize = 12;
pub const SHARED_CMSG: usize = 16;

/// The shared form of a program's control messages.
pub fn widen_control(guest: &[u8]) -> Result<Vec<u8>, Errno> {
    let mut shared = Vec::new();
    let mut at = 0;
    while at + GUEST_CMSG <= guest.len() {
        let length = load(guest, (at, 4), false) as usize;
        let end = at.checked_add(length).filter(|&end| length >= GUEST_CMSG && end <= guest.len()).ok_or(EINVAL)?;
        shared.extend_from_slice(&((length - GUEST_CMSG + SHARED_CMSG) as u64).to_le_bytes());
        shared.extend_from_slice(&guest[at + 4..end]);
        shared.resize(shared.len().next_multiple_of(8), 0);
        at = at.saturating_add(length.next_multiple_of(4));
    }
    Ok(shared)
}

/// The program's form of shared control messages in at most `room` bytes: the whole messages that fit, and whether
/// every one did.
pub fn narrow_control(shared: &[u8], room: usize) -> (Vec<u8>, bool) {
    let mut guest = Vec::new();
    let mut at = 0;
    while at + SHARED_CMSG <= shared.len() {
        let length = load(shared, (at, 8), false) as usize;
        let Some(end) = at.checked_add(length).filter(|&end| length >= SHARED_CMSG && end <= shared.len()) else {
            break;
        };
        let start = guest.len().next_multiple_of(4);
        let narrowed = length - SHARED_CMSG + GUEST_CMSG;
        if start + narrowed > room {
            return (guest, false);
        }
        guest.resize(start, 0);
        guest.extend_from_slice(&(narrowed as u32).to_le_bytes());
        guest.extend_from_slice(&shared[at + 8..end]);
        at = at.saturating_add(length.next_multiple_of(8));
    }
    (guest, true)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::string::String;

    /// What `i386-layout.c` states for one kind of program: each type's size, each field's offset and (unless only
    /// the offset is stated) width, and each call's number.
    #[derive(Default)]
    pub struct Stated {
        sizes: BTreeMap<String, usize>,
        fields: BTreeMap<(String, String), (usize, Option<usize>)>,
        pub numbers: BTreeMap<String, u64>,
    }
    impl Stated {
        /// Where `field` is stated to be in `name`.
        pub fn offset(&self, name: &str, field: &str) -> usize {
            self.fields.get(&(name.into(), field.into())).unwrap_or_else(|| panic!("{name}.{field} is not stated")).0
        }
    }
    pub struct Header {
        pub guest: Stated,
        pub shared: Stated,
        /// Calls passed on as they are: the program's number and the shared one.
        pub direct: Vec<(u64, u64)>,
    }

    fn arguments<const N: usize>(text: &str) -> [String; N] {
        let parts: Vec<String> =
            text.trim_end_matches([';', ')']).split(',').map(|part| part.trim().into()).collect();
        parts.try_into().unwrap_or_else(|_| panic!("{N} arguments in {text:?}"))
    }
    fn number(text: &str) -> u64 {
        text.parse().unwrap_or_else(|_| panic!("number {text:?}"))
    }
    fn state(stated: &mut Stated, check: &str) {
        if let Some(rest) = check.strip_prefix("SIZE(") {
            let [name, bytes] = arguments(rest);
            assert!(stated.sizes.insert(name, number(&bytes) as usize).is_none(), "{check}");
        } else if let Some(rest) = check.strip_prefix("AT(") {
            let [name, field, offset, bytes] = arguments(rest);
            let place = (number(&offset) as usize, Some(number(&bytes) as usize));
            assert!(stated.fields.insert((name, field), place).is_none(), "{check}");
        } else if let Some(rest) = check.strip_prefix("OFFSET(") {
            let [name, field, offset] = arguments(rest);
            assert!(stated.fields.insert((name, field), (number(&offset) as usize, None)).is_none(), "{check}");
        } else if let Some(rest) = check.strip_prefix("NUMBER(") {
            let [name, value] = arguments(rest);
            assert!(stated.numbers.insert(name, number(&value)).is_none(), "{check}");
        } else {
            assert!(check.starts_with("VALUE("), "{check}");
        }
    }

    impl Header {
        pub fn read() -> Self {
            let mut header = Header { guest: Stated::default(), shared: Stated::default(), direct: Vec::new() };
            for line in include_str!("../../../../../../linux/i386-layout.c").lines() {
                if let Some(check) = line.strip_prefix("GUEST(") {
                    state(&mut header.guest, check);
                } else if let Some(check) = line.strip_prefix("SHARED(") {
                    state(&mut header.shared, check);
                } else if let Some(check) = line.strip_prefix("BOTH(") {
                    state(&mut header.guest, check);
                    state(&mut header.shared, check);
                } else if let Some(call) = line.strip_prefix("CALL(") {
                    let [guest, guest_number, _, shared_number] = arguments(call);
                    header.direct.push((number(&guest_number), number(&shared_number)));
                    state(&mut header.guest, &alloc::format!("NUMBER({guest}, {guest_number})"));
                }
            }
            header
        }
    }

    /// Holds one side of a table to what is stated of `name`. A field written `~field` is the first bytes of that
    /// one, and narrower.
    fn check_side(
        stated: &Stated,
        name: &str,
        size: usize,
        places: impl Iterator<Item = (usize, usize)>,
        fields: impl Iterator<Item = &'static str>,
    ) {
        assert_eq!(stated.sizes.get(name), Some(&size), "sizeof({name})");
        for (place, field) in places.zip(fields) {
            let whole = field.trim_start_matches('~');
            let (offset, width) = *stated
                .fields
                .get(&(name.into(), whole.into()))
                .unwrap_or_else(|| panic!("{name}.{whole} is not stated"));
            assert_eq!(place.0, offset, "{name}.{whole}");
            match width {
                Some(width) if whole == field => assert_eq!(place.1, width, "{name}.{whole}"),
                Some(width) => assert!(place.1 < width, "{name}.{whole}"),
                None => {}
            }
        }
    }
    fn check(
        header: &Header,
        layout: &Layout,
        (guest, shared): (&str, &str),
        fields: &[(&'static str, &'static str)],
    ) {
        assert_eq!(layout.fields.len(), fields.len(), "{guest}");
        check_side(
            &header.guest,
            guest,
            layout.guest,
            layout.fields.iter().map(|field| field.guest),
            fields.iter().map(|names| names.0),
        );
        check_side(
            &header.shared,
            shared,
            layout.shared,
            layout.fields.iter().map(|field| field.shared),
            fields.iter().map(|names| names.1),
        );
    }
    fn same(names: &[&'static str]) -> Vec<(&'static str, &'static str)> {
        names.iter().map(|&name| (name, name)).collect()
    }

    #[test]
    fn time_tables_match_the_headers() {
        let header = Header::read();
        check(
            &header,
            &OLD_TIME,
            ("struct __kernel_old_timespec", "struct __kernel_timespec"),
            &same(&["tv_sec", "tv_nsec"]),
        );
        check(
            &header,
            &OLD_TIME,
            ("struct __kernel_old_timeval", "struct __kernel_old_timeval"),
            &same(&["tv_sec", "tv_usec"]),
        );
        let spec = ["it_interval.tv_sec", "it_interval.tv_nsec", "it_value.tv_sec", "it_value.tv_nsec"];
        check(&header, &OLD_TIMES, ("struct itimerspec", "struct __kernel_itimerspec"), &same(&spec));
        check(
            &header,
            &OLD_TIMES,
            ("struct __kernel_old_itimerval", "struct __kernel_old_itimerval"),
            &same(&["it_interval.tv_sec", "it_interval.tv_usec", "it_value.tv_sec", "it_value.tv_usec"]),
        );
        check(
            &header,
            &TIME64,
            ("struct __kernel_timespec", "struct __kernel_timespec"),
            &[("tv_sec", "tv_sec"), ("~tv_nsec", "tv_nsec")],
        );
        check(
            &header,
            &TIMES64,
            ("struct __kernel_itimerspec", "struct __kernel_itimerspec"),
            &[
                (spec[0], spec[0]),
                ("~it_interval.tv_nsec", spec[1]),
                (spec[2], spec[2]),
                ("~it_value.tv_nsec", spec[3]),
            ],
        );
        check(
            &header,
            &UTIMBUF,
            ("struct utimbuf", "struct __kernel_old_itimerval"),
            &[("actime", "it_interval.tv_sec"), ("modtime", "it_value.tv_sec")],
        );
        check(
            &header,
            &TMS,
            ("struct tms", "struct tms"),
            &same(&["tms_utime", "tms_stime", "tms_cutime", "tms_cstime"]),
        );
    }

    #[test]
    fn process_tables_match_the_headers() {
        let header = Header::read();
        check(
            &header,
            &RUSAGE,
            ("struct rusage", "struct rusage"),
            &same(&[
                "ru_utime.tv_sec",
                "ru_utime.tv_usec",
                "ru_stime.tv_sec",
                "ru_stime.tv_usec",
                "ru_maxrss",
                "ru_ixrss",
                "ru_idrss",
                "ru_isrss",
                "ru_minflt",
                "ru_majflt",
                "ru_nswap",
                "ru_inblock",
                "ru_oublock",
                "ru_msgsnd",
                "ru_msgrcv",
                "ru_nsignals",
                "ru_nvcsw",
                "ru_nivcsw",
            ]),
        );
        check(&header, &RLIMIT, ("struct rlimit", "struct rlimit"), &same(&["rlim_cur", "rlim_max"]));
        check(
            &header,
            &SYSINFO,
            ("struct sysinfo", "struct sysinfo"),
            &same(&[
                "uptime",
                "loads[0]",
                "loads[1]",
                "loads[2]",
                "totalram",
                "freeram",
                "sharedram",
                "bufferram",
                "totalswap",
                "freeswap",
                "procs",
                "totalhigh",
                "freehigh",
                "mem_unit",
            ]),
        );
        check(
            &header,
            &SIGACTION,
            ("struct k_sigaction", "struct k_sigaction"),
            &same(&["handler", "flags", "restorer", "mask"]),
        );
        check(
            &header,
            &SIGACTION,
            ("struct k_sigaction", "struct sigaction"),
            &[
                ("handler", "sa_handler"),
                ("flags", "sa_flags"),
                ("restorer", "sa_restorer"),
                ("mask", "sa_mask"),
            ],
        );
        check(
            &header,
            &OLD_SIGACTION,
            ("struct sigaction", "struct sigaction"),
            &[
                ("sa_handler", "sa_handler"),
                ("sa_mask", "~sa_mask"),
                ("sa_flags", "sa_flags"),
                ("sa_restorer", "sa_restorer"),
            ],
        );
        check(&header, &STACK, ("stack_t", "stack_t"), &same(&["ss_sp", "ss_flags", "ss_size"]));
        check(
            &header,
            &SIGINFO,
            ("siginfo_t", "siginfo_t"),
            &same(&["si_signo", "si_errno", "si_code", "si_pid", "si_uid", "si_status", "si_utime", "si_stime"]),
        );
    }

    #[test]
    fn file_tables_match_the_headers() {
        let header = Header::read();
        let times = ["st_atime", "st_atime_nsec", "st_mtime", "st_mtime_nsec", "st_ctime", "st_ctime_nsec"];
        let mut stat64 = alloc::vec![
            ("st_dev", "st_dev"),
            ("__st_ino", "~st_ino"),
            ("st_mode", "st_mode"),
            ("st_nlink", "st_nlink"),
            ("st_uid", "st_uid"),
            ("st_gid", "st_gid"),
            ("st_rdev", "st_rdev"),
            ("st_size", "st_size"),
            ("st_blksize", "st_blksize"),
            ("st_blocks", "st_blocks"),
        ];
        stat64.extend(same(&times));
        stat64.push(("st_ino", "st_ino"));
        check(&header, &STAT64, ("struct stat64", "struct stat"), &stat64);
        let mut old = same(&[
            "st_dev",
            "st_ino",
            "st_mode",
            "st_nlink",
            "st_uid",
            "st_gid",
            "st_rdev",
            "st_size",
            "st_blksize",
            "st_blocks",
        ]);
        old.extend(same(&times));
        check(&header, &OLD_STAT, ("struct stat", "struct stat"), &old);
        assert_eq!(old[OLD_STAT_SIZE].0, "st_size");
        let statfs = same(&[
            "f_type",
            "f_bsize",
            "f_blocks",
            "f_bfree",
            "f_bavail",
            "f_files",
            "f_ffree",
            "f_fsid",
            "f_namelen",
            "f_frsize",
            "f_flags",
        ]);
        check(&header, &OLD_STATFS, ("struct statfs", "struct statfs"), &statfs);
        check(&header, &STATFS64, ("struct statfs64", "struct statfs"), &statfs);
        let flock = same(&["l_type", "l_whence", "l_start", "l_len", "l_pid"]);
        check(&header, &FLOCK, ("struct flock", "struct flock"), &flock);
        check(&header, &FLOCK64, ("struct flock64", "struct flock"), &flock);
        check(&header, &IOVEC, ("struct iovec", "struct iovec"), &same(&["iov_base", "iov_len"]));
    }

    #[test]
    fn socket_tables_match_the_headers() {
        let header = Header::read();
        check(
            &header,
            &MSGHDR,
            ("struct msghdr", "struct msghdr"),
            &same(&[
                "msg_name",
                "msg_namelen",
                "msg_iov",
                "msg_iovlen",
                "msg_control",
                "msg_controllen",
                "msg_flags",
            ]),
        );
        check(
            &header,
            &IFREQ,
            ("struct ifreq", "struct ifreq"),
            &[("ifr_name", "ifr_name"), ("ifr_ifru", "~ifr_ifru")],
        );
        assert_eq!(header.guest.sizes["struct cmsghdr"], GUEST_CMSG);
        assert_eq!(header.shared.sizes["struct cmsghdr"], SHARED_CMSG);
        assert_eq!(header.guest.sizes["struct mmsghdr"], MSGHDR.guest + 4);
        assert_eq!(header.shared.sizes["struct mmsghdr"], MSGHDR.shared + 8);
    }

    #[test]
    fn longs_widen_with_their_sign_and_narrow_to_what_fits() {
        let guest = [(-5i32).to_le_bytes(), 999_999_999i32.to_le_bytes()].concat();
        let shared = OLD_TIME.widen(&guest);
        assert_eq!(shared, [(-5i64).to_le_bytes(), 999_999_999i64.to_le_bytes()].concat());
        assert_eq!(OLD_TIME.narrow(&shared).unwrap(), guest);
        let late = [(1i64 << 40).to_le_bytes(), 7i64.to_le_bytes()].concat();
        assert_eq!(OLD_TIME.narrow(&late).unwrap(), [i32::MAX.to_le_bytes(), 7i32.to_le_bytes()].concat());
        // RLIM_INFINITY is all ones in both.
        let unlimited = [u64::MAX.to_le_bytes(), (8u64 << 20).to_le_bytes()].concat();
        assert_eq!(RLIMIT.narrow(&unlimited).unwrap(), [u32::MAX.to_le_bytes(), (8u32 << 20).to_le_bytes()].concat());
        assert_eq!(RLIMIT.widen(&[0xff; 8]), [u64::from(u32::MAX).to_le_bytes(); 2].concat());
    }

    #[test]
    fn a_64_bit_time_takes_only_the_low_half_of_the_nanoseconds() {
        let mut guest = [0xa5u8; 16];
        guest[..8].copy_from_slice(&(1i64 << 33).to_le_bytes());
        guest[8..12].copy_from_slice(&0x3fff_ffffu32.to_le_bytes());
        assert_eq!(TIME64.widen(&guest), [(1i64 << 33).to_le_bytes(), 0x3fff_ffffi64.to_le_bytes()].concat());
        guest[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        assert_eq!(TIME64.widen(&guest)[8..], (-1i64).to_le_bytes());
    }

    #[test]
    fn stat_keeps_every_field_and_the_old_one_refuses_what_does_not_fit() {
        let mut shared = [0u8; 144];
        let abi = super::super::super::abi::Abi::X86_64;
        let value = super::super::super::abi::Stat {
            device: 0x1122_3344_5566_7788,
            inode: 0x8877_6655_4433_2211,
            links: 7,
            mode: 0o100640,
            uid: 1001,
            gid: 1002,
            rdev: 0x1234_5678_9abc,
            size: 0x11_2233_4455,
            block_size: 4096,
            blocks: 17,
            times: [1_000_000_123, 2_000_000_456, 3_000_000_789],
        };
        abi.stat(&value, &mut shared);
        let guest = STAT64.narrow(&shared).unwrap();
        let word = |at: usize| u32::from_le_bytes(guest[at..at + 4].try_into().unwrap());
        let wide = |at: usize| u64::from_le_bytes(guest[at..at + 8].try_into().unwrap());
        assert_eq!((wide(0), word(12), wide(88)), (value.device, value.inode as u32, value.inode));
        assert_eq!((word(16), word(20), word(24), word(28)), (0o100640, 7, 1001, 1002));
        assert_eq!((wide(32), wide(44), word(52), wide(56)), (value.rdev, value.size, 4096, 17));
        assert_eq!((word(64), word(68), word(72), word(76), word(80), word(84)), (1, 123, 2, 456, 3, 789));
        assert_eq!((&guest[8..12], &guest[40..44]), (&[0u8; 4][..], &[0u8; 4][..]));
        // The inode number and the size are too large for the old form.
        assert_eq!(old_stat(&shared), Err(EOVERFLOW));
        abi.stat(&super::super::super::abi::Stat { inode: 5, ..value }, &mut shared);
        assert_eq!(old_stat(&shared), Err(EOVERFLOW));
        let small = super::super::super::abi::Stat { inode: 5, size: 0x7fff_ffff, device: 9, rdev: 3, ..value };
        abi.stat(&small, &mut shared);
        let guest = old_stat(&shared).unwrap();
        let word = |at: usize| u32::from_le_bytes(guest[at..at + 4].try_into().unwrap());
        let half = |at: usize| u16::from_le_bytes(guest[at..at + 2].try_into().unwrap());
        assert_eq!((word(0), word(4), half(8), half(10), half(12), half(14)), (9, 5, 0o100640, 7, 1001, 1002));
        assert_eq!((word(16), word(20), word(24), word(28), word(32), word(36)), (3, 0x7fff_ffff, 4096, 17, 1, 123));
        abi.stat(&super::super::super::abi::Stat { links: 70_000, ..small }, &mut shared);
        assert_eq!(old_stat(&shared), Err(EOVERFLOW));
    }

    #[test]
    fn statfs_keeps_an_unknown_file_count_and_refuses_blocks_that_do_not_fit() {
        let shared = super::super::super::abi::statfs(0xef53, 4096, [100, 50, u64::MAX, 10], 0x1234_5678);
        let guest = OLD_STATFS.narrow(&shared).unwrap();
        let word = |at: usize| u32::from_le_bytes(guest[at..at + 4].try_into().unwrap());
        assert_eq!((word(0), word(4), word(8), word(12), word(16)), (0xef53, 4096, 100, 50, 50));
        assert_eq!((word(20), word(24), word(28), word(36), word(40)), (u32::MAX, 10, 0x1234_5678, 255, 4096));
        let large = super::super::super::abi::statfs(0xef53, 4096, [1 << 32, 50, 20, 10], 0);
        assert_eq!(OLD_STATFS.narrow(&large), Err(EOVERFLOW));
        let guest = STATFS64.narrow(&large).unwrap();
        assert_eq!(u64::from_le_bytes(guest[8..16].try_into().unwrap()), 1 << 32);
        assert_eq!(u32::from_le_bytes(guest[56..60].try_into().unwrap()), 255);
    }

    #[test]
    fn sysinfo_counts_large_memory_in_a_larger_unit() {
        let mut shared = [0u8; 112];
        shared[..8].copy_from_slice(&77u64.to_le_bytes());
        shared[32..40].copy_from_slice(&(240u64 << 20).to_le_bytes());
        shared[40..48].copy_from_slice(&(100u64 << 20).to_le_bytes());
        shared[80..82].copy_from_slice(&12u16.to_le_bytes());
        shared[104..108].copy_from_slice(&1u32.to_le_bytes());
        let guest = sysinfo(&shared).unwrap();
        let word = |at: usize| u32::from_le_bytes(guest[at..at + 4].try_into().unwrap());
        assert_eq!((word(0), word(16), word(20), guest[40], word(52)), (77, 240 << 20, 100 << 20, 12, 1));
        shared[32..40].copy_from_slice(&(6u64 << 30).to_le_bytes());
        let guest = sysinfo(&shared).unwrap();
        let word = |at: usize| u32::from_le_bytes(guest[at..at + 4].try_into().unwrap());
        assert_eq!((word(16), word(20), word(52)), (6 << 18, 100 << 8, 4096));
    }

    #[test]
    fn control_messages_change_header_and_alignment_both_ways() {
        // SCM_RIGHTS with one descriptor, then SCM_CREDENTIALS.
        let mut guest = Vec::new();
        for (level, kind, data) in [(1u32, 1u32, &[7u8, 0, 0, 0, 9][..]), (1, 2, &[1; 12][..])] {
            guest.resize(guest.len().next_multiple_of(4), 0);
            guest.extend_from_slice(&(12 + data.len() as u32).to_le_bytes());
            guest.extend_from_slice(&level.to_le_bytes());
            guest.extend_from_slice(&kind.to_le_bytes());
            guest.extend_from_slice(data);
        }
        let shared = widen_control(&guest).unwrap();
        assert_eq!(shared.len(), 24 + 32);
        assert_eq!(&shared[..16], [21u64.to_le_bytes(), [1, 0, 0, 0, 1, 0, 0, 0]].concat());
        assert_eq!(&shared[16..24], [7, 0, 0, 0, 9, 0, 0, 0]);
        assert_eq!(&shared[24..40], [28u64.to_le_bytes(), [1, 0, 0, 0, 2, 0, 0, 0]].concat());
        assert_eq!(narrow_control(&shared, guest.len()), (guest.clone(), true));
        // Only the first fits a smaller buffer.
        assert_eq!(narrow_control(&shared, 20), (guest[..17].to_vec(), false));
        assert_eq!(narrow_control(&shared, 11), (Vec::new(), false));
        // A length that runs past the buffer or is shorter than a header is refused.
        assert_eq!(widen_control(&[40, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]), Err(EINVAL));
        assert_eq!(widen_control(&[8, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]), Err(EINVAL));
        assert_eq!(widen_control(&[0; 8]), Ok(Vec::new()));
    }
}
