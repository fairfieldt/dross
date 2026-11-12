//! Expand the kernel's bounded platform collection before init.conf
//! routing. Individual device grants and their rights are transferred intact.
use alloc::{string::String, vec::Vec};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, OwnedHandle},
};
const COLLECTIONS: [&str; 2] = ["hardware/apple-platform", "hardware/qcom-platform"];
const MAX_LOCAL_HANDLES: usize = 128;

fn name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'-' | b'_' | b'.'))
}
fn description(parent: &Bootstrap, bytes: &[u8], count: usize) -> Result<Bootstrap, Error> {
    let text = core::str::from_utf8(bytes).map_err(|_| Error::InvalidArgs)?;
    if count > dross_rt::abi::MSG_HANDLES
        || parent
            .handles
            .len()
            .checked_add(count)
            .is_none_or(|n| n > MAX_LOCAL_HANDLES)
    {
        return Err(Error::OutOfRange);
    }
    let mut handles: Vec<String> = Vec::new();
    let mut values: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        if let Some(key) = line.strip_prefix('@') {
            if !name(key)
                || COLLECTIONS.contains(&key)
                || !(key == "display"
                    || key.starts_with("resource/")
                    || key.starts_with("hardware/"))
                || parent.handles.iter().any(|(n, _)| n == key)
                || handles.iter().any(|n| n == key)
            {
                return Err(Error::InvalidArgs);
            }
            handles.push(String::from(key));
        } else {
            let (key, value) = line.split_once(' ').ok_or(Error::InvalidArgs)?;
            if !name(key)
                || value.is_empty()
                || value.len() > 4096
                || !value.bytes().all(|c| c.is_ascii_graphic() || c == b' ')
                || parent.values.iter().any(|(n, _)| n == key)
                || values.iter().any(|n| n == key)
            {
                return Err(Error::InvalidArgs);
            }
            values.push(String::from(key));
        }
    }
    if handles.len() != count {
        return Err(Error::InvalidArgs);
    }
    let parsed = Bootstrap::parse(bytes, &alloc::vec![Handle(0); count]);
    if !matches!((parsed.value("apple-platform-version"), parsed.value("qcom-platform-version")),
        (Some("1"), None) | (None, Some("1"))) {
        return Err(Error::NotSupported);
    }
    Ok(parsed)
}

pub fn expand(parent: &mut Bootstrap) -> Result<(), Error> {
    let mut collections = parent
        .handles
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| COLLECTIONS.contains(&name.as_str()));
    let Some((index, _)) = collections.next() else {
        return Ok(());
    };
    if collections.next().is_some() {
        return Err(Error::InvalidArgs);
    }
    let (_, raw) = parent.handles.remove(index);
    // SAFETY: init owns the uniquely transferred bootstrap slot and removes its
    // raw alias before wrapping. Message owns every child on validation failure.
    let collection: OwnedHandle = unsafe { OwnedHandle::from_raw(raw) };
    let mut message = owned::receive(
        collection.as_handle(),
        Deadline::from_now(Duration::from_secs(2)),
    )?;
    let parsed = description(parent, message.bytes(), message.handle_count())?;
    parent
        .handles
        .try_reserve(parsed.handles.len())
        .map_err(|_| Error::NoMemory)?;
    parent
        .values
        .try_reserve(parsed.values.len())
        .map_err(|_| Error::NoMemory)?;
    // All shape/collision checks and fallible reservations precede transfers.
    for (index, (name, _)) in parsed.handles.into_iter().enumerate() {
        let handle = message.take_handle(index).ok_or(Error::InvalidArgs)?;
        parent.handles.push((name, handle.into_raw()));
    }
    parent.values.extend(parsed.values);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parent(count: usize) -> Bootstrap {
        Bootstrap {
            handles: (0..count)
                .map(|i| (alloc::format!("module/{i}"), Handle(i as u32 + 1)))
                .collect(),
            values: Vec::new(),
        }
    }
    #[test]
    fn platform_collection_can_expand_past_one_message_without_widening_transport() {
        let mut text = String::from("apple-platform-version 1\n");
        for i in 0..30 {
            text.push_str(&alloc::format!("@resource/test-{i}\n"));
        }
        assert_eq!(
            description(&parent(47), text.as_bytes(), 30)
                .unwrap()
                .handles
                .len(),
            30
        );
        assert!(description(&parent(100), text.as_bytes(), 30).is_err());
        assert!(description(&parent(0), text.as_bytes(), 65).is_err());
    }
    #[test]
    fn qualcomm_collection_is_bounded_and_cannot_mix_versions() {
        assert!(description(&parent(0), b"qcom-platform-version 1\n@resource/qcom-rsc\n@hardware/qcom-cmd-db\n", 2).is_ok());
        for text in ["qcom-platform-version 2\n", "qcom-platform-version 1\n@hardware/qcom-platform\n",
            "qcom-platform-version 1\napple-platform-version 1\n"] {
            assert!(description(&parent(0), text.as_bytes(), usize::from(text.contains('@'))).is_err());
        }
    }
    #[test]
    fn fixed_rmtfs_bootstrap_metadata_routes_one_transferable_grant(){
        let parsed=description(&parent(0),b"qcom-platform-version 1\n@resource/qcom-rmtfs-publisher\nqcom-rmtfs-publisher-schema 1\nqcom-rmtfs-snapshot-bytes 6422528\n",1).unwrap();
        assert_eq!(parsed.handles[0].0,"resource/qcom-rmtfs-publisher");
        assert_eq!(parsed.value_u64("qcom-rmtfs-publisher-schema"),Some(1));
    }
    #[test]
    fn collisions_extra_handles_recursion_and_unknown_versions_fail_before_transfer() {
        let mut p = parent(1);
        p.handles.push((String::from("display"), Handle(2)));
        for (text, count) in [
            ("apple-platform-version 1\n@display\n", 1),
            ("apple-platform-version 1\n@hardware/apple-platform\n", 1),
            ("apple-platform-version 1\n@module/0\n", 1),
            ("apple-platform-version 1\n@resource/a\n@resource/a\n", 2),
            ("apple-platform-version 1\n@resource/a\n", 2),
            ("apple-platform-version 2\n", 0),
            ("apple-platform-version 1\na 1\na 2\n", 0),
        ] {
            assert!(description(&p, text.as_bytes(), count).is_err(), "{text}");
        }
        assert!(description(&parent(0), b"apple-platform-version 1\n\xff", 0).is_err());
    }
}
