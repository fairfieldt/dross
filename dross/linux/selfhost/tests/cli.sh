#!/bin/sh
# Real command-line software, built and used on dross. Every step's output is compared with what is known to be right, and
# the exit status says whether all of them passed.
#   cli.sh [ripgrep] [fd] [hyperfine] [busybox] [dropbear] [git] [net]      with no names, all but net, which needs the Internet
# TIMEOUT=7200 ROOT_MIB=24576 linux/selfhost/run-test.sh cli.sh
export PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/work TMPDIR=/work/tmp CARGO_HOME=/work/cargo CARGO_TERM_COLOR=never
failures=0
step() {
    name=$1
    shift
    start=$(date +%s)
    echo "LADDER $name: start"
    if "$@"; then
        echo "LADDER $name: ok in $(($(date +%s) - start)) s"
    else
        echo "LADDER $name: failed with $? after $(($(date +%s) - start)) s"
        failures=$((failures + 1))
        return 1
    fi
}
# same NAME EXPECTED COMMAND...: what the command prints must be EXPECTED.
same() {
    name=$1 expected=$2
    shift 2
    actual=$("$@" 2>&1)
    if [ "$actual" = "$expected" ]; then
        echo "LADDER $name: ok"
    else
        printf 'expected:\n%s\nactual:\n%s\n' "$expected" "$actual"
        echo "LADDER $name: failed"
        failures=$((failures + 1))
        return 1
    fi
}
# Each file, by line, once; sorted, for the tools that walk with threads.
sorted() { "$@" | sort; }

fixture() {
    rm -rf /work/fix
    mkdir -p /work/fix/a/b /work/fix/.hidden /work/fix/skipped
    cd /work/fix
    printf 'alpha\nbeta\nGamma 42\n' > a/one.txt
    printf 'fn main() { println!("beta"); }\n' > a/b/two.rs
    printf 'beta hidden\n' > .hidden/three.txt
    printf 'skipped/\n' > .ignore
    printf 'beta skipped\n' > skipped/four.txt
    printf 'beta\n\0binary\n' > a/data.bin
}

ripgrep() {
    cd /cli/ripgrep-15.2.0 || return
    # With --target, its flags for static linking don't apply to the proc macros its tests use.
    step ripgrep-build cargo build --offline --locked --release --target x86_64-unknown-linux-musl || return
    rg=$PWD/target/x86_64-unknown-linux-musl/release/rg
    same rg-version 'ripgrep 15.2.0' sh -c "$rg --version | head -1 | cut -d' ' -f1,2"
    fixture
    # Binary files, here data.bin, are left out of a search of a directory.
    same rg-search './a/b/two.rs:1:fn main() { println!("beta"); }
./a/one.txt:2:beta' "$rg" --sort path -n beta .
    same rg-binary 'binary file matches (found "\0" byte around offset 5)' "$rg" beta a/data.bin
    same rg-case './a/one.txt:Gamma 42' "$rg" -i gamma .
    same rg-hidden-ignored './.hidden/three.txt
./a/b/two.rs
./a/one.txt
./skipped/four.txt' "$rg" --sort path -l --hidden --no-ignore beta .
    same rg-type './a/b/two.rs' "$rg" -l -t rust beta .
    same rg-only '42' "$rg" -o --no-filename '\d+' a/one.txt
    same rg-replace 'alpha
BETA
Gamma 42' "$rg" --passthru -r BETA beta a/one.txt
    same rg-json 'begin
match
end
summary' sh -c "$rg --json Gamma a/one.txt | sed -n 's/.*\"type\":\"\([a-z]*\)\".*/\1/p'"
    same rg-stdin 'two' sh -c "printf 'one\ntwo\n' | $rg tw"
    # A big tree, against BusyBox's grep. Threads, and a read of each file.
    cd /src/dross/user/unixd/src
    same rg-against-grep "$(grep -rlF current_process . | sort)" sorted "$rg" -j8 -l --no-ignore -F current_process .
    same rg-count "$(find . -type f | xargs cat | grep -c 'fn ')" sh -c "find . -type f | xargs cat | $rg -c 'fn '"
    # The same search through mmap and read.
    cd /src/dross
    same rg-mmap "$("$rg" --no-mmap -c unix Cargo.lock)" "$rg" --mmap -c unix Cargo.lock
    cd /cli/ripgrep-15.2.0 && step ripgrep-tests cargo test --no-fail-fast --offline --locked --release --target x86_64-unknown-linux-musl
}

