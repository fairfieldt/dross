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
from ownership import handoff, hold_unsafe


def hold_failed_run(out, ticket, recover=None, sleep=time.sleep, *, manifest=None):
    """Honor a later standard STOP while retaining this guard's existing board lock.

    Recovery can establish firmware restoration only after the native session has
    already proved its normal device teardown. A failed recovery remains held;
    another explicit STOP requests another bounded attempt.
    """
    from five_desktop import cleanup_problems, save
    from five_run import Backend
    if manifest is None:
        manifest = json.loads((out/'inputs.json').read_text())
    if manifest.get('profile') != 'five-desktop':
        hold_unsafe(out, ticket)
        return
    seen = None
    while not handoff(out, ticket):
        stops = [p for p in (out/'STOP', out.parent/'STOP') if p.exists()]
        request = max((p.stat().st_mtime_ns for p in stops), default=None)
        if request is not None and request != seen:
            seen = request
            result = json.loads((out/'result.json').read_text())
            receipt = {'ticket': ticket, 'requested_mtime_ns': request, 'started_unix': time.time()}
            try:
                if result.get('phase') != 'finished' or not result.get('normal_teardown_verified'):
                    raise RuntimeError('native teardown was not verified; retain device custody')
                problems = cleanup_problems((out/'uart.log').read_text(errors='replace'))
                if problems:
                    raise RuntimeError('native teardown evidence is incomplete: '+', '.join(problems))
                recovered = recover() if recover is not None else Backend(out, manifest).recover()
                receipt['recovery'] = recovered
                if not all(recovered.get(k) for k in ('warm_reset', 'board_identity_verified', 'stock_uboot_prompt')):
                    raise RuntimeError('stock U-Boot recovery not verified')
                receipt.update(status='pass', finished_unix=time.time())
                path = out/f'stop-recovery-{request}.json'
                save(path, receipt)
                # The original workload failure stays a failure after recovery.
                result.update(safe_to_release=True, restoration_verified=True, stop_recovery=str(path))
                save(out/'result.json', result)
                return
            except Exception as error:
                receipt.update(status='fail', error=repr(error), finished_unix=time.time())
                save(out/f'stop-recovery-{request}.json', receipt)
        sleep(1)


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
        if not safe: hold_failed_run(out,ticket,manifest=json.loads(manifest.read_text())); safe=True
        return code
    finally:
        queued.unlink(missing_ok=True)
        if fd is not None:
            if started and not safe: hold_unsafe(out,ticket)
            os.close(fd)
        for signum,handler in old_handlers.items():signal.signal(signum,handler)

if __name__=='__main__':sys.exit(main())
