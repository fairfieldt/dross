#!/usr/bin/env bash
# Set the guest's display scale and confirm it.
#   set-scale.sh 100|125|150|175 [--live]
#   set-scale.sh --show
# Sets the scale like Settings > Display > Scale, then signs lab out; auto-logon
# signs back in so the system DPI (used by DPI-unaware programs) matches too.
# --live skips the sign-out: per-monitor-aware programs (winit) follow at
# once, but system_dpi keeps its old value until the next sign-in.
# Prints the scale and DPI read back from the new session.
set -euo pipefail
. "$(dirname "$0")/common.sh"
case "${1:-}" in
--show) winvm_in_session session-scale.ps1 '{}' | LC_ALL=C tr -d '\r' | grep -v '^$'; exit 0 ;;
100|125|150|175|200|225) percent=$1 ;;
*) sed -n '2,9p' "$0" >&2; exit 2 ;;
esac
winvm_in_session session-scale.ps1 "{\"percent\": $percent}" | LC_ALL=C tr -d '\r' | grep -v '^$'
if [ "${2:-}" != "--live" ]; then
    echo "signing lab out; auto-logon signs back in"
    winvm_guest_ps guest-relogon.ps1 | LC_ALL=C tr -d '\r' | grep -v '^$'
    echo "after sign-in:"
    winvm_in_session session-scale.ps1 '{}' | LC_ALL=C tr -d '\r' | grep -v '^$'
fi
