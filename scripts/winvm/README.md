# winvm: Windows 11 VMs on red

`scripts/winvm/winvm` gives you a Windows 11 VM with SSH, Git, Rust (stable MSVC) and the
Visual Studio 2022 C++ Build Tools in about a minute, plus a signed-in desktop you can drive
from your shell: start GUI programs, type, click, take screenshots and change the display
scale. Use it to build and test anything on Windows. Make your own VM, and remove it when your
work is done.

The VMs run on `red` (Windows 11 Pro, Hyper-V, 24 cores, 64 GB). You need `ssh red` to work
from where you run this, which is true on pinkerton. Agents running on red itself can run the
`ps/host-*.ps1` scripts directly; see "How it works".

## Quick start

    scripts/winvm/winvm new my-task-win              # ~1 minute; prints "ready ... ip=..."
    scripts/winvm/winvm ssh my-task-win 'cargo --version'
    scripts/winvm/winvm cp my-task-win ./myproj :C:/Users/lab/
    scripts/winvm/winvm ssh my-task-win 'cd C:\Users\lab\myproj && cargo build'
    scripts/winvm/winvm run my-task-win 'C:\Users\lab\myproj\target\debug\app.exe'
    scripts/winvm/winvm input my-task-win 'focus:~My App' 'text:Hello' key:ctrl+s
    scripts/winvm/winvm shot my-task-win /tmp/app.png   # then look at the PNG
    scripts/winvm/winvm rm my-task-win               # when done

Name the VM after your task (letters, digits and `-`). `winvm list` shows every VM on red,
whose it is, the templates and free memory.

## Commands

| Command | What it does |
| --- | --- |
| `new NAME [--cpus N] [--memory GB] [--template V]` | Clone the newest dev template (default 8 CPUs, 16 GB). Gives the VM its own computer name and SSH host keys and authorizes your `~/.ssh/id_*.pub`, then waits until `lab` is signed in at the desktop and SSH answers. Refuses if red would have under 8 GB free. |
| `rm NAME` | Turn off and delete a VM that winvm made, with its folder. Refuses any other VM. |
| `list` | All VMs on red, the templates and free memory. |
| `start` / `stop` / `status` / `ip NAME` | `stop` is a clean guest shutdown. A started VM signs in on its own. |
| `ssh NAME [COMMAND...]` | `cmd.exe` in the guest (type `powershell` for PowerShell). Use it for builds and tests that don't need the desktop. The address changes across reboots, and winvm looks it up each time. |
| `cp NAME SRC... DEST` | `scp -r`. Prefix guest paths with `:`, e.g. `:C:/Users/lab/x`. |
| `run NAME [--wait S] [--cwd DIR] [--log FILE] [--env K=V] EXE [ARGS]` | Start a program in the signed-in desktop. It prints `pid=` and `log=`; stdout and stderr go to `C:\winvm\out\<exe>.log` by default. Stop it with `winvm ssh NAME taskkill /F /PID <pid>`, and only for PIDs you started. |
| `shot NAME OUT.png [--console]` | Screenshot of the desktop at full resolution (1920x1080). `--console` grabs the Hyper-V framebuffer from red instead, which also works at boot and at the sign-in screen. |
| `input NAME STEP...` | Steps run in order: `focus:<pid>` or `focus:~<title regex>`, `text:<string>`, `key:<combo>` (`enter`, `tab`, `esc`, `ctrl+s`, `ctrl+shift+z`, `alt+f4`, `f5`, arrows, `home`, `pageup`...), `click:x,y[,right\|middle\|double]`, `move:x,y`, `down:x,y` / `up:x,y` (drag), `scroll:<clicks>`, `sleep:<ms>`. Coordinates are physical pixels, the same as in `shot`. `text:` types real key presses (with scan codes) for characters the US layout has, and Unicode packets for the rest. |
| `scale NAME 100\|125\|150\|175 [--live]`, `scale NAME --show` | Set the display scale as Settings > Display > Scale does, then sign out and back in so the system DPI matches. `--live` skips the sign-out: per-monitor-aware programs follow at once, but the system DPI stays old. The sign-out closes every program on the desktop. |

## What's in a VM

- Windows 11 Enterprise **Evaluation**. The licence expires **2027-03-02**; build a
  new template from a fresh evaluation image before then (see "Templates").
- Account `.\lab`, an administrator, signed in automatically at every boot and after every
  sign-out. Its password lives only in the guest (`C:\Lab\credentials.json`) and in the
  template's admin-only JSON on red. You never need it: SSH uses your key.
