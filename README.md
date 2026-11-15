# dross

Dross is the kernel of Oscar, an operating system with Mac Pro 6,1, LCD Steam
Deck, HiFive Unmatched and AArch64 QEMU profiles.
This repository includes Oscar's desktop, networking and userland, plus the
userspace GPU, Thunderbolt and Ethernet drivers.

- [Kernel, interfaces, build and hardware instructions](dross/README.md)
- [Oscar desktop](dross/desktop/README.md)
- [WebKit port plan](dross/desktop/webkit/PLAN.md)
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

git.tdf.sh is the repository's home. GitHub is a push mirror: Forgejo sends
each push on to it within seconds and overwrites what is there, so a commit or
branch pushed only to GitHub is lost at the next sync. Clone from and push to
git.tdf.sh:

```sh
git clone git@git.tdf.sh:fairfieldt/dross.git
```

In a clone made from GitHub, point pushes at git.tdf.sh:

```sh
git remote set-url --push origin git@git.tdf.sh:fairfieldt/dross.git
```
