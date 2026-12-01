# Pascal bring-up on Tesla P100 and P104-100

Experimental branch based on upstream `56b7460`. These changes cover PCIe
inventory, RM and UVM compatibility, VRAM and DMA bounds, and a GP100 copy
engine packet encoder. Keep a working stock NVIDIA setup available.

| Check | Result |
| --- | --- |
| Stock NVIDIA 580.178.04 | Both cards passed a 4 KiB CUDA write/read check. A dual-card Qwen3.6-35B run generated output with a 262,144-token context configured and about 2.7 GiB of model weights placed in host RAM. |
| nvdriver, P100 PCIe 16 GiB | CUDA initialization and enumeration succeeded in the lab build. Primary context creation remained blocked. The observed CUDA status was 801, with an RM allocation failure for class `0x40` (status `0x56`). |
| nvdriver, P104-100 8 GiB alone | The driver rejected a VRAM setup that assumed roughly 16 GiB before using those bounds. |
| Pascal DMA preparation | An earlier lab build exercised coherent host allocation, mapping, CPU readback and cleanup on both cards. A fence packet was encoded. GPU submission and CUDA execution were not verified. |

The hardware results above are from lab builds. This public branch keeps the
P100 trace-specific responses disabled by default. Local diagnostic builds can
set `NVDRIVER_P100_PROBE_UUID` to the captured card's 32 hexadecimal UUID
digits without separators. `NVDRIVER_P100_PDI_LOW` and
`NVDRIVER_P100_PDI_HIGH` supply the matching GPU information words in hex
without a prefix. Use values captured from the matching card only. Do not
substitute invented values or a different GPU's capture.

### System-memory FIFO diagnostic

The follow-up builds and reads back a RAMFC image for a disabled Pascal
channel. It attempts to program, verify, and clear the instance pointer without
enabling the channel or scheduling a runlist. GPU execution and a CUDA
context remain separate milestones. Hardware results above refer to earlier
lab builds.

### Experimental BAR1 translation branch

This follow-up attempts a BAR1 readback from a known word in the coherent DMA
buffer before publishing USERD or the disabled channel's instance pointer.
It does not schedule a runlist or submit workload commands. Successful BAR1
readback, context creation, and GPU execution have not been established on
this branch. Use it only as a diagnostic branch on a test host.
