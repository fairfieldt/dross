#!/usr/bin/env bash
# ssh into the guest through the Hyper-V host, resolving its current address.
#   ssh.sh                  interactive shell (cmd.exe; type powershell for PowerShell)
#   ssh.sh <command...>     run a command (cmd.exe syntax)
#   ssh.sh --print          print the equivalent ssh arguments
set -euo pipefail
. "$(dirname "$0")/common.sh"
ip=$(winvm_ip)
if [ "${1:-}" = "--print" ]; then echo "ssh $(winvm_ssh_opts "$ip")"; exit 0; fi
# shellcheck disable=SC2046
if [ "$#" -eq 0 ]; then
    exec ssh -t $(winvm_ssh_opts "$ip" | sed 's/-o BatchMode=yes //')
fi
exec ssh $(winvm_ssh_opts "$ip") "$@"
