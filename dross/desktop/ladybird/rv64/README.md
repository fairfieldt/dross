# Native RV64 interpreter

Upstream Flap currently emits x86 and ARM assembly. This backend lowers the same
optimized LowIR and runtime-call descriptions to portable C for RV64. It preserves
upstream bytecodes, slow paths, boxed values, profiling and checked Wasm memory
operations. Unsupported IR fails the build. RV64 uses this interpreter; x86 and
ARM retain upstream assembly and JIT support.

`runtime-js/prepare.py` installs the backend in a private, authenticated source
copy. `test.py` compares JavaScript handlers with upstream native assembly under
UBSan. `build-wasm-tests.py` builds the original Wasm execution tests and a numeric
corpus; `compare-wasm.py` compares its VM output across architectures.

Validation on 2026-11-23:

- 15,387 JavaScript differential cases, digest `fd0dc6c576a40abd`.
- 31,296 Wasm scalar/SIMD cases across 326 opcodes agree with upstream ARM
  (canonical NaNs); all 17 upstream execution tests pass in the RV64 VM.
- The complete native JS evaluator passes classes, closures, generators, BigInt,
  atomics, Unicode regular expressions, Intl, promises and rooted GC stress.

Commands, source hashes and serial output are in
`results/ladybird-oscar-rv64-20261123/portable-final-regression.log`,
`js-final-vm/`, `wasm-final-vm/` and `wasm-final-comparison.json` in the primary
checkout. These are runtime gates; the browser UI has a separate acceptance gate.
