#!/bin/sh
# Logs in to a booted root over the network with this machine's OpenSSH, on a terminal, and builds with Cargo, make and git from
# that session. Fails unless each does what it should. Needs what run-test.sh needs, and unix/build.py's test keys.
#   SSH_PORT=2223 linux/selfhost/login-check.sh
set -eu
cd "$(dirname "$0")/../.."
d=target/selfhost
port=${SSH_PORT:-2223}
export SSH_PORT=$port
host=$(tailscale ip -4 | head -1)
log=$d/serve.sh.log
rm -f "$log"
setsid linux/selfhost/run-test.sh serve.sh > "$d/login-boot.log" 2>&1 &
boot=$!
trap 'kill -- -$boot 2>/dev/null || true' EXIT
known=$d/login-known-hosts
echo "[$host]:$port $(cat unix/target/test-hostkey.pub)" > "$known"
ssh_to() {
    ssh -F /dev/null -o BatchMode=yes -o IdentitiesOnly=yes -o IdentityAgent=none -o AddKeysToAgent=no -o StrictHostKeyChecking=yes \
        -o "UserKnownHostsFile=$known" -o ConnectTimeout=20 -i unix/target/test-client -p "$port" "root@$host" "$@"
}
tries=600
until grep -aq 'LADDER serve: ready' "$log" 2>/dev/null; do
    tries=$((tries - 1))
    [ "$tries" -gt 0 ] && kill -0 $boot || { echo "login: the root did not come up"; exit 1; }
    sleep 1
done
sleep 2
[ "$(ssh_to true && echo up)" = up ] || { echo "login: no session"; exit 1; }
# What a developer types, into a shell on a terminal. Each command's result is on a line this looks for.
session=$d/login-session.log
typed=$d/login-typed
cat > "$typed" <<'TYPED'
export PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/work TMPDIR=/work/tmp CARGO_HOME=/work/cargo CARGO_TERM_COLOR=never GIT_PAGER=cat
PS1='session$ '
tty | sed 's,[0-9]*$,,; s,^,tty: ,'
mkdir -p /work/s && cd /work/s
cargo new --offline --vcs git hello 2>&1 | tail -1
cd hello
cargo build --offline 2>&1 | tail -1
target/debug/hello | sed 's,^,hello: ,'
git add . && git -c user.name=Test -c user.email=test@example.com commit -q -m Start && git log --format='log: %s'
printf 'all:\n\t@echo built with make\n' > Makefile
make -j4 | sed 's,^,make: ,'
git status --porcelain | sed 's,^,status:,'
sleep 100 &
kill %1
wait %1 2>/dev/null; echo "job: $?"
echo "exit-next"
touch /work/login-done
exit
TYPED
: > "$session"
# Its input stays open until it has finished, as a person's does: the end of it would hang up the terminal.
{
    cat "$typed"
    tries=900
    until grep -q '^exit-next' "$session" || [ "$tries" -eq 0 ]; do
        tries=$((tries - 1))
        sleep 1
    done
} | ssh_to -tt > "$session" 2>&1 || true
status=0
check() {
    if tr -d '\r' < "$session" | grep -q "^$1\$"; then echo "login $1: ok"; else echo "login $1: failed"; status=1; fi
}
check 'tty: /dev/pts/'
check 'hello: Hello, world!'
check 'log: Start'
check 'make: built with make'
check 'status:?? Makefile'
check 'job: 143'
wait $boot || status=1
trap - EXIT
[ "$status" -eq 0 ] && echo "login check: passed" || { tr -d '\r' < "$session" | tail -30; echo "login check: FAILED"; }
exit "$status"
