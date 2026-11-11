# SDM845 MSS startup

This crate implements the SDM845 MBA/RMB/QDSP6 boot lifecycle. A trusted adapter
executes the bounded effects; this crate maps no hardware and issues no SMCs.
`UPSTREAM.json` pins Linux 6.12 and matching OnePlus R11 source bytes. No generic
PAS 5 shortcut is used: the SDM845 modem authenticates through PBL/MBA and RMB.

`Firmware::parse` reuses qcom-mdt to validate the complete signed metadata and
every immutable split LOAD before any mutation. Matching11.1.2.2 assets produce:

|Input|Validated plan|
|---|---|
|mba.mbn|242400 bytes, destination 0x96600000; 1 MiB image limit|
|MBA reserved range|0x96600000+0x200000, exclusive full grant|
|modem.mdt|8412 metadata bytes, 12288 bytes of private NC backing|
|modem.bNN|28 LOADs, sum_mem 0x776a0f9, footprint0x7800000|
|MPSS reserved range|0x8e000000+0x7800000; relocated boot 0x8e000000|

Parsing checks layout, containment and lengths. PBL/MBA supplies authentication;
the host parser does not claim to verify Qualcomm signatures. Metadata backing
must be separate owned contiguous NC memory below 4 GiB, 4 KiB aligned, without a WB
alias. All firmware/reserved buffers stay pinned while the remote may access them.

## Ownership and startup

`Startup<B>` retains an actual power/reset/memory adapter and immutable firmware.
Each `step(now_us)` performs one bounded effect or one status read, returning a
next poll time. Poll counts are bounded even with a stopped caller timer. A
synchronous secure instruction requires the root-qualified hardware watchdog.
`Drop` releases untouched sessions; it deliberately retains a started session's
adapter/firmware. A real system reset/reclaim owner is required for eventual
cleanup. No implicit reverse transfers, clock disables or reset retries exist.

The source sequence holds proxy rails/clocks and reset clocks, completes the
board reset, holds active clocks, stages MBA, assigns MPSS and MBA to Q6, writes
MBA address and boots Q6 through SLEEP+0x3c and BOOT+0x400/0x404. MPSS is assigned
first because some MBA firmware wipes that whole reservation. It waits for boot
FSM bit0, PBL 1 and MBA 1 or 2 before publishing metadata. Metadata authentication
must reach 3 before definitive HLOS reclaim. MPSS is reclaimed then shared for
per-segment copying/BSS zero and cumulative memory-length publication. Final
Q6-only assignment precedes waiting for authentication 4 and a fresh ready IRQ.
MBA reclaim completes before Running. Proxy release additionally requires the
real same-epoch handover event; an early handover cannot bypass authentication.

`assign::Protected` tracks HLOS 3/MSS_MSA 15 only. Fixed MBA/MPSS ranges and scoped
private metadata are the only admitted range kinds. Every pending transfer must
finish transport 0 and secure result 0 to update ownership; all other outcomes
quarantine buffers and power until reset. Source arrays, 16 B range descriptors
and 24 B destination entries use little-endian fields and 64 B alignment. The 7-arg
MP/ASSIGN descriptor is fixed to 0x42000c16/arginfo 0x1117. Extended args occupy a
separate retained 32 B area. The kernel must validate actual backing identity;
numeric addresses supplied to this library are never an authorization boundary.
R11 shared HLOS permission is RW 6, matching Q6 RW 6; exclusive HLOS reclaim is7.
Linux's broader HLOS shared RWX 7 is intentionally not copied.

## Root integration contract

Keep this private under a fixed MSS session capability, proposed name
`resource/qcom-mss-control`. No user PAS ID, VMID, physical address, reset bit,
arbitrary SMC frame or memory range is accepted by the public syscall. Root
chooses the ABI number. A narrow `start_mss(authority,immutable_mba,
immutable_modem_bundle)` can validate/stage all immutable inputs and own the
session; internal phase effects must be checked against this same session.

The kernel/platform adapter needs:

- Exclusive full MBA and MPSS reserved ranges from the actual stock DT, private
  metadata NC allocation 12288 bytes, and private assignment descriptors at least
  256 bytes. Hold the actual owners, not register observations or caller booleans.
