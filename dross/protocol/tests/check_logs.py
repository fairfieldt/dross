#!/usr/bin/env python3
"""Run the native record, legacy cursor and Unix renderer fixtures on the host."""
import json
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[2]
with tempfile.TemporaryDirectory(prefix='dross-log-records-') as work:
    manifest = Path(work) / 'Cargo.toml'
    manifest.write_text(f'''[package]
name = "log-record-check"
version = "0.0.0"
edition = "2024"

[dependencies]
dross-abi = {{ path = {json.dumps(str(root / 'abi'))} }}
dross-rt = {{ path = {json.dumps(str(root / 'user/rt'))}, default-features = false }}

[[test]]
name = "log-records"
path = {json.dumps(str(root / 'protocol/tests/log_records.rs'))}
''')
    subprocess.run(['cargo', 'test', '--manifest-path', str(manifest),
                    '--target-dir', str(root / 'target/api-log-records')], check=True)
