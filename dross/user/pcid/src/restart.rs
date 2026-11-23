//! The release fence uses the same connection as the driver's earlier requests.
use dross_abi::Error;
use dross_rt::{Handle, pci, sys};

pub fn reply(sent: &[Handle], release: impl FnOnce() -> Result<pci::ReleaseAll, Error>) {
    if let [process, response] = *sent {
        // A crash is also an exit. Check before touching the connection's devices.
        let result = sys::process_wait(process, 0).and_then(|_| release());
        let bytes = pci::reply(result.map(pci::ReleaseAll::value), &[]);
        let _ = sys::channel_write(response, &bytes, &[]);
    }
    for &handle in sent {
        let _ = sys::close(handle);
    }
}
