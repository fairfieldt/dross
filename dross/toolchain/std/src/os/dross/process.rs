//! Explicit service delegation to a native child process.
use crate::io;
use crate::process::{Child, Command};
use crate::sys::AsInnerMut;

#[stable(feature = "dross_os", since = "1.99.1")]
pub trait CommandExt {
    /// Spawn with fresh TCP and resolver connections and a scoped directory view for this child.
    /// The command consumes the supplied connections even when the spawn fails.
    /// Subsequent spawns on this builder receive their normal defaults.
    ///
    /// # Safety
    ///
    /// Each supplied integer must be a distinct, owned, transferable native
    /// channel for the indicated service. No other client may use its RPC queue.
    #[stable(feature = "dross_os", since = "1.99.1")]
    unsafe fn spawn_with_network(
        &mut self,
        connect: Option<u32>,
        resolver: Option<u32>,
        services: Option<u32>,
    ) -> io::Result<Child>;
}

#[stable(feature = "dross_os", since = "1.99.1")]
impl CommandExt for Command {
    unsafe fn spawn_with_network(
        &mut self,
        connect: Option<u32>,
        resolver: Option<u32>,
        services: Option<u32>,
    ) -> io::Result<Child> {
        self.as_inner_mut().set_network([
            connect.unwrap_or(0),
            resolver.unwrap_or(0),
            services.unwrap_or(0),
        ]);
        self.spawn()
    }
}
