# GPU driver modules

A native GPU program is built once per CPU architecture and runs on whichever GPU the platform has. The program
links only dross's Vulkan interface (`toolchain/native-vulkan`); the platform grants it the Vulkan driver for
its GPU as a module, which the program maps and runs in its own process, as Linux runs Mesa in-process.

Before this, every GPU program statically linked one Mesa driver chosen at build time (Honeykrisp on the M2,
RADV on the Mac Pro and Deck, Turnip on the phone): a binary per GPU, each carrying its own copy of the driver.

## A module

One ELF shared object (`ET_DYN`, position-independent) per GPU family and architecture: `vulkan-honeykrisp`
(AArch64), `vulkan-radv` (x86_64), later `vulkan-turnip` (AArch64). It holds everything specific to the family:

- the Mesa Vulkan driver, libdrm and the C++ runtime it was built with;
- the family's transport to its GPU service: native-agx for agxd, the gpud client for gpud, and their private
  ioctls (such as `DROSS_IOCTL_ASAHI_GEM_IMPORT_HOST`), so a driver and its transport always change together;
- its own copy of the native C runtime and Rust std code those need.

It exports one symbol, `dross_driver_module_v1`, a `ModuleV1` table (`src/lib.rs`): ABI versions, the family's
name, `initialize(gpus, count)`, `vkGetInstanceProcAddr`, `vkGetDeviceProcAddr` (Zink takes it before it has an
instance, as from a Vulkan loader) and an optional `shutdown`.

It imports only the `dross_host_*` functions: the C interface under the native std's platform layer and the C
runtime (heap, thread-local keys, threads, parking, clocks, standard streams, files). Those resolve to the
program's own dross-host, so the process keeps one heap, one table of thread-local keys and one set of threads,
whichever copy of std or the C runtime calls them. Nothing else is shared across the boundary: Vulkan passes no
`malloc`ed memory, `FILE` or Rust object between program and driver. `HOST_ABI` versions that interface.

C code is built with emulated TLS and the native std has no `#[thread_local]`, so a module has no TLS segment and
no TLS relocations. Linking with `-Bsymbolic -z now -z text`, a version script exporting only the table, and
`-z separate-loadable-segments` leaves only `RELATIVE`, `ABS64`/`GLOB_DAT` and `JUMP_SLOT` relocations, none in
read-only or executable segments. `vulkan-module/build.py` builds one and refuses any other import, export,
relocation, `DT_NEEDED`, `TEXTREL` or TLS segment.

## Loading

`dross_driver_module::load` (`src/load.rs`), in the program, from the granted Memory object:

1. Checks the ELF header and segments for this CPU (no writable+executable segment, no interpreter, no TLS).
2. Reserves the module's whole address range.
3. Maps read-only and executable segments straight from the Memory object, `R` or `R+X`. The grant carries
   `READ|EXECUTE|MAP` and no `WRITE`, so nothing in any process can change the code, and every program shares
   its pages: a second GPU program costs no copy of the driver.
4. Gives writable segments private zeroed memory and copies their file bytes.
5. Applies relocations, resolving imports from the program's `dross_host_*` table; an unknown import fails the
   load with its name.
6. Makes RELRO read-only, synchronizes the instruction cache over the executable segments.

The module's constructors run in its `initialize`, which runs its C runtime's start-up. A module stays loaded
for the life of the process. The kernel needed nothing new: `VM_MAP` at an offset with `EXECUTE`, `VM_CONTROL`'s
reserve, protect and instruction-cache synchronization already enforce W^X and the grant's rights.

## Granting

The image builder puts the platform's module in the image and grants it with `@module/vulkan-FAMILY=vulkan-driver`
where it grants the GPU connection. A program that starts GPU programs passes both on:
`dross_rt::protocol::gpu::connections` gives each child its own `gpu` connections and a duplicate of its
`vulkan-driver` without `WRITE`. `dross_native_vulkan::initialize(&bootstrap)` loads the module, hands it the
program's `gpu` handles, and from then on `entry()` and the C symbol `dross_native_vkGetInstanceProcAddr` and `dross_native_vkGetDeviceProcAddr` reach
the driver. Programs keep the calls they make today.

Oscar's desktop graph gives the launcher `graphics-provider` alongside those grants. `native-vulkan`
uses one renderer source and requires a module for native GPU apps. `gpud-vulkan` can mint one renderer
per source, in grant order, and requires the module for native GPU apps. Linux clients use their own Vulkan
loader. `gpud-gles` uses a gpud source for Mesa r600 without a Vulkan grant. `software` needs no hardware
handles. The browser uses a single Vulkan renderer or its software renderer. A hardware app with `gpu` reach must close and exit normally before
the launcher reports a clean shutdown. Linux entries with that reach receive the graph's loader environment. The browser supervisor proves
retirement for both rendering modes.

The launcher can still be shipped to older images. It recognizes the earlier Honeykrisp module name,
and otherwise accepts the older bootstrap with its existing renderer sources and optional driver grant.
The graph retains the old renderer settings for older launchers.

## Authority

The module runs with the program's authority, as statically linked Mesa did: it can use any handle the program
holds, which is why the platform chooses it, not the program. It is given only the `gpu` connections, and a
program that has no GPU grant has nothing for a module to use. The module object itself is read-only and
executable, never writable, and the program can't make it writable.

## Why not a driver service

A Vulkan driver behind IPC would be a process boundary at the API. Recording a frame makes thousands of
fine-grained calls (`vkCmd*`, descriptor updates, memory maps) that write directly into memory the program
shares with the GPU and return in tens of nanoseconds; an IPC round trip costs microseconds, so the frame's
CPU time would grow by orders of magnitude, and mapped GPU memory would need sharing per object anyway. The
coarse operations that need authority (allocation, submission, waiting, display) already cross into agxd or gpud
through the transport. That is where the process boundary belongs; the API layer stays in the program.

## Costs

Each module carries a second copy of the std and C runtime code it uses (a few hundred KiB beside tens of MiB of
driver). Loading maps the code in place and copies only the writable segments. Measurements are in the commit
messages that introduced each family.
