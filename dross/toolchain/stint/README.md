# Run Stint as a webb3 machine on Oscar

The x86_64 VM runs its own webb3 worker, Stint supervisor and noninteractive shell. The worker opens an outbound connection to the webb3 server. Give each guest a unique machine name and its own persistent state directory.

Use a Stint checkout containing the native Oscar port (branch `port/oscar-native`). The Dross SDK builds the guest binaries from source. The runner needs QEMU, OVMF and e2fsprogs.

Create `machine.json` with your webb3 server origin and the name to display in the machine picker.

```json
{"server":"https://webb3.example.com","name":"oscar-vm"}
```

Create `models.json` with the models this guest may use. Replace the endpoint and model ID with values accepted by your inference server. Use DNS names for remote endpoints. For a service listening on the VM host's loopback interface, use `10.0.2.2` with the service's port. The runner grants outbound TCP connections to the configured webb3 and model endpoints.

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

For a private webb3 certificate authority, add `"ca_file":"ca.pem"` to `machine.json` and pass `--ca /path/to/ca.pem`.

The runner prints the guest console log path. On first launch, open the approval URL from that log and approve the machine in webb3. Select the machine, choose Stint and start a task in `/workspace`. Changes to the guest workspace, session transcripts and the machine credential live on the state disk. Keep that disk private and reuse it across boots. After stopping the guest, restart it with the same `--state` directory and `--no-build` to reuse the staged image.

This worker supports starting and resuming Stint tasks, sending input, interrupting, selecting models, listing workspace directories and mirroring transcripts. Shell jobs run with the guest's [native shell](../trash-sh/README.md). The image provides Stint and the shell built-ins. Tasks that need additional executables require native Oscar builds of those tools. The worker does not advertise Git worktree management or other harnesses.

## Verification

Run the worker acceptance test with the `webb3-server` binary built from the webb3 checkout:

```sh
python3 dross/toolchain/stint/test-machine.py \
  --server-binary /path/to/webb3-server --stint-source /path/to/stint-checkout
```

The test creates an isolated webb3 database, device owner, certificate authority, scripted model and workspace. It requests machine enrollment through the guest, approves it through webb3, sends a task and checks the shell result in the server's projected transcript. It then restarts the server, sends a follow-up, powers off the guest and boots from the same disk. A third turn checks that the guest can resume the session and read the file written on the first turn.

To serve the system information app from the same guest, pass `--web-address` with the VM host's LAN IPv4 address. The default host port is 8080. For example, `--web-address 192.168.1.20 --web-port 8080` serves the page at `http://192.168.1.20:8080/`. Only the Axum listener receives incoming connections.

To use the host's webb3 Stint picker, pass `--stint-home "$HOME/.stint"`. This setting persists with the VM state and can be enabled on an existing disk. The worker advertises the configured provider groups, model names, effort choices and default. It updates the list on connection and every 30 minutes. Rebuild the boot image when adding a provider with a new network endpoint.

This option authorizes the guest worker to request grants for models configured in that directory. The host resolves the selected provider's credential on demand. The catalog contains no credentials, and the private QEMU grant channel has no host listening port. Keep the staged boot image and state directory private.

When moving existing sessions from a static catalog, pass the original `--models` file alongside `--stint-home` once. Saved model IDs can then resolve to their provider-qualified entries when exactly one model matches the original upstream ID, API and URL.

Stint sessions get two webb3 MCP tools. `webb3__send_message` sends a handoff from the current task. After reading a handoff, the recipient can call `webb3__acknowledge_task_delivery` with the delivery ID in its note. The receipt records that the task read the message.

Stint reaches the worker over an authenticated guest-loopback connection. The worker forwards requests on its existing webb3 WebSocket, identifies the calling session and limits which tools it can call. The VM acceptance test checks delivery between two sessions and verifies that only the recipient can acknowledge it. To enable the tools on a previously provisioned VM, rebuild its boot image and boot its existing state disk; no additional guest executable is needed.
