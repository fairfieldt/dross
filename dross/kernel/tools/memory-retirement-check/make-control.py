#!/usr/bin/env python3
"""Produce the synchronous-destructor behavior control; no production switch."""
import argparse
import difflib
import hashlib
from pathlib import Path
def main():
 p=argparse.ArgumentParser(description=__doc__)
 p.add_argument('--candidate',type=Path,required=True);p.add_argument('--out',type=Path,required=True)
 a=p.parse_args();out=a.out.resolve()
 if out.exists()or'target'not in out.parts:p.error('out must be NEW under target')
 raw=a.candidate.read_text();needle='        ENQUEUED.fetch_add(1, Ordering::Relaxed);\n    }'
 if raw.count(needle)!=1:raise RuntimeError('candidate publication body changed')
 control=raw.replace(needle,'        ENQUEUED.fetch_add(1, Ordering::Relaxed);\n        // Qualification control only: restore synchronous completion inside\n        // the original destructor boundary, without an interrupt window.\n        drop(queue);\n        pressure_finish();\n    }',1)
 out.parent.mkdir(parents=True,exist_ok=True);out.write_text(control)
 patch=out.with_suffix('.patch');patch.write_text(''.join(difflib.unified_diff(raw.splitlines(True),control.splitlines(True),fromfile='candidate/retirement.rs',tofile='synchronous-control/retirement.rs')))
 print('candidate',hashlib.sha256(raw.encode()).hexdigest())
 print('control',hashlib.sha256(control.encode()).hexdigest())
if __name__=='__main__':main()
