# Windows 11 dev VM for host UI work

Scripts to build and drive a Windows 11 VM (`scrawl-dev`) on the Hyper-V host
`red`, from a Mac or Linux machine that reaches red with `ssh red`. They run
bash here and PowerShell on red or in the guest; nothing is installed on red.

The VM: Gen 2, 8 vCPUs, 16 GB, 1920x1080 console, TPM, Default Switch, on a
differencing disk `C:\VMs\scrawl-dev\windows11.vhdx` over the read-only template
`C:\VMs\WindowsLab\windows11.vhdx` (160 GB virtual, so no resize was needed).
Guest account `.\lab`, an administrator, signed in automatically at every
boot and after every sign-out. Its password lives only in the guest
(`C:\Lab\credentials.json` and the Winlogon auto-logon value); the scripts use
ssh keys and never need it.

Environment overrides: `WINVM_HOST` (default `red`), `WINVM_NAME`
(`scrawl-dev`), `WINVM_USER` (`lab`).

## Create (once)

    ./vm.sh create      # VM + differencing disk, starts the template's first boot
    ./vm.sh bootstrap   # waits for first boot, then over PowerShell Direct:
                        # OpenSSH Server + your ~/.ssh/id_ed25519.pub, auto-logon,
                        # no sleep / display-off / lock screen, then reboots
    ./vm.sh toolchain   # Git, VS 2022 Build Tools (C++ + Windows SDK), rustup stable MSVC

`bootstrap` reads the clone's password by shutting the VM down and mounting
its own disk read-only on red (as `Get-WindowsLabLogin.ps1` does); it is used
on red for PowerShell Direct and auto-logon and is never printed.

## Day to day

    ./vm.sh start | stop | status | ip
    ./ssh.sh                          # interactive cmd.exe in the guest
    ./ssh.sh 'cd C:\Users\lab\src && cargo build'
    ./ssh.sh --print                  # the ssh command line for the current address

The guest's address on the Default Switch changes across reboots; every script
asks red (`Get-VMNetworkAdapter`) each time. ssh goes through red as a jump
host and keeps one known_hosts entry under the alias `scrawl-dev`. To get a
plain `ssh scrawl-dev`, add this to `~/.ssh/config` (adjust the path):

    Host scrawl-dev
        User lab
        HostKeyAlias scrawl-dev
        ProxyCommand sh -c 'exec ssh -W "$(/path/to/windows-vm/vm.sh ip):22" red'

Copy files with `scp` using `./ssh.sh --print`'s options, or
`scp -J red -o HostKeyAlias=scrawl-dev file lab@$(./vm.sh ip):C:/Users/lab/`.

The ssh session is not the desktop: GUI programs must be started with
`run.sh`, which runs them in lab's signed-in session.

## Run, look, type, click

    ./run.sh 'C:\Users\lab\src\scrawl\target\debug\scrawl.exe' --some-arg
    ./run.sh --wait 30 --cwd 'C:\work' --env RUST_LOG=debug 'C:\path\app.exe'
    ./shot.sh /tmp/desktop.png              # in-session capture, full resolution
    ./shot.sh --console /tmp/console.png    # Hyper-V framebuffer from red (RGB565);
                                            # works at boot, sign-in, lock screen
    ./input.sh 'focus:~Scrawl' 'text:Hello, world' key:enter key:ctrl+s
    ./input.sh focus:1234 click:400,300 click:400,300,right key:esc scroll:-3

`run.sh` prints `pid=`, `log=` (stdout and stderr, default
`C:\scrawl-vm\out\<exe>.log`) and with `--wait N` the exit code. Read the log
with `./ssh.sh type 'C:\scrawl-vm\out\app.log'`. Stop a program with
`./ssh.sh taskkill /PID <pid>` (only PIDs you started).

`input.sh` steps run in order: `focus:<pid>` or `focus:~<title regex>`,
`text:<string>`, `key:<combo>` (`enter`, `tab`, `esc`, `ctrl+s`,
`ctrl+shift+z`, `alt+f4`, `f5`, arrows, `home`, `pageup` ...),
`click:x,y[,right|middle|double]`, `move:x,y`, `down:x,y`/`up:x,y` (drag),
`scroll:<clicks>`, `sleep:<ms>`. Coordinates are physical desktop pixels, the
same as in `shot.sh`'s PNG, whatever the scale.

## Display scale

    ./set-scale.sh 150          # 100 | 125 | 150 | 175
    ./set-scale.sh 125 --live   # no sign-out
    ./set-scale.sh --show

This sets the scale as Settings > Display > Scale does, signs lab out and
waits for auto-logon to sign back in (so DPI-unaware programs and the system
DPI match), then prints what the new session reports, e.g.
`display0 recommended=100% current=150% max=175%` and
`monitor_dpi=144 ... system_dpi=144`. With `--live`, per-monitor-aware
programs such as winit ones follow at once but `system_dpi` stays old until
the next sign-in. The sign-out closes every program in the session.

## How it works

- `ps/host-*.ps1` run on red, fed through ssh stdin; arguments travel as one
  base64 JSON string, so there is no quoting through cmd.exe.
- `ps/guest-*.ps1` run in the guest over ssh the same way.
- `ps/session-*.ps1` are copied to `C:\scrawl-vm` in the guest and run inside
  the desktop session by `guest-in-session.ps1`: a one-shot scheduled task
  with an Interactive principal for lab starts `wscript hidden.vbs`, which
  starts PowerShell with no window (so nothing steals focus from the app),
  and the task is deleted afterwards. Tasks run at lab's normal (filtered,
  medium) integrity, so the input helper can reach programs `run.sh` starts.
