# Live 88.00.48.00.02 VBIOS capture and the BIT 'P' image remap (2026-12-04)

Read-only capture from the running stock 580.178.04 driver on the
V100-PCIE-32GB (`0000:02:00.0`). The Bonsai route was not stopped, restarted
or reconfigured; no PCI config-space write, no GPU register write, no reset.

## Capture

A small throwaway module mapped BAR0 and copied 512 KiB at `NV_PROM_DATA`
(`0x300000`) to debugfs (`tools/vbios-grab/vbios_grab.c`, unloaded after the read). The first 256 KiB are the valid VBIOS image; the descriptor chain
continues to `0x51000`.

| object | sha256 |
|---|---|
| 512 KiB PROM read (live) | `7cf8768e1158e0f2ae157453d921df1dcb308a947aff027ee63a9de6d14cb503` |
| first 256 KiB of it (valid image) | `5fc8f90e9f0501e896470f36f21f76f8f30d00649a9f20e6b83eed0d0957d387` |
| 326.5 KB container file (reference) | `df2063e981f49d8a65920599b2fd51c47cbf64d16a2da5397c5b25443c217d2d` |

The 326.5 KB file is **not** the ROM: it starts with an `NVGI` container
header and the real image starts at `0xA00`. `raw[0xA00..0x40A00]` is
byte-identical to the live 256 KiB image. Its `0x2BE` is the container
header (`0x9c9e0002`), **not** the BIT `'P'` table; the P table is at
`image 0x2BE` (`raw 0xCBE`, `55 f2 01 00`). That container offset explains
the earlier "packed P v2" reading.

## Image list and expansion

Parsed with the repo's own `rom_descriptors::parse_owned_gv100` and
`gr_level::vbios_expansion`:

| image | offset | bytes | code |
|---|---:|---:|---:|
| 0 | `0x00000` | `0x0E400` | 0x00 |
| 1 | `0x0E400` | `0x11800` | 0x03 |
| 2 | `0x1FC00` | `0x10E00` | 0xE0 |
| 3 | `0x30A00` | `0x0DE00` | 0xE0 |
| 4 | `0x3E800` | `0x01200` | 0x70 |
| 5 | `0x3FA00` | `0x11600` | 0x70 |

`base = 0xE400` (first code-0 image length), `expansion = 0x1FC00 - 0xE400
= 0x11800` (first code-0xE0 image less the legacy length), matching
`Vbios::remap`: a BIT `'P'` pointer above `0xE400` gets `+0x11800`.

## Resolved BIT 'P' slots (live image)

BIT header `0x1B0`, `'P'` token v2 at `0x2BE`, declared size `0xA0`.

| slot | raw pointer | remapped | table |
|---|---:|---:|---|
| `0x20` | `0x1FE0E` | `0x3160E` | VFE 3.0 header (`30 07 19 0f 18 96 …`) |
| `0x28` | `0x20D9C` | `0x3259C` | P[10] power devices |
| `0x48` | `0x218F4` | **`0x330F4`** | **table `0x12`: 32 x 5-byte thermal table** |
| `0x50` | `0x21840` | `0x33040` | P[20] voltage devices |

Table `0x12` header at `0x330F4`: `10 09 05 20 00 01 ff 1c ff` = tag
`0x10`, header 9, entry 5, count 32. The class-0x25 primary group also has
0x20 entries, so the constructor's `dev->0x198(gpu, therm, 0x12, &u32)`
returns the **remapped** table offset `0x330F4`, not the raw `0x218F4`.

The repo now has the constant and accessor `THERM_TABLE_SLOT = 0x48` /
`Vbios::therm_table()`, a synthetic remap test, and an optional real-image
test (`NV_RS_VBIOS_ROM`). With the 512 KiB capture both pass, and the
module's 15 tests pass.

## Super-surface readback

The live class-0x25 surfaces (`0x3C8C0`, `0x41D20`) and the nine known PWR
group surfaces in PCI resource 3 read back **zero**: the stock driver has
already cleared the posted groups. A read-only capture of the class-0x25
entry bytes therefore still needs a stock-init window that samples the
surface before it is cleared (VFIO guest with the stock driver), or the
source-record parser (`_nv000265rm` / `_nv060179rm` / `_nv059439rm`) decoded
offline. The VBIOS table itself is no longer the blocker.

No hardware writes; no route changes.
