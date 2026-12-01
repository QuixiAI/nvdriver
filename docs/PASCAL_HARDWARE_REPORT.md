# Pascal hardware report

Hardware tested on 2026-12-01 on one host, one card at a time: Tesla P100 PCIe 16 GB (GP100) and P104-100 (GP104). The tests used local nvdriver diagnostic builds with BAR1 and copy-engine instrumentation. These results apply to the diagnostic builds.

## GP_PUT written through BAR1

Both cards read distinct markers from two separate coherent DMA pages mapped through BAR1. The copy engine on each card completed four submissions and returned semaphore value 0x17 each time.

On both cards, cuInit and cuDeviceGet returned success. cuDevicePrimaryCtxRetain stopped at RM_ALLOC class 0xc06f with RM status 0x56 (CUDA 801).

## GP_PUT written directly to coherent DMA memory

BAR1 translation and the USERD registers remained configured. Only the CPU write path for GP_PUT changed.

| Card | Copy engine | CUDA context |
| --- | --- | --- |
| P100 (GP100) | First submission timed out with GP_GET still zero. | RM_ALLOC class 0x40 returned RM status 0x55 (CUDA 600). |
| P104 (GP104) | All four submissions completed and returned semaphore 0x17. | RM_ALLOC class 0xc06f returned RM status 0x56 (CUDA 801). |

## Stock driver control

After the tests, both cards were rebound to NVIDIA 580.178.04. Gemma 4 26B loaded and generated a response. CUDA context creation and model inference on nvdriver remain unverified.

Related upstream review: [QuixiAI/nvdriver #128](https://github.com/QuixiAI/nvdriver/pull/128).
