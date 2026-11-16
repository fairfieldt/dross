# M2 Air hardware checklist

Target: hallow, 13-inch MacBook Air M2, J413/T8112, 24 GiB. Updated 2026-11-12
on `port/apple-m2-20261110`; individual runs record exact source hashes. Status below describes native dross on
this machine. The [runbook](README.md) records evidence; the [bring-up plan](../APPLE-M2-PLAN.md)
records implementation phases. A checked item covers the stated test, not every
feature of that subsystem.

Hardware rendering through wgpu and shared OpenGL/GLES now has application
evidence, including Quake. Current parallel work covers Wi-Fi, shared power
management and protected audio, alongside ANS, DCP, independent boot and Servo.
The combined animated 3D/File lifetime gate now
passes in two independent boots. Broader application, long-session memory growth
and recovery checks continue.
Inherited panel scanout remains the initial presentation path;
full DCP control follows separately.

## Independent boot packaging

- [x] Source-tested native m1n1 payload builder and required initrd alignment
  increment; bounded DROSSRV1 compatibility/corruption and root-service
  packaging tests. See [candidate and remaining gates](independent-boot.md).
- [x] Full pinned m1n1 native build, current eleven-app software package,
  read-only native SMC/PMIC RTC source path and real production Files/bootstrap
  CPU qualification. RTC replies are injected; physical UTC remains unavailable
  until hardware transport, counter/offset and ownership are accepted.
- [x] Native payload boot from RAM (2026-11-12, `boot-storage/ram-1`, `ram-2`): the
  m1n1-prepared desktop reaches SSH in 16 s with fresh firmware entropy, native
  RTC UTC within 1 s of pinkerton, the external data disk, an SSH host key kept
  on that disk and a boot-state installation ID unchanged across boots.
- [ ] Installed USB gate: an installed-format object RAM-chainloaded with the cable
  attached did not come up as the `dross-installed` proxy; cause not yet known.
- [ ] Installed cold boot without pinkerton or a development cable, with actual
  GPU/MTP/SMC metadata, fresh entropy, external data identity, persistent keys
  and settings, target UTC, and update/rollback acceptance. No media, bootstrap
  installation, NVRAM or physical boot operation was performed for this candidate.

## Working baseline

- [x] Tethered iBoot → m1n1 → native dross at EL1, preserving macOS. Native CPU
  paging remains 4 KiB.
- [x] AICv2, timer/FIQ, all eight CPU cores and cross-cluster IPIs. Native kernel
  checks cover user faults, scheduling, IPC and reclamation.
- [x] Oscar on the inherited 2560×1600 panel at scale 2, with 10-bit scanout
  conversion. All eleven packaged application entries have launched.
- [x] Built-in keyboard and trackpad initialization and owner interaction. The
  owner reported that the input test felt good; a camera capture shows an
  interactively launched Quake window.
- [x] Attached USB2 hub, RTL8153 Ethernet and SanDisk Cruzer through DWC3/xHCI
  with translated DART mappings.
- [x] USB ext4 write/read/rename/sync/removal, followed by an independent boot
  and exact 64 KiB readback. Temporary fixtures were removed. The delegated
  native file service uses `/dross-m2/home`; existing Deck files remain.
- [x] Wired ARP/ICMP, authenticated SSH, exact binary transfers, DNS and an
  internet HTTP download.
- [x] Scoped SMC reset operations for input, read-only temperature discovery,
  watchdog recovery, and bounded desktop sessions. The mixed two-minute run
  reported 112 temperature sensors, with the highest values 50.17–52.49.
- [x] Normal application close, checked launcher/session exit and clean external
  filesystem unmount with software QuakeGL running. A VM regression also proves
  that a departed launcher with a live renderer blocks the shutdown claim.
- [x] A bounded 30-minute desktop session and automatic return to m1n1. This does
  not establish a sustained file/network workload or resource-growth limits.
- [x] Full desktop boot through the grouped platform bootstrap, with 67 local
  startup handles, the twelve-entry catalog including 3D, USB/SSH, and standalone
  wgpu, OpenGL/GLES and Surfman checks. The concurrent GPU gate also passes below.
- [x] Latest power/lid services integrated with that desktop:69 local startup
  handles, keyboard/trackpad startup, two current-lid clients and the full GPU
  concurrency fixture pass. Six SSH captures complete; the last log transfer
  exceeds its8 s observation bound after remote execution and kmsg complete.

Remaining baseline acceptance:

- [ ] Complete the key/layout, modifier, repeat, two-finger scroll, click/drag
  and external USB HID matrix. Haptics and keyboard backlight are separate below.
- [x] Native74/75 exercise the real Notepad UI Save/Open path through narrowed
  Files grants and production fsd. The seed saves87 exact UTF-8 bytes and a
  fresh app reopens them. A fresh native boot mounts the same USB filesystem
  read-only and verifies those bytes before any app write. Read-only and
  missing-authority saves refuse; frame acknowledgments, app/windowd exits and
  checked filesystem unmount pass in both boots. Eight wired captures and both
  recoveries pass. Input is scripted; physical HID, shipping-launcher behavior
  and power-loss durability remain separate. Only one new test directory is
  retained; prior user and Deck files are preserved. Evidence:
  `results/apple-m2/20261110-preflight/stability-next/native-persistence-1/`.
- [ ] Test repeated cold/warm boots and longer mixed application, file and
  network sessions; measure resource growth, latency, idle power and temperatures.
- [ ] Measure wired connection/transfer latency and localize bounded SSH capture
  timeouts. Observed stages include key exchange and partial stdout transfer;
  the cause and practical network limits remain unproved.
- [ ] Complete unmapped/neighbor/cross-domain DMA fault tests. One denied MTP
  firmware write was contained while USB/SSH continued; that is a partial gate.
- [ ] Prove driver restart after quiescence. Current DART teardown quarantines
  mappings until reboot.

## Accelerated rendering

- [x] Identify T8112/G14G and firmware ABI 13.5.0; validate the six personalized
  reserved-memory regions through read-only native Memory handles. All 64 UAT
  context pairs and the handoff region were zero; calibration sizes match the
  pinned reference. Those inventory views deny write mappings.
- [x] Private zeroed 16 KiB allocations above 4 GiB, pins surviving a native
  child's exit and explicit quiescent reclamation. A separate capability gates
  fixed outer-shareable translation invalidation; allocation authority alone is
  denied. Native 64/128/256 MiB composed BOs and a trailing 16 KiB boundary pass
  full zero/pattern/permissions/release checks. The validated M2 scope has a
  fixed 1 GiB budget; 16 MiB chunks and other platforms' defaults stay bounded.
- [x] Start ASC through its scoped control page and complete bounded PPL handoff.
  Post-start WB reads validate five inherited table pages and 333 leaves inside
  the grant. Root entries 0/1 are firmware-owned and index 2 is empty. No roots
  were published or RTKit endpoints started; mappings remained until full reset.
- [x] Compile the pinned native AArch64 Honeykrisp archive closure and verify the
  numeric C runtime in an ARM VM. The real native adapter now closes the static
  link with no unresolved symbols; this establishes no native rendering.
- [x] On hallow, read actual GPU identity/core masks through write-denied query
  pages: one cluster, ten enabled cores. Preserve inherited root entries 0/1,
  publish owned context 0 and the calibrated graph, boot RTKit v12, and observe
  DeviceControl Initialize/UpdateIdleTS consumers reach 1/2. Nine owned table
  pages and the whole epoch remain pinned until watchdog reset. No GPU job ran.
- [x] Execute one native GPU compute job in owned VM1, with upper root zero.
  Mesa's compiled fill shader produces all 32 expected words with both 16-byte
  guards intact; firmware event and exact stamp `0x100` agree. USB/SSH remain
  live and watchdog recovery succeeds. No rendered desktop pixels are claimed.
- [x] Restricted client wire/lifetime core, binary/timeline synchronization state
  and native Mesa adapter pass CPU checks. The required-backend service and
  native broker also pass CPU/native-kernel tests, including async mutations,
  connection isolation and reply loss. The real hardware backend now passes the
  native metadata and compute gates below; graphics acceptance remains open.
- [x] Native capability-envelope tests under ARM HVF validate real rights/type
  checks, a copied 1 MiB body, alias mutation, reply isolation and backpressure.
- [x] Qualify a paired shader-store soft fault: actual copied `fault_control` is
  `0xb`; a confirmed unmapped guard discards the store, completes with the exact
  stamp and leaves the original 160 bytes unchanged. The valid control writes
  all expected words. This is not cross-VM or firmware isolation acceptance.
- [x] Scoped physical-counter nanoseconds on hallow, checked against elapsed
  scheduler time. Actual calibrated tables agree on 1,398,000 kHz maximum; the
  592-byte pinned Mesa parameter record matches an independent C fixture.
- [x] Compile complete vertex/fragment commands, microsequences and TVB codecs:
  490 source layout checks and 28 complete differential vectors pass. These
  codecs have not yet executed a render pass.
- [x] Qualify the complete 64-byte Mesa compute parameters, including helper
  sidebands, samplers and timestamp fields, against independent source vectors.
- [x] On hallow, publish two owned application VMs at the same virtual address
  with distinct composed BOs. Idle unmap, timestamp-alias retention and ordinary
  client Memory surviving owner release pass. Real firmware cache retirement
  observes both the FWCtl consumer and handoff state 2 before PTE removal/TLBI.
  Both idle VMs retire. No GPU job or shader isolation test ran in this gate.
