# 6T development tools

The full `--profile 6t` builder prepares pinned AArch64-musl Rust 1.99.1,
Cargo, rust-analyzer, standard-library sources and Alpine's GCC/binutils/musl
headers. The regular ARM desktop does not include this toolchain. These are
prebuilt Linux binaries running through Unixd, not a native Rust `std` port or
an OS self-hosting setup. RV tool support is a separate experiment.

`tools-aarch64.lock` pins URLs, sizes and SHA-256. Rust hashes come from its
official component sidecars; Alpine pins cover the downloaded APK bytes.
`fetch_tools.py` records package metadata, notices, every file, ELF machine/type,
interpreter, dynamic dependencies and archive-object architecture. Downloaded
tools are not executed on the build host. See the official
[Rust target guide](https://doc.rust-lang.org/rustc/platform-support/aarch64-unknown-linux-musl.html).

Tool bytes go in `/disk/tools` on the fresh 4 GiB data image, outside the GUI
apps' file grant. Small `/usr/local/bin` links expose wrappers to the terminal
and Six's helper. Cargo/cache state goes in `/disk/.cargo` and `/disk/.cache`;
compiler/linker temporary files go in `/disk/.tmp-tools`, and project `target/`
stays beside its source. These directories are created privately after the disk
mount. The RAM filesystem's small file/total limits are unchanged. Reuse an existing user's data image
only through a separately reviewed migration; the 6T builder requires a new
output and does not upgrade an old disk in place.

Rust uses its disk sysroot and audited relative library paths. Compiler wrappers
use a disk C sysroot and process-local GCC library paths, following
[GCC's directory rules](https://gcc.gnu.org/onlinedocs/gcc-15.2.0/gcc/Directory-Options.html).
The RAM root keeps its existing musl loader, libc aliases, Mesa libraries and
library-search policy. Cargo-run apps do not inherit GCC's library path.

## Build a small crate

The packaged source already contains a dependency-free example:

```sh
cd /disk/home/src/dross/linux/selfhost/work/nodeps
cargo build --offline
./target/debug/nodeps
```

Success requires exit 0 and `cargo works` from the produced executable. A version
query or successful ELF audit does not establish compilation or runtime support.
The OS source tree is not vendored by this profile; this example does not require
crates.io, a network enrollment, or compiling Dross itself.

For Six, set `rundir` to that crate before opening its Rust file, while keeping
`rootdir` at `/disk/home/src` so file capability paths remain correct. For a
repeatable test use `.config/six/config.toml` under that source root:

```sh
mkdir -p /disk/home/src/.config/six
```

```toml
rundir = "/disk/home/src/dross/linux/selfhost/work/nodeps"
makeprg = "cargo build --offline"
lsp = true
```

Open `dross/linux/selfhost/work/nodeps/src/main.rs`. Use Six's Build action and
require the actual compiler result. Introduce a type mismatch, save, and require
rust-analyzer's diagnostic in Six's Problems view; correct/save it and require
the diagnostic to clear. Close/reopen Six and repeat to check helper/server
cleanup and fresh connections. Apply test edits/config only to an owned test
image. Keep logs, source/module/tool hashes, elapsed time and disk/memory usage.

## Acceptance boundary

The clean `b5ad7b59` full-profile HVF cohort on Pinkerton built the small crate
in a Cargo-reported 1.20 seconds, ran its executable successfully, and completed
a build from Six. Real rust-analyzer 1.99.1 reported an intentional format-string
error in Six's Problems panel; correction and save cleared it. Closing Six
removed the analyzer and both proc-macro children; reopening the valid file
worked. Evidence: `results/continuing-work-20261107/release-6t-b5ad/TOOLS-ACCEPTANCE.json`.

The on-disk tool archive is 1,113,743,360 bytes. One analyzer RSS snapshot was
845,672 KiB, with two proc-macro children at 222,536 KiB each. These per-process
mapped-RSS values may count shared mappings repeatedly; they are not a peak or
an additive physical-memory cost.

Packaging alone does not transfer that execution result to other cohorts.
x86/Deck prepared tools also
need matching-release build/LSP checks; earlier self-hosting measurements do not
cover every later image. No RV or physical-phone acceptance follows from ARM
packaging or QEMU results.
