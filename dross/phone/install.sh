#!/usr/bin/env bash
# install.sh SERIAL MACHINE LEASE IMG KEY RESULTS: Dross on both boot slots of a OnePlus phone already in fastboot
#
#   SERIAL   the phone's serial (3563e30d for the 6, 26f89353 for the 6T)
#   MACHINE  its gpuq hardware name (oneplus6, oneplus6t); LEASE a granted lease on it, held by the caller
#   IMG      the shell image (dross-enchilada.img or dross-fajita.img), at most 64 MiB
#   KEY      that image's phone-client key
#   RESULTS  a new directory for the logs
#
# Run from the top of a dross checkout on pinkerton (or set DROSS to one). Every fastboot, console and phone command
# runs as `gpuq --on MACHINE run LEASE -- CMD`. Steps:
#   1. getvar slot lines; 2. RAM boot (`fastboot boot`), SSH over USB, `usb_console.py --fastboot`;
#   3. flash boot_a and boot_b, `set_active a`, reboot; 4. SSH, persistence file on /disk/home;
#   [optional] ship.py --missing, only if this checkout's ship.py has it, bounded, never fatal;
#   5. `usb_console.py --restart`, read the file again; 6. one update round (--fastboot, both slots, reboot).
# Never erases, wipes (-w) or locks. DRY_RUN=1 prints the commands without running them. SKIP_SHIP=1 skips the
# optional step; SHIP_TIMEOUT (default 900 s) bounds it. SLOT=a or SLOT=b writes only that slot and makes it active,
# so the other keeps the image it had as the bootloader's fallback (default SLOT=both). On the 6T every partition
# write first needs a fresh, affirmative bootloader battery reading of 3600..4400 mV (flash_power.py).
set -euo pipefail

[ $# -eq 6 ] || { sed -n '2,9p' "$0" >&2; exit 64; }
SERIAL=$1 MACHINE=$2 LEASE=$3 IMG=$4 KEY=$5 RESULTS=$6
TOOLS=$(cd "$(dirname "$0")" && pwd)
DROSS=${DROSS:-$(git rev-parse --show-toplevel 2>/dev/null || pwd)}
CONSOLE=$DROSS/dross/phone/usb_console.py
SHIP=$DROSS/dross/desktop/tools/ship.py
SSH6=$TOOLS/ssh6.py
[ -f "$SSH6" ] || SSH6=$DROSS/dross/phone/ssh6.py
DRY=${DRY_RUN:-0}
SLOT=${SLOT:-both}
MAX=67108864   # boot_a and boot_b are 0x4000000 on both phones

die() { echo "install.sh: $*" >&2; exit 1; }
[ -f "$CONSOLE" ] || die "no $CONSOLE: run from a dross checkout or set DROSS"
case "$SLOT" in a|b|both) ;; *) die "SLOT must be a, b or both" ;; esac
[ -f "$IMG" ] || die "no image $IMG"
[ -f "$KEY" ] || die "no key $KEY"
size=$(wc -c < "$IMG" | tr -d ' ')
[ "$size" -le "$MAX" ] || die "$IMG is $size bytes, over the $MAX-byte boot partition"
if [ -e "$RESULTS" ] && [ -n "$(ls -A "$RESULTS")" ]; then die "$RESULTS is not empty; give a new directory"; fi
mkdir -p "$RESULTS"
IMG=$(cd "$(dirname "$IMG")" && pwd)/$(basename "$IMG")
KEY=$(cd "$(dirname "$KEY")" && pwd)/$(basename "$KEY")
RESULTS=$(cd "$RESULTS" && pwd)
cd "$DROSS"

g() {  # one command under the lease
  if [ "$DRY" = 1 ]; then echo "+ gpuq --on $MACHINE run $LEASE -- $*"; return 0; fi
  gpuq --on "$MACHINE" run "$LEASE" -- "$@"
}
stamp() { date +%T; }
step() { echo; echo "== $(stamp) $*"; }
SLOTS='current-slot|slot-successful|slot-unbootable|slot-retry-count|unlocked|partition-size:boot_'
getvar() { g fastboot -s "$SERIAL" getvar all 2>&1 | grep -E "$SLOTS" || true; }
console() {  # read the console in the background until the device leaves the bus: console NAME [ARGS]
  local name=$1; shift
  if [ "$DRY" = 1 ]; then echo "+ (background) gpuq --on $MACHINE run $LEASE -- python3 $CONSOLE --serial $SERIAL --out $RESULTS/$name.log $*"; return 0; fi
  g python3 "$CONSOLE" --serial "$SERIAL" --out "$RESULTS/$name.log" "$@" > "$RESULTS/$name.stdout" 2>&1 &
  echo "console $name: pid $!"
}
fastboot_up() {  # wait for the phone in fastboot, up to 60 s
  [ "$DRY" = 1 ] && { g fastboot devices; return 0; }
  for _ in $(seq 60); do
    if g fastboot devices 2>/dev/null | grep -q "^$SERIAL"; then stamp; g fastboot devices; return 0; fi
    sleep 1
  done
  die "$SERIAL did not reach fastboot within 60 s"
}
on_phone() { g python3 "$SSH6" --wait "${WAIT:-180}" "$SERIAL" "$KEY" "$@"; }
flash_partition() {
  if [ "$MACHINE" = oneplus6t ] || [ "$SERIAL" = 26f89353 ]; then
    if [ "$DRY" = 1 ]; then echo '+ require affirmative 6T flash check and 3600..4400 mV'; else
      # Fresh before EACH partition, not a cached reading from before the RAM boot. Pipefail also rejects
      # a partial reply followed by a fastboot error. Do not log `getvar all`: it contains identifiers.
      g fastboot -s "$SERIAL" getvar all 2>&1 | python3 "$TOOLS/flash_power.py" || die 'unsafe or unknown power; not flashing'
    fi
  fi
  g fastboot -s "$SERIAL" flash "$1" "$IMG"
}
flash_both() {
  if [ "$SLOT" = both ]; then
    flash_partition boot_a
    flash_partition boot_b
    g fastboot -s "$SERIAL" set_active a
  else
    # One slot: the other keeps the image it had, and the bootloader falls back to it if this one never boots.
    flash_partition "boot_$SLOT"
    g fastboot -s "$SERIAL" set_active "$SLOT"
  fi
  getvar
}
bounded() {  # bounded SECONDS CMD...: run CMD in its own process group, end that group after SECONDS
  python3 - "$@" <<'EOF'
import os, signal, subprocess, sys
limit, command = float(sys.argv[1]), sys.argv[2:]
child = subprocess.Popen(command, start_new_session=True)
try:
    sys.exit(child.wait(timeout=limit))
except subprocess.TimeoutExpired:
    os.killpg(child.pid, signal.SIGTERM)
    print(f'install.sh: ended after {limit:g} s', file=sys.stderr)
    sys.exit(124)
EOF
}
TOKEN="dross-install $(date +%Y%m%dT%H%M%S) $(shasum -a 256 "$IMG" | cut -c1-16)"
FILE=/disk/home/dross-install-check

