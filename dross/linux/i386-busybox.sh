# BusyBox's shell and applets as a 32-bit x86 program: i586/test-linux.py runs this with `busybox sh` under unixd.
PATH=/bin:/sbin:/usr/bin:/usr/sbin
failures=0
check() {
    name=$1
    shift
    if "$@"; then
        echo "i386-busybox: ok $name"
    else
        echo "i386-busybox: FAIL $name"
        failures=$((failures + 1))
    fi
}
same() {
    [ "$1" = "$2" ] || { echo "i386-busybox: got '$1', wanted '$2'"; return 1; }
}

echo "i386-busybox: shell"
check "arithmetic" same $((6 * 7 - 2 ** 3)) 34
check "64-bit arithmetic" same $((1 << 40)) 1099511627776
words="one two three"
set -- $words
check "word splitting" same "$#:$2" "3:two"
check "parameter expansion" same "${words#one }:${words%% *}:${#words}" "two three:one:13"
count() { n=0; while [ $n -lt "$1" ]; do n=$((n + 1)); done; echo $n; }
check "functions and loops" same "$(count 500)" 500
check "case" same "$(case i586 in i?86) echo x86 ;; *) echo other ;; esac)" x86
check "here document" same "$(cat <<END
$words
END
)" "$words"

echo "i386-busybox: pipes"
check "a pipeline" same "$(seq 1 1000 | sort -rn | head -n 1)" 1000
check "a long pipeline's output" same "$(seq 1 20000 | wc -l)" 20000
check "awk" same "$(seq 1 100 | awk '{ sum += $1 } END { print sum }')" 5050
check "sed and tr" same "$(echo hello world | sed 's/world/i386/' | tr a-z A-Z)" "HELLO I386"
check "grep and cut" same "$(printf 'a:1\nb:2\nc:3\n' | grep -v b | cut -d: -f2 | tr '\n' ' ')" "1 3 "
check "xargs" same "$(seq 1 5 | xargs echo)" "1 2 3 4 5"
check "uniq and sort" same "$(printf 'b\na\nb\na\nc\n' | sort | uniq -c | awk '{ printf "%s%s", $1, $2 }')" "2a2b1c"

echo "i386-busybox: files"
cd /tmp || exit 1
rm -rf work && mkdir -p work/a/b && cd work || exit 1
echo content > a/b/file
check "cp -r and mv" sh -c 'cp -r a copy && mv copy moved && [ -f moved/b/file ]'
check "symbolic links" sh -c 'ln -s moved/b/file link && same=$(cat link) && [ "$same" = content ] && [ "$(readlink link)" = moved/b/file ]'
check "ls" same "$(ls -1 | tr '\n' ' ')" "a link moved "
check "ls -l" sh -c 'ls -ln a/b/file | grep -q "^-.* 8 .* a/b/file$"'
check "find" same "$(find . -name file | sort | tr '\n' ' ')" "./a/b/file ./moved/b/file "
check "dd and stat" sh -c 'dd if=/dev/zero of=zero bs=4096 count=256 2>/dev/null && [ "$(stat -c %s zero)" = 1048576 ]'
check "sha256sum" same "$(printf abc | sha256sum | cut -d' ' -f1)" \
    ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
check "od" same "$(printf 'AB' | od -b | awk 'NR == 1 { print $2 $3 }')" 101102
check "truncate" sh -c 'truncate -s 5000 zero && [ "$(stat -c %s zero)" = 5000 ]'
check "touch" sh -c 'touch new && [ -f new ] && [ "$(stat -c %s new)" = 0 ]'
check "tar and gzip" sh -c 'tar -cf a.tar a && gzip a.tar && gunzip a.tar.gz && mkdir out && tar -xf a.tar -C out \
    && cmp a/b/file out/a/b/file'
check "diff" sh -c 'echo other > other && ! diff -q a/b/file other >/dev/null && diff a/b/file moved/b/file'
check "df" sh -c 'df / | tail -n 1 | awk "{ exit !(\$2 > 0) }"'
check "du" same "$(du -k zero | cut -f1)" 5
check "rm -r" sh -c 'cd .. && rm -r work && [ ! -e work ]'

echo "i386-busybox: processes"
check "uname -m" same "$(uname -m)" i586
check "id" sh -c '[ "$(id -u)" -ge 0 ] && [ "$(id -g)" -ge 0 ]'
check "date" sh -c '[ "$(date +%Y)" -ge 2024 ]'
check "a subshell's exit status" sh -c '(exit 3); [ $? = 3 ]'
check "a background job and wait" sh -c 'sleep 0.2 & wait $!'
check "kill a child" sh -c 'sleep 10 & child=$!; kill $child; wait $child; [ $? = 143 ]'
check "trap a signal" sh -c 'got=no; trap "got=yes" USR1; kill -USR1 $$; [ $got = yes ]'
check "ps sees this shell" sh -c 'ps | awk "{ print \$1 }" | grep -qx $$'
check "nproc and free" sh -c '[ "$(nproc)" -ge 1 ] && free | grep -q Mem'
check "env" same "$(VALUE=i386 env | grep '^VALUE=')" VALUE=i386
start=$(date +%s)
sleep 1.1
check "sleep" sh -c "[ \$((\$(date +%s) - $start)) -ge 1 ]"

if [ $failures = 0 ]; then
    echo "i386-busybox: PASSED"
else
    echo "i386-busybox: failures=$failures"
    exit 1
fi
