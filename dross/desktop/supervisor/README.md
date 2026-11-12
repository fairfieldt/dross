# Native app supervision

The `native-supervised` launcher mode selects this shared native owner. The app
must install its explicitly delegated `native-fault` route before engine work.
It receives a separate `app-control` Channel: use `AppControl::take` and poll it
alongside the ordinary event loop. A four-byte `stop` packet or supervisor peer
closure requests normal teardown. Unexpected bytes/attachments are errors. The
app sends no cleanup acknowledgment; it must release its real resources and exit.

The launcher gives the supervisor `child` Memory and a private `session-control`
Channel. `child-name` names the child, and explicit `run-ms=0` permits an
interactive lifetime. The finite default is 30000ms. The supervisor accepts
ordinary window/files/network/console Channels, an explicitly delegated `gpu`
Channel, named `channel/NAME` Channels,
and `font/NAME`, `asset/NAME`, `file/NAME` Memory. Other authority fails closed.
All explicit scalar/argument metadata except supervisor policy is forwarded.

The launcher's `gpu` reach mints a fresh renderer connection to its one delegated
GPU. It grants no PCI, physical-memory or driver control capabilities. GPU fence
completion and backing retirement remain the driver's responsibility; child
exit alone does not establish GPU retirement.

The owner continues servicing stopped faults during shutdown. A 15000ms stop
deadline marks failure and retains custody. A zero session acknowledgment is
sent only after genuine child exit0, a completed route handshake and no protocol,
fault-dispatch or deadline failure. Failed exits yield a nonzero acknowledgment;
a live child never does. The launcher waits/reaps the owner before accepting ACK.

The lifecycle fixture in `toolchain/supervisor-fixture` tests real active and
shutdown instruction faults, early stop during handshake, malformed child stop
messages, delayed acknowledgment, a nonzero child exit and retained custody
past the real shutdown deadline. Native execution and
real launcher integration are separate acceptance gates; neither is yet passed.