{
step "0. image"
echo "$(shasum -a 256 "$IMG" | cut -d' ' -f1)  $IMG ($size bytes)"
echo "dross checkout: $(git -C "$DROSS" rev-parse HEAD)"

step "1. getvar before"
g fastboot devices
if [ "$DRY" = 1 ]; then
  getvar | tee "$RESULTS/getvar-before.txt"
else
  # A failed fastboot command can still print fields. Do not act on a partial reply.
  g fastboot -s "$SERIAL" getvar all 2>&1 | grep -E "$SLOTS" | tee "$RESULTS/getvar-before.txt" \
    || die "could not read slot fields for $SERIAL"
  awk '
    { sub(/^[[:space:]]*/, ""); sub(/^\(bootloader\)[[:space:]]*/, "") }
    /^unlocked([[:space:]]|:|$)/ { count++; if ($0 ~ /^unlocked:[[:space:]]*yes[[:space:]]*$/) yes++ }
    END { exit !(count == 1 && yes == 1) }
  ' "$RESULTS/getvar-before.txt" || die "$SERIAL is not in fastboot or not unlocked"
fi

step "2. RAM boot"
console console-1-ramboot
g fastboot -s "$SERIAL" boot "$IMG"
on_phone 'uname -a; echo ssh-ok'
stamp
g python3 "$CONSOLE" --fastboot --serial "$SERIAL"
fastboot_up
wait || true

step "3. flash (slot $SLOT), set active, reboot"
flash_both | tee "$RESULTS/getvar-after-flash.txt"
console console-2-first-boot
g fastboot -s "$SERIAL" reboot

step "4. first boot from flash: SSH and a file on /disk/home"
on_phone "uname -a; mount | grep ' /disk' || true; mkdir -p /disk/home && echo '$TOKEN' > $FILE && sync && cat $FILE && echo ssh-ok"

step "optional: ship.py --missing (not required for the install)"
if [ "${SKIP_SHIP:-0}" = 1 ]; then
  echo "skipped (SKIP_SHIP=1)"
elif grep -q -- "'--missing'" "$SHIP" 2>/dev/null; then
  if [ "$DRY" = 1 ]; then
    echo "+ gpuq --on $MACHINE run $LEASE -- python3 $SHIP --host HOST --key KEYCOPY --missing (bounded ${SHIP_TIMEOUT:-900} s)"
  else
    host=$(g python3 "$SSH6" --host "$SERIAL" || true)
    # ship.py keeps known hosts beside the key; a copy keeps an older image's host key from refusing this one.
    tmp=$(mktemp -d); cp "$KEY" "$tmp/phone-client"
    bounded "${SHIP_TIMEOUT:-900}" gpuq --on "$MACHINE" run "$LEASE" -- python3 "$SHIP" --host "$host" --key "$tmp/phone-client" --missing \
      && echo "ship.py --missing: done" || echo "ship.py --missing: failed or ended (exit $?); the install goes on"
    rm -rf "$tmp"
  fi
else
  echo "skipped: $SHIP has no --missing (it comes with browser/every-platform)"
fi

step "5. usb_console.py --restart, then read the file again"
console console-3-after-restart
g python3 "$CONSOLE" --restart --serial "$SERIAL"
got=$(on_phone "cat $FILE"); echo "$got"
[ "$DRY" = 1 ] || [ "$got" = "$TOKEN" ] || die "the file on /disk/home did not survive the restart"
echo "persistence: ok"

step "6. update round: --fastboot, flash (slot $SLOT), set active, reboot"
g python3 "$CONSOLE" --fastboot --serial "$SERIAL"
fastboot_up
wait || true
flash_both | tee "$RESULTS/getvar-after-update.txt"
console console-4-after-update --read 60
g fastboot -s "$SERIAL" reboot
on_phone "uname -a; echo ssh-ok"
got=$(on_phone "cat $FILE"); echo "$got"
[ "$DRY" = 1 ] || [ "$got" = "$TOKEN" ] || die "the file on /disk/home did not survive the update"
wait || true

step "done: Dross on slot $SLOT, file kept across a restart and an update"
} 2>&1 | tee "$RESULTS/install.log"
exit "${PIPESTATUS[0]}"