- [x] Use the system's minimum CPU cache-line size for UAT cache maintenance.
  The native four-core VM smoke and hallow both report 64 bytes; no guessed
  cache-line fallback is used.
- [x] Exercise the restricted renderer protocol through the real hardware
  backend: calibrated parameters/time, composed client Memory, partial binds,
  timestamp aliases, unused queue-context teardown and idle VM close. Dynamic
  backing, mappings, records and quota return to zero. An ordinary client alias
  retains its bytes after owner release and a subsequent allocation.
- [x] Execute five real compute submissions through the general backend in two
  application VMs. Equal virtual addresses remain separate; a store to a VA
  mapped only in the other VM is discarded, and the valid control still writes.
  Foreign BO map/bind requests return ENOENT without a Memory grant. Both
  connections remain usable, all 16 KiB guards pass, and real output fences
  complete after command metadata retires. Queues/VMs remain pinned until reset;
  this does not prove post-job close, read confidentiality or nonshader isolation.
- [x] Repeat those five jobs, then explicitly destroy both queues, unmap the
  application ranges, destroy syncs/VMs and close every BO. Full-page guards
  remain valid through ordinary aliases after owner backing release; those
  aliases then release successfully. The owner independently retires both
  realms and reports zero dynamic bytes, mappings, jobs, records and quota.
  The strong current-ASC-slot refusal remains unchanged. Static firmware and
  29 table pages remain pinned until reset; whole-owner shutdown is separate.
- [ ] Extend protection checks to GPU reads, textures, neighboring allocations
  and nonshader faults; the bounded cross-VM shader-store gate is complete.
- [x] Real command queues, events, checked completion and command/cache
  retirement through the general backend, including actual render workloads.
- [ ] Bounded local reset/drain, scoped GPU interrupts and coordinated
  clock/power controls. The current owner polls. A late read-only
  fault-status query passes after a job event with the pending vote held. An
  earlier read caused a contained external abort; ASC readiness alone is
  insufficient for that access.
- [x] Authorized per-client UAT spaces and native Memory ownership, tested with
  real composed backing and cross-VM shader stores. USB/MTP DART authority is
  separate. Broader hostile-workload isolation remains open above.
- [x] Native AArch64 Mesa/Honeykrisp through the existing wgpu device/output API:
  96 pixel-checked frames, 12 target-size cycles and three device lifetimes pass
  texture, depth, BGRA, row-pitch and completion checks. Both renderer realms
  retire independently and all dynamic accounting reaches zero after exit.
- [x] Launch the native accelerated wgpudraw app through the real launcher into
  an Oscar window on inherited scanout with completed readback/CPU copy. Panel
  captures show animation; the repeat also passes SSH at 12/30/50 seconds with
  bounded resource counts. Earlier log-transfer/startup anomalies remain in
  evidence; longer mixed network acceptance is separate.
- [x] Shared GL/Zink/Honeykrisp hardware GL/GLES shader, default framebuffer,
  FBO, resize and threaded-context fixtures; actual Surfman completed snapshots,
  pack/PBO state and cross-thread transfer. Child exits and independent owner
  dynamic retirement pass. CPU software/admission rejection gates also pass.
- [x] Native accelerated Quake start world and HUD in Oscar, with the real
  local protocol15 server and matched read-only RAM assets. All timed SSH
  captures pass; app/assets remain live until watchdog reset. Local packet
  sequence gaps need separate queue/processing investigation.
- [x] Ordered native Quake/game-server/assets close after a visible world and
  fifteen seconds of progress. Launcher, game and CPU server exit before the
  RAM asset service acknowledges its own clean exit. Independent driver
  diagnostics show zero dynamic allocations afterward; watchdog recovery to
  installed m1n1 also passes. Static firmware/table backing remains pinned.
- [x] Real offscreen Servo page on the native GPU. Native64 observes the local
  HTML/DOM/JavaScript title and load completion, checks all 128×96 green pixels
  through shared GL/Surfman/Zink/Honeykrisp, then shuts down the engine, context
  and fault worker. Child and supervisor exit zero with no faults. All seven
  wired captures and installed m1n1 recovery pass. This is a simple offscreen
  page, not browser-window, network/TLS or persistent-profile acceptance.
- [x] Native72 starts a real Servo browser through the private window carrier
  and shared hardware renderer, loads the local page and publishes four frames
  to the production CPU window server. Public fonts, two GL readbacks, zero
  pending snapshots and clean child/supervisor shutdown are recorded. Seven
  wired captures and recovery pass. This was a bounded-lifetime startup test:
  input and text packet counts are zero; panel visibility was not captured.
- [x] Native77 exercises the real hardware-rendered browser through the private
  carrier and production CPU session/window server. The bounded controller
  verifies public-font surface ink, exactly one DOM `a`, an Apply click,
  Configure600×500 with replacement PresentConfigured/FrameDone, and title-bar
  close. All14 frame acknowledgments complete, snapshots reach zero, child and
  supervisor exit zero with no faults, and init receives the required done
  token. Seven wired captures and recovery pass. Input is scripted and pixels
  are checked in inherited framebuffer memory; this is no physical HID or
  optical panel-timing proof.
- [x] Native83 repeats the scripted browser flow through the ordinary catalog's
  `start=browser` path, genuine APPC registration and common fault supervisor.
  The launcher receives its managed-child retirement acknowledgement, reaps its
  children and exits zero. Six complete captures contain the flow; the final
  capture times out before remote execution. Recovery passes. Launcher-palette
  interaction and physical HID remain separate from this boot-start test.
- [x] The hardware-rendered browser loads network pages over wired Ethernet.
  An HTTPS page from pinkerton, signed by a test CA in the browser's roots,
  passes the scripted typing, click, resize and close flow. `https://example.com/`
  loads through DNS and the public CA bundle. In the VM, a certificate from an
  ungranted CA is refused. Browser starts waited 10 s for the USB Ethernet link:
  without that, pages loaded before link-up failed as unreachable.
- [x] Browser in the full desktop with the AGX owner keeps its profile on the
  USB disk: a page's localStorage written in one boot is read back in the next.
  Its profile is `.apps/oscar-browser-window` in the user's files (`/home` on the disk). The first
  AGX desktops did not unmount cleanly (init refused the graphics drain with the
  AGX owner), leaving the journal dirty; a non-AGX writable boot replayed it.
  Built with `cargo xtask image hallow --browser ... -- --agx`, the desktop ends
  through powerd's SMC restart: init drains with the AGX owner retained, the
  next boot mounts a clean journal, and hallow is back at m1n1 in about 99 s.
- [ ] Longer mixed application/file/network sessions, and launcher-palette
  Browser use on hardware (passes in the VM).
- [x] Retire device VMs on each final private file close, including partial
  initialization failures. Actual 80 device lifetimes and four pixel checks
  pass on one connection. Dynamic state reaches zero while that same process
  remains alive and usable; ordinary CPU Memory aliases survive final close.
- [ ] Accelerate Oscar composition and presentation. Measure the complete
  render-to-display path before retaining performance options or extra backends.
  Native60's private full-frame candidate compared116 frames, but the1,440-frame
  workload exceeded120s. Median render/readback time was1.036s; this includes
  CPU preparation, submissions, completion and copies, not just GPU execution.
  Native62's matching CPU control completes all1,440 acknowledged frames;
  the unverified GPU control completes118 callbacks before the same timeout.
  All fourteen compressed wired captures pass the unchanged8s bound. The
  full-frame GPU candidate is rejected; the production CPU damage path remains.
  Native65 then passes48 exact headless damage frames, and Native66 compares52
  window frames during36 verification updates before display publication.
  Native67 completes the same1,440-update CPU control, with1.938ms median
  callback time; one early wired capture fails and six later captures pass.
  Native68's damage candidate completes only348 callbacks before failure.
  Its warm median callback is472.226ms, including408.212ms accumulated host
  queue-submit time and47.956ms explicit waits. These are host intervals, not
  shader durations. The damage candidate is also rejected for adoption.
  Native73's replacement-only diagnostic captures two complete bounded samples.
  The whole-window callback makes87 Submit RPCs; their exchange round trips
  consume326.863ms of its469.053ms host interval. Native79 joins186 selected
  requests to owner observations: every first dispatch occurs on the next pass,
  with1.034ms median receive-to-dispatch. Pending kind4 means proven-unpublished
  rejection `-16`, not an input-fence wait or GPU duration. The unchanged
  workload again fails its120s bound. A bounded receive-before-poll candidate
  is being tested; selected-request gains alone cannot qualify it. CPU damage
  remains the production path and GPU applications retain hardware rendering.
  The AGX owner then slept a fixed 1 ms between passes, so every GPU call
  waited for the next pass. With each endpoint bound to the owner's wakeup
  (`m2/display` d813c8d3), the same Native85 packet runs the damage candidate
  at 135.6 ms per frame instead of 409.0 ms (918 instead of 363 frames in
  120 s); sync calls return in about 50 µs. Each whole-window frame is still
  87 serialized hardware jobs, so the candidate stays rejected.
  Evidence: `results/apple-m2/m2-display/agxd-wake/native-wake-1/`.
