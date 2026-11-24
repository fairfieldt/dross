"""Target-specific native dependencies for Rust applications on Oscar: crypto and Lua."""
import json
import os
import shutil
from pathlib import Path

sdk = Path(__file__).resolve().parents[1]


def edit(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise SystemExit(f"Unexpected pinned source in {path}: {old!r}")
    path.write_text(text.replace(old, new))


def dependency(manifest, name, path, *, default=True):
    with manifest.open("a") as f:
        f.write(f"""\n[target.'cfg(target_os = "dross")'.dependencies.{name}]
path = {json.dumps(str(path))}
default-features = {str(default).lower()}\n""")


def stage_native(metadata, out):
    out.mkdir(parents=True, exist_ok=True)
    sources = {(p["name"], p["version"]): Path(p["manifest_path"]).parent for p in metadata["packages"]}
    patches = {}
    for name, ver in sorted(sources):
        if name not in ("getrandom", "ring", "lua-src"):
            continue
        path = out / f"{name}-{ver}"
        shutil.copytree(sources[name, ver], path, dirs_exist_ok=True)
        patches[f"{name}_{ver.replace('.', '_')}"] = (name, path)
        if name == "lua-src":
            # Stint's run_lua builds vendored Lua 5.4 (mlua). On Oscar it is
            # plain ISO C Lua: no POSIX, no dlopen. The C runtime gives it
            # the C locale, UTC time, files and setjmp/longjmp.
            edit(path / "src/lib.rs", '            _ => Err(format!("don\'t know how to build Lua for {target}"))?,',
                 '            _ if target.contains("dross") => {}\n'
                 '            _ => Err(format!("don\'t know how to build Lua for {target}"))?,')
            continue
        if name == "ring":
            edit(path / "build.rs", '    "dragonfly",', '    "dragonfly",\n    "dross",')
            edit(path / "src/rand.rs", '    target_os = "dragonfly",',
                 '    target_os = "dragonfly",\n    target_os = "dross",')
            continue
        dependency(path / "Cargo.toml", "dross-rt", sdk.parent / "user/rt", default=False)
        if ver.startswith(("0.3.", "0.4.")):
            shutil.copy2(sdk.parent / "desktop/browser/engine/getrandom/dross.rs", path / "src/backends/dross.rs")
            edit(path / "src/backends.rs", '    if #[cfg(getrandom_backend = "custom")]',
                 '    if #[cfg(target_os = "dross")] { mod dross; pub use dross::*; }\n'
                 '    else if #[cfg(getrandom_backend = "custom")]')
        else:
            edit(path / "src/lib.rs", '    if #[cfg(any(target_os = "haiku",',
                 '''    if #[cfg(target_os = "dross")] {
            mod imp {
                use core::mem::MaybeUninit;
                pub fn getrandom_inner(dest: &mut [MaybeUninit<u8>]) -> Result<(), crate::Error> {
                    let bytes = crate::util::uninit_slice_fill_zero(dest);
                    dross_rt::sys::random(bytes).map_err(|_| crate::Error::UNEXPECTED)
                }
            }
        } else if #[cfg(any(target_os = "haiku",''')
    return [f"patch.crates-io.{alias}.{key}={json.dumps(value)}"
            for alias, (name, path) in patches.items()
            for key, value in [("package", name), ("path", str(path))]]


def native_env(arch):
    target = arch + "_unknown_dross"
    env = dict(os.environ)
    env["CC_" + target] = str(sdk / "stint/cc")
    env["AR_" + target] = str(sdk / "c-runtime/ar")
    return env
