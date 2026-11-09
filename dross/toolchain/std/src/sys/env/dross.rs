pub use super::common::Env;
use crate::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io,
    sync::{LazyLock, Mutex},
};
// Process-local environment; there is no ambient system environment to inherit.
static ENV: LazyLock<Mutex<BTreeMap<OsString, OsString>>> = LazyLock::new(|| {
    let mut env = BTreeMap::new();
    for index in 0.. {
        let Some(key) = crate::sys::paths::startup(2, index) else {
            break;
        };
        if let Some(value) = crate::sys::paths::startup(3, index) {
            env.insert(key, value);
        }
    }
    Mutex::new(env)
});
pub fn env() -> Env {
    Env::new(
        ENV.lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}
pub fn getenv(key: &OsStr) -> Option<OsString> {
    ENV.lock().unwrap().get(key).cloned()
}
fn valid(key: &OsStr) -> bool {
    !key.is_empty() && !key.as_encoded_bytes().iter().any(|b| *b == 0 || *b == b'=')
}
pub unsafe fn setenv(key: &OsStr, value: &OsStr) -> io::Result<()> {
    if !valid(key) || value.as_encoded_bytes().contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    ENV.lock().unwrap().insert(key.to_owned(), value.to_owned());
    Ok(())
}
pub unsafe fn unsetenv(key: &OsStr) -> io::Result<()> {
    if !valid(key) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    ENV.lock().unwrap().remove(key);
    Ok(())
}