- [ ] Own the internal display through DCP: brightness, blanking, mode/scale
  changes and display recovery. Inherited scanout remains the working baseline.
  Native57 captured matching BootArgs/ADT pairs; offline decoding now accepts
  the pinned allocation padding and exact padded13.5 firmware string. Typed
  resource enrichment now resolves93 register descriptions against the pinned
  translator, retaining unrelated-overlap and unresolved-dependency provenance.
  This supplies neither a live DCP FDT node nor ownership or mailbox authority.
  The schema2 offline qualifier also checks saved RAM field witnesses and five
  raw carveout bounds. Historical reference and layout checks pass; live AIC,
  DART mappings, callback/session custody and backing aliases remain unqualified.
  apple-dcpd drives the running DCP on hallow through its IOMFB endpoint, as
  Asahi Linux does. The kernel adopts the DCP, display and PIODMA DART streams on
  iBoot's tables, which sit in a carveout above the RAM it hands over, and maps
  the display registers into the DCP's DART itself. Start takes about 40 ms and
  power-on under 10 ms; the panel's one mode, 2560×1664 at 60 Hz, is set (the
  firmware reports 8000000b and digital-out state 1: already active); swaps
  complete at the frame (301 in 5.009 s) and iBoot's framebuffer is restored by
  swap, with no DART faults. A backlight value in a swap is accepted but its
  effect was not observed (no camera). Evidence:
  `results/apple-m2/m2-dcp/probe-3g/run-1`, `mode-state-1/run-1`.
  The window server's `scanout` channel presents through those swaps, so a
  GPU-rendered frame is scanned out with no CPU copy: oscar-windowd-gpu on
  Honeykrisp imports the DCP surface and presents through IOMFB for a 60 s
  desktop session at scale 2 without faults, with IOMFB as apple-dcpd's only
  path (`m2/dcp` b18bcba3, `confirm-b18bcba3/gpu-1`; headless start, swaps and
  restore in `confirm-b18bcba3/headless-1`), and the standard desktop still
  boots with apple-dcpd in it (`merge-aa4ba34c/desktop-1`).
  iBoot's display service also drove scanout (`probe-2c/run-1`) and was removed
  once IOMFB covered it.
- [ ] Test rejected work, client death, GPU faults and recovery without releasing
  memory that hardware may still reference.
- [ ] Integrate the AGX owner's own quiesce/stop proof with init's checked
  graphics shutdown. Its existing registry covers launcher/session and gpud;
  application exit or idle client-VM close does not establish AGX owner drain.
  Init now refuses that unsupported drain even after process exit0. The firmware
  epoch remains pinned until reset during current bounded probes.

