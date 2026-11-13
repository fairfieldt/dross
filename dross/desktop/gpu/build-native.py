#!/usr/bin/env python3
"""Build x86's Vulkan driver module, vulkan-radv (from toolchain/mesa/build.py's RADV), and the native GPU programs,
which load whichever driver module the platform grants."""
from pathlib import Path
import subprocess
HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
module = DROSS/'toolchain/target/modules/x86_64/vulkan-radv'
subprocess.run(['python3', DROSS/'toolchain/vulkan-module/build.py', '--arch', 'x86_64', '--family', 'radv',
                '--out', module], cwd=DROSS, check=True)
subprocess.run(['python3', DROSS/'toolchain/build.py', HERE/'Cargo.toml', '--bin', 'oscar-windowd-gpu',
                '--bin', 'oscar-vkcheck'], cwd=DROSS, check=True)
print(module)
print(DROSS/'toolchain/target/build/x86_64-unknown-dross/release/oscar-windowd-gpu')
