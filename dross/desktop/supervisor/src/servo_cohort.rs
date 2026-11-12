//! Private offscreen acceptance carrier. The general app launcher is unchanged.
use alloc::string::String;
use crate::{Seed, Exit, SESSION_CONTROL, checked_channel};
use dross_rt::{Error, bootstrap::Bootstrap, owned::{OwnedHandle, Memory}, protocol::gpu, abi::{rights,vm}};

/// Receive only a child image, private control, factory connection and TLS asset.
/// CONNECT produces one renderer endpoint. The factory is closed before the
/// common supervisor installs the stopped-fault route and launches the child.
pub fn supervise(boot: Bootstrap) -> Result<Exit, Error> {
    let mut seed = Seed::new(boot)?;
    if seed.handles.len() != 4 || seed.handles.iter().any(|(name,_)|
        !matches!(name.as_str(), "child" | "factory" | SESSION_CONTROL | "asset/tls-roots")) {
        return Err(Error::AccessDenied);
    }
    for (index,(name,value)) in seed.values.iter().enumerate() {
        if !matches!(name.as_str(), "program" | "child-name" | "run-ms" | "arg" |
            "boot-epoch" | "asset-bytes/tls-roots" | "asset-sha256/tls-roots") ||
            value.chars().any(char::is_control) ||
            seed.values[..index].iter().any(|(other,_)| other==name) {
            return Err(Error::InvalidArgs);
        }
    }
    if seed.value("child-name")? != Some("oscar-browser-native") ||
       seed.value("arg")? != Some("--hardware") ||
       seed.value("run-ms")?.and_then(|v|v.parse::<u64>().ok()).is_none_or(|v|v==0 || v>45000) ||
       seed.value("boot-epoch")?.and_then(|v|v.parse::<u64>().ok()).is_none_or(|v|v==0) ||
       seed.value("asset-bytes/tls-roots")?.and_then(|v|v.parse::<u64>().ok()).is_none_or(|v|v==0 || v>1<<20) ||
       seed.value("asset-sha256/tls-roots")?.is_none_or(|v|v.len()!=64 || !v.bytes().all(|c|c.is_ascii_hexdigit())) {
        return Err(Error::InvalidArgs);
    }
    // Prove all role types before issuing CONNECT. No app or owner hardware
    // resource is ever inherited. Reject extra names instead of dropping them.
    let image = seed.take("child")?.try_into_memory().map_err(|e|e.error)?;
    let control = checked_channel(seed.take(SESSION_CONTROL)?)?;
    let asset = seed.take("asset/tls-roots")?.try_into_memory().map_err(|e|e.error)?;
    // Init's readonly module grant need not permit duplication. Make an owned
    // bounded immutable snapshot, then remove every writable parent alias.
    let length=seed.value("asset-bytes/tls-roots")?.unwrap().parse::<u64>().map_err(|_|Error::InvalidArgs)?;
    let span=length.checked_add(4095).ok_or(Error::OutOfRange)? & !4095;
    if asset.size()? < span {return Err(Error::OutOfRange);}
    let copy=Memory::create(span,0)?;
    let source=asset.map(0,span,vm::READ)?;
    let destination=copy.map(0,span,vm::READ|vm::WRITE)?;
    for offset in 0..length as usize {
        unsafe { core::ptr::write((destination.address() as *mut u8).add(offset),
            core::ptr::read_volatile((source.address() as *const u8).add(offset))); }
    }
    drop(source);drop(destination);drop(asset);
    let asset=copy.as_handle().try_duplicate(rights::READ|rights::MAP|rights::TRANSFER)?;
    drop(copy);
    let factory = checked_channel(seed.take("factory")?)?;
    let raw = gpu::connect(factory.as_handle().as_raw())?;
    // CONNECT transfers a fresh owned slot; a non-Channel answer fails closed.
    let original_renderer = checked_channel(unsafe { OwnedHandle::from_raw(raw) })?;
    let renderer = original_renderer.as_handle().try_duplicate(
        rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER)?;
    drop(original_renderer);
    drop(factory);
    let boot = Bootstrap {
        handles: alloc::vec![
            (String::from("child"), image.into_untyped().into_raw()),
            (String::from(SESSION_CONTROL), control.into_untyped().into_raw()),
            (String::from("gpu"), renderer.into_raw()),
            (String::from("asset/tls-roots"), asset.into_raw()),
        ],
        values: seed.values,
    };
    crate::supervise(boot)
}
