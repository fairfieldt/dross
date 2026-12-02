#!/usr/bin/env bash
# Manage the Windows dev VM on the Hyper-V host.
#   vm.sh create      new VM (8 vCPU, 16 GB, 1920x1080) on the windows11.vhdx template
#   vm.sh bootstrap   after create: sshd + this Mac's key, auto-logon, no sleep/lock
#   vm.sh toolchain   Git, VS 2022 Build Tools (C++ + SDK), rustup stable MSVC
#   vm.sh start|stop|status|ip
set -euo pipefail
. "$(dirname "$0")/common.sh"

pubkey() {
    local k
    for k in ~/.ssh/id_ed25519.pub ~/.ssh/id_ecdsa.pub ~/.ssh/id_rsa.pub; do
        [ -f "$k" ] && { cat "$k"; return; }
    done
    winvm_die "no ssh public key in ~/.ssh"
}

case "${1:-}" in
create) winvm_host_ps host-vm.ps1 action create cpus 8 memoryGB 16 ;;
start)  winvm_host_ps host-vm.ps1 action start ;;
stop)   winvm_host_ps host-vm.ps1 action stop ;;
status) winvm_host_ps host-vm.ps1 action status ;;
ip)     winvm_ip ;;
bootstrap)
    b64=$(winvm_args name "$WINVM_NAME" pubkey "$(pubkey)")
    {
        printf '$a = '"'"'%s'"'"'\n' "$b64"
        printf '$GuestScript = @'"'"'\n'
        cat "$WINVM_PS/guest-bootstrap.ps1"
        printf '\n'"'"'@\n'
        cat "$WINVM_PS/host-bootstrap.ps1"
    } | ssh -o BatchMode=yes "$WINVM_HOST" "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \"& ([scriptblock]::Create([Console]::In.ReadToEnd()))\""
    "$WINVM_DIR/ssh.sh" hostname
    ;;
toolchain)
    winvm_guest_ps guest-toolchain.ps1
    ;;
*) sed -n '2,7p' "$0" >&2; exit 2 ;;
esac
