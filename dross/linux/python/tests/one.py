# Runs test methods of CPython's suite by dotted name, with their tracebacks, one at a time so that a hang shows which.
import faulthandler, os, sys, unittest

# multiprocessing's children import this file again: only the first may run anything.
if __name__ == "__main__":
    work = "/root/regr"
    os.makedirs(work, exist_ok=True)
    os.environ["TMPDIR"] = work
    os.chdir(work)
    faulthandler.dump_traceback_later(int(os.environ.get("ONE_TIMEOUT", "90")), repeat=True)
    result = unittest.TextTestRunner(stream=sys.stdout, verbosity=2).run(unittest.defaultTestLoader.loadTestsFromNames(sys.argv[1:]))
    print(f"one: {result.testsRun} run, {len(result.failures)} failed, {len(result.errors)} errors", flush=True)
