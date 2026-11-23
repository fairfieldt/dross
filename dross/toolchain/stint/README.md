# Run Stint as a webb3 machine on Oscar

The x86_64 VM runs its own webb3 worker, Stint supervisor and noninteractive shell. The worker opens an outbound connection to the webb3 server. Give each guest a unique machine name and its own persistent state directory.

Use a Stint checkout containing the native Oscar port (branch `port/oscar-native`). The Dross SDK builds the guest binaries from source. The VM also needs QEMU, OVMF and e2fsprogs.

Create `machine.json` with your webb3 server origin and the name to display in the machine picker.

```json
{"server":"https://webb3.example.com","name":"oscar-vm"}
```

Create `models.json` with the models this guest may use. Replace the endpoint and model ID with values accepted by your inference server. Addresses must be reachable from the guest. QEMU user networking exposes the host loopback interface to the guest at `10.0.2.2`.

```json
{
  "default": "local/coding",
  "models": {
    "local/coding": {
      "id": "coding",
      "api": "chat",
      "baseUrl": "http://10.0.2.2:8000/v1",
      "properties": {"window": 32768}
    }
  }
}
```

From the Dross checkout, launch the machine with a directory of project files to copy into the guest.

```sh
python3 dross/toolchain/stint/run-machine.py \
  --stint-source /path/to/stint-checkout \
  --state "$HOME/.local/state/oscar-webb3" \
  --machine machine.json --models models.json \
  --workspace /path/to/project
```

On first launch, open the approval URL from the guest console and approve the machine in webb3. Select the machine, choose Stint and start a task in `/workspace`. Changes to the guest workspace, session transcripts and the machine credential live on the state disk. Keep that disk private and reuse it across boots. The workspace is an initial copy. Edits inside the guest persist on its disk.

This worker supports starting and resuming Stint tasks, sending input, interrupting, selecting models, listing workspace directories and mirroring transcripts. Shell jobs run with the guest's [native shell](../trash-sh/README.md). The image provides Stint and the shell built-ins. Tasks that need additional executables require native Oscar builds of those tools. The worker does not advertise Git worktree management or other harnesses.

## Verification

Run the worker acceptance test with the `webb3-server` binary built from the webb3 checkout:

```sh
python3 dross/toolchain/stint/test-machine.py \
  --server-binary /path/to/webb3-server --stint-source /path/to/stint-checkout
```

The test creates an isolated webb3 database, device owner, certificate authority, scripted model and workspace. It requests machine enrollment through the guest, approves it through webb3, sends a task and checks the shell result in the server's projected transcript. It then restarts the server and checks a follow-up on the same session.
