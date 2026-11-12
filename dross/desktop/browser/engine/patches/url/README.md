# Native file URL paths

`10-dross-byte-paths.patch` applies only to checksum-pinned `url` 2.5.8
(`ff67a8a4397373c3ef660812acab3268222035010ab8680ec4215f38ba3d0eed`).
It exposes `Url::from_file_path`, `from_directory_path` and `to_file_path` on the
explicit Dross target. It does not set Unix cfgs or change existing host helpers,
the URL parser, file origins, hostname policy or Cargo features/dependencies.

Dross helpers use byte-native `OsStr::as_encoded_bytes` and
`OsString::from_encoded_bytes_unchecked`, matching pinned native std's byte storage
and slash-separated paths. Input paths must be absolute. Encoding uses the
pinned special-path percent set; decoding happens once. NUL is rejected in either
direction because native files cannot contain it. Empty/localhost authority and
directory trailing-slash behavior use the existing public implementation.

`to_file_path` retains its documented upstream contract: callers check the URL
scheme before using the result. A converted path grants no filesystem authority;
Dross filesystem capabilities still enforce confinement. Existing file-URL drive
letter normalization is retained as URL syntax, with no native drive namespace.

From the checkout root on a byte-native Linux/macOS host with Rust 1.99.1:

```sh
python3 dross/desktop/browser/engine/patches/url/check.py \
  --out results/servo/native-url-path-check-next
```

The checker verifies the original archive and Servo lock identity, strict
zero-fuzz patch application and unchanged parser/origin source. Its two isolated
host harnesses preserve every external Servo dependency version/checksum and run
under `--locked --offline`. The first runs the unchanged host conversion paths.
A second retained test copy compiles the exact Dross helper bodies and redirects
only the two conversion call sites, with no OS/target cfg spoofing. It does not
claim native execution. `--archive` accepts the exact cached crate when automatic
Cargo-cache discovery is unavailable; the resolved pinned dependencies must also
be cached before the offline check.

`results/servo/native-url-path-check-2/` passed nine host and nine Dross-helper
checks: arbitrary non-UTF8 bytes, reserved characters, single percent decoding,
NUL rejection/native versus existing host behavior, relative paths, directory
joins, local versus remote hosts, query/fragment handling, malformed-percent
compatibility, file-origin isolation and the existing scheme contract. All 36
external test dependencies retain original Servo pins. Initial attempt1 stopped
on missing pinned cache entries; its source/logs are retained. These host checks
do not exercise Dross std's path selectors. Browser VM54 exposed a native
`Path::is_absolute` selector error despite the helper checks passing. The actual
target regression is now [path-probe](../../path-probe/README.md); it exercises
the public methods and real scoped filesystem after changing cwd to `/profile`.
Native acceptance requires that probe and the full browser fixture to execute;
a successful compiler build alone does not establish file loading. The actual
native path probe now passes in `results/servo/native-path-vm-1`, including real
root/profile reads after `chdir`, URL bytes/NUL/host checks and strict original
filesystem cleanup/fsck. Full browser behavior remains a separate gate.