The inspected Servo shell reference is `port/servo-browser-shell-20261110` at
`19a49473`; its shared GL/Surfman inputs are unchanged from `2c7d6ac3`.
The shared context boundary and required native runtime are integrated here;
the reference shell's window integration continues separately. The D700
candidate uses Zink over RADV, and the M2
uses that same context boundary over Honeykrisp. Direct Asahi Gallium GL remains an alternative to
evaluate if needed, rather than an additional unproven supported backend.
[Zink](https://docs.mesa3d.org/drivers/zink.html) supplies GL over Vulkan;
[Mesa Asahi](https://docs.mesa3d.org/drivers/asahi.html) documents the GPU driver.

The integrated Servo runtime has actual four-CPU ARM64 guest acceptance:
assertion-enabled SpiderMonkey Ion/GC and four recovered Wasm traps, followed
by a real software WebView exercising HTML/DOM/JavaScript/layout and exact
128×96 green pixels with clean shutdown. A configured-profile denial fails
startup. Native64 separately qualifies the simple offscreen page on M2 hardware.
The software window guest additionally checks DOM keyboard input, a click,
resize,15 completed frames and clean close. Native72 establishes hardware
window startup/publication; Native77 adds the bounded scripted interaction
flow with14 completed frames and clean close. Native83 adds the ordinary
boot-start launcher and managed-child retirement route. Palette interaction,
network/TLS and persistent SQLite remain separate gates.
Evidence is in `results/apple-m2/20261110-preflight/servo-m2/native-page-1/`;
the joint runtime/topology CPU checks are in `joint-servo-topology-0f9/`.

GPU lifetime limits: private page-table/dummy pages remain pinned. The latest
isolated 80-device run retains 1,175 table pages/22,052,864 static bytes; software VM rows
stay at two and dynamic backing, mappings, jobs and quota reach zero before
process exit. Physical table reuse and long-session growth remain open.
Bounded software-row reuse and command metadata retirement pass. These results
do not establish read/texture/nonshader or general firmware isolation.
Native56's separate warmed, idle live-VM fixture repeats16 cycles with21 table
pages and1,785,856 retained bytes unchanged. It does not cover sparse-address or
device churn. A64MiB retained-UAT ceiling is integrated as a refusal boundary;
physical table reuse and whole-owner firmware stop remain unproved.

The full desktop concurrency regression now passes in two independent boots:
80 logical device cycles, four pixel-checked frames, device close and a six-second
same-connection check while animated 3D continues. File renderer retirement follows
actual owner quiescence; all fourteen SSH captures and both watchdog recoveries pass.
The owner shares a fixed cleanup budget and indexes exact retained physical/table
metadata, preserving all scalar reads, bounds, levels and custody checks.
The normal combined kernel with Pages retirement and the low-only cutoff also
passes this desktop/GPU regression: wgpu, GL/GLES, Surfman and all80 device
lifetimes complete, with live 3D submissions still observed after178 seconds.
All seven wired captures and recovery pass. This repeat used no camera and
adds no physical-input, whole-owner drain or protection-timing acceptance.

The previously failing 80-cycle phase takes15.18–15.20 s instead of83.15 s;
maximum observed service polls fall from2.54 s to19.1 ms. This measures the existing
combined application workload, not GPU throughput or sustained clocks. Original
500 ms drain,1 s RPC and hardware-operation deadlines stay unchanged. Static
28,508,160 bytes/1,541 table pages remain pinned, and 3D still owns live resources.
The failed unbounded and budget-only cases remain in the evidence archive; the
budget-only case still hit a VmDestroy drain timeout and was insufficient alone.

## Power management

- [x] Native read-only battery/charger state through the existing SMC owner and
  the shared OPWR service. Hallow supplies two fresh generations with all eleven
  typed fields valid: 100%, 13.012 V, 0 mA, 30.2 Celsius and external power online.
  This accepts transport, metadata, units and freshness; external accuracy and
  charger changes need separate checks. See [powerd](../../user/powerd/POWER.md).
- [x] Restricted multi-client OPWR provider, with independent connections,
  reply/freshness checks and source-loss handling. Native CPU-guest tests cover
  concurrency and slow/disconnected peers. Two physical epochs pass independent
  client queries while another connection waits for an observation.
- [x] Common bounded battery/charger watches with independent client cursors,
  coalesced observations and explicit stale/lost/invalid-source states. Host
  and native multi-process fixtures pass. Two physical epochs deliver two fresh
  all-fields-valid observations, preserve cursors after a consumed timeout and
  reuse the same connection successfully. Real charger transitions remain open.
- [x] Shared scoped PMGR owner, with fixed domain authority, bounded parent-first
  force-on and retained state on uncertainty. Actual I2C1/I2C3 domains report
  active through this owner. GPIO power remains observation only.
- [ ] Verify charge/discharge transitions and source changes, external accuracy
  and physical unavailable/stale behavior. One late SSH probe in the combined
  audio/power run timed out without output; the controlled power repeat passed
  all four probes. Its cause remains unknown.
- [ ] CPU frequency and idle states, P/E-core policy, and GPU clocks/power domains.
  Idle cores enter Apple's deep WFI (CYC_OVRD WFI mode 3): steady idle system
  power 9.72 W instead of 11.42 W, three boots each, wired network unaffected
  (`power-wfi-ab/`). Clusters stay at m1n1's states (E 7, P 6). A kernel
  governor was removed: dropping clusters on idle ran blocking IPC at the lowest
  clock (#2026's composition frame 349 ms instead of 98 ms), and runs with it,
  including P held at its top state, lost the wired network
  (`power-idle-ab/`). States above m1n1's and GPU clocks remain open.
- [x] Thermal behavior at the loader's clocks: a 5.5-minute all-core load runs
  at constant throughput, adds about 2.4 W and levels off at 53.9 C on the
  hottest of 112 SMC sensors (`power-soak/`). No dross thermal policy is needed
  at these clocks; revisit if higher P states return.
- [x] Read-only current lid state through the sole SMC owner and common OPWR
  interface. Actual MSLD metadata is one-byte `ui8 ` with flags `0xd0`; two
  independent clients read the open lid and reuse a connection after a consumed
  timeout. All four SSH captures and watchdog recovery pass.
- [ ] Physical lid transitions/notifications, power-button events, wake sources
  and user-visible power policy. SMC notifications (`NTAP=1`) now carry power
  button and lid events to powerd. On hallow a button press ended the session
  and powered off (user report, two runs); lid and battery lines are unconfirmed. New SMC/MTP startup and lid-query coexistence
  pass in the combined desktop; a fresh physical input matrix is still open.
- [ ] Coordinated suspend/resume across cores, timers, interrupts, memory
  translation, firmware services and all active device owners.
- [x] Normal restart through the SMC at the end of a session. init finishes the
  disks, then powerd asks the sole SMC owner for Linux's `MBSE=rest`, `phra`.
  With a 20 s session, hallow returns to m1n1 after 27.5 s and 27.6 s; the
  kernel watchdog path on the same Image takes 37.7 s. Evidence:
  `power-smc-session/` under the run's primary results.
- [ ] Power-off (`MBSE=offw`, PMU boot stage and shutdown flag, `off1`) turns
  hallow off, but it starts again at once (two attended runs). The second run
  set and read back the PMU flag. Now the button acts on release and
  notifications are turned off first, as Linux does; this needs another
  attended run. Evidence: `power-attended/`.
- [ ] RTC-backed UTC and time continuity across sleep and independent boot.
  Tethered loading currently supplies UTC from pinkerton.

The shared coordinator's dependency order and retained-failure rules are
implemented. Host tests, cross-builds and an actual CPU-guest service pass;
the Deck's existing suspend path is unchanged. Apple entry/wake and complete
owner quiescence are unavailable, so suspend is rejected before pausing devices.
The separate terminal-restart path now has CPU qualification through production
init and the sole SMC owner, including readiness failures and early child death.
It accepts only a minimal RAM-resident graph. Physical SMC command completion,
reset coverage and observation distinct from a panic/watchdog reset remain open;
this does not admit normal desktop restart or sleep.
Native55 adds a matched inhibited-kernel pair: the no-request control returns
after66.984s and the fixed SMC-request cohort after7.472s, using the same Image
and four executables. SMC publication/acknowledgement and reset-domain coverage
remain unobserved. The integrated private terminal-custody prototype passes39
CPU guests and preserves admission/resources irreversibly, but ends in
`ResetHeld`; it supplies no physical reset backend, firmware stop or DMA drain.
The separate reviewed five-ELF qualification now supports a held prefix with
no actuator and a reset-after-matching-seal continuation, each with its own
no-request control. Both retain the original epoch and two-second request
deadline after a fixed five-second startup allowance. CPU guests and loader
controls pass; the combined-source packets and physical held trial remain
separate gates. Platform restart via `phra` is an explicit architectural premise,
not proof of DMA cessation, reset-domain coverage or reusable RAM.

Native84's separately observed held graph retains47 original bootstrap slots,
including two nonduplicable capabilities, without changing rights or opening
descriptors. Init commits epoch1 and its14 known records/12 live owners before
AGX IPC; real AGX sealing, a validated matching `CustodySealed`, and requester
`ResetHeld` are captured in order. Three complete captures agree; one pre-exec
timeout remains a capture failure. The earlier Native80 duplication refusal is
preserved. This accepts retained custody and admission sealing for the admitted
graph, not a kernel-wide census, firmware stop, DMA cessation, reclamation or
reset. The actuator is absent; ordinary watchdog recovery supplies no restart
causality proof. Evidence: `power-terminal-retained-next/agx-observed-held-native-2/`
under the run's primary results.

## Audio

- [x] Source-qualified J413 amplifier-control inventory through shared PMGR and
  a read-only AP GPIO view. On hallow both I2C controllers report revision6,
  the four I2C pins use mux1 and shared AP88 shutdown is asserted. Direct and
  derived writable-map attempts are denied. This test initializes no controller
  and sends no codec transaction. A second physical inventory reads MCNT0 and
  SADDR0 on both controllers, with CTL `0x904` and SMSTA `0x10106`; the shared
  amplifier shutdown remains asserted.
- [x] Passive J413 NCO rate encoding and rational readback, checked against
  40,983 pinned Linux C vectors, host tests and native compilation. This performs
  no clock enable or MMIO and does not establish a measured audio sample clock.
- [x] Separate controller-only reset/configuration on both amplifier I2C buses.
  Exactly four source-defined IMASK/CTL stores complete in164 ms, with82 fresh
  power/pin admissions. Both CTLs change `0x904`→`0x90f`; SMSTA `0x10106`, empty
  FIFOs, slave mode and AP88-low remain unchanged. Four SSH captures and recovery
  pass. This sends no codec request and establishes no speaker-protection lease.
- [x] Typed kernel shutdown-low authority, one-use epoch/lifecycle checks and a
  CPU0 timer callback. The native fixed 100 ms check keeps AP88 `0x76a02` and
  GPIO power `0xff` unchanged; its low-store readback completes5.25µs after the
  deadline. Bad-epoch rejection and close pass. This is one already-low register
  observation, with no native high or physical speaker-mute timing admission.
- [x] Guarded read-only transport inventory on the normal combined kernel.
  Hallow returns 73 timestamped PMGR/GPIO, SIO DART and NCO observations, saves
  and reads back the private snapshot, completes four wired captures and returns
  to m1n1. ADMAC and six MCA/switch groups are skipped because their power
  guards fail. Existing SIO DART configuration must be preserved; this accepts
  no audio transport, clock rate, feedback or protection behavior.
- [x] Native SID2 deny-only transition while ADMAC stays off and AP88 stays low.
  Run 52 passes the corrected one-use descriptor handoff, syscall118 and the
  independent54-word audit: only TLB_OP, SID2's TCR and its enable bit change.
  All169 advances/170 queries finish on time and the owner parks retaining its
  handles. Four wired captures and installed m1n1 recovery after67.188s pass.
  This establishes the fixed deny transition, not a device DMA transfer,
  fault-injection, drain, codec, playback or native-high protection proof.
  Native59's separate muted-wake attempt returns `Guard` before attempting the
  PMGR power store. All four wired captures and recovery pass. The exact failed
  deny/fresh-guard stage remains unknown.
- [x] Native63's separate muted ADMAC power/RO-size prefix passes under the
  unchanged deny guards. The run completes 20 fresh guard generations. In the
  54-word before/after snapshot, only the PMGR leaf changes `0x200`→`0x2ff`;
  AP88 remains `0x76a02`, SID2 TCR remains zero and
  ERROR_MASK remains zero. Both raw size words are 16,384. Four complete wired
  captures and recovery pass. Native59's refusal did not recur; its cause is
  still unknown. This accepts no DMA mapping/start, capture/playback, codec,
  sample clock, SRAM geometry, electrical mute or protection timing.
- [x] Native71 observes one private NoHigh timer/Low event while interrupted
  in the exact audited zero-stack memcpy leaf of the read window. The same
  receipt appears in four complete captures: epoch1, Low1/High0 and readback
  5.292µs after the original deadline. Exact-ELF classification and recovery
  pass; the paired normal control has no private marker. This is one observed
  software/register event, not electrical mute or a worst-case timing bound.
  Physical stack, High, paging, SError and remote-Gate behavior remain open.
- [x] Codec identification inside a bounded kernel muted-init window. Native89
  raises AP88 through the new `apple-audio-muted-init` capsule (one window per
  boot, no RENEW) with NCO, MCA and ADMAC unpowered. All four amplifiers
  (`0x38/0x39/0x3b/0x3c`) answer by +19.2 ms with REV_ID `0x30` and PWR_CTRL
  `0x1a` (software shutdown). Without a REVOKE, the kernel's deadline cut starts
  0.5µs after the deadline and reads AP88 back low 4.7µs after it. Four captures
  and recovery pass. These are register observations, not acoustic or electrical
  mute timing. Evidence: `audio/muted-init-native-1/acceptance.json`.
- [x] SN012776 muted initialization inside the AP88 window. Native103 applies
  the pinned Linux probe sequence (software reset, interrupt masks, J413 I/V
  sense slots, brown-out source and presets, six Apple quirks) to all four
  amplifiers by +107 ms; each reads back PWR_CTRL `0x9a` (software shutdown)
  and its sense slots. The kernel cut follows the deadline by 4.2µs. Evidence:
  `audio/muted-init-native-4/acceptance.json`.
- [x] Silent speaker transport with AP88 held low. With the on-request
  `apple-audio-playback` capsule, Native98 installs SIO DART stream 2
  translation while ADMAC is unpowered, runs NCO1 at 12.288 MHz, powers MCA1
  and routes both speaker BE ports to FE cluster 1. ADMAC channel 4 streams a
  zeroed 4 × 16 KiB ring: 28 periods in 300 ms, no errors, 10.666 ms per period
  (48.00 kHz); report counters advance 256,000 ticks of 24 MHz per period. The
  amplifiers stay in hardware shutdown throughout. Audio boots use the bundle's
  RAM root and wired SSH only. Evidence: `audio/transport-native-3/acceptance.json`.
- [x] Protected speaker lease loop, amplifiers muted. Native108 starts the
  speaker and sense transports with AP88 low, then in the kernel's 250 ms window
  sets up all four amplifiers in mute (TDM slots per macaudio) by +135 ms and
  starts sense capture on ADMAC 11. Each contiguous 4096-frame capture with four
  gain readbacks renews the lease (first with 22 ms to spare, four in all); after
  a planned stop the kernel cuts AP88 2.6µs past the deadline. Evidence:
  `audio/lease-native-1/acceptance.json`.
- [x] Live I/V sense under the lease, amplifiers active at muted volume.
  Native133 powers the amplifiers' V/I sense (PWR_CTRL bits 3/4) and keeps all
  amplifier interrupts masked: the owner has no AP11 handler, and an unmasked
  one starved the system in Native128. All eight sense channels are live
  (RMS 7–33 counts, peaks ≤139). After two muted renewals the amplifiers go
  active with DVC read back at mute and zero samples; three more renewals pass
  the live-sense gate, then the kernel cuts AP88 2.7µs past the deadline. With
  sense dead (Native117) the gate refused renewal and the kernel cut AP88. Only
  derived sense values are logged; audio boots end with the SMC restart.
  Evidence: `audio/lease-native-5/acceptance.json`, `lease-native-2/`.
- [x] Low-level unmuted speaker playback under the Asahi thermal model.
  `dross-speaker-model` (pinned speakersafetyd a87e6da, qualified natively)
  runs as its own process and receives each 4096-frame I/V block as a frozen
  read-only copy. Native149: after a muted first period the model's limits
  (−12.5 dB woofers, −19.6 dB tweeters at warm startup) admit −20 dB, the
  amplifiers play a −20 dBFS 750 Hz tone, and live sense carries it (woofer
  I/V RMS ~170/195 counts). Every period needs a model decision (3.3 ms),
  verified gains and clean documented fault latches to renew; when the
  four-block custody ends the kernel cuts AP88 2.3µs past the deadline.
  INT_LTCH1 `0x02` and INT_LTCH1_0 `0x19` are TI-reserved bits present from
  reset and unaffected by a latch clear. Evidence:
  `audio/model-native-2/acceptance.json`, `model-native-1/`, `model-qualification-5/`.
- [x] Continuous protected playback and the shared audio service. Native171:
  the recycling custody ring keeps 1,407 contiguous model-gated periods for the
  planned 120 s (sample clock at most 168µs ahead of nominal, about 1.4 ppm),
  then the kernel cuts AP88 4.3µs past the deadline. In a second boot a native
  client streams through audiod v2 (stream, factory and volume-control
  endpoints, mixed in apple-audio): speaker sense follows the system volume
  (level 100 → woofer I/V RMS ~169/195, 46 → ~18/20, about −20 dB; mute → noise
  floor). The user heard the tone on the speakers. Evidence:
  `audio/continuous-native-2/`, `audio/service-native-2/`.
- [x] An application with sound under the model, for a desktop session of
  hours. In a daily-driver run, QuakeGL streams through the launcher's audio
  factory (1,679+ writes). Sense RMS rises from an idle 6–9 to 51–114 at DVC
  −20 dB and system volume 50, and every period renews. The speaker owner
  sleeps between polls. At its nominal rate the NCO runs 1.4–2.1 ppm fast
  against the system clock; trimmed 4.4 ppm slow it runs 2.3 ppm slow. Either
  way the lag of each capture behind its nominal stamp drifts without bound:
  fast, the 30 ms lead bound stops renewal after about 6 hours; slow, the
  model's 20 ms decision budget does after about 2. The owner therefore switches
  between the two rates to keep the lag between 1 and 4 ms. A live switch while
  playing at volume 100 kept every renewal and raised no amplifier fault.
  Evidence: `audio/quake-daily-b869dfc6/acceptance.json` (run
  `daily-driver/hallow-b869dfc6-test-1/`), `audio/ratematch-native-1/`.
- [x] apple-audio restarts on a running session. `ship.py --restart apple-audio`
  replaced the driver twice on one boot: each stop cut AP88, returned the MCA and
  NCO clocks to their boot state and handed over the DMA domain and buffers. Each
  new run re-claimed the kernel cutoff and unmuted under the model 3 s later.
  Earlier attempts stalled CPU 0 reprogramming clocks left running, until the
  watchdog reset hallow; MCA0 is now powered and read back too. Idle, nothing
  playing: apple-audio uses 1.3% of a core (it was 15.7%) and the speaker model
  0.6%. Evidence: `audio/restart-280d-1/`, `audio/restart-280d-2/`.
- [x] A crashed apple-audio gives the speakers back without a reboot. A shipped
  build panicked with ADMAC running and no handoff; the kernel stopped all 24
  ADMAC channels, read every descriptor ring empty and released SIO DART stream
  2 (before, it stayed reserved until reboot). Init's next start created a new
  domain 7 ms later, re-claimed the cutoff, renewed and unmuted 3.0 s after it
  started, as clean restarts do; no DART fault on the boot. Evidence:
  `audio/sio-reclaim-8eb7016a-1/`.
- [x] Restarts under load renew with margin. The muted-init window allows 246 ms
  to the first renewal; at 100 kHz the four amplifiers' setup took 134 ms of it
  and renewal 1 came at +232 ms, and under Quake with the broker two restarts
  missed it (+245.5, +249.1 ms; `session/run-301-efd35d62`). With the buses at
  iBoot's 375 kHz and the window's codec delays spun, the setup takes 48-57 ms
  and renewal 1 comes at +141 to +150 ms: boot plus five restarts under Quake
  with its stream handed over each time, one after a launcher restart, every
  run unmuted, no I2C fault. The window's 2 ms sleep took 2.01-2.07 ms on that
  boot. Evidence: `audio/window-ea7dc15d-1/`.
- [ ] Apple audio transport/DMA, clocking and codec control, adapted to native
  audio services rather than the existing Intel HDA hardware backend.
- [ ] Headphone output, jack detection/routing and volume. The CS42L84 at I2C3
  0x4b does not answer: it is held in reset (nub GPIO 12, high to run), and no
  capsule grants that pin yet. Evidence: `audio/jack-native-2/`.
- [ ] Internal speaker feedback, protection and DSP, including a fail-closed
  amplifier path when protection stops responding.
- [x] Internal microphone capture through the AOP. `apple-aop` holds the on-request `apple-aop` capsule (the AOP's
  ASC, mailbox, boot-argument SRAM and its own ADMAC and DART, none shared with the speaker path), boots RTKit 12
  and configures the three PDM microphones as Asahi's `aop_audio.rs` does. Mic run 2: iBoot leaves the AOP stopped
  and its DART free; `aop-audio` is ready 114 ms after start; a 2 s capture is 96,000 frames of three-channel `f32`
  at 48 kHz, RMS -68.8/-68.5/-68.7 dBFS in a quiet room with no implausible samples. The same through the broker's
  `microphone` service (S16, 0 dropped), with `microphone/state` reading 0, 1, 0 around it; a view without the
  microphone rule is refused. The microphones are powered only while a session captures; checks log levels and a
  spectrum and keep no audio. Evidence: `results/apple-m2/mic/run-2/acceptance.md`. See
  [the owner's notes](../../user/apple-aop/README.md).
- [x] The microphone owner restarts on a running system. Mic run 5: `initctl restart apple-aop` hands the running
  AOP, its DMA domain and 16 buffers to the next run in 24 ms, and a capture through the service passes after it.
  A halted AOP does not start again, so a restart never halts it. Evidence: `results/apple-m2/mic/run-5/result.md`.
- [ ] Microphone processing (beamforming, gain); a recording made in the Recorder app on hardware; a shell
  program's capture after the user's answer to the permission prompt.
- [ ] Capture, cancellation and latency. Playback, mixing and application
  streams are done (above).

Speaker protection is part of the hardware contract. Asahi's
[audio documentation](https://asahilinux.org/docs/sw/audio-userspace/)
describes amplifier feedback, thermal protection and interlocks. A low-volume
test alone does not establish the protection path.

The [native model adapter](../../toolchain/speaker-safety/README.md) now reuses
the pinned Asahi J413 thermal code and configuration, with conservative warm
startup. The shared native guard requires continuous sample coverage, fresh
epoch-bound decisions, sufficient actual gain readback and an independent
250 ms timer proof. The model and guard pass together in a native CPU guest;
the guard also has 22 host tests. These are policy/model checks with synthetic
feedback and readbacks. MCA/ADMAC/DART, clocks, I2C, admitted high-state timer
enforcement, physical amplifier mute and board DSP still need implementation
and acceptance.
The actual AP88-low observation deliberately stops codec initialization. The
observed controller status `0x10106` also needs source qualification before any
future initialization changes the conservative accepted-status mask. Neither
an output latch observation nor a CPU model test proves speaker protection.
The [protected-audio design](../../user/apple-audio/PROTECTION.md) records the
Asahi userspace boundary, real feedback/clock/DART dependencies and required
independent physical cutoff. A generic Timer's EXPIRED signal cannot silence
the amplifiers by itself. Pinned m1n1 names status bits `0x106` as STE/DCO/DDO;
their write semantics still need qualification before admission changes.
The [speaker feedback contract](../../user/apple-audio/IV.md) records the
source-qualified channel order, slot positions, gain units, physical-readback
requirements and muted-bootstrap prerequisites. Its model inputs do not
establish actual I/V samples or codec state.
The private feedback IPC bridge also passes a native CPU guest: copied RAM,
read-only delivery, digest/correlation checks, bounded backpressure and deadlines
are exercised against the Asahi model. Timing remains modeled, and the fixture
uses real IPC within one process; physical capture and cross-process service
integration remain separate work.

The integrated [kernel cutoff](../../abi/src/audio_cutoff.rs) passes 42 model
tests and 12 actual four-core guest wrapper cases, including owner death, a
remote close racing a RAM high operation, stale-epoch rejection and timer
expiry. The [native low checker](../../user/apple-audio/tools/cutoff-low-check/README.md)
then passes on hallow with the normal kernel. Its observed5.25µs readback
lateness is not a worst-case bound or electrical mute measurement. The
architecture audit found long IRQ/FIQ-masked map, copy and teardown paths;
placing a callback before ordinary timer work does not bound those intervals.
Those paths, GPIO retention and real codec behavior must be qualified before
native high authority. Evidence is under
`results/apple-m2/20261110-preflight/audio/cutoff-integration-2/` and
`audio/low-checker-1/native-1/` in that run.

Audio transport still needs a shared-SIO mapping/allocation contract beyond the
qualified fixed SID2 deny operation. Current USB/ASC takeover does not admit
transport alongside other active SIO users. The referenced ADMAC stop
path does not poll a transaction-drain acknowledgement. An initial
allocation-only scope must deny reclaim until a valid release boundary exists;
current PrivateDma WRITE authority also permits explicit reclaim. These are
engineering constraints under the agreed retain-on-uncertainty policy.
The RAM-only permanent16KiB RootPin and authenticated PMGR enrollment paths now
pass CPU qualification. Native81 refuses in the preceding deny advance with
call error `-12`, cached phase12/error5 (first-scan Admission) and zero attempted
stores. Its `ceef44af` binary predates the cached-admission decoder, so the
refused word is unrecoverable. Native86 boots the `1fc915f6` packet, which has the
decoder: the deny reaches phase11 after169 advances, both enrollment generations
complete (944 loads, 16KiB root, zero stores) and ADMAC powers with RO sizes
16,384. The refusal did not recur; treat it as an intermittent first-scan
admission that the decoder will name if it returns. DART publication, translation
and DMA activation remain unavailable. Evidence: `audio/sio-enrollment-native-1/`
and `audio/sio-refusal-native-1/acceptance.json` under the run's primary results.

## Internal storage

- [x] Source/CPU ANS2 inventory, namespace decoding and bounded read-only block
  planning, plus a dormant RO inventory capsule and negotiated ADT collector.
  These activate no hardware executor. Same-boot metadata, power/access review,
  firmware retention and exclusive ownership precede Identify or block reads.
- [x] Read-only GPT read through the installed proxy's m1n1 NVMe calls
  (`boot-storage/gpt-1`): four partitions and the 499,290,112-byte gap after the
  Dross stub. iBoot leaves ANS powered with its CPU stopped.
- [ ] Native ANS owner with RTKit, NVMMU/SART controls and bounded queues/reset.
  `apple-ans` booted ANS's RTKit with SART-allowed buffers, enabled the controller,
  passed Identify (controller) and put the coprocessor to sleep; the namespace list
  is unsupported, so namespace 1 is used. The GPT read check is next.
  The internal SSD is not an ordinary PCI NVMe device for driver integration.
- [ ] Read-only device/partition identification and hash verification.
- [ ] Partition-bounded block authority and an agreed dross data layout that
  preserves macOS, boot policy and Recovery.
- [ ] Writes, flush, reboot readback, independent filesystem checks and controlled
  interruption recovery on designated dross storage.
- [ ] Provide the dedicated dross data filesystem selected for initial internal
  storage. APFS file access is deferred; storage encryption remains a separate
  policy and implementation question.

## Wi-Fi

- [x] Scoped read-only PCIe inventory with real writable-map rejection. Hallow's
  port0 reports link down with neither UP nor BUSY set; no ECAM read follows.
- [x] Actual shared SMC radio control discovery: decimal13 is `gP0d`, with
  four-byte `ui32` metadata/flags `0xf0`, output mode and a low output latch.
  ReadState does not change pin mode or level, establish rail voltage or prove
  radio readiness.
- [x] Execute the bounded cold-link sequence through separate PMGR, AP166 reset
  and sole SMC owners. Actual pin/rail-command/refclk readbacks and all eleven
  typed register actions complete; link UP arrives after398.79ms. Three SSH
  captures and installed-m1n1 watchdog recovery pass. Root bridge identification
  succeeds; the first run stops at its all-zero bus-number register.
- [x] Assign only the fixed root bridge bus tuple0/1/1 and identify both PCI
  functions: Wi-Fi `14e4:4433`, Bluetooth `14e4:5f71`, PCI revision7, both
  COMMAND0/BME off. The root `0x18` write reads back exactly; COMMAND, BAR0/1,
  MSI configuration and all64 raw requester routes remain unchanged. This
  second run trains in392.04ms, passes three SSH captures and returns to m1n1.
- [x] Size the Wi-Fi BARs with all COMMAND registers zero, then restore their
  exact inherited values and audit the whole shared PCI group. Hallow reports
  BAR0 64 KiB and BAR2 16 MiB. Four SSH captures and watchdog recovery pass.
- [x] Assign the measured BARs and fixed bridge windows, enable only memory
  decoding, and identify the chip through one read-only BAR0 register page.
  Hallow returns raw `0x10074387`: chip `0x4387`, backplane revision7, package0,
  SoC type1. BAR0 bus `0xc1000000` maps to CPU `0x6c1000000`; BAR2 is assigned
  `0xc0000000` and remains unmapped. Bluetooth, MSI and requester routes stay
  unchanged; BME stays off. Three SSH captures pass, one times out during key
  exchange, and watchdog recovery succeeds. This accepts chip access only.
- [x] Preserve actual loader Wi-Fi metadata privately: antenna SKU `X0`, board
  ID `0x28`, the six-byte MAC and 2,216-byte calibration blob. This read-only
  m1n1 operation changes no radio state.
- [x] Complete actual topology and OTP capture through the
  [private RAM exporter](../../user/pcid/apple/OTP.md). Hallow's EROM at
  `0x18105000` has 190 words and 31 components. The unique GCI at `0x18010000`
  advertises 8 KiB and covers all 368 OTP halfwords. Native loads, final shared
  group audit/selector restoration and save/readback pass. SYS_VENDOR identifies
  C2, module `TPHN`, vendor `u`, version `4.7`. Earlier20/153-word diagnostics
  exposed two overly strict parser rules, corrected against the pinned scanner.
- [x] Match actual module/antenna data to the four prepared hokkaido firmware
  assets, including exact raw-input equivalence after Asahi normalization. See
  [asset admission](wifi-admission.md). This admits file coverage only.
- [x] Prepare the device NVRAM representation offline: platform MAC replacement,
  ordered entries, boardrev default, NUL padding and complemented length token.
  The actual template/MAC and 73 other accepted inputs match the pinned C
  implementation; 19 strict malformed/unsupported cases are rejected. The
  resulting 13,412-byte actual blob has not been sent to the device.
- [x] Capture PCIe0 DART geometry and fixed-register state through the guarded
  cold-link owner. The native 124-word snapshot reports 16 streams, 16 KiB pages,
  36-bit physical and 32-bit I/O addresses. All stream enables are zero, all 16
  TCRs are 1 and all 16 TTBRs are 0. Private save/readback, four wired captures
  and watchdog recovery pass. This is an observation, not a measured device
  stop or permission to reclaim backing.
- [x] Initial retained PCIe DART mapping with the fixed kernel owner and
  six-window caller. Run 50 creates the domain and maps 16 KiB at IOVA `0x4000`,
  retaining backing through watchdog reset. One initial discovery sweep fixes
  run 49's changing root status while preserving later raw comparisons and the
  original deadline. Four wired captures pass; installed m1n1 returns after
  66.997 s. This does not prove a device DMA transfer or DMA cessation.
- [x] Offline CR4 bank decoding and firmware/NVRAM placement checks, matched
  against 2,304 pinned C/Rust vectors. The implementation performs no MMIO.
- [x] Native59's distinct cold deny-only epoch: all16 TCRs change1→0, all
  TTBRs remain0 and stream enable changes0→`0xffff`;49 bounded attempts finish
  with1.391s left on the original deadline. Complete447-word before/after
  receipts agree across two captures. Later config-log streaming exceeds8s;
  watchdog recovery passes. There is no MAP conversion, BME/MSI/RID enabling,
  firmware or RF. This qualifies installation/readback, not all-requester or
  continuous-reset enforcement.
- [x] Native63's same-epoch topology continuation passes before the original
  deadline, with 1.129s remaining. Complete 190-word EROM capture and reread
  agree; the selected CR4 wrapper reads IOCTL/reset `0x21/0`, and all three D11
  wrappers read `0/1`. Four complete wired captures and recovery pass. These
  are guarded observations, not a passive receipt or RAM capacity measurement.
  The typed Passive1 kernel prefix and private caller are integrated. Its
  bounded waits restore caller DAIF and do not force interrupt delivery.
  Native69 returns early without a BEGIN, topology or Passive1 receipt. Wired
  logs end Wi-Fi reporting before the unobserved PMGR/group-guard/BEGIN boundary;
  other services continue. Recovery is verified, but the cause and reached
  phase remain unknown. Cached progress instrumentation precedes another trial.
  Native76's separate BEGIN/CHECK-only progress control completes49 stores
  and retains the deny-only state, with447-word before/after snapshots and
  1.390s left in the original2s budget. Progress observes kernel entry and
  successful terminal return; four wired captures and recovery pass. It runs
  no topology or Passive1 and does not diagnose Native69. Native78's separate
  topology progress prefix captures the matching190-word EROM reread and
  CR4/D11 observations with1.117s remaining; two captures are complete and two
  fail transport. It runs no Passive1 stores. Native82's Passive1 cohort returns
  early after41.707s without a usable guest log. A snapshot-helper return alone
  proves neither its contents nor that BEGIN/topology/Passive1 was reached.
  Installed recovery is verified; the cause remains unknown. The next paired
  control changes only the mode to topology, with the same Image and actors.
  Core mutation, reset and RAM discovery still need their own native gates.
- [x] Running driver: `apple-pcie-link %mode=wifi` with `driver/apple-wifi`
  (see its README). Run 8 on hallow, from m2/wifi 66532c5: CR4 halt and D11
  disable, the PCIe2 watchdog reset and CR4 RAM sizing (16 banks, 0x1f9000);
  firmware/NVRAM/seed download in 0.55 s; firmware 20.10.1214.0.8.7.210 up
  620 ms after CR4 start; DMA-index rings, polled MSGbuf; CLM, txcap and
  calibration accepted. Evidence `results/apple-m2/wifi-pcie/run-1` .. `run-8`.
  The earlier whole-machine stalls were non-posted (nGnRnE) stores to a PCIe
  BAR; the kernel now maps the Wi-Fi BAR windows posted (nGnRE), as Linux does.
  The Wi-Fi requester is routed to DART stream 0 (RID2SID) before bus mastering.
- [x] Scan and WPA2-Personal join: escan (scan_ver 3) finds 43-45 BSS on 2.4
  and 5 GHz; the firmware supplicant joins a WPA2/WPA3 transition network on
  5 GHz with a host-derived PMK (PBKDF2, 262-byte `brcmf_wsec_pmk_le`), wpaie
  and MFP chosen from the AP's RSN element.
- [x] OETH/Netstack3 data path: a second `unix-netd` on the Wi-Fi link gets a
  DHCP lease, resolves example.com and fetches it over HTTP (200, page title
  checked) through its own broker view (`wifi-http-check`).
- [x] Interrupts: the kernel grants the function's MSI (AIC 793) under the
  PCIe fault scope; the owner routes it before host-ready and sleeps on it
  and on OETH. TLS and measured transfers: `--check tls` downloads 3 x 10 MB
  from speed.cloudflare.com with certificate checks. Same session, one boot
  each: polling 56-66 Mbit/s, MSI 72-76 Mbit/s (2709 interrupts).
  Evidence `results/apple-m2/wifi-pcie/runs-14-19.md`.
- [x] Common Wi-Fi control API (`wifi/control`): scan, join, disconnect and
  radio off/on with automatic rejoin (5.5 s, run 13), saved networks on the
  device.
- [x] Power save: PM_FAST with brcmfmac's 2 s `pm2_sleep_ret` after the
  interface comes up and after radio on (firmware default was PM_OFF).
  Associated and idle, 9.99 W against 10.13 W with PM_OFF; HTTPS 80-90
  Mbit/s with it on; ping median 3.7 ms. Suspend participant
  (`power-participant`, powerd's PMQ1/PMR1): PM_MAX with the link up, then
  PM_FAST again (PM_MAX: 9.97 W idle, 10.01 W at 1 Hz ping, ~70 ms latency).
  Evidence `results/apple-m2/wifi-pcie/run-21.md`.
- [x] Radio power-down: Wi-Fi off cuts the chip's rail (AP166 PERST, LTSSM
  stop, SMC gP0d low; SMC radio `EnsureOff`), radio on retrains the link
  (fresh PORT_INTSTAT link-up event), restores the endpoint and starts the
  firmware again; the DART domain, port MSI and RID2SID stay. Three cycles in
  one desktop boot: off in 126-134 ms, 9.96 W off against 10.13 W connected
  idle (PM_FAST); firmware up 1.8 s after the rail, rejoin 7.2 s after radio
  on. Firmware down alone (the old radio off) saved nothing over PM_FAST
  idle. Suspend uses the same power-off (untested on hardware: needs the
  lid). Evidence `results/apple-m2/wifi-pcie/run-22.md` .. `run-25.md`.
- [x] 30-minute soak on the standard `--wifi` desktop (`--wifi-check soak`):
  radio off 20 s every 5 min, 5 cycles twice, rejoins 7.1-8.2 s; Wi-Fi
  owner 37.0 MB and netd 20.1 MB resident throughout (no growth). A rejoin
  that the AP followed with a disassociation made the link flap (stale join
  events), fixed in 2d0512b2. HTTPS over Wi-Fi: no drops between radio and
  netd; 6 Mbit/s from a 180 ms-away server (netd's fixed 128 KiB TCP
  buffers), 72-90 Mbit/s
  from a near one. Evidence `results/apple-m2/wifi-pcie/run-26.md` ..
  `run-28.md`.
- [ ] WPA3-SAE join on an SAE-only network; reconnect after an AP drop on
  hardware (the firmware events are handled, untested).
- [ ] Reconnect, radio disable, power management and Bluetooth coexistence.

The [Deck Wi-Fi driver](../../../driver/wifi/README.md) targets Realtek RTL8822CE.
Its native services and network integration are references; it is not the M2
Broadcom hardware implementation.

The [common control/profile API](../../user/wifi-control/PROTOCOL.md) and
[Apple firmware codecs](../../../driver/apple-wifi/README.md) are implemented.
They use existing OSCP framing and OETH data, retain credential authority, and
qualify MSGbuf/events/escan/OTP bytes against pinned C sources. Sixty host tests,
independent C/Rust vectors and cross-builds pass. Apple PCIe/DART/MSI execution,
runtime firmware loading and radio/association acceptance remain open; no native
Apple radio service is running yet.

The public Apple recovery image has also been verified against its component
digest and used to prepare 20 unselected BCM4387 firmware candidates. Pinned
Asahi preprocessing and source-file hashes are recorded; the image was mounted
read-only, detached and deleted after extraction. Candidate pruning is not
proof of coverage for an unknown module variant. Actual42 supplies the missing
TPHN/u/4.7/X0 identity; the exact raw inputs match the prepared board-only
files. Device NVRAM packing then passes an offline C/Rust comparison; calibration
upload and regulatory acknowledgement still precede operational RF. Evidence is
`results/apple-m2/20261110-preflight/wifi-firmware-source/`; the physical
diagnostic and private loader fixtures are under `wifi-otp/` in that same run.

The [cold-link gate](../../user/pcid/apple/LINK.md) owns fixed port/PHY and root
bridge pages. The initial root bus assignment writes register`0x18` in trusted
code; the kernel grants the whole page. Version4 additionally permits fixed measured
BAR/window/selector and memory-decode actions in trusted code, with halfword
COMMAND stores that preserve adjacent status. Bluetooth ECAM and the first
4 KiB BAR0 page stay read-only. Version5 adds two read-only DART pages for the
accepted inventory. Version6 removes those raw DART grants and adds a separate
kernel-owned mapping scope for one-use initial boot. Its first native claim is
refused as recorded above. Whole-page config authority remains part of the
trusted owner. It uses the
[AP166 owner](../../user/apple-pinctrl/README.md),
[PMGR owner](../../user/apple-pmgr/README.md) and the sole
[SMC radio endpoint](../../user/apple-smc/RADIO.md); applications receive none
of those mechanisms. No MSI, requester route, BME, firmware or DMA
operation belongs to this gate. A possibly effective change retains all owners
until watchdog reset, including on timeout or an unexpected readback.

## Independent boot and deployment

- [ ] Boot without pinkerton or the development cable, using an external data
  disk initially and keeping macOS available.
- [ ] Version kernel/modules/firmware, persist identity/settings and provide
  update rollback and recovery. RTC-backed time remains a power-service item.
- [ ] Add module packaging headroom. The current48-slot packer carries44 entries
  in the accepted desktop/power image. This is separate from IPC's64 handles
  and init's128 local handles.

## Additional hardware

These items are separate from the active main bring-up checklist above.

| Item | Current position and remaining work |
| --- | --- |
| External displays | USB-C DisplayPort, detection, routing, modes and audio; define the initial monitor/dock combination. |
| USB3 and hotplug | Port 1 runs at SuperSpeed: apple-usbd reads each port's CD3217 over I2C (plug, orientation, role, DisplayPort pin assignment) and sets the Type-C PHY and DWC3 up for it in Linux's order, with m1n1's calibration tables. The Anker hub's USB 3 side (`2109:0817`) and its card reader enumerate at SuperSpeed beside DisplayPort pin assignment D; the Cruzer is a USB 2 stick. A 64 MB download ran at 42 Mb/s and a 16 MB Cruzer read at 3.7 MB/s (`results/apple-m2/m2-usb3/run-2-usb3`). A cable change removes the devices and rebuilds PHY and controller; that path, an orientation flip and hosting on port 0 have not run on hardware. Port 0 serves only keyboards and mice. |
| USB-C power and USB4/Thunderbolt | Power negotiation, roles, controllers and tunneled-device isolation need separate work. Preserve the development cable's role during tests. |
| Bluetooth | Running (results/apple-m2/bluetooth/run-11, run-12): `apple-bluetoothd`, its own process beside the Wi-Fi owner, boots the Hokkaido firmware, brings up HCI 5.3 and serves `bluetooth/control`; one discovery listed 31 LE devices while Wi-Fi joined and fetched over HTTP in the same boot. Part of the standard image with Wi-Fi. Open: no function-level reset (it breaks BAR2), so a restart needs a chip power cycle; no BR/EDR device answered the inquiry; LE pairing and connections are built and VM-tested, not yet tried with a real device; bonds kept in memory only; no HID input yet. |
| Webcam | Working (`m2/camera`): `apple-isp` boots the ISP firmware, identifies the IMX558, loads its calibration and streams NV12 at 1920x1080, 1280x720 or 640x480 through the camera service, which only programs with `camera` authority reach; the tray shows an icon while it streams. On #280 (e4530a68a) four sessions on one boot each started; 60 frames at 1920x1080 ran at 30.0 frames/s, first frame after 1.31 s, with the ISP power-cycled between sessions (`results/apple-m2/m2-camera/run-280-e4530a68a`). On #280 (65028db45) the driver waits on the ISP's mailbox interrupt (0.43% of a core while streaming, none idle), the service's controls (auto-exposure, low light, the lights' 50/60 Hz) change live without breaking the stream, and the Camera app showed 1280x720 live video at 29.8 frames/s (`results/apple-m2/m2-camera/run-280-65028db45`). Remaining: per-frame metadata, suspend/resume; manual exposure and white-balance values have no known firmware commands. Pinkerton's C922 observes the screen; it does not exercise hallow's camera. |
| Video codecs | Decoder, encoder and ProRes are separate hardware/API tracks. Encoding is not implied by decoding. |
| Input refinements | Keyboard backlight, function/media keys, trackpad haptics, gestures, palm rejection and accessibility behavior. |
| Sensors | Ambient light, lid and other board sensors; inventory each before choosing interfaces. |
| Additional compute | ANE and AMX are later candidates if a supported workload needs them; not prerequisites for graphics or the desktop. |
| Touch ID and SEP | Separate security/firmware investigation. No biometric support is implied by the working power button or macOS installation. |
| Other M-series machines | Board-specific trees, firmware and physical acceptance. J413 results do not establish J415 or other SoCs. |

The [Asahi M2 feature inventory](https://asahilinux.org/docs/platform/feature-support/m2/)
is a reference for hardware blocks, not dross acceptance or a promise that every
listed feature has a reusable implementation.

Shared clock/PMGR, GPIO, I²C, SPI and SPMI owners develop as main-checklist
consumers require them. Multiple drivers must not independently control shared
register banks.

## Architecture baseline and engineering work

The owner has confirmed the baseline in items 1, 2, 4, 5, 6, 7, 8 and 9.
Item 3 and the remaining implementation details are engineering work; concrete
hardware constraints or application ABI changes will come back for review.

### 1 GPU trust and enforcement

**Confirmed by the owner, 2026-11-10: “Trusted AGX owner; isolate applications.”**
The AGX hardware owner is a trusted native userspace service, following the D700
model. It owns firmware, UAT policy, queues and reset/drain. Applications receive
restricted GPU connections and buffer/queue operations; the service validates
requests and maps only authorized memory into each application's GPU address
space. Applications receive no GPU registers or arbitrary physical addresses.

The kernel retains capability checks, memory accounting and the protection and
lifetime mechanisms it can enforce independently. The AGX owner is part of the
trusted computing base; full isolation of that owner is not a prerequisite for
the first port. The remaining engineering work is to identify the exact
UAT/firmware boundary, minimize the owner's grants and prove application isolation
before accepting untrusted GPU workloads.

### 2 Vulkan and shared OpenGL

**Confirmed by the owner, 2026-11-10: “Accelerate apps first; retain current
scanout.”** The first acceleration milestone runs hardware-rendered wgpu and
OpenGL/GLES applications through the inherited panel path. Full DCP ownership,
brightness/modes and optimized presentation are follow-up work.

Reuse the existing wgpu API and the shared native GL/Surfman boundary. Port the
hardware backend and native ARM dependency closure; do not introduce a
Servo-specific graphics service or expose AMD/DRM details as a new application
ABI. A private Mesa compatibility adapter can differ from the public native API.
Acceptance still requires real GPU work, checked output, synchronization and
safe resize/close; retaining inherited scanout does not relax those gates.

### 3 GPU memory and presentation

**Engineering work; no additional owner decision is needed for the baseline.**
Preserve the native Memory/window and wgpu interfaces, with 4 KiB CPU pages.
The AGX backend must safely accommodate the GPU's translation granules, account
for padding and keep buffers alive until hardware finishes. Prove Honeykrisp's
import requirements rather than assuming the D700 import path works unchanged.

The accepted initial display path permits checked output and copies. Promote
import or direct presentation only after correctness and end-to-end benefit are
shown. A concrete application ABI change or an unexpected hardware constraint
would come back for review. The later DCP work also needs a portable display
boundary in place of the D700-specific private CRTC protocol.

### 4 System sleep and shared power ownership

The existing [PM request](../../abi/src/pm.rs) is a privileged x86 S3 boundary
carrying ACPI PM1 values, not a public application power API. The
[FDT backend](../../kernel/src/platform/fdt/pm.rs) rejects suspend. The Deck's
[private coordinator](../../user/system-pmcheck/POWER.md) already orders driver
pause/restore and models failures, but it is a hardware acceptance fixture with
fixed participants and ACPI stages.

**Confirmed by the owner, 2026-11-10: “Shared power service with platform
backends.”** One userspace service owns common policy and coordinates driver
quiesce/resume; platform backends implement ACPI or Apple entry/wake details.
Reuse the existing retention and failure rules. Add a
portable participant/dependency contract for quiesce, retained resources,
restore and thaw. Keep ACPI register values private to the x86 path and add an
Apple mechanism without changing the accepted x86 contract opportunistically.
The kernel remains responsible for CPU, interrupt and translation transitions;
device owners resume only after checked platform restoration. An uncertain
transition retains backing and capabilities until proven recovery or reset.

Keep raw SMC/PMGR ownership singular; battery readers and performance-policy
clients receive restricted operations. Lid, docked operation and idle policy sit
above that mechanism. Exact Apple wake sources and sleep-entry mechanics still
require hardware experiments.

### 5 Audio service and protection

**Confirmed by the owner: speaker protection is required.** It needs authority
to silence the amplifiers independently of an application's behavior, and must
participate in suspend and recovery.

The remaining point is engineering work, not another safety-policy decision.
The current [audio API](../../user/audiod/README.md) handles finite clips and an
HDA backend. Extend shared native audio toward continuous playback, capture,
mixing, cancellation and bounded buffer ownership, with hardware-specific
backends. Apple audio should use that common client contract. Concrete format,
latency and routing requirements can be established with the application and
hardware fixtures; they do not require choosing a separate Apple audio API.

### 6 Internal storage authority and data layout

**Confirmed by the owner, 2026-11-10: “Dedicated dross filesystem first.”** Initial
internal-SSD support targets a dedicated dross data filesystem, with APFS file
access deferred. Preserve macOS, boot policy and Recovery. Review the actual
partition sizes and concrete layout separately before allocation; this decision
selects no partition or size.

ANS/NVMMU/SART ownership may require a trusted controller component; expose only
approved block ranges to filesystems. Determine the enforceable register/reset
boundaries before calling that owner untrusted. Reuse the existing native
`fsd`/ext4 path as the initial implementation; a new filesystem is not required
for this hardware port. Storage encryption remains a separate policy and
implementation question.

### 7 Wireless control and credentials

**Confirmed by the owner: a common Wi-Fi control API across supported radios.**
Settings uses the common API for scan, join, disconnect and radio enable/disable,
including on the Deck and M2. A shared control service owns policy and restricted
credential access; each hardware backend implements the chip/firmware-specific
operations and authentication split required by its hardware. Ordinary
applications continue using the existing network service, without receiving
Wi-Fi credentials or raw radio controls. Reuse OETH for packet data.

### 8 Firmware and device recovery

**Confirmed by the owner: attempt safe local recovery after a driver failure,
leave a noncritical device offline if recovery fails, and reboot when a critical
device cannot be safely recovered.** Critical dependencies must be defined in
the platform graph. Ordinary peripheral failures do not automatically reboot
the whole machine.

Memory safety and retained ownership are engineering requirements. The current
[DART backend](../../kernel/src/platform/aarch64/dart.rs) retains backing until
reboot after teardown. Local restart needs a proven device stop/reset, revoked
old capabilities and a fresh ownership generation. Shared buses and coprocessors
need explicit dependency ownership. Uncertain DMA backing stays pinned even
when the affected device is left offline. The initial M2 implementation may
still need reboot recovery where local reset has not been proven.

The session watchdog currently proves that its feeder is alive, not that every
desktop service is healthy. Driver-health policy and escalation from local
recovery to machine reset remain part of this lifecycle work.

### 9 Independent boot and platform services

**Confirmed by the owner: normal installed boot must work without pinkerton or
the USB development cable.** Keep macOS available. Start with an external data
disk; internal installation is a later target. Tethered m1n1 remains a
development/debugging route.

Packaging, boot protocols and platform services are engineering work: provide
the kernel, native services, pinned firmware, trusted time, entropy, persistent
settings and update rollback. Keep firmware cohorts, extraction hashes and
compatibility in deployment metadata. Device discovery currently includes
J413-specific resource extraction in the kernel. Extend scoped device/bus
providers as consumers arrive. The permission to integrate useful Servo work is
recorded in the plan; integrate committed source with a matching tested build.

## Evidence and review

Primary evidence is `results/apple-m2/20261110-preflight/`: `apps-native-1/`
through `apps-native-3/`, `usb-write-native-1/`, `watchdog-native-3/`,
`persistent-native-1/` and `persistent-native-2/`. Source, firmware and artifact
hashes accompany individual runs. The owner input response is recorded in
`RUN.json`; it does not establish a complete key or gesture matrix.
