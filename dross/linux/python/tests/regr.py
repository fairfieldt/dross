# Runs CPython's own tests named as arguments, on the disk rather than the kernel's small /tmp, each with a time limit.
# Its exit code isn't the point: run-test.sh's caller reads which passed. So this always exits 0 once the run finishes.
import os, sys

work = "/root/regr"
os.makedirs(work, exist_ok=True)
os.environ["TMPDIR"] = work
os.chdir(work)

from test.libregrtest.main import main

try:
    main(sys.argv[1:] + ["--timeout", os.environ.get("REGR_TIMEOUT", "240"), "--tempdir", work])
except SystemExit as e:
    print(f"regr: finished with {e.code}", flush=True)
