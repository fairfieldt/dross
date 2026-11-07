# ring

ring 0.17.14 from crates.io, under the licenses in `LICENSE` and `LICENSE-*`, for TLS in native programs. Its tests and
documentation are left out.

Two changes, so that it builds for `x86_64-unknown-none`, whose Rust code doesn't use vector registers:

- `src/cpu/intel.rs`: compile-time assertions that the Rust target enables SSE and SSE2 are gone.
- `build.rs`: x86-64 ELF assembly for the `none` target, as on Linux.

Why this is sound in a native program, though upstream doesn't support the target
([issue 1793](https://github.com/briansmith/ring/issues/1793)):

- Upstream's concern is environments such as the Linux kernel, where vector registers can't be used freely. A dross user
  thread can: the kernel saves their state across switches with XSAVE.
- Every x86-64 CPU has SSE2, and ring's assembly detects newer features itself with CPUID.
- Nothing crosses between Rust and ring's assembly or C in a vector register, which soft-float Rust would pass differently:
  no `extern` function in ring takes or returns a vector or float by value.

Native programs call `dross_rt::sys::random` for entropy through ring's `less-safe-getrandom-custom-or-rdrand` feature.

Native AArch64 programs also select the existing `linux64` ELF assembly for the `none` target. They use AAPCS64;
the dross kernel saves FP/SIMD state across user-thread switches. `desktop/tools/cc-native-aarch64` supplies the
freestanding C compiler. This target selection fixes missing ring assembly symbols when linking the AArch64 webb3 client.
