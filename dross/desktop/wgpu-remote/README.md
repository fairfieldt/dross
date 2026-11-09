# Native wgpu client and hosted graphics service

The application uses wgpu 30.0.1's custom-backend interface. Resources and command
recordings stay in the native application; a separate Linux/unixd process executes
them through the existing wgpu/Mesa backend. Mesa is unchanged. Native Mesa and
native compiler hosting are outside this implementation.

`wire/` defines owned descriptors, object IDs and command batches. `client/`
implements the rendering subset used by Quake and the existing indexed scene.
`service/` resolves those IDs to real wgpu resources. No pointers or Linux file
descriptors cross the application connection. The supervisor delegates one
`graphics` channel; the application gets no ambient GPU discovery authority.
The hosted service selects the GPU/backend at startup.

Channel frames carry a version, request ID, total length and offset. They are
copied through native channels in 48 KiB chunks, with a 32 MiB body limit and
bounded assembly/send deadlines. Only the final chunk can attach one capability,
used solely by the Memory-import request. Invalid framing, replies and uncertain
transport outcomes retire the connection; commands are never replayed.
Version 2 carries upload and readback byte vectors as raw byte regions;
descriptors and command batches keep their JSON representation. Build the native
client and hosted helper together: the framing rejects other wire versions.

The client records encoder/pass commands locally and retains their resource
references until the service creates a real command buffer. The service retains
transitive resource dependencies, queued writes and initialization uploads through
submission and completion. Those
references also retain allocation charges, preventing dropped application
handles from bypassing the memory budget. Object creation is serialized with
ID assignment so multiple application threads cannot reorder identities.
Initial admission bounds are 65,536 live objects, 128 MiB buffers, a conservative
1 GiB buffer/texture/upload allocation budget, bounded command/draw counts and four pending submissions.
These are resource bounds, not GPU throughput promises.

Implemented operations cover buffers (including initial mapped uploads and
read mapping), textures/views/samplers, WGSL and SPIR-V shaders, bind groups,
pipeline layouts/render pipelines, indexed/nonindexed draws, viewport/scissor/
blend/stencil state, texture/buffer copies, submission and bounded completion
waits. Query, compute, bundle, ray/mesh, surface, multiview and other unimplemented
interfaces fail explicitly. Pipeline caches, shader diagnostics and application
error scopes are not implemented by this rendering subset. There is no no-op
rendering fallback.

The hardware path delegates a writable native Memory handle, verifies/maps it in
the service, and reuses the existing Vulkan import adapter. GPU buffer callbacks
own separate Memory aliases. Completion must precede presentation and resource
release. Failed completion retains the process and its aliases until system
recovery; a supervisor must not forcibly terminate that ownership boundary.

For VM acceptance, `%software=1` selects Mesa's actual CPU Vulkan adapter, pins
its ICD and bounds its worker count. It uses real rendering plus readback instead
of native GPU Memory import. This path needs no physical GPU. It makes no claim
about D700 throughput or the untested hardware import boundary.
The CPU adapter has a bounded five-second completion wait for first-use shader
work; physical GPU waits keep their 500 ms bound.

```sh
cargo test --manifest-path dross/desktop/wgpu-remote/Cargo.toml -p oscar-wgpu-wire --lib
cargo test --manifest-path dross/desktop/wgpu-remote/Cargo.toml -p oscar-wgpu-service --lib --test render
```

The service tests require a real wgpu adapter. On macOS they enable Metal for the
test backend. They serialize every client/service request, render and check real
texture/depth/indexed pixels at two sizes, create resources concurrently, reject
invalid IDs/limits, and verify that submitted dependencies remain charged until
completion. The KVM native Quake test in `toolchain/test-quake-vm.py` additionally
exercises the actual native channel transport and ordinary native Rust runtime.

See `toolchain/README.md` for the SDK, in-dross build and native Quake VM commands.
The x86 catalog now starts `oscar-quake-session`, a native supervisor which owns
the native game, hosted graphics service and existing local C dedicated server.
Only the graphics process receives Mesa's loader environment. Assets come from
a read-only `assets` broker service; the game receives native UDP authority.
Launcher close/reopen is tested with real local gameplay in a CPU-rendering VM.
The RV64 packaged session still uses the earlier compatibility path; physical
GPU validation of the new Memory-import boundary remains separate work.
