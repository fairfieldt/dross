# Native C runtime prototype

A partial C ABI over dross-host, native Rust std and dross-rt. This is used by the native gpud and Mesa prototypes; see [the graphics prototype](../mesa/README.md) for reproduction, evidence and limits.

Call `dross_c_runtime::link()` once at process startup, before C/C++ code or threads. It installs program-name strings, retains the C formatting archive, and runs `.init_array` constructors after native std is initialized. Call `finish()` after resources are drained to run registered C/C++ destructors. C `exit()` does this automatically. Rust callers explicitly finish; native gpud currently has no C++ global objects.

Compile C/C++ with the native `include/pthread.h` forced in before other headers, and emulated TLS enabled. The native pthread layouts and opaque stream pointers are incompatible with musl internals; do not pass these objects to another libc or mix precompiled Linux libraries into the process. System headers currently come from pinned Zig 0.14.1 and are declarations, not a promise that every declared function is implemented.

The checked VM fixture covers allocation/alignment, contended mutexes/conditions, joins and pthread_exit, C TLS and key destructors, reusable barriers, rwlock consistency, realtime timeouts, formatting, delegated firmware files, and growing/seekable memory streams. C++ initialization/containers/code generation are exercised by the Mesa fixture. None of this establishes complete POSIX conformance.

The runtime also supplies memory-only `sscanf`/integer conversion from pinned musl sources, native errno/TLS, setjmp/longjmp, and UTC calendar formatting in the initial C locale. The scanner uses a private internal stream representation; it never receives a public native `FILE`. Locale changes and timezone databases are not provided. `strftime` supports the numeric/date/time and abbreviated UTC formats used by Mesa, and returns zero for unsupported formats.
