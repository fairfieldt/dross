wgpu-hal 30.0.1 from crates.io, licensed MIT OR Apache-2.0.

Native dross selects statically linked RADV through its instance-proc-address
entrypoint and disables ash dynamic loading. Other targets retain upstream
loader behavior. No GPU execution or completion is emulated.
