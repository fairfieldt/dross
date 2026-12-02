#!/usr/bin/env bash
# Send keyboard and mouse input in the guest's desktop session (SendInput).
# Each argument is one step, run in order:
#   focus:<pid> | focus:~<title regex>   bring a window to the front first
#   text:<string>                        type text
#   key:<combo>                          enter, tab, ctrl+s, ctrl+shift+z, alt+f4, f5 ...
#   click:<x>,<y>[,right|middle|double]  physical pixels, same as shot.sh's PNG
#   move:<x>,<y>  down:<x>,<y>  up:<x>,<y>  scroll:<clicks>  sleep:<ms>
# Example: input.sh 'focus:~Scrawl' 'text:Hello, world' key:enter key:ctrl+s
# --delay MS sets the pause after each step (default 40).
set -euo pipefail
. "$(dirname "$0")/common.sh"
delay=40
[ "${1:-}" = "--delay" ] && { delay=$2; shift 2; }
[ "$#" -ge 1 ] || { sed -n '2,10p' "$0" >&2; exit 2; }
spec=$(python3 -I -c 'import json, sys; print(json.dumps({"ops": sys.argv[2:], "delay": int(sys.argv[1])}))' "$delay" "$@")
winvm_in_session session-input.ps1 "$spec" | LC_ALL=C tr -d '\r' | grep -v '^$'
