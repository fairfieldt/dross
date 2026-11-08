//! Immutable native boot modules from the firmware's /chosen initrd range.
use crate::{
    ipc::{ChannelEnd, Message},
    mem,
    memory::Memory,
    object::{Entry, Object},
    process,
    resource::{Kind, Resource},
};
use alloc::{string::String, sync::Arc, vec::Vec};

/// Returns false when the firmware supplied no module bundle.
pub fn start(fdt: &fdt::Fdt<'_>) -> bool {
    let Some(chosen) = fdt.find_node("/chosen") else {
        return false;
    };
    let (Some(start), Some(end)) = (
        chosen
            .property("linux,initrd-start")
            .and_then(|p| p.as_usize()),
        chosen
            .property("linux,initrd-end")
            .and_then(|p| p.as_usize()),
    ) else {
        return false;
    };
    assert!(
        end >= start && end - start >= 4096,
        "invalid boot bundle range"
    );
    // The firmware range was excluded from allocation before paging was enabled.
    let bytes =
        unsafe { core::slice::from_raw_parts(mem::virt(start as u64) as *const u8, end - start) };
    assert_eq!(&bytes[..8], b"DROSSRV1", "invalid boot bundle");
    let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let count = usize::try_from(word(8)).expect("module count");
    assert!(
        count <= 48 && 16 + count * 80 <= 4096,
        "too many boot modules"
    );
    let mut modules = Vec::new();
    for i in 0..count {
        let at = 16 + i * 80;
        let raw_name = &bytes[at..at + 64];
        let name =
            core::str::from_utf8(&raw_name[..raw_name.iter().position(|&b| b == 0).unwrap_or(64)])
                .expect("module name");
        assert!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)),
            "invalid module name"
        );
        assert!(
            !modules.iter().any(|(n, _, _)| *n == name),
            "duplicate module name"
        );
        let offset = usize::try_from(word(at + 64)).expect("module offset");
        let size = usize::try_from(word(at + 72)).expect("module size");
        assert!(
            offset >= 4096
                && offset.is_multiple_of(4096)
                && size != 0
                && size
                    .checked_next_multiple_of(4096)
                    .and_then(|rounded| offset.checked_add(rounded))
                    .is_some_and(|e| e <= bytes.len()),
            "invalid module range"
        );
        modules.push((name, offset, size));
    }
    let (_, init_offset, init_size) = *modules
        .iter()
        .find(|m| m.0 == "init")
        .expect("missing init module");
    let seed = modules
        .iter()
        .find(|m| m.0 == "entropy.seed")
        .map(|&(_, offset, size)| {
            assert!(size >= 32, "short entropy seed");
            Memory::module(start as u64 + offset as u64, size as u64)
        });
    // The generic initializer keeps an earlier private firmware seed. Without
    // firmware entropy or a fresh module seed it must fail closed.
    crate::random::initialize(seed);
    let bundled_epoch = || modules
        .iter()
        .find(|m| m.0 == "boot-epoch")
        .map(|(_, off, len)| {
            core::str::from_utf8(&bytes[*off..*off + *len])
                .expect("boot epoch")
                .trim()
                .parse::<u64>()
                .expect("boot epoch")
        })
        .unwrap_or(0);
    // A reusable bundle records packaging time, not this boot's UTC. A loader
    // can supply a fresh big-endian u64 immediately before the RAM handoff.
    let (epoch, clock_source) = match chosen.property("dross,boot-epoch") {
        Some(property) => {
            let value = u64::from_be_bytes(property.value.try_into().expect("boot UTC must be u64"));
            assert!(value > 0 && value <= u64::MAX / 1_000_000_000, "invalid boot UTC");
            (value, "loader")
        }
        None => (bundled_epoch(), "bundle"),
    };
    crate::time::set_boot_epoch(epoch);
    crate::println!("boot: UTC epoch {epoch} from {clock_source}");
    let mut text = String::new();
    let mut handles = Vec::new();
    for &(name, offset, size) in modules
        .iter()
        .filter(|m| !matches!(m.0, "init" | "entropy.seed" | "boot-epoch"))
    {
        text.push_str(&alloc::format!("@module/{name}\n"));
        handles.push(Entry::new(Object::Memory(Arc::new(Memory::module(
            start as u64 + offset as u64,
            size as u64,
        )))));
    }
    text.push_str(&alloc::format!("@resource/system\nboot-epoch {epoch}\n"));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource::root(
        Kind::System,
        1,
    )))));
    crate::board::boot_resources(fdt, &mut text, &mut handles);
    let (mine, theirs) = ChannelEnd::pair();
    mine.write(Message::new(text.into_bytes(), handles))
        .unwrap_or_else(|_| panic!("module bootstrap"));
    let image = Memory::module(start as u64 + init_offset as u64, init_size as u64);
    process::spawn("init", &image, 0, Some(Entry::new(Object::Channel(theirs))))
        .expect("start init");
    true
}