- Git, rustup with stable `x86_64-pc-windows-msvc`, and VS 2022 Build Tools with the C++
  workload and the Windows 11 SDK. Run `rustup update` if you need a newer Rust than the
  template's.
- Firefox, Edge, PowerShell 7 and a few reverse-engineering tools from the base lab image.
- 160 GB virtual disk, as a differencing disk over the template, so a new VM starts at a few
  MB and grows as you write.
- Network: Hyper-V's Default Switch (NAT). The guest reaches the internet. You reach it
  through red as an SSH jump host, and winvm does that for you.

## Rules

- **Make your own VM.** Don't use someone else's: `list` shows who made each one. The VMs
  `d2moo-*`, `lab-01` and `webb3-test` aren't winvm's. Leave them, and everything else in
  `C:\VMs\WindowsLab`, alone.
- **Remove your VM when your task ends** (`winvm rm NAME`), as with any test VM (AGENTS.md).
  Copy out any logs you want to keep first.
- **Never write to a template.** Templates are read-only, and VMs depend on them. To change
  what's in one, make a new version.
- Mind red's memory: 64 GB in total, shared with whatever else runs there. Use `--memory 8`
  for light work.

## Templates

Templates are `C:\VMs\WindowsDev\windows11-dev-vN.vhdx`. Each has a
`windows11-dev-vN.json` beside it, readable only by Administrators, holding the guest
password that `new` uses for PowerShell Direct. `new` uses the highest N unless you pass
`--template N`.

To make a new version, for example to add a tool to every VM or before the licence expires:

    scripts/winvm/winvm new tmpl-build                # from the current template, or
    WINVM_NAME=tmpl-build scripts/winvm/vm.sh build   # from the bare windows11.vhdx (30-40 min)
    # change what you need over winvm ssh
    scripts/winvm/winvm capture tmpl-build 2          # writes windows11-dev-v2.vhdx (~2 min)
    scripts/winvm/winvm rm tmpl-build

`capture` doesn't stop the VM. A production checkpoint freezes its disk, and the frozen state
is merged into a standalone VHDX. The checkpoint is then merged back, and the copy is cleaned
offline: `C:\Users\lab\src`, `C:\work`, `C:\winvm\out`, SSH host keys and authorized keys are
removed. Finally the copy is marked read-only.

History: v1 (2026-12-02) was made from `scrawl-dev`, which was built with `vm.sh build`
from `C:\VMs\WindowsLab\windows11.vhdx`.

## Pitfalls already solved (don't rediscover them)

- **This Windows build turns auto-logon off after every automatic sign-in.** It sets
  `AutoAdminLogon=0` and deletes `DefaultPassword`; no script or policy does it.
  `ps/guest-autologon.ps1` installs a SYSTEM task, `winvm-autologon`, that re-arms it at
  startup and 15 s after each sign-in. Without it, the second boot stops at the lock screen.
  It also sets `DevicePasswordLessBuildVersion=0`.
- **`Restart-VM` defaults to a hard reset**, which loses files just written in the guest (a
  clone's authorized keys came back as zero bytes). Use `-Type Reboot`.
- **GUI programs must start in the desktop session, not the SSH session.** `run`, `input`,
  `shot` and `scale` go through a one-shot scheduled task with an Interactive principal, started
  through `wscript` so no console window takes focus from the app.
- **`SendInput` without scan codes** gives programs that read physical keys (winit) nothing to
  map, and Unicode packets arrive as `VK_PACKET`. `input` sends real scan codes.
- **Hyper-V won't create a disk file whose name doesn't end in `.vhdx`.**
- The base image's own first-boot auto-logon never completes (`lab-01` shows the same). That's
  why `vm.sh build` reads the clone password from the disk and finishes setup over PowerShell
  Direct.

## How it works

- `winvm` is bash. `ps/host-*.ps1` run on red and `ps/guest-*.ps1` run in the guest, each fed
  through `ssh` stdin. Their arguments travel as one base64 JSON string, so no quoting crosses
  `cmd.exe`.
- `ps/session-*.ps1` are copied to `C:\winvm` in the guest and run inside the desktop session
  by `guest-in-session.ps1`.
- SSH to a guest is `ssh -J red lab@<ip>` with `HostKeyAlias=<vm name>`. `winvm ssh NAME --print`
  prints the full command.
- On red itself, call a host script directly, e.g.
  `& ([scriptblock]::Create((Get-Content ps\host-list.ps1 -Raw))) ''`; arguments are base64 JSON
  as made by `winvm_args` in `common.sh`.
