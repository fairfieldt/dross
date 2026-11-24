# Persistent Indite image

`indite_install.py` supplies install/select/unselect/rollback operations to the
normal Indite desktop controller. All require its existing running Indite gpuq
lease and registered controller identity. They do not reboot or release it.
Install/select reject a yield request; owned unselect/rollback remain available
inside that same running lease so cleanup can finish before yielding. Transport
ambiguity retains controller custody until the caller verifies state; cleanup
must not start a fresh `gpuq run`.

The complete EFI stays on Linux ext4 at
`/var/lib/dross/indite/releases/TOKEN/DROSS.EFI`. Only
`/boot/efi/EFI/dross/BOOTX64.EFI` changes on the ESP. This small standalone GRUB
loader finds the verified Linux filesystem by UUID, writes and reads back the
verified current-kernel return selector, then chainloads that complete image.
The existing `dross` GRUB entry, Linux default, custom file and EFI BootOrder
stay unchanged. Installation requires the full image and loader plus 32 MiB on
Linux ext4, and the small loader plus 16 MiB on the ESP. Temporary EFI staging
independently checks for its full image plus 16 MiB before writing the ESP.

The installer automatically builds the small loader using the existing
`grub-mkstandalone` on Voyage. Its config, build command, log and image remain
under `/storage/claude-work/indite-persistent-loader-TOKEN/results` there.
The caller's result directory retains loader bytes, source hashes, baseline,
inputs and the installation receipt. On Indite, exact old stub bytes and the
baseline remain under `/var/lib/dross/indite/backups/TOKEN`. Replaced releases
and failed staged inputs remain available; installation never removes them.

The full image must match the supplied SHA-256 and embedded
`etc/dross-build.json` source commit. Its standalone bundle must contain the
full desktop modules and omit `boot.trace`, `entropy.seed`, boot-return policy
and watchdog test modules. The installed image, loader, receipt, Linux proof
and complete ESP inventory are checked again before selection.

The Python interfaces accept paths or receipt dictionaries:

```python
receipt = indite_install.install(image, source, sha256, out, ticket)
selected = indite_install.select(receipt, selection_out, ticket)
```

`selected['before']` is a fresh canonical Mac baseline. The caller owns reboot,
native authentication/source checks, session shutdown, Linux return and normal
restoration. If it stops before reboot, cancel only that exact selection with
`indite_install.unselect(receipt, selected, cancel_out, ticket)`. It rejects a
new Linux boot, altered receipt/files, or a foreign raw GRUB environment.
`indite_install.rollback(receipt, rollback_out, ticket)` restores the exact
previous stub and installation pointer while retaining the full staged image.
The CLI exposes the same operations with `--ticket` and fresh `--out` paths.

After installation, boot a finite proof without copying the full image again:

```sh
python3 dross/stability/mac_installed.py --receipt INSTALL/receipt.json --seconds 30 --out results/indite-installed-proof
```

After that proof passes, start the ordinary session with the same command and
`--seconds 3600 --out results/indite-installed-session`. Each command uses the
normal queue and one whole-run controller lease. Readiness is recorded in
`OUT/run/READY.json` after authenticated source, compositor/launcher startup and
a real model response. `touch OUT/STOP` requests normal shutdown and checked
Linux return; the controller then verifies both GPU drains and exact restoration
before releasing/yielding. The persistent stub and complete image remain installed.
These readiness checks do not establish app interaction or Pi workload acceptance.

For the first Pi installation, the caller stays inside the same controller
lease and calls `pi_data.install('indite', ticket, out, backend.host,
runtime_source, runtime_sha256)` before reboot. The shared
`pi_data_remote.install_tree(runtime, tree, token)` also works inside the Deck
controller's existing identity-checked SD data mount. It rejects existing Pi
destinations, stages and verifies the immutable package, commits only `opt/pi`,
`usr/bin/pi` and `usr/bin/webb3-daemon`, and rolls partial commits back. Home,
models, authentication/state and the installed model server stay unchanged.

Pass `qualify=pi_qualify.qualify` to `mac_installed.Backend` for the finite Pi
proof. Before writing READY, it verifies both real entrypoints, matching default
state directories, `openai-codex/gpt-6.1-sol` selection without a provider turn,
and a real daemon-owned task with a private loopback protocol fixture. Tests use
fresh guest `/tmp` state, no user authentication and no live provider. Cleanup
signals only direct children and worker PIDs from that private state directory;
a failed check prevents READY and still takes the normal return/restoration path.
Retain the data receipt independently of boot results. A boot-only retry calls
`pi_data.verify(..., installed_receipt)` using the same arguments as install;
it verifies the existing immutable package on a read-only data mount. It does
not rerun the collision-refusing installer. Deck's guarded mount can use the
shared `verify_tree(runtime, tree)` operation.
Protected snapshots compare metadata only; full protected contents are not
hashed. Preservation follows from the exclusive identity-checked mount, strict
archive/path allowlist and package-only writes. Every package file's bytes,
mode and link target are still checked. The initial Indite full-content scan
exceeded its 600-second command bound; that failed attempt remains separate.

Offline evidence is retained at
`results/indite-persistent-install-20261109/` locally and Voyage's
`/storage/claude-work/indite-persistent-install-20261109/results/`.
The initial old artifact contained `boot.trace`; ext4 chainloading reached its
loader but that diagnostic required a firmware boot filesystem and panicked.
A synthetic copy with only the trace module name changed demonstrated the
loader path in x86 KVM: the 1,216,512-byte GRUB loader saved the return selector,
chainloaded all 723,547,648 bytes, exited firmware and entered the kernel/init
with the expected source. That synthetic image is never deployable. Generic
QEMU lacks the Mac PCI devices, so subsequent board-service failures are
expected. This proves the loader mechanism, not physical installation,
desktop/app acceptance or performance.

The final API-generated loader includes its failure-message command and is
1,146,880 bytes. `vm-return-cycle-2` also verifies the complete one-shot sequence
with a synthetic EFI target: upstream GRUB consumes `dross`, the persistent
loader arms the exact Linux selector, the target reboots, and upstream GRUB
consumes and clears that selector. The VM then powers off. This is selection
mechanism evidence; its synthetic target does not establish a real Linux return.

Focused checks:

```sh
cd dross/stability
python3 -m unittest test_indite_install.py test_mac_grub.py test_mac_remote.py test_mac_run.py
```
