# Prepared Deck boot targets

The Deck LCD profile passed four headless Dross-to-SteamOS returns, including
the public lease, legacy-lock, early-return and release lifecycle. Evidence is
archived at `results/deck-boot-select-20261109/physical/QUALIFICATION.json`;
it includes exact EFI restoration and closed SD data/image preservation checks.
The loader and init opt in through a `boot.return` module; existing images keep
their current behavior. Freeze exact current and target load-option bytes with
`boot_return_policy.py`; never substitute a remembered entry number.

The loader validates BootCurrent, both exact EFI load options, their attributes,
and absence of BootNext. It writes only the two-byte BootNext, verifies readback,
and hands a token-bound status module to init for authenticated log capture.
It never writes BootOrder or the ESP. A failed validation returns from the loader
before entering the guest. The guest has no EFI runtime mapping or variable API.

Build an armed full named-SD image through the canonical builder. First freeze
its exact entries with `stability/boot_return_policy.py`, retaining both generated
files outside `target/`. From `dross/`, pass the frozen module through xtask:

```sh
cargo xtask image deck --out RESULTS/armed-deck --source SOURCE_COMMIT -- \
  --firmware FIRMWARE_DIR --host-key HOST_KEY --authorized-key CLIENT_PUBLIC_KEY \
  --address DECK_ADDRESS/PREFIX --gateway GATEWAY \
  --sd-data --six --quake-data QUAKE_DATA \
  --boot-return-policy RESULTS/frozen-return/boot.return
```

Use absolute input/result paths. This builds init from the selected source and
packages the frozen policy in the same bundle. The armed profile omits
`boot.trace`; USB, unarmed SD and check defaults keep their existing behavior.
The policy option also admits a full native app check (`--check --sd-data
--quake-data DIR`) through that same named SD entry. Standalone checks, USB and
Mac profiles are rejected. `manifest.json` records
the exact init and policy hashes. Packaging rejects loader-owned
`boot.return.status`, malformed policies, missing native init and policy/trace
combinations. Bind the controller config's image/source fields to this build's
EFI hash and source commit before staging; keep its frozen raw baseline and
token unchanged. A changed EFI entry requires a newly captured policy.

The installed image must have the frozen policy and rebuilt init. The controller
verifies its exact SHA on the known SD through the existing card identity/GPT
checks and a read-only ESP mount. The EFI path and GPT partition UUID come from
the captured current load option. It may unmount only the known idle SteamOS data
automount; a busy or unfamiliar mount is rejected.

Run from the registered Deck controller:

```sh
python3 dross/stability/deck_boot_target.py CONFIG.json dross results/boot-session --hold-seconds 600
```

The command acquires gpuq and owns `/tmp/deck.lock` itself. Reaching Dross sets
`target_verified=true` and keeps `safe_to_release=false`. Both exclusions remain
held until a verified SteamOS return, a deadline or yield requests that return,
or an explicit verified custody handoff. Request an early return from another
terminal with:

```sh
python3 dross/stability/deck_boot_target.py CONFIG.json steamos results/boot-session --return-session
```

To reboot directly into SteamOS, use `steamos` with a new results directory.
A Dross-to-Dross selection is explicitly reported as `via-steamos`: return to
SteamOS, verify/restore the baseline, select Dross again, and verify its status.
There are no automatic reboot retries. Every observation has a distinct filename.

The Deck firmware boots a Dross entry with a full device path (the SD entry's
`PciRoot(...)/SD(0)/HD(...)`) ahead of SteamOS on every plain reboot, whatever
BootOrder says, and moves it back to the front of BootOrder when it does. With
the entry deleted, a plain reboot returns to SteamOS; short `HD()` entries, like
the prepared runner's, are never promoted (`results/deck-bootorder-20261109/`).
So the entry exists only during a Dross session. The idle state is the frozen
snapshot without it. Selecting Dross first writes its exact frozen bytes back to
efivarfs and verifies the full snapshot; every verified return to SteamOS, and
any failure before selection, deletes it again and verifies the idle state.
The initial state must be the snapshot or its idle form, nothing else.

After an observed owned return, cleanup may remove exactly one selected Dross
entry reinserted into BootOrder. Every other captured variable must match, and
removing that sole inclusion must yield the exact original sequence. Cleanup
rejects all other differences and verifies the full raw baseline afterward.

For an existing outer lease/lock spanning staging, entry and return, the Python
`execute` API can use `Backend(..., ticket=TICKET, identity=IDENTITY,
receipt=RECEIPT)`. Its caller retains both exclusions while `safe_to_release` is
false. A staging receipt is accepted only with format `dross-installed-image-v1`,
the same integer `gpuq_ticket`, registered `controller_identity`, exact
`installed_efi_sha256`, `policy_sha256`, raw baseline `raw_base64`, and a
`verified_unix` timestamp no older than 30 minutes. The caller must produce that
receipt from authenticated staging/hash verification while holding those same
exclusions. An arbitrary prepared image hash in config is insufficient.

Host policy tests run with `rustc --edition=2024 --test
boot/src/return_policy.rs`. Controller tests live in
`stability/test_deck_boot_target.py`. The disposable `boot/tests/ovmf/run.py`
fixture runs the production policy/adapter through validation, readback,
ExitBootServices, a CF9 reset, and a firmware-selected arbitrary return entry.
Its image writes fixture EFI entries and must never be installed on hardware.
