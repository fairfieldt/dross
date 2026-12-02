# Shared settings and helpers for the Windows VM scripts. Source, don't run.
#
# Overridable from the environment:
#   WINVM_HOST  Hyper-V host reached with ssh (default red)
#   WINVM_NAME  VM name on that host (the winvm command sets it)
#   WINVM_USER  guest account (default lab)

WINVM_HOST=${WINVM_HOST:-red}
WINVM_NAME=${WINVM_NAME:?set WINVM_NAME or use the winvm command}
WINVM_USER=${WINVM_USER:-lab}
WINVM_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
WINVM_PS="$WINVM_DIR/ps"
# Where helper scripts and run output live inside the guest.
WINVM_GUEST_DIR='C:\winvm'

winvm_die() { echo "$(basename "$0"): $*" >&2; exit 1; }

# JSON-encode "key value key value ..." as a base64 string, so arguments cross
# ssh, cmd.exe and PowerShell without any quoting rules applying.
winvm_args() {
    python3 -I -c '
import base64, json, sys
a = sys.argv[1:]
d = {}
for k, v in zip(a[0::2], a[1::2]):
    if v.startswith("json:"):
        v = json.loads(v[5:])
    d[k] = v
print(base64.b64encode(json.dumps(d).encode()).decode())' "$@"
}

# Run a local .ps1 on an ssh target, fed through stdin. The script gets one
# parameter: the base64 JSON from winvm_args.
#   winvm_ps_on <ssh-args...> -- <script.ps1> [key value ...]
winvm_ps_on() {
    local ssh_args=()
    while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do ssh_args+=("$1"); shift; done
    shift
    local script=$1; shift
    local b64
    b64=$(winvm_args "$@")
    ssh "${ssh_args[@]}" "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \"& ([scriptblock]::Create([Console]::In.ReadToEnd())) '$b64'\"" < "$script"
}

# Run a ps1 from ps/ on the Hyper-V host.
winvm_host_ps() {
    local script=$1; shift
    winvm_ps_on -o BatchMode=yes "$WINVM_HOST" -- "$WINVM_PS/$script" name "$WINVM_NAME" "$@"
}

# Current IPv4 address of the guest (Default Switch hands out new ones).
winvm_ip() {
    local ip
    ip=$(winvm_host_ps host-ip.ps1 | LC_ALL=C tr -d '\r')
    [ -n "$ip" ] || winvm_die "no IPv4 address for $WINVM_NAME on $WINVM_HOST (is it running?)"
    echo "$ip"
}

# ssh options for the guest. HostKeyAlias keeps one known_hosts entry even
# when the address changes.
winvm_ssh_opts() {
    local ip=$1
    echo "-o BatchMode=yes -o ConnectTimeout=20 -o HostKeyAlias=$WINVM_NAME -o StrictHostKeyChecking=accept-new -J $WINVM_HOST $WINVM_USER@$ip"
}

# Cache the address for the rest of one script run.
winvm_guest() {
    if [ -z "${WINVM_IP:-}" ]; then WINVM_IP=$(winvm_ip) || exit 1; fi
    # shellcheck disable=SC2046
    set -- $(winvm_ssh_opts "$WINVM_IP")
    WINVM_SSH=("$@")
}

# Run a ps1 from ps/ inside the guest over ssh.
winvm_guest_ps() {
    winvm_guest
    local script=$1; shift
    winvm_ps_on "${WINVM_SSH[@]}" -- "$WINVM_PS/$script" "$@"
}

# Copy the guest-side helpers into C:\winvm in the guest.
winvm_push_helpers() {
    winvm_guest
    local dest="${WINVM_SSH[${#WINVM_SSH[@]}-1]}"
    local opts=("${WINVM_SSH[@]:0:${#WINVM_SSH[@]}-1}")
    [ -n "${WINVM_PUSHED:-}" ] && return 0
    ssh "${WINVM_SSH[@]}" "if not exist C:\\winvm\\out mkdir C:\\winvm\\out" >/dev/null
    scp -q "${opts[@]}" "$WINVM_PS"/session-*.ps1 "$dest:C:/winvm/"
    WINVM_PUSHED=1
}

# Run one of the session-*.ps1 helpers in the signed-in desktop session (not
# the ssh session) and print its output. The helper gets the JSON object as
# its -Spec parameter.
#   winvm_in_session <session-script.ps1> '<json object>' [timeout-seconds]
winvm_in_session() {
    winvm_push_helpers
    winvm_guest_ps guest-in-session.ps1 script "$1" args "json:$2" timeout "${3:-300}"
}

# Sign lab in at the guest's sign-in screen by typing the password with the
# Hyper-V keyboard. The password is read from the guest's
# C:\Lab\credentials.json at use time and goes to the host only inside the
# script text on ssh's stdin (never on a command line, a disk or the screen).
winvm_signin() {
    winvm_guest
    local json pwline b64
    json=$(ssh "${WINVM_SSH[@]}" 'type C:\Lab\credentials.json')
    pwline=$(printf '%s' "$json" | python3 -I -c '
import base64, json, sys
pw = json.loads(sys.stdin.read())["password"]
print("$pw = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(\x27%s\x27))" % base64.b64encode(pw.encode()).decode())')
    b64=$(winvm_args name "$WINVM_NAME")
    {
        printf '$a = '"'"'%s'"'"'\n' "$b64"
        printf '%s\n' "$pwline"
        cat "$WINVM_PS/host-signin.ps1"
    } | ssh -o BatchMode=yes "$WINVM_HOST" "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \"& ([scriptblock]::Create([Console]::In.ReadToEnd()))\""
}