- Scoped QDSP page 0x04080000 (only 3c,400,404), RMB0x04180000 (only00,04,08,0c,10,
 14,18,40), ALT_RESET0x04180044, restart0x0c2b0000 and PDC0x0b2e0100 bit 9. Stock
 QDSP reg size 100 does not itself describe 400/404; those offsets are independently
 confirmed by matching downstream code and mainline's 408-byte resource.
- Serialized private MP/ASSIGN execution under the fixed session and qualified
 watchdog. The descriptor frame retains NC backing through A6 resumptions,
 backoff and uncertain returns; it must share the kernel SCM serialization gate.
- Real qcom-platform ownership of CX/MX/MSS and XO, PRNG proxy, iface/snoc_axi
 reset clocks, bus/mem/gpll0_mss/mnoc_axi active clocks, plus source-qualified
 interconnect and AOP `{class:image,res:load_state,name:modem,val:on}` ownership.
 `dross/user/qcom-platform/src/mss.rs` implements dedicated GCC/RPMh holds and
 needs `pub mod mss` in the platform crate. Its DB lookup validates every ARC
 resource first and retains maximum inherited shared corners. It implements no
 speculative AOP pointer or bandwidth vote list and sends no off-votes.
- Fresh modem SMP2P slave-kernel transitions for fatal 0, ready 1, handover 2,
 stop-ack 3 and shutdown-ack 7; outbound master-kernel force-stop 0. Stock watchdog
 SPI 266 => INTID 298 and SMP2P SPI 451 => INTID 483. No restart/stop implementation is
 published yet. Stale asserted bits are not fresh readiness evidence.

## Physically observed cold SMEM

Root's read-only native cohort on 2026-11-11 succeeded. Independently inspected
camera frame `results/oneplus-6/port-20261111/readonly-cohort-1/console-028.jpg`
shows SBL version 0xc0000, initialized 1, APPS/modem partition offset 0xb9000,
size 0x7c000, hosts 0:1, cacheline 32. Items 478/479/480 are absent; 4336 bytes were
captured in 3 ranges, without FIFO payload reads or any shared-memory writes.
This establishes usable initialized allocator metadata, not modem/WLFW liveness
or HLOS permission ownership. Before WCN attach, require authenticated current
MSS epoch plus fresh GLINK descriptor/FIFO creation or a locked, source-qualified
APSS allocation under hardware lock 3. Never interpret allocator initialization
as permission to reset FIFO indices or to send modem IPC.

## Verification

```
cargo test --manifest-path driver/qcom-mss/Cargo.toml --locked \
  --target-dir target/phone-wifi/mss-host
cargo check --manifest-path driver/qcom-mss/Cargo.toml --locked \
  --target aarch64-unknown-none --target-dir target/phone-wifi/mss-aarch64
python3 driver/qcom-mss/tools/check-source.py --fetch \
  --reference target/phone-wifi/mss-reference \
  --firmware target/phone-wifi/firmware/modem-fat/image \
  --out target/phone-wifi/mss-source
```

Eleven lifecycle/ownership/reset/SMP2P tests and four platform clock tests pass. The
source fixture compiles and executes the actual OnePlus Q6v65 primitive, Linux
assignment serializers and R11 destination builder, then compares actual OEM
firmware plans and ownership payloads. These are host checks; no native modem
boot, remote ready/handover or WLAN service discovery has been observed.

SMP2P uses inbound item 435 and outbound item 428 (R11 legacy item-ID mapping
and mainline DT agree), with a 340-byte v1 item. The parser bounds all 16 names
and values; outbound header initialization matches actual R11 C bytes. The
receiver requires a proven absent pre-reset baseline, observed publication
withdrawal, or source SSR transition before treating asserted ready/handover
bits as current-epoch edges. Subsequent remote restart or malformed data must
quarantine the MSS session. Feature negotiation/SSR acknowledgement produces
write plans only; the kernel retains the scoped host-owned item and IPC bit 14.
No native SMP2P data has been captured yet.
