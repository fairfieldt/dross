#!/usr/bin/env bash
# Start a program in the guest's signed-in desktop (not the ssh session).
#   run.sh [--wait SECONDS] [--cwd DIR] [--log FILE] [--env K=V]... EXE [ARGS...]
# EXE and DIR are guest paths, e.g. 'C:\Users\lab\src\scrawl\target\debug\scrawl.exe'.
# Prints pid=, log= (stdout+stderr, default C:\scrawl-vm\out\<exe>.log) and,
# with --wait, exit= once the program ends (or exit=running on timeout).
# Fetch the log with: ssh.sh type 'C:\scrawl-vm\out\<exe>.log'
set -euo pipefail
. "$(dirname "$0")/common.sh"
wait=0; cwd=; log=; envs=()
while [ "$#" -gt 0 ]; do
    case "$1" in
    --wait) wait=$2; shift 2 ;;
    --cwd) cwd=$2; shift 2 ;;
    --log) log=$2; shift 2 ;;
    --env) envs+=("$2"); shift 2 ;;
    --) shift; break ;;
    -*) winvm_die "unknown option $1" ;;
    *) break ;;
    esac
done
[ "$#" -ge 1 ] || { sed -n '2,8p' "$0" >&2; exit 2; }
spec=$(python3 -I -c '
import json, sys
exe, wait, cwd, log, nenv = sys.argv[1:6]
envs = sys.argv[6:6 + int(nenv)]
args = sys.argv[6 + int(nenv):]
print(json.dumps({"exe": exe, "args": args, "wait": int(wait), "cwd": cwd, "log": log,
                  "env": dict(e.split("=", 1) for e in envs)}))' "$1" "$wait" "$cwd" "$log" "${#envs[@]}" "${envs[@]+"${envs[@]}"}" "${@:2}")
winvm_in_session session-run.ps1 "$spec" $((wait + 120)) | tr -d '\r'
