"""Whether a desktop's log shows it ready: the build's commit, a frame from the compositor, and the launcher listing
the catalog and starting its first app (the terminal), with nothing failed. `cargo xtask run TARGET` waits for this on
every target (tools/platform.py); "the desktop drew" is not "it works".

The log is the kernel ring as /usr/bin/logdump or /usr/bin/kmsg print it, any number of boots' worth of it."""
import re

# The compositor's first frame: windowd's own (the native and GPU compositors), or windowd-gl's renderer line.
FRAME = ('windowd: first frame on the display', 'windowd graphics: ')
READY_REQUIRED = ['launcher: lists ', 'launcher: started oscar-term']
FAILURES = ['panicked', 'panic on cpu', 'kernel fault', 'checks FAILED', 'boot failure:', 'user fault', 'no fonts:',
            'power request failed', 'BadElf']
# Anything the launcher reports about a program or service going wrong (its errors print as their Debug form), and a
# browser that lost the GPU: an app that didn't start is a failed desktop.
LAUNCHER_PROBLEM = re.compile(r"launcher: .*(could not|couldn't|didn't|failed|[Ee]rror|Err\(|Denied|NotFound|"
                              r"TimedOut|Closed|on the CPU|lost its GPU)")


def failures(text):
    found = [m for m in FAILURES if m in text]
    found += sorted({line.split(';', 1)[-1].strip() for line in text.splitlines() if LAUNCHER_PROBLEM.search(line)})
    return found


def readiness(text, source=None):
    """(ready, problems) for a log: ready once every required line is there and nothing failed. With source, the log
    must also name that commit (init's DROSS_SOURCE_SHA line, or /etc/dross-build.json's source_sha printed with it)."""
    failed = failures(text)
    if failed:
        return False, ['failed: ' + m for m in failed]
    missing = [m for m in READY_REQUIRED if m not in text]
    if not any(m in text for m in FRAME):
        missing.insert(0, FRAME[0])
    if source is not None and f'DROSS_SOURCE_SHA={source}' not in text and f'"source_sha": "{source}"' not in text \
            and f'"source_sha":"{source}"' not in text:
        missing.insert(0, f'DROSS_SOURCE_SHA={source}')
    return not missing, ['missing: ' + m for m in missing]
