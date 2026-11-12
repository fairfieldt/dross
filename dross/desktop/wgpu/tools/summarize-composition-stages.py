#!/usr/bin/env python3
"""Inspect partial or failed full-frame diagnostics; never label them a workload pass."""
import csv,importlib.util,json,sys
from pathlib import Path
spec=importlib.util.spec_from_file_location('damage',Path(__file__).with_name('compare-damage.py'));m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
t=m.Log(sys.argv[1]).read_text();raw=[next(csv.reader([line.split('composition-stages: ',1)[1]])) for line in t.splitlines() if 'composition-stages: ' in line]
assert raw and raw[0]==['frame','reference_ns']+m.STAGES and len(raw)>1,'no recognized diagnostic stages'
rows=[list(map(int,row)) for row in raw[1:]];assert [row[0] for row in rows]==list(range(len(rows)))
print(json.dumps({'samples':len(rows),'complete_session':'composition session: PASS' in t,'stages':{key:m.old.distribution([row[i] for row in rows]) for i,key in enumerate(raw[0]) if key.endswith('_ns')},'note':'Host wall time only; submit/finish may include native driver RPC/JIT. Failed workload evidence remains failed.'},indent=2))
