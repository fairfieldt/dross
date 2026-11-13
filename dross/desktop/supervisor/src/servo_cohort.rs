//! Private bounded Servo carriers. The general app launcher is unchanged.
use alloc::string::String;
use crate::{Seed, Exit, SESSION_CONTROL, checked_channel};
use dross_rt::{Error, bootstrap::Bootstrap, owned::{OwnedHandle, Memory}, protocol::gpu, abi::{rights,vm}};

/// Receive only a child image, private control, factory connection and TLS asset.
/// CONNECT produces one renderer endpoint. The factory is closed before the
/// common supervisor installs the stopped-fault route and launches the child.
pub fn supervise(boot: Bootstrap) -> Result<Exit, Error> { run(boot, false) }

/// The local window cohort adds only the ordinary window protocol and two
/// explicit bounded font snapshots. It receives no file or network service.
pub fn supervise_window(boot: Bootstrap) -> Result<Exit, Error> { run(boot, true) }

fn run(boot: Bootstrap, window: bool) -> Result<Exit, Error> {
    let mut seed = Seed::new(boot)?;
    let assets: &[(&str, &str, &str)] = if window {
        &[("asset/tls-roots", "asset-bytes/tls-roots", "asset-sha256/tls-roots"),
          ("font/noto-sans", "font-bytes/noto-sans", "font-sha256/noto-sans"),
          ("font/noto-sans-bold", "font-bytes/noto-sans-bold", "font-sha256/noto-sans-bold")]
    } else {
        &[("asset/tls-roots", "asset-bytes/tls-roots", "asset-sha256/tls-roots")]
    };
    let expected = if window {7} else {4};
    if seed.handles.len() != expected || seed.handles.iter().any(|(name,_)|
        !matches!(name.as_str(), "child" | "factory" | SESSION_CONTROL) &&
        !(window && name == "window") && !assets.iter().any(|(role,_,_)| role == name)) {
        return Err(Error::AccessDenied);
    }
    for (index,(name,value)) in seed.values.iter().enumerate() {
        if (!matches!(name.as_str(), "program" | "child-name" | "run-ms" | "arg" | "boot-epoch") &&
            !assets.iter().any(|(_,length,digest)| name == length || name == digest)) ||
            value.chars().any(char::is_control) ||
            seed.values[..index].iter().any(|(other,_)| other==name) {
            return Err(Error::InvalidArgs);
        }
    }
    let (child, argument) = if window {("oscar-browser-window", "--window-fixture")}
                            else {("oscar-browser-native", "--hardware")};
    if seed.value("child-name")? != Some(child) || seed.value("arg")? != Some(argument) ||
       seed.value("run-ms")?.and_then(|v|v.parse::<u64>().ok()).is_none_or(|v|v==0 || v>45000) ||
       seed.value("boot-epoch")?.and_then(|v|v.parse::<u64>().ok()).is_none_or(|v|v==0) {
        return Err(Error::InvalidArgs);
    }
    for (_,length,digest) in assets {
        if seed.value(length)?.and_then(|v|v.parse::<u64>().ok()).is_none_or(|v|v==0 || v>1<<20) ||
           seed.value(digest)?.is_none_or(|v|v.len()!=64 || !v.bytes().all(|c|c.is_ascii_hexdigit())) {
            return Err(Error::InvalidArgs);
        }
    }
    // Prove all role types before issuing CONNECT. No app or owner hardware
    // resource is ever inherited. Reject extra names instead of dropping them.
    let image = seed.take("child")?.try_into_memory().map_err(|e|e.error)?;
    let control = checked_channel(seed.take(SESSION_CONTROL)?)?;
    let mut forwarded = alloc::vec![
        (String::from("child"), image.into_untyped()),
        (String::from(SESSION_CONTROL), control.into_untyped()),
    ];
    if window {
        let original = checked_channel(seed.take("window")?)?;
        let grant = original.as_handle().try_duplicate(
            rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER)?;
        drop(original);
        forwarded.push((String::from("window"), grant.into_untyped()));
    }
    for (role,length,_) in assets {
        let length = seed.value(length)?.unwrap().parse::<u64>().map_err(|_|Error::InvalidArgs)?;
        let asset = seed.take(role)?.try_into_memory().map_err(|e|e.error)?;
        forwarded.push((String::from(*role), readonly_snapshot(asset, length)?));
    }
    let factory = checked_channel(seed.take("factory")?)?;
    let raw = gpu::connect(factory.as_handle().as_raw())?;
    // CONNECT transfers a fresh owned slot; a non-Channel answer fails closed.
    let original_renderer = checked_channel(unsafe { OwnedHandle::from_raw(raw) })?;
    let renderer = original_renderer.as_handle().try_duplicate(
        rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER)?;
    drop(original_renderer);
    drop(factory);
    forwarded.push((String::from("gpu"), renderer.into_untyped()));
    let boot = Bootstrap {
        handles: forwarded.into_iter().map(|(name,handle)| (name,handle.into_raw())).collect(),
        values: seed.values,
    };
    crate::supervise(boot)
}

/// Init's readonly module need not permit duplication. Copy only the declared
/// bytes without constructing references to externally writable backing. Drop
/// every writable source/destination alias before transferring the RO grant.
fn readonly_snapshot(asset: Memory, length: u64)
    -> Result<OwnedHandle, Error> {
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
    let grant=copy.as_handle().try_duplicate(rights::READ|rights::MAP|rights::TRANSFER)?;
    drop(copy);
    Ok(grant.into_untyped())
}
