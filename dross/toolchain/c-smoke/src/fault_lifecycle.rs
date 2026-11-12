//! Actual native Channel/thread lifecycle race control; no simulated faults.
use dross_rt::deadline::{Deadline, Duration};
use dross_rt::fault::dispatch::{self, Packet};
use dross_rt::owned::Channel;
fn deadline() -> Deadline { Deadline::from_now(Duration::from_secs(2)) }
fn main() {
    dross_c_runtime::link();
    for _ in 0..16 {
        let (endpoint, peer) = Channel::pair().unwrap();
        let installer = std::thread::spawn(move || dross_c_runtime::faults::install(endpoint));
        // The real HELLO proves install entered its handshake, holding lifecycle
        // serialization, before shutdown attempts its competing transition.
        assert_eq!(dispatch::receive(&peer, deadline()).unwrap(), Packet::hello(dispatch::HELLO));
        assert_eq!(dross_c_runtime::faults::shutdown(deadline()).unwrap_err().raw_os_error(), Some(16));
        dispatch::send(&peer, Packet::hello(dispatch::READY)).unwrap();
        installer.join().unwrap().unwrap();
        dross_c_runtime::faults::shutdown(deadline()).unwrap();
        dross_c_runtime::faults::shutdown(deadline()).unwrap();
    }
    println!("native-fault-lifecycle: serialized concurrent install/shutdown and repeated reopen/drain PASS");
    dross_c_runtime::finish();
}
