# Quake input data

`src/event.rs` and `src/dpi.rs` are the portable data definitions from winit
0.25.0, commit `316d8306ab203b92ed0b4d3695e7ab46da04b8ca`, under its retained Apache-2.0 license. Oscar's existing Quake adapter
constructs these events from native window/input messages. The small lib.rs
provides opaque synthetic identities and Theme; it has no window creation,
platform event loop, X11, Wayland or graphics loader. Host builds continue using
upstream winit. Unused optional mint conversions are omitted. The legacy upstream Host/event-loop adapter is excluded from the
native library; the Oscar application already drives its own frame/input loop.
