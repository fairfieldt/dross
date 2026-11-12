#!/usr/bin/env python3
"""Fixed Passive1 progress successor from the checked e69 topology donor."""
import importlib.util
from pathlib import Path
import sys
sys.dont_write_bytecode = True
path = Path(__file__).with_name('build-topology-progress-packet.py')
spec = importlib.util.spec_from_file_location('passive1_reuse_builder', path)
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)
builder.DONOR = 'e69f78d1cc5cc2623401966c58d597172f6c1157'
builder.HASHES = {
    'kernel.Image': '4bb61df689f2482fcc782e71d48ba949b1ff75ee9104b6264711a6122cbdf637',
    'wifi-topology-progress.bundle': 'f45fdcf7f358ecef654ec0770e2b3a04f7a8e90cab2dd50dbb9706c4190c640f',
    'manifest.json': 'a7ae5627e7dd92e2bf3701feb5e4ada4ee85d0983d22d2d4f7ee089aa19cfb01',
}
builder.COHORT = 'wifi-passive1-progress'
if __name__ == '__main__':
    builder.main()
