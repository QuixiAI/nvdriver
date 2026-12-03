# GP104 cold stock PMU loader evidence

The physical VFIO trace from the P104-100 (10de:1b87, subsystem 10de:1237)
running NVIDIA 580.178.04 has gzip SHA-256
e9282fb5c70cd77609d235b6cc4bccdb246873f0c52a081360636ad3c21ee379.
The comparison is against the source at 6ee3a68 and the live board PROM
dump with SHA-256 d7129f46b21c6c1b387a6bdeac3515d3a7bf979741ad7752fad31e8672e5ac1f.

## Physical order

All times are guest trace times. The control reported POST/CSTATUS 0/0
before insmod and before CUDA. During CUDA the following happened.

| Trace lines | Stock observation |
| --- | --- |
| 107710–107784 | POST zero, PMU reset/scrub, interrupt mask and transfer selectors 0x10ae00–10ae10 set to 4,0,4,5,6. DMACTL goes 1 to 0 and 0x10ae24 goes 0x110 to 0x190. |
| 107786–107807 | DMEMC 0x01000000, then 21 words in DMEMD. This matches the shape of the 84-byte RM_FLCN_BL_DMEM_DESC. |
| 107808–107939 | HWCFG 0x400e0100, IMEMC 0x0100fe00, tags 0x100/0x101, then a total of 128 IMEMD words. |
| 107940–110467 | BOOTVEC 0x10000 at 5.940130 s, CPUCTL read 0x10 then write 0x12, then polls until HALTED at 5.960060 s. |
| 110468–110577 | IRQ clear 0x10, POST read 2 at 5.960072 s, intervening register accesses, first CSTATUS read 0x208 at 5.961946 s. |
| 593999 onward | SEC2 BOOTVEC 0xfd00 at 8.780211 s. The later PMU/FBQ start uses BOOTVEC 0x5e00. |

The trace's DMEM descriptor selects ctxDma 4, nonsecure code offset/length
0/0x100, secure code offset/length 0x100/0x3d00, entry zero, and a
0x5400-byte data span. The observed address fields are specific to this attempt
and are unsuitable as
allocation inputs. The trace has no mapping-to-source-data evidence for
these DMA inputs.

## Loader selection and distinction from the existing PIO route

In the pinned stock ELF, _nv052066rm returns .rodata+0x25c80,
canonical bundle 0x11432e0. Tag 0x12 (descriptor 0x114fb00) declares
entry/tag 0x100 and a 512-byte load. Tag 0x23 (descriptor 0x114fb18)
decodes to 768 bytes. Its first 512 match the complete IMEM port stream
byte for byte, SHA-256
0b5433d05443e7c91363b3cd873619602b00845f1b3b0f42d67ae35dee282851.
The decoded tag 0x23 of 0x1143308 in the existing gp10x pack differs.
The matching loader is shared with the existing acr_unload.rs launcher.
The match establishes the loader, not the identity or purpose of the
main program fetched by that loader.

gp104_devinit.rs instead consumes BIT p app 4 / target 1 from this
board's VBIOS. Its boot/code/data lengths are 0x100/0x3c30/0x500,
boot destination and entry are zero, secure code starts at 0x100,
and the ROM argument pointer is 0x58. The existing private route PIOs
these images and ROM tables/scripts, seeds mailbox 0x5000, starts
CPUCTL with 2, and waits for mailbox bit 0x2000 and POST. The stock
capture demonstrates a host-DMA descriptor and HALTED path before
POST. It does not show that the board-ROM method fails or establish
whether stock's DMA code is derived from the same signed ROM app.

The private path requires PCI Bus Master clear in gp104_cold.c and is
quarantined once consumed. The normal pre-GSP path in adapter_start.rs
samples CSTATUS before ACR, runs the legacy ACR and FECS probe, then
retries capacity before runtime/USERD admission. It does not call either
early GP104 DEVINIT route. gp104_preflight.rs separately requires a
matching real capacity before WPR scratch registration.

## Minimum missing proof

1. Identify the stock caller that creates the two DMA mappings and the
   84-byte descriptor. Resolve both ranges to their sources at the
   caller (selected signed code and data/board assembly), and capture
   their bounded CPU source bytes or verify them by hash before DMA.
   _nv052043rm is an existing implementation of the matching loader
   sequence and is a source lead, not a proven caller for this capture.
2. Before proposing the DMA launch under the private GP104 owner,
   establish an owned DMA mapping and its lifetime through the HALTED,
   POST and capacity checks. Preserve the existing PCI isolation and
   quarantine on ambiguous completion. Authorize and verify a separate
   DMA policy before changing the current Bus Master clear contract.

This change checks the evidence offline. It adds no firmware record,
hardware launch or normal bind behavior.

~~~sh
python3 -O tools/check_gp104_cold_stock_loader.py \
  --capture "$CAPTURE" --rom "$BOARD_ROM" --stock-object "$STOCK_OBJECT"
NV_RS_P104_BOARD_ROM="$BOARD_ROM" cargo test --offline -p nv-rs-core \
  gpu::gp104_devinit::tests::p104_board_rom_offline -- --ignored --exact
~~~
