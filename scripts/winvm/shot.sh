#!/usr/bin/env bash
# Screenshot the guest desktop to a PNG on this machine.
#   shot.sh OUT.png            capture inside the signed-in session, full resolution
#   shot.sh --console OUT.png  Hyper-V console framebuffer from the host (RGB565);
#                              works at boot, at the sign-in screen, when locked
set -euo pipefail
. "$(dirname "$0")/common.sh"
mode=session
[ "${1:-}" = "--console" ] && { mode=console; shift; }
out=${1:-}
[ -n "$out" ] || { sed -n '2,5p' "$0" >&2; exit 2; }
if [ "$mode" = console ]; then
    remote=$(winvm_host_ps host-shot.ps1 | LC_ALL=C tr -d '\r' | tail -1 | tr '\\' /)
    scp -q -o BatchMode=yes "$WINVM_HOST:$remote" "$out"
    ssh -o BatchMode=yes "$WINVM_HOST" "del \"$(echo "$remote" | tr / '\\')\""
else
    winvm_guest
    name="shot-$(date +%Y%m%d-%H%M%S)-$$.png"
    winvm_in_session session-shot.ps1 "{\"path\": \"C:\\\\winvm\\\\out\\\\$name\"}" 60 | LC_ALL=C tr -d '\r' | grep -v '^$' >&2
    dest="${WINVM_SSH[${#WINVM_SSH[@]}-1]}"
    scp -q "${WINVM_SSH[@]:0:${#WINVM_SSH[@]}-1}" "$dest:C:/winvm/out/$name" "$out"
    ssh "${WINVM_SSH[@]}" "del C:\\winvm\\out\\$name"
fi
echo "$out"
