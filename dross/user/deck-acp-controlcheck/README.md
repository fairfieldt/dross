# Fixed cold ACP control snapshot

Native140 completed the partial cold observation described below. This separate
crate leaves every native135 source path and frozen binary unchanged. It
composes the existing deck-acpcheck::pgfsm::Probe/Io and actual APR codec/policy;
no provider, kernel, init, old observer or old PGFSM implementation is changed.
Workspace membership and one lockfile package entry are the only common edits.

## Native140 partial observation

Root ran the reviewed ELF28e76222407f6a8883a96a99b0db2ebff992cf7a69a1a03ecad1a48125064e7b
in the unchanged135 module slot/init, with every other blob unchanged. All four
cold graphics checks passed. The fixture completed its guard protocol with
two COMMAND16 attempts and four fresh, stable APR replies. At
29.428608365–29.429897316s it returned PGFSM0, CONTROL1 and CLKMUX0. Reset was
not read: its attempted flag is false and raw/timestamps are absent. The exact
result was `Partial(Clockmux(0))`, `post_guards_complete=true` and
`legacy_context_qualified=false`; the keeper retained the owner and mapping.

After that observation, root verified exact1MiB wired transfers each way and a
fresh Vulkan solid/texture/desktop check with exit0. The first marker substring
was too narrow; root corrected it against the original stdout without a rerun.
Stock returned normally with BootCurrent0000/no BootNext and no root reset.
Evidence is `results/deck-20261104/boot140/diagnostic-result.json`,
`native-control-terminal-log.txt`, `ethernet-after.json`,
`postprobe-vkcheck.{json,stdout}` and `stock-return.txt`.

This accepts the conditional observation and post-probe isolation witnesses.
It supplies no reset sample, clock-off/frequency meaning, engine/DMA idle,
deinit, retained ACP power owner, D3 or S3 proof. In particular the absent reset
field is not zero. The fixed CLK3 prerequisite remains unchanged in this binary;
Linux's reset-before-CLK3 init ordering may justify a separate future read
review, not reinterpret this Partial or authorize new access.

The native program has one fixed sequence. It uses the same owned0405 identity,
BAR, cap, cold parent/routing guards, retained quiet endpoint, two literal
COMMAND16 preparations0000→0400→0402, exact VM_READ mapping and four actual APR
phases as135. All RPCs and observations share the existing5s deadline, with
at most1s per RPC. No public offset/option, new role, physical grant or readiness
authority is present.

After the first three fresh parent/leaf guards and the VM_READ mapping:

| Read once | Required condition before the next BAR read |
| --- | --- |
|PGFSM1428|raw must be0 before CONTROL is read|
|CONTROL1004|raw must be1 before CLKMUX is read|
|CLKMUX142c|raw must be3 before SOFT_RESET is read|
|SOFT_RESET1000|raw must be0 for full legacy control-context qualification|

Only the already approved two COMMAND16 preparations are writes. There is no
CONTROL/clock/reset/IRQ/engine/DMA/DSP/wake/firmware store, power enable, poll,
fallback, extra inventory or generic BAR read. Every conditional load has a
separate literal native helper. Source and native one-shot/predecessor checks
permit each helper at most once. The emitted load-count proof must accompany
the frozen ELF before an image can be reviewed.

## Partial observations and qualification

Each field contains separate intent, optional raw value and optional before/
after timestamp. A skipped or failed read is None, never a fabricated zero.
CONTROL0 or any unexpected CONTROL value stops further control reads. Any
CLKMUX other than3 skips reset. Any reset other than0 is retained as a partial
observation; nothing asserts/releases reset. PGFSM1/2/3 performs no additional
BAR load. Unknown/FFFF status remains an observation/refusal, not an off or
idle classification.

Expected qualification mismatches may complete the unchanged config/APR4
post-guards. The summary deliberately separates `post_guards_complete` from
`legacy_context_qualified`. The latter requires actual samples0/1/3/0, all four
completed reads, the snapshot's own qualified outcome and successful protocol
post-guards. It never inherits Probe.complete alone. A partial CONTROL0 can
therefore have successful post-guards while remaining unqualified.

A transport, deadline, clock, mapping, malformed reply or unexpected-handle
failure stops all subsequent traffic. Partial raw data remains available even
if its post-read deadline expires. Every result is one-shot; no error path
retries a load or restores/releases a function. All endpoints, owned resources,
returned aliases and mappings are retained until full reset. The native keeper
uses a notification or an infallible yield fallback.

Deadlines bound attempts and accepted progress; they cannot cancel a stalled
MMIO CPU load. A later outer watchdog/reset is recovery, not a completed-read
receipt.

Bounded stack logs precede each eligible load as **intent**, followed by a fresh
deadline/clock check after logging. Intent is not a completed load. The final
summary reports the explicit outcome, raw optional fields and qualification
separately; the parent records show all applicable real phase replies. Console
is observational, with no final ready/control/data endpoint.

## Meaning and source limits

The exact legacy init literals are CONTROL1/CLKMUX3 and its reset-release
predicate is whole SOFT_RESET0. Observing that context establishes only those
sampled control fields. It proves no engine/DMA idle, clock ownership, reset
cycle completion, deinit, wake policy, retained ACP owner, D3 or S3 readiness.
Native135 established only its own cold PGFSM0 sample; these additional reads
are new experimental scope, not an always-on whole-aperture guarantee.

See SEMANTICS.md for the pinned legacy and SOF sources. In particular CLKMUX0
must not be called clock-off, and CONTROL0 is not an idle/accessibility receipt.
No DMA/DSP/wake register is sampled here.

Any future image should retain135's cold context and keep GPU/USB/Ethernet
live, with no PM coordinator/System role. Root must approve packaging and
serialize hardware separately. No image, reset, device or network-probe action
was performed to implement this source.

## CPU verification

Unit tests exercise exact conditional read counts and absent fields, all partial
value classes, full qualification independent of protocol completion, one-shot
errors, deadlines before/after loads, intent delay and clock regression.
Wire tests run the unchanged Probe with actual provider Observer::route and
request/reply codecs, captured PCI fixtures, all four phases and the new read
callback. They check useful partials with APR4, nonzero PGFSM gating, every RPC
boundary with lost/late/extra-handle replies, field-level failure, phase1's
no-store/no-map/no-read refusal and malformed/stale parent replies.

Run the package separately from pcid's runtime-feature tests:

```
cargo test -p deck-acp-controlcheck --lib --tests --offline --locked
cargo build -p deck-acp-controlcheck --features native --bin deck-acp-controlcheck --release --target x86_64-unknown-none --offline --locked
```

Use the isolated reused target directories named in the review manifest. These
CPU tests do not establish actual register responsiveness or legacy context on
the Deck. Native140 supplies only the explicit partial samples recorded above.
