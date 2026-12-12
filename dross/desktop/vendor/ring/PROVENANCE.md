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

## 32-bit x86 native programs: no assembly, no SSE2

32-bit x86 native programs (`i586/i586-unknown-none.json`, `target_os = "none"`) are for the Sony VAIO's Transmeta TM5800
(i586/README.md): a Pentium's instructions with CMOV and MMX, and no SSE. No program for it may hold an instruction a
Pentium lacks, wherever it sits (`i586/check-instructions.py`; `i586/build-graph.py` refuses an image with one). ring's
x86 assembly keeps SSE2, SSSE3 and AES-NI paths that it chooses at run time, and `cpu_intel.c` runs XGETBV, so on that
target ring uses none of it: it builds the portable C and Rust that every target without assembly gets (RISC-V, MIPS,
PowerPC and others upstream). Each change applies to 32-bit x86 with `target_os = "none"` alone; no other target's ring
changes.

- `src/`: every `target_arch = "x86"` outside `cpu/intel.rs` reads `all(target_arch = "x86", not(target_os = "none"))`.
  Those `cfg`s choose assembly and CPU feature detection, and there they now choose what a target without assembly gets:
  no `cpu::intel` (no CPUID, no features), `aes::fallback` (the bitsliced `aes_nohw.c`), `gcm::fallback`,
  `chacha::fallback`, and Montgomery multiplication in Rust (`bn_mul_mont_fallback`, exported to the C as
  `bn_mul_mont`). `cpu/intel.rs` is no longer built there. ring warns about unused items, as for any target without
  assembly.
- `build.rs`: still no `ASM_TARGETS` entry for 32-bit x86 `none`; its C is built with `OPENSSL_NO_ASM` instead of
  `-msse2`, which leaves `cpu_intel.c` empty.
- `crypto/internal.h`: the "SSE2 is required" check applies to 32-bit x86 only with assembly. No C here uses SSE2 itself
  (`OPENSSL_SSE2` is defined and never read).
- `crypto/internal.h` and `crypto/limbs/limbs.c`: `RING_NO_CMOV_BARRIER_W`, `value_barrier_w` on 32-bit x86 without
  assembly and nothing elsewhere, around three masks in `LIMBS_add_mod` and `LIMBS_equal` (below).

Constant time without CMOV. ring writes secret selections as masks, and LLVM turns some masks back into selects: a CMOV
where the CPU has one, and on a Pentium-only target a branch. ring's own warning (`cpu/intel.rs`) is that its side-channel
protections may assume CMOV. To find where, `tls-suites-check` (desktop/tls) was built for this target and again, with
this same ring, for a Pentium Pro (`cpu = "pentiumpro"`, which has CMOV), and every function's conditional jumps compared,
with the source line of each CMOV. Two branches were on secrets: `LIMBS_add_mod` on the carry of a + b, and
`LIMBS_equal` on whether each limb pair was equal. They serve P-384's field arithmetic and point addition (ECDH and ECDSA
with P-384), ECDSA signing's e + d·r, and RSA's CRT step (`bigint::elem_add`), so a client's P-384 key exchange and a
server's signatures. With the barriers both have only their loops' branches, and the two builds agree on them. Every
other difference is a select on a public value: a length or block count (digest, HMAC, HKDF, AES-GCM, ChaCha20, MGF1,
`aes_nohw_ctr32_encrypt_blocks`), a loop index or the modulus size (`elem_exp_consttime`, `fold_5_bit_windows`), DER
structure while a key is parsed, or a public exponent (`elem_exp_vartime`). X25519, P-256 (fiat), the bitsliced AES,
GHASH, ChaCha20 and Poly1305 compile the same on both. What this comparison can't show: a branch on a secret that LLVM
makes on every x86 (it compares like with like), and the TM5800's own timing, since its Code Morphing Software
translates the x86 code and how long a 32-bit multiply or a translated instruction takes there was not measured.

`tls-suites-check` checks the result: known answers for SHA-2, HMAC, HKDF, AES-GCM, ChaCha20-Poly1305, X25519, ECDH
P-256 and P-384, Ed25519 and RSA PKCS#1 signing, and ECDSA P-256 verification of OpenSSL's signature, then a TLS 1.3
handshake and an exchange both ways for each of rustls's 3 default cipher suites, 3 key-exchange groups and 4 kinds of
server key, on QEMU's Pentium (`i586/test-native.py HOST DIR tls`, which faults on any later instruction it reaches) and
under KVM.
