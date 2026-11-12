//! Read explicitly delegated Memory assets without a filesystem root.
//! Grants carry READ|MAP authority; mappings never request WRITE or EXECUTE.
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};

#[derive(Debug)]
pub enum AssetError {
    MissingLength(String),
    MissingDigest(String),
    InvalidLength,
    Capability(Error),
}

struct Mapping {
    handle: Handle,
    mapped: Option<(u64, u64)>,
}

impl Drop for Mapping {
    fn drop(&mut self) {
        if let Some((address, length)) = self.mapped {
            let _ = sys::vm_unmap(address, length);
        }
        let _ = sys::close(self.handle);
    }
}

fn snapshot(mut mapping: Mapping, length: u64) -> Result<Vec<u8>, AssetError> {
    let capacity = sys::mem_size(mapping.handle).map_err(AssetError::Capability)?;
    let len = usize::try_from(length).map_err(|_| AssetError::InvalidLength)?;
    if length == 0 || length > capacity {
        return Err(AssetError::InvalidLength);
    }
    let span = length.checked_add(4095).ok_or(AssetError::InvalidLength)? & !4095;
    if span > capacity {
        return Err(AssetError::InvalidLength);
    }
    let address = sys::vm_map(mapping.handle, 0, span, 0, dross_rt::abi::vm::READ)
        .map_err(AssetError::Capability)?;
    mapping.mapped = Some((address, span));
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| AssetError::Capability(Error::NoMemory))?;
    // A READ mapping may still have writable aliases in another process. Do
    // not create a Rust reference to that backing. Copy raw bytes into our own
    // allocation; the consumer checks the completed snapshot's digest.
    for offset in 0..len {
        // SAFETY: the live mapping covers span >= len bytes. u8 has no invalid
        // bit pattern; volatile access permits externally changing backing.
        bytes.push(unsafe { std::ptr::read_volatile((address as *const u8).add(offset)) });
    }
    Ok(bytes)
}

pub struct MemoryAsset {
    pub name: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

pub fn take_next(boot: &mut Bootstrap) -> Result<Option<MemoryAsset>, AssetError> {
    let Some(index) = boot
        .handles
        .iter()
        .position(|(name, _)| name.starts_with("font/"))
    else {
        return Ok(None);
    };
    let name = boot.handles[index]
        .0
        .strip_prefix("font/")
        .unwrap()
        .to_owned();
    take_named(
        boot,
        &format!("font/{name}"),
        &format!("font-bytes/{name}"),
        &format!("font-sha256/{name}"),
    )
    .map(|asset| {
        asset.map(|mut asset| {
            asset.name = name;
            asset
        })
    })
}

pub fn take_named(
    boot: &mut Bootstrap,
    capability: &str,
    length_key: &str,
    digest_key: &str,
) -> Result<Option<MemoryAsset>, AssetError> {
    let Some(index) = boot.handles.iter().position(|(name, _)| name == capability) else {
        return Ok(None);
    };
    let (name, handle) = boot.handles.swap_remove(index);
    let guard = Mapping {
        handle,
        mapped: None,
    };
    let length = boot
        .value_u64(length_key)
        .ok_or_else(|| AssetError::MissingLength(name.clone()))?;
    let sha256 = boot
        .value(digest_key)
        .ok_or_else(|| AssetError::MissingDigest(name.clone()))?
        .to_owned();
    let bytes = snapshot(guard, length)?;
    Ok(Some(MemoryAsset {
        name,
        sha256,
        bytes,
    }))
}
