# Runs CPython's own tests named as arguments, on the disk rather than the kernel's small /tmp, each with a time limit.
# Its exit code isn't the point: run-test.sh's caller reads which passed. So this always exits 0 once the run finishes.
import os, sys

# multiprocessing's children import this file again: only the first may run anything.
if __name__ == "__main__":
    work = "/root/regr"
    os.makedirs(work, exist_ok=True)
    os.environ["TMPDIR"] = work
    os.chdir(work)

    from test.libregrtest.main import main

    sys.argv += ["--timeout", "900", "--tempdir", work]
    try:
        main()
    except SystemExit as e:
        print(f"regr: finished with {e.code}", flush=True)
