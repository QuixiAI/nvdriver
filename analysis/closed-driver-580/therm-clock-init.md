# THERM (unit 0x14) and CLK (unit 0x0d) INIT groups

Evidence: Cool3reeze's VFIO trace of stock 580.178.04 (issue #136 comment
`7390853459`), the `_nv017931rm` class map (`group-class-map.txt`), and the
constructor disassembly. Labels: [T] trace, [O] object, [I] inference.

## OEM command order (trace)

```
17-19  unit 0x0e  group SETs classes 0x13, 0x12, 0x14   (VOLT)
20     unit 0x0e  func 3                                (LOAD)
21     unit 0x0e  func 4                                (GET)
22     unit 0x14  func 6
23     unit 0x14  func 3
24-27  unit 0x14  group SETs classes 0x25,0x22,0x23,0x24 (THERM)
28     unit 0x14  func 0x0a
29     unit 0x14  func 4
30-34  unit 0x0d  group SETs classes 1,2,3,4,5          (CLK)
35-36  unit 0x0d  func 0x0a
37     unit 0x0d  class 6 group SET
38     unit 0x13  func 2                                (PERF)
```

The late SET (#259) is preceded by #257 (unit 0x0e func 5) and #258
(unit 0x0d func 0x0b). Nothing in 17-38 is a SET.

## THERM registrations (unit 0x14)

Each constructor registers a primary SET group and a copy-out of the same
class. Primary = first `_nv017931rm` call [I].

| class | primary surface | size | slots | constructor |
|---|---|---|---|---|
| `0x25` | `0x3c8c0` | `0x220` | `0x10` | `_nv059442rm` |
| `0x22` | `0x3c4b0` | `0x410` | `0x20` | `_nv059036rm` |
| `0x23` | `0x394b0` | `0x3000` | `0x30` | `_nv058901rm` |
| `0x24` | `0x3cae0` | `0x1250` | `0x90` | `_nv059151rm` |

Copy-outs: `0x41d20/0x410/0x20`, `0x43850/0x210/0x10`,
`0x3dd30/0x3ff0/0x40`, `0x42130/0x1720/0xb0`.

The trace's four THERM classes are exactly `0x25,0x22,0x23,0x24`, so
unit `0x14` = THERM is confirmed [T+O]. The primary surfaces are the
`0x39-0x3c` cluster; the `0x3d-0x43` cluster holds the copy-outs.

## CLK registrations (unit 0x0d)

| class | primary surface | size | slots | constructor |
|---|---|---|---|---|
| `0x01` | `0x79d30` | `0x3270` | `0x190` | `_nv020295rm` |
| `0x02` | `0x7f3f0` | `0xaf80` | `0xb0` | `_nv020005rm` |
| `0x03` | `0x79500` | `0x830` | `0x40` | `_nv020139rm` |
| `0x04` | `0x7ebc0` | `0x830` | `0x40` | `_nv020625rm` |
| `0x05` | `0x8a370` | `0x20220` | `0x20` | `_nv020041rm` (variant A) |
| `0x05` | `0x8a370` | `0x10110` | `0x20` | `_nv020035rm` (variant B) |
| `0x06` | `0x7cfa0` | `0x1c20` | `0xe0` | `_nv019994rm` |

Copy-outs: `0x27a0c0/0x430/0x20`, `0x159280/0x1020/0x10`,
`0xaabc0/0x610/0x30`, `0xac840/0xc410/0x620`, `0xb8c50` (two sizes),
plus `0x542000/0x10610/0x830` (a third class-4 registration whose unit/
class byte was not captured).

The trace's classes 1-5 and 6 match the registrations, so unit `0x0d` =
CLK is confirmed [T+O].

### Class 5 size resolved: `0x20220`

`_nv020035rm` (the `0x10110` variant) has **zero relocations and zero
section-relative references** in 580.178.04: it is dead code in this
build. The live constructor is `_nv020041rm` (`0x20220`, slots `0x20`),
called from all three config branches of `_nv020032rm` (`+0x518`,
`+0x516`, `+0x514`). The class-5 group size is therefore `0x20220` for
this driver; variant B should not be used.

## Firmware-side confirmation (2026-12-04)

The PMU ucode (local `pmu_ls.clean`) references every primary surface
in the class map:

| class | surface | ucode site |
|---|---|---|
| THERM `0x25` | `0x3c8c0` | `0x9454` |
| THERM `0x22` | `0x3c4b0` | `0x8eaa` |
| THERM `0x23` | `0x394b0` | `0x8f7f` |
| THERM `0x24` | `0x3cae0` | `0x90a4` |
| CLK 1 | `0x79d30` | `0x26b9b` |
| CLK 2 | `0x7f3f0` | `0x26c71` |
| CLK 3 | `0x79500` | `0x26ae7` |
| CLK 4 | `0x7ebc0` | `0x26a58` |
| CLK 5 | `0x8a370` | `0x26d3a` |
| CLK 6 | `0x7cfa0` | `0x26df1` |

This independently confirms the class/surface map from the firmware
side. The ucode handlers at these addresses are the place to decode the
expected entry layout.

## Recovered RPC builders (2026-12-04)

The non-group THERM/CLK commands are simple parameterized RPCs, not
board-object groups. Builders recovered from the 580.178.04 object:

| builder | unit | func | length | payload |
|---|---|---|---|---|
| `_nv059144rm` | `0x14` | 6 | `0x1c` | u32 at `+0x14` and `+0x18` |
| `_nv016253rm` | `0x14` | `0x0a` | `0x14` | byte at `+0x10` |
| `_nv016256rm` | `0x14` | 4 | `0x14` | byte at `+0x10` |
| `_nv016252rm` | `0x14` | `0x0b` | `0x14` | byte at `+0x10` |
| `_nv059147rm` | `0x14` | 2 | `0x14` | byte at `+0x10` |
| `_nv059365rm` / `_nv059364rm` | `0x14` | 5 | `0x14` | byte at `+0x10` |
| `_nv012583rm` / `_nv020698rm` | `0x0d` | `0x0a` | `0x20` | byte at `+0x10` |

The two CLK func-0xa builders hard-code the byte: `5` in `_nv012583rm`
and `6` in `_nv020698rm`. That matches the trace's two CLK func 0xa
commands (#35/#36) exactly.

The THERM func-6 word is `(*(obj+0x7738) - 1) << 8` when `obj+0x61` is
set and `obj+0x34f` is clear; the client object is not ported yet, so
`pmu_therm_clk` takes it as a parameter. The one-byte THERM values also
come from the client.

Still unlocated: THERM func 3 (#23) and CLK func 0x0b (#258). A
**CLK func 3** builder does exist: `_nv012608rm` at `0x19b57d` emits
unit `0x0d`, func 3, length `0x24`, with payload bytes at `+0x10`/`+0x12`,
u16 `2` at `+0x14`, and a u32 at `+0x18` from the client object. If
#23 is CLK rather than THERM, this is the builder; ask Cool3reeze to
confirm the unit of #23 (0x14 vs 0x0d) and #258 (0x0d vs 0x03). The
`_nv053243rm` func-0xb RPC is unit `0x03`, not CLK.

## Negative: the raw ROM's `Bit 'P'` slots are not the clock tables

`pmu_volt::BitPerfTables` reads u32 "pointers" at slots 0x28/0x2c/0x30.
That is wrong for the PCIe ROM: its `BIT 'P'` data starts at `0x2be` and
is packed (the first u32 is `0x9c9e0002`), and the nine-group emitters
already assign slot 0x28 to `PWR_SENSOR` and 0x2c to `PWR_POLICY`. A
diagnostic run on the raw ROM resolved most slots to the sentinels
`0x217ff`/`0x8`, not table pointers. Do not use `clk_domain_ptr` /
`clk_prog_ptr` / `clk_vf_point_ptr` to build groups. The kernel's
`pmu_vbios_capture` handle may lay the token out differently; deriving
the THERM/CLK entries needs that captured image or the stock request
bytes, not this file.

## THERM class-0x25 source (breadcrumb)

`_nv059442rm` reads a **0x60-byte policy record** (object table id
`0x12`; `_nv059439rm` -> `_nv018074rm`/`_nv058931rm`), stores a value at
`obj+0x7730`, and registers the 0x20-slot / 0x20-stride group at
`0x3c8c0` (`0x220` bytes). The 0x20-byte group entry is filled by the
generic `_nv017931rm` writer from that policy object.

The object itself is built locally by `_nv059116rm`: a 0x60-byte record
with `type = 2` at `+0` and `+0x58 = 0`, passed to `_nv059439rm`.
`_nv018074rm` then sets `obj[0]=type`, `obj[2..4]=0xffff`,
`obj[4]=(1<<type)|src[4]`, zeroes `+8/+0x10/+0x18`, and `_nv058931rm`
copies `src[0x58]` to `obj[0x58]`. So the class-0x25 group's object
type is **2**, not 0x25.

`_nv059442rm` registers only the primary (`0x3c8c0`, `0x220`, `0x20`
stride) and the copy-out (`0x41d20`, `0x410`); it writes **no entry
payload** at registration. The flush (`_nv012207rm`) serializes the
0x60-byte object into the 0x20-byte entry. The object's class-specific
fields (the table-`0x12` value at `obj+0x7730` and `obj+0x58`) are the
next decode for a full builder.

## Missing payloads

The trace gives the class IDs but not the bytes for:

- unit `0x14` funcs 6, 3, `0x0a`, 4;
- unit `0x0d` funcs `0x0a` (two) and `0x0b` (#258);
- the group SET entries for every class above.

Only the group SET surfaces/classes are known. Posting empty headers is
not the stock shape; the PMU may accept the header but the SET handler
will not find the objects it needs.

## Consequence

Implement the confirmed THERM groups first (classes 0x25,0x22,0x23,0x24
with the primary surfaces) behind a default-off switch. CLK classes 1-4
and 6 are usable if their entries can be built; class 5 waits for the
size answer. No hardware until the off-line headers are validated against
the VBIOS tables and the user approves a window.
