# Firmware import

`radeon/CEDAR_{pfp,me,rlc}.bin` and `LICENSES/LICENSE.radeon`, copied into `radeon/`, unmodified, from
[linux-firmware](https://gitlab.com/kernel-firmware/linux-firmware/-/tree/main/radeon).
The hashes match voyage's distribution `/lib/firmware/radeon` copies. `driver/cedar`
embeds them, so a native image needs no filesystem to bring up the CP and RLC.

| File | SHA-256 |
|---|---|
| `CEDAR_me.bin` | `86cec272c18673356c0e8d774d7ed48976baa631f79734225522a928e9089db4` |
| `CEDAR_pfp.bin` | `bf614bcdd72fd23a919d2bf39ec065824f0c327e50b9ba3d9d39cb675764fcf3` |
| `CEDAR_rlc.bin` | `937283012c1f07fc597240df91148906f2e6e68c8a2cb66b406db8b014c2f441` |
| `LICENSE.radeon` | `fc6223d4bfe9f2f9e2eddc44b9fe5721d0caf49f01cb08d602906add686d8c6f` |
