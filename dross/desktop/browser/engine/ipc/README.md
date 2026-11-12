# Native ipc-channel transport

The pinned ipc-channel 0.23.1 source receives this directory as
`src/platform/dross/` through the verified native source preparation protocol.
`../patches/ipc-channel/10-dross-capabilities.patch` selects the backend, adds
the shared native runtime dependency, and exposes native capability imports on
the public typed senders and receivers. Host backends keep their existing paths.
The native target rejects `force-inprocess`.

Each channel endpoint carries only its sending or receiving rights, plus WAIT,
TRANSFER and DUPLICATE. Sender clones share a capability locally; serialized
attachments always duplicate a role-limited capability before transferring it.
Receivers move once. The receiver checks actual kernel object types, rights,
sizes and wire lengths before adopting any attachment. Unused or rejected
attachments close through the runtime's owned-message API.

The wire header is versioned `DRSIPC01`, followed by flags, endpoint and shared
region counts, reserved zero, and a little-endian data length. Metadata records
endpoint roles and shared lengths. Handles are ordered as optional large data
Memory, endpoint capabilities, then shared Memory. A large payload uses fresh
RAM copied into a read-only transferable Memory capability after its writable
mapping is removed. Receiving copies that payload into the message's Vec.
Shared regions retain real writable native Memory and mappings, including across
processes; mutation requires ipc-channel's existing unsafe exclusive-access
contract. No executable Memory authority is transferred.

Messages are bounded by the native ABI's 64 transferred capabilities. A large
payload uses one of those slots. Exceeding the bound returns an error. Full
channels wait for WRITABLE or PEER_CLOSED through native event queues. Receiver
sets use level watches, grow transactionally, drain queued messages before
reporting closure, and cancel removed subscriptions before closing capabilities.

`IpcOneShotServer::new` and `IpcSender::connect(name)` return Unsupported because
no named rendezvous broker has been delegated. At Servo revision
`694501d2eb9ca40e1ae854619f39bbd77492482f`, the exact dependent paths are:

- `components/constellation/sandboxing.rs:162` and `:219`: both platform
  `spawn_multiprocess` branches create a one-shot server, pass its token through
  `setup_common` (`:258`), launch a content process, then accept its sender.
- `components/servo/servo.rs:1449` (`run_content_process`): the child connects its
  token with `IpcSender::connect` at `:1454` and sends the initial content sender.

These multiprocess entrypoints need an explicit delegated broker, or a native
launch/bootstrap handoff replacing their token exchange. They are not enabled by
the native transport alone. Ordinary IPC channels and routers use the real
kernel transport within or across processes. Capability bootstrap interoperability
is available without a named broker.

The next broker step is explicit installation of a delegated broker Channel.
Registration would transfer a role-limited sender under a kernel-random,
single-use token and a lease whose closure cancels abandoned registrations.
Connect would redeem the token atomically and transfer that endpoint once.
Native content launch would supply the broker client and resource capabilities
through supervised native ELF bootstrap, with fault-handler routing established
before JS runs. No unused broker implementation is included here.

The ordinary embedding defaults do not call those entrypoints:
`ServoBuilder::default` (`components/servo/servo.rs:1567`) leaves options unset;
`Servo::new` (`:995`) chooses `Opts::default`; and
`components/config/opts.rs:249-254` defaults `multiprocess`, `force_ipc`, and
`sandbox` to false. `components/constellation/event_loop.rs:104-111` calls the
process path only with both the compiled multiprocess feature and its runtime
option; `components/constellation/constellation.rs:2637` applies the same option
to service workers. The native embedding uses `ServoBuilder::default` without an
options override. These upstream defaults are preserved. A future native content
launch must install supervised fault routing before running any JS and transfer
its explicit capabilities in bootstrap; the existing std process path does not
provide that engine-specific fault route.

`../ipc-probe` exercises the public typed API and an actual second native ELF
process, with explicit image and bootstrap capabilities. Retain source identities,
build commands, original ELFs and VM serial evidence under
`results/servo/native-ipc-*`.