fd() {
    cd /cli/fd-find-10.5.1 || return
    step fd-build cargo build --offline --locked --release || return
    fd=$PWD/target/release/fd
    same fd-version 'fd 10.5.1' "$fd" --version
    fixture
    same fd-walk 'a/
a/b/
a/b/two.rs
a/data.bin
a/one.txt' sorted "$fd"
    same fd-hidden '.hidden/
.hidden/three.txt
.ignore
a/
a/b/
a/b/two.rs
a/data.bin
a/one.txt
skipped/
skipped/four.txt' sorted "$fd" -H -I
    same fd-ext 'a/one.txt' "$fd" -e txt
    same fd-regex 'a/b/two.rs' "$fd" '^tw.*rs$'
    same fd-exec '1 ./a/b/two.rs
3 ./a/one.txt' sorted "$fd" -e txt -e rs -x wc -l
    same fd-exec-batch '4 total' sh -c "$fd -e txt -e rs -X wc -l | tail -1 | sed 's/^ *//'"
    cd /src/dross/user/unixd/src
    same fd-against-find "$(find . -type f | sed 's,^\./,,' | sort)" sorted "$fd" -j8 -H -I -t f .
    # A file name must be UTF-8 here: Linux takes any bytes.
    cd /cli/fd-find-10.5.1 && step fd-tests cargo test --no-fail-fast --offline --locked --release -- --skip test_invalid_utf8 --skip test_exec_invalid_utf8
}

# summary_mean FILE METRIC: from hyperfine's JSON.
summary_mean() {
    awk -v metric="\"$2\"" '/"summary"/ { on = 1 } on && index($0, metric) { found = 1 } found && /"mean"/ { sub(",", "", $2); print $2; exit }' "$1"
}
within() { awk "BEGIN { print ($3 >= $1 && $3 <= $2) ? \"ok\" : \"$3 is not in $1 to $2\" }"; }

hyperfine() {
    cd /cli/hyperfine-2.0.0 || return
    step hyperfine-build cargo build --offline --locked --release || return
    hf=$PWD/target/release/hyperfine
    same hyperfine-version 'hyperfine 2.0.0' "$hf" --version
    cd /work
    # A sleep's mean must be its length, near enough, whatever the machine.
    step hyperfine-run "$hf" --style basic -r 3 --export-json sleep.json 'sleep 0.2'
    same hyperfine-mean ok within 0.19 0.6 "$(summary_mean sleep.json time_wall_clock)"
    same hyperfine-exit-codes 3 grep -c '"exit_code": 0' sleep.json
    # CPU time comes from wait4's rusage. A program that does nothing but count uses as much as it takes.
    step hyperfine-busy "$hf" --style basic -r 2 --export-json busy.json "awk 'BEGIN { for (i = 0; i < 20000000; i++); }'"
    wall=$(summary_mean busy.json time_wall_clock)
    same hyperfine-cputime ok within "$(awk "BEGIN { print $wall * 0.5 }")" "$(awk "BEGIN { print $wall * 1.05 }")" "$(summary_mean busy.json time_cpu)"
    same hyperfine-fails-on-failure 1 sh -c "$hf --style none -r 1 false >/dev/null 2>&1; echo \$?"
    step hyperfine-scan "$hf" --style basic -r 1 -N -P n 1 3 --export-csv scan.csv 'sleep 0.0{n}'
    same hyperfine-scan-rows 4 sh -c 'wc -l < scan.csv'
    cd /cli/hyperfine-2.0.0 && step hyperfine-tests cargo test --no-fail-fast --offline --locked --release
}

