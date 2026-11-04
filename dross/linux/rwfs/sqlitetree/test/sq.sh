# SQLite on a root on disk. sq.sh together MODE: two writers and a reader at once. sq.sh write MODE: commits until the
# power goes. sq.sh check MODE: what the power cut left.
set -u
say() { echo "SQ $*"; }
action=$1; mode=$2; db=/root/$mode.db
# EXTRA: in rollback mode, FULL can lose the last commit to a power cut, as SQLite says; only EXTRA syncs the journal's unlink.
open_db() { echo "PRAGMA busy_timeout=20000; PRAGMA journal_mode=$mode; PRAGMA synchronous=EXTRA;"; }
case $action in
together)
    rm -f "$db" "$db-wal" "$db-shm" "$db-journal"
    sqlite3 "$db" "$(open_db) CREATE TABLE t(id INTEGER PRIMARY KEY, who TEXT, n INT, pad TEXT);" > /dev/null || { say FAIL create; exit 1; }
    writer() {
        i=0
        while [ $i -lt 60 ]; do
            sqlite3 "$db" "$(open_db) BEGIN IMMEDIATE; INSERT INTO t(who,n,pad) VALUES('$1',$i,hex(randomblob(800))); UPDATE t SET n=n WHERE id=1; COMMIT;" > /dev/null || { say FAIL insert by $1; return 1; }
            i=$((i + 1))
        done
    }
    writer a & a=$!; writer b & b=$!
    reads=0
    while kill -0 $a 2>/dev/null || kill -0 $b 2>/dev/null; do
        sqlite3 "$db" "$(open_db) SELECT count(*) FROM t;" > /dev/null || say FAIL read
        reads=$((reads + 1))
    done
    wait $a; ra=$?; wait $b; rb=$?
    [ $ra = 0 ] && [ $rb = 0 ] || { say FAIL writers $ra $rb; exit 1; }
    got=$(sqlite3 "$db" "SELECT count(*), count(DISTINCT who||n) FROM t;")
    [ "$got" = "120|120" ] || { say FAIL rows "$got"; exit 1; }
    [ "$(sqlite3 "$db" 'PRAGMA integrity_check;')" = ok ] || { say FAIL integrity; exit 1; }
    say ok "$mode: two writers, 120 commits, $reads reads beside them, integrity ok"
    sqlite3 "$db" "PRAGMA mmap_size=1048576; SELECT count(*) FROM t;" | tail -1 | grep -q '^120$' || { say FAIL mmap; exit 1; }
    say ok "$mode: read through a mapping"
    ;;
write)
    sqlite3 "$db" "$(open_db) CREATE TABLE IF NOT EXISTS t(id INTEGER PRIMARY KEY, pad TEXT);" > /dev/null || { say FAIL create; exit 1; }
    say ready
    while :; do
        id=$(sqlite3 "$db" "$(open_db) BEGIN IMMEDIATE; INSERT INTO t(pad) VALUES(hex(randomblob(3000))); SELECT last_insert_rowid(); COMMIT;" | tail -1)
        case "$id" in ''|*[!0-9]*) say FAIL "commit: $id"; exit 1 ;; esac
        say ack "$id"
    done
    ;;
check)
    [ -e "$db" ] || { say checked 0 0 ok; exit 0; }
    got=$(sqlite3 "$db" "PRAGMA integrity_check; SELECT count(*), coalesce(max(id),0) FROM t;" | tr '\n' ' ')
    say checked "$got"
    ;;
esac
