#!/usr/bin/env python3
"""Hold unmatched-board's normal queue/lock across run failure and recovery.

Uses the installed controller's queue and lock helpers; its CLI timeout would
release the lock on an unsafe exit, so the finite workflow owns its deadlines.
"""
import importlib.machinery
import importlib.util
import json
import hashlib
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time
import controller_identity
from ownership import hold_unsafe


def main():
    manifest, out = Path(sys.argv[1]), Path(sys.argv[2])
    desktop = json.loads(manifest.read_text()).get('profile') == 'five-desktop'
    ticket = int(os.environ['GPUQ_TICKET'])
    loader = importlib.machinery.SourceFileLoader('installed_unmatched_board', shutil.which('unmatched-board'))
    spec = importlib.util.spec_from_loader(loader.name, loader); board = importlib.util.module_from_spec(spec); loader.exec_module(board)
    board.QUEUE.mkdir(parents=True, exist_ok=True)
    name = f'dross-prepared-{ticket}'
    if any(t['name'] == name for _,t in board.tickets()): raise RuntimeError('board name already queued')
    queued = board.QUEUE/f'{board.CLASSES["normal"]}-{time.time_ns():020d}-{os.getpid()}.json'
    queued.write_text(json.dumps({'pid':os.getpid(),'name':name,'class':'normal','asked':time.time(),
                                 'seconds':'finite workflow plus guarded recovery','command':'five_run.py'}))
    def stopped(signum,frame): (out/'STOP').touch()
    old_handlers={s:signal.signal(s,stopped) for s in (signal.SIGINT,signal.SIGTERM)}
    fd = None; started = False; safe = False
    try:
        while fd is None:
            if (out/'STOP').exists() or desktop and (out.parent/'STOP').exists():
                (out/'result.json').write_text(json.dumps({'status':'fail','safe_to_release':True,
                    'restoration_verified':True,'phase':'stopped-before-board-lock'})+'\n')
                return 1
            first=board.tickets()
            if first and first[0][0] == queued and not board.GATE.exists(): fd=board.try_lock()
            if fd is None: time.sleep(1)
        queued.unlink()
        expected = json.loads((out/'controller.json').read_text())['identity']
        if controller_identity.inspect('five') != expected:
            raise RuntimeError('registered controller changed while waiting for board lock')
        (out/'legacy-lock.json').write_text(json.dumps({'class':'normal','lock':str(board.LOCK),'queue':str(board.QUEUE),
            'installed_controller_sha256':hashlib.sha256(Path(loader.path).read_bytes()).hexdigest(),'acquired_unix':time.time()},indent=2)+'\n')
        child=subprocess.Popen([sys.executable,str(Path(__file__).with_name('five_run.py')),str(manifest),str(out)])
        started=True
        code=child.wait()
        result=json.loads((out/'result.json').read_text()) if (out/'result.json').exists() else {}
        safe=bool(result.get('safe_to_release'))
        if not safe: hold_unsafe(out,ticket); safe=True
        return code
    finally:
        queued.unlink(missing_ok=True)
        if fd is not None:
            if started and not safe: hold_unsafe(out,ticket)
            os.close(fd)
        for signum,handler in old_handlers.items():signal.signal(signum,handler)

if __name__=='__main__':sys.exit(main())
