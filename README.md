# dross

Dross is the kernel of Oscar, an operating system with Mac Pro 6,1, LCD Steam
Deck, HiFive Unmatched and AArch64 QEMU profiles.
This repository includes Oscar's desktop, networking and userland, plus the
userspace GPU, Thunderbolt and Ethernet drivers.

- [Kernel, interfaces, build and hardware instructions](dross/README.md)
- [Oscar desktop](dross/desktop/README.md)
- [Current source and acceptance boundaries](dross/STATUS.md)
- [Full Mac/Deck images](dross/desktop/tools/FULL-IMAGES.md)
- [RV64 desktop](dross/rv64/DESKTOP.md)
- [AArch64 desktop](dross/aarch64/README.md) and [6T layout emulator](dross/aarch64/PHONE.md)
- [Drivers: gpud, tbd and ethd](driver/README.md)
- [Repository split and source ownership](MIGRATION.md)

The existing layout keeps build paths intact: `dross/` and `driver/` are
separate Cargo workspaces. Run commands from the directory named in each guide.
For host allocator and ACPI tests:

```sh
cd dross
cargo test -p acpi-tables -p pmm
```

The inference engine remains in [trashcan](https://github.com/fairfieldt/trashcan).
Build or stage its executables separately when using Oscar's inference setup.

## Remotes

Private repositories:

- [GitHub](https://github.com/fairfieldt/dross)
- [git.tdf.sh](https://git.tdf.sh/fairfieldt/dross)

To fetch from GitHub and push to both hosts in a new clone:

```sh
git clone https://github.com/fairfieldt/dross.git
cd dross
git remote add forgejo git@git.tdf.sh:fairfieldt/dross.git
git remote set-url --add --push origin https://github.com/fairfieldt/dross.git
git remote set-url --add --push origin git@git.tdf.sh:fairfieldt/dross.git
```

`git push` updates both hosts sequentially. If one fails, retry that host
explicitly and compare `main` on both remotes.
