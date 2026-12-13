"""The VAIO machine graph’s service recipes, shared by the image builder and live shipper."""

# The drivers and services each platform's lines start, built here: (cargo package, features, binary). pcid is the PCI
# root init starts by itself when the image carries it.
SYSTEM = [('init', '', 'init'), ('dross-serviced', '', 'serviced'), ('pcid', '', 'pcid'), ('powerd', '', 'powerd'),
          ('fsd', '', 'fsd')]
# The drivers the port's lanes are writing, one place each: a lane's merge adds its program here and its line to
# desktop/oscar/platforms/vaio.toml and vaio-vm.toml.
DRIVERS = {
    'vaio-vm': [
        # usbd's OHCI engine on the two controllers' keyboard and mouse, one run each.
        ('usbd', '', 'usbd'),
        # The PS/2 keyboard and mouse.
        ('i8042d', '', 'i8042d'),
        # The primary master on QEMU's PIIX.
        ('atad', '', 'atad'),
        # The paged files of the boot slots' image, on the primary slave.
        ('boot-slots', 'native', 'boot-image'),
        # ACPI on QEMU's pc: the SCI and the power button.
        ('acpid', '', 'acpid'),
        # QEMU's RV100 at the panel's 1280x600, in place of the firmware framebuffer, as on the machine.
        ('radeond', '', 'radeond'),
        # The VAIO's audio service, which finds no ALi M5451 here and says so.
        ('audiod', 'native', 'audiod'),
        # Bluetooth: btd over usbd's HCI link, and acpid's BTQ1/BTS1 where QEMU has no SPIC.
        ('btd', '', 'btd'),
        ('btd', '', 'bluetooth-switch-fake'),
    ],
    'vaio': [
        # usbd's OHCI engine on the ALi M5237s: keyboard, mouse and the AX88179's Ethernet.
        ('usbd', '', 'usbd'),
        # The keyboard and stick.
        ('i8042d', '', 'i8042d'),
        # The ALi M5229's primary master, programmed I/O, for filedisk alone.
        ('atad', '', 'atad'),
        # D:'s two files over atad's blocks: the data disk, D:\dross\data.img, and the boot slots, D:\dross\boot.img.
        ('filedisk', 'native', 'filedisk'),
        # The boot slots (user/boot-slots): installs a staged image as a trial, confirms it once it has booted OK, and
        # puts the slots back after a trial that failed.
        ('boot-slots', 'native', 'boot-update'),
        # The booted image's paged files (the fonts the bundle doesn't hold), through filedisk's view of the slots.
        ('boot-slots', 'native', 'boot-image'),
        # The ALi M7101's watchdog, which GRUB arms for a trial: stopped once boot-update confirms the trial.
        ('ali-watchdog', 'native', 'ali-watchdog'),
        # ACPI: the EC, battery, lid, power button, backlight and Sony's SPIC.
        ('acpid', '', 'acpid'),
        # The real Motion Eye on this machine; its pinned firmware is read at run time, not redistributed.
        ('mb86393', '', 'mb86393d'),
        # The Mobility Radeon M6 and the panel, in place of the firmware framebuffer.
        ('radeond', '', 'radeond'),
        # The ALi M5451 and its AC'97 codec: `audio`, `microphone` and the volume.
        ('audiod', 'native', 'audiod'),
        # Bluetooth: the shared host and control service over usbd's HCI link, powered through acpid's SPIC.
        ('btd', '', 'btd'),
    ],
}