busybox_config() {
    make allnoconfig HOSTCC=gcc > /dev/null || return
    # The settings build.py makes, for this tree's busybox.
    awk -F= 'FNR == NR { if (/=/) set[$1] = $0; next }
        { key = $0; sub(/=.*/, "", key); sub(/^# /, "", key); sub(/ is not set$/, "", key)
          if (key in set) print set[key]; else if (key !~ /^CONFIG_(SH_IS_NONE|BASH_IS_ASH|BASH_IS_HUSH)$/) print; else print "# " key " is not set" }' \
        /src/dross/unix/busybox.config .config > .config.new && mv .config.new .config
    yes '' | make oldconfig HOSTCC=gcc > /dev/null
}

busybox() {
    mkdir -p /work/c && cd /work/c || return
    bzip2 -dc /src/dross/unix/vendor-cache/busybox-1.37.0.tar.bz2 | tar xf - || return
    cd busybox-1.37.0 || return
    step busybox-config busybox_config || return
    step busybox-build make -j8 HOSTCC=gcc CC=gcc SKIP_STRIP=y || return
    bb=$PWD/busybox_unstripped
    same busybox-static 'statically linked' sh -c "readelf -l $bb | grep -q INTERP || echo statically linked"
    same busybox-version 'BusyBox v1.37.0' sh -c "grep -ao 'BusyBox v1.37.0' $bb | head -1"
    same busybox-echo 'hello from gcc' "$bb" echo hello from gcc
    same busybox-sha256 "$(sha256sum Makefile)" "$bb" sha256sum Makefile
    same busybox-ash 12 "$bb" sh -c 'echo $((3 * 4))'
    same busybox-pipeline '3
2
1' "$bb" sh -c 'seq 1 3 | sort -rn'
    same busybox-awk 55 "$bb" awk 'BEGIN { for (i = 1; i <= 10; i++) s += i; print s }'
    # make runs its recipes in the shell this built.
    mkdir -p /work/c/bbpath
    ln -sf "$bb" /work/c/bbpath/sh
    printf 'all:\n\t@echo made\n' > /work/c/m.mk
    same busybox-as-make-shell made make -f /work/c/m.mk SHELL=/work/c/bbpath/sh
    # Parallel makes share jobs through a FIFO, which each opens.
    printf 'all: a b\na b:\n\t+@$(MAKE) --no-print-directory -f /work/c/sub.mk\n' > /work/c/top.mk
    printf 'all:\n\t@echo "$$MAKEFLAGS" | grep -o jobserver-auth=fifo\n' > /work/c/sub.mk
    same make-jobserver 'jobserver-auth=fifo
jobserver-auth=fifo' make -j4 -f /work/c/top.mk
}

dropbear_config() {
    cp /src/dross/unix/dropbear-localoptions.h localoptions.h
    ./configure --disable-zlib --disable-syslog --disable-lastlog --disable-utmp --disable-utmpx --disable-wtmp --disable-wtmpx --enable-static > configure.log 2>&1
}

dropbear() {
    mkdir -p /work/c && cd /work/c || return
    bzip2 -dc /src/dross/unix/vendor-cache/dropbear-2026.94.tar.bz2 | tar xf - || return
    cd dropbear-2026.94 || return
    step dropbear-configure dropbear_config || { tail -30 configure.log; return 1; }
    step dropbear-build make -j8 PROGRAMS='dropbear dropbearkey dropbearconvert dbclient' || return
    db=$PWD
    same dropbear-version 'Dropbear v2026.94' sh -c "$db/dropbear -V 2>&1 | head -1"
    mkdir -p /work/login /root/.ssh && cd /work/login || return
    rm -f host client /work/.ssh/known_hosts
    step dropbear-hostkey "$db/dropbearkey" -t ed25519 -f host || return
    step dropbear-clientkey sh -c "$db/dropbearkey -t ed25519 -f client | grep ^ssh-ed25519 > /root/.ssh/authorized_keys"
    chmod 600 /root/.ssh/authorized_keys
    "$db/dropbear" -F -p 127.0.0.1:2022 -r host > sshd.log 2>&1 &
    sshd=$!
    sleep 1
    client="$db/dbclient -y -i client -p 2022"
    same login-command 'in a session' sh -c "$client root@127.0.0.1 'echo in a session' 2>client.log" || cat client.log sshd.log
    same login-exit-status 7 sh -c "$client root@127.0.0.1 'exit 7' 2>/dev/null; echo \$?"
    session='export PATH=/usr/local/bin:/usr/bin:/bin TMPDIR=/work/tmp CARGO_HOME=/work/cargo CARGO_TERM_COLOR=never
        rm -rf /work/nodeps/target && cd /work/nodeps && cargo build --offline && target/debug/nodeps'
    same login-cargo-build 'cargo works' sh -c "$client root@127.0.0.1 '$session' 2>/dev/null"
    kill "$sshd"
    wait "$sshd" 2>/dev/null
}

git_fixed() {
    GIT_AUTHOR_NAME=Test GIT_AUTHOR_EMAIL=test@example.com GIT_COMMITTER_NAME=Test GIT_COMMITTER_EMAIL=test@example.com \
    GIT_AUTHOR_DATE='2026-01-02T03:04:05Z' GIT_COMMITTER_DATE='2026-01-02T03:04:05Z' git "$@"
}

git_flow() {
    rm -rf /work/g /work/g-clone
    mkdir -p /work/g && cd /work/g || return
    # git looks up this machine's name in DNS for an identity it hasn't been given.
    git config --global user.name Test
    git config --global user.email test@example.com
    step git-version git --version
    step git-init git init -q -b main . || return
    mkdir src
    printf 'one\ntwo\nthree\n' > src/file.txt
    printf '#!/bin/sh\necho hi\n' > run.sh
    chmod +x run.sh
    ln -s src/file.txt link
    git_fixed add .
    git_fixed commit -q -m 'First commit'
    same git-first-hash f08ce92a9fef1fc21d73c776e115b56d550f2529 git rev-parse HEAD
    same git-status '' git status --porcelain
    printf 'one\n2\nthree\nfour\n' > src/file.txt
    same git-status-modified ' M src/file.txt' git status --porcelain
    same git-diff '--- a/src/file.txt
+++ b/src/file.txt
@@ -1,3 +1,4 @@
 one
-two
+2
 three
+four' sh -c "git diff | tail -n +3"
    git_fixed commit -q -a -m 'Second commit'
    same git-log 'Second commit
First commit' git log --format=%s
    same git-log-stat ' src/file.txt | 3 ++-' sh -c "git log -1 --stat --format= | head -1"
    git branch side HEAD~1
    git checkout -q side
    same git-checkout 'one
two
three' cat src/file.txt
    printf 'side\n' > side.txt
    git_fixed add side.txt
    git_fixed commit -q -m 'On a side branch'
    git checkout -q main
    git_fixed merge -q --no-edit side
    same git-merge-hash 6886b2ccec763e0296694ceeb4a110e3ca00fe74 git rev-parse HEAD
    same git-blame 'Second' sh -c "git_blame=\$(git blame -s -L 2,2 src/file.txt | cut -c1-8); git log -1 --format=%s \$git_blame | cut -d' ' -f1"
    same git-grep 'side.txt:side' git grep -F side -- side.txt
    same git-fsck '' sh -c "git fsck --strict --no-progress 2>&1"
    step git-gc git gc -q
    same git-after-gc 4 sh -c 'git rev-list --count HEAD'
    same git-clone 'one
2
three
four' sh -c 'git clone -q /work/g /work/g-clone && cat /work/g-clone/src/file.txt'
    same git-clone-hash "$(git rev-parse HEAD)" git -C /work/g-clone rev-parse HEAD
    # This whole source tree.
    cd /src || return
    rm -rf .git
    git init -q -b main .
    step git-add-source git_fixed add dross/kernel dross/user dross/unix
    step git-commit-source git_fixed commit -q -m 'The source'
    same git-source-files "$(find dross/kernel dross/user dross/unix -type f -o -type l | wc -l)" sh -c 'git ls-files -c -o -- dross/kernel dross/user dross/unix | wc -l'
    same git-source-clean '' git status --porcelain -- dross/kernel dross/user dross/unix
    rm -rf .git
}

# Fetches from crates.io and GitHub over the guest's own network, DNS and TLS, then builds with what it got, offline.
net() {
    rm -rf /work/net
    mkdir -p /work/net/src && cd /work/net || return
    printf '[package]\nname = "net"\nversion = "0.1.0"\nedition = "2021"\n[dependencies]\nitoa = "=1.0.15"\n' > Cargo.toml
    printf 'fn main() { println!("{}", itoa::Buffer::new().format(42u8)); }\n' > src/main.rs
    export CARGO_HOME=/work/cargo-net
    step net-fetch cargo fetch || return
    step net-build cargo build --offline || return
    same net-run 42 target/debug/net
    # Everything ripgrep depends on, by its lock.
    export CARGO_HOME=/work/cargo-rg
    mkdir rg
    for f in /cli/ripgrep-15.2.0/* /cli/ripgrep-15.2.0/.ignore; do
        case "$f" in */vendor|*/target) ;; *) cp -r "$f" rg/ ;; esac
    done
    cd rg || return
    step net-fetch-many cargo fetch --locked || return
    same net-fetched-all "$(grep -c '^source = "registry' Cargo.lock)" sh -c 'ls /work/cargo-rg/registry/cache/*/ | grep -c "crate$"'
    export CARGO_HOME=/work/cargo
    cd /work/net || return
    step net-git-clone git clone -q --depth 1 https://github.com/rust-lang/cfg-if
    same net-git-log 1 sh -c 'git -C cfg-if rev-list --count HEAD'
    same net-git-files '' git -C cfg-if status --porcelain
}

[ $# -gt 0 ] || set -- ripgrep fd hyperfine busybox dropbear git
for what in "$@"; do
    case "$what" in
        git) git_flow ;;
        *) "$what" ;;
    esac
done
sync
echo "LADDER cli: $failures failed"
[ "$failures" -eq 0 ]
