"""Keep the full decoder and make native process-level panic containment explicit."""
from pathlib import Path


def install(source: Path):
    path = source / 'Libraries/LibImageDecoders/Rust/src/ffi.rs'
    text = path.read_text()
    if 'Native decoding runs in the supervised ImageDecoder service' in text:
        return
    text = text.replace('use std::panic::AssertUnwindSafe;', '#[cfg(not(target_os = "dross"))]\nuse std::panic::AssertUnwindSafe;')
    text = text.replace('use std::panic::catch_unwind;', '#[cfg(not(target_os = "dross"))]\nuse std::panic::catch_unwind;')
    before = 'pub(crate) fn catch_panic_or<F: FnOnce() -> R, R>(fallback: R, f: F) -> R {'
    if text.count(before) != 1:
        raise ValueError('Image decoder panic boundary changed upstream')
    text = text.replace(before, '#[cfg(not(target_os = "dross"))]\n' + before)
    text += '''
// Native decoding runs in the supervised ImageDecoder service. The target uses
// panic=abort: a decoder panic terminates that service, closes its IPC endpoint,
// and must be reported as a failed request by its client before service restart.
// Ordinary malformed-input errors still use the original decoder Result paths.
#[cfg(target_os = "dross")]
pub(crate) fn catch_panic_or<F: FnOnce() -> R, R>(_fallback: R, f: F) -> R {
    f()
}
'''
    path.write_text(text)
