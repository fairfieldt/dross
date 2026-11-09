#!/usr/bin/env python3
"""Build the production native Vulkan/Mesa service."""
from pathlib import Path
import subprocess
HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
subprocess.run(['python3', DROSS/'toolchain/build.py', HERE/'Cargo.toml', '--bin', 'oscar-wgpu-service'], cwd=DROSS, check=True)
print(DROSS/'toolchain/target/build/x86_64-unknown-dross/release/oscar-wgpu-service')
