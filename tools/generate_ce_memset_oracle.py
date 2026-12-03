#!/usr/bin/env python3
"""Generate (or --check) tests/oracles/ce-memset-vectors.rs and
tests/oracles/ce-memset-v16-vectors.rs from the C oracle tests/oracles/ce-memset.c,
compiled against the shipped 580.178.04 SDK class headers.

The oracle replicates stock CeUtils channelFillCePb / channelAddHostSema / channelFillGpFifo
(channel_utils.c) for a physical-mode memset of local FB on AMPERE_DMA_COPY_A, and builds the
kernel scrubber's 16-byte-element block from the clc6b5.h / clc56f.h field macros alone; the
Rust test src/nvidia/tests/ce_memset_oracle.rs compares nv_rs_core::uvm::pushbuffer and
nv_rs_core::gpu::ce_scrub_channel against them word for word. Host-only: no GPU access.
"""
from pathlib import Path
import argparse
import hashlib
import json
import subprocess
import tempfile

R = Path(__file__).resolve().parent.parent
p = argparse.ArgumentParser()
p.add_argument(
    '--source',
    type=Path,
    required=True,
    help='root of the NVIDIA open-gpu-kernel-modules 580.178.04 tree',
)
p.add_argument('--check', action='store_true')
a = p.parse_args()
inc = a.source / 'src/common/sdk/nvidia/inc'
with tempfile.TemporaryDirectory() as tmp:
    exe = Path(tmp) / 'oracle'
    subprocess.run(
        ['cc', '-std=c99', '-Wall', '-Wextra', '-Werror', '-I' + str(inc),
         str(R / 'tests/oracles/ce-memset.c'), '-o', str(exe)],
        check=True,
    )
    bodies = {
        'ce-memset-vectors.rs': subprocess.check_output([str(exe)], text=True),
        'ce-memset-v16-vectors.rs': subprocess.check_output([str(exe), 'v16'], text=True),
        'ce-memset-gb202-v16-vectors.rs': subprocess.check_output([str(exe), 'gb202-v16'], text=True),
    }
counts = {}
for name, body in bodies.items():
    counts[name] = body.count('\n')
    vectors = '[\n' + body + ']\n'
    out = R / 'tests/oracles' / name
    if a.check:
        assert out.read_text() == vectors, f'{name} differs from the C oracle'
    else:
        out.write_text(vectors)
files = [inc / n for n in ['nvtypes.h', 'nvmisc.h', 'class/cl906f.h', 'class/clb0b5.h',
                           'class/clc5b5.h', 'class/clc6b5.h', 'class/clc7b5.h',
                           'class/clc8b5.h', 'class/clc9b5.h', 'class/clcab5.h',
                           'class/clc56f.h', 'class/clc86f.h', 'class/clc96f.h',
                           'class/clca6f.h']]
files.append(a.source / 'src/nvidia/src/kernel/gpu/mem_mgr/channel_utils.c')
files.append(a.source / 'src/nvidia/inc/kernel/gpu/mem_mgr/channel_utils.h')
files.append(a.source / 'kernel-open/nvidia-uvm/uvm_volta_ce.c')
provenance = {
    'scope': 'C oracle evaluates the shipped 580.178.04 class macros with a transcription of '
             'stock channelFillCePb/channelPushMemoryProperties/channelPushMethod/'
             'channelAddHostSema/channelFillGpFifo for a physical-mode memset of local FB on '
             'AMPERE_DMA_COPY_A (ce-memset-vectors.rs), and builds the kernel scrubber block '
             'with 16-byte remap elements (UVM memset_8 constants on four destination '
             'components) from the clc6b5.h/clc56f.h field macros alone '
             '(ce-memset-v16-vectors.rs), and the GB202 BLACKWELL_DMA_COPY_B / '
             'BLACKWELL_CHANNEL_GPFIFO_B 16-byte block with NVCA6F_SEM_ADDR_LO..SEM_EXECUTE '
             'from clcab5.h/clc8b5.h/clc7b5.h/clca6f.h (ce-memset-gb202-v16-vectors.rs); '
             'not runtime GPU execution. Rust additionally '
             'refuses out-of-range fields instead of truncating them.',
    'cases': counts['ce-memset-vectors.rs'],
    'cases_v16': counts['ce-memset-v16-vectors.rs'],
    'cases_gb202_v16': counts['ce-memset-gb202-v16-vectors.rs'],
    'files': {str(f.relative_to(a.source)): hashlib.sha256(f.read_bytes()).hexdigest() for f in files},
}
if not a.check:
    (R / 'tests/oracles/ce-memset-provenance.json').write_text(
        json.dumps(provenance, indent=2) + '\n')
print(f"{counts['ce-memset-vectors.rs']} CE memset, "
      f"{counts['ce-memset-v16-vectors.rs']} GA100 16-byte, and "
      f"{counts['ce-memset-gb202-v16-vectors.rs']} GB202 16-byte CE memset C-oracle cases verified")
