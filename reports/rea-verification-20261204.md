# Independent check of the THERM/CLK REA claims (2026-12-04)

Scope: the class-0x25 entry geometry and the CLK class-5/domain claims
published in `analysis/closed-driver-580/therm-clock-init.md` and posted as
`nvdriver/nvdriver#136` comment `7402907301`.

Method: `tools/test_rea_findings.py` re-derives every number from the closed
580.178.04 object with binutils (`readelf -sW`, `objdump -dr`) and from the PMU
ucode listing. It does not call the inventory parser that produced
`group-class-map.txt`, so an error in that parser cannot mask a bad claim.

Binary: `/usr/src/nvidia-580.178.04/nvidia/nv-kernel.o_binary`, sha256
`5269a23ffba19a17fe16f076463e7ad4151254659441d1711bee6c6221ff6f4b`
(the reference digest in `tools/_binary_path.py`).

## Result

12/12 checks pass. Run time ~2 s.

| check | claim | evidence |
|---|---|---|
| G1 | primary registration is `(0x20, 0x10, 0x220, 0, 0x3c8c0)` on `[r14+0xa8]` | immediates at the first `_nv017931rm` call |
| G2 | copy-out registration is `(0x10, 0x20, 0x410, 0, 0x41d20)` on `[r14+0xc0]` | immediates at the second call |
| G3 | `_nv017931rm` stores `max(arg4, arg5)` and writes only offsets 0/2/4/8 | `cmp r8w,cx` + `cmovb`; store set `{0,2,4,8}` |
| G4 | primary pointer map `base + 0x20 + i*0x10` | `add rcx,0x2; shl rcx,0x4; add rsi,rcx` |
| G5 | copy-out pointer map `base + 0x10 + i*0x20` | `shl rcx,0x5; lea rax,[rcx+rsi*1+0x10]` |
| G6 | primary filler writes `entry[8] = obj[0x7730]` | load `[r13+0x7730]`, store `[rbx+8]` |
| G7 | copy-out filler gated on `dev->0x2120` / `[+0x97b]`, writes entry `[0xc]`/`[0x10]` | loads `[r13+0x7730]`/`[r13+0x7734]` |
| G8 | `obj[0x7730]` is VBIOS table `0x12`; class byte `0x25`; unit byte `0x14` | `mov edx,0x12`; call through `[rsi+0x198]`; stores at `[rax+3]`, `[r14+0xa0]` |
| G9 | geometry sums are exact | `0x20 + 0x20*0x10 = 0x220`, `0x10 + 0x20*0x20 = 0x410` |
| C1 | CLK class 5 is `0x20220` | `_nv020035rm` has 0 relocations; `_nv020041rm` is called from all three branches (`0x518/0x516/0x514`) |
| C2 | CLK func-0xa builders hard-code domain bytes 5 and 6 | `[rbp+0x10]=5` in `_nv012583rm`, `=6` in `_nv020698rm`, both unit `0x0d`, func `0x0a` |
| U1 | all ten primary surfaces appear in the PMU ucode at the documented PCs | 10/10 `mov $r9 0x...` at `0x9454/0x8eaa/...` |

The stored slot count is `0x20` for both class-0x25 groups, because
`_nv017931rm` keeps `max(arg4, arg5)`; the constructor's lower argument
(`0x10` primary, `0x10` copy-out) does not shrink it. That is G3 plus G1/G2,
verified in the instruction stream rather than inferred from the descriptor
size.

## What this does and does not prove

- Proves the *static* geometry: the group sizes, entry strides, header sizes,
  descriptor fields, and the two objects that fill them, as encoded in
  580.178.04.
- Proves the class map is referenced by the PMU ucode at exactly the published
  PCs.
- Does not prove the PMU accepts a constructed entry, nor which values belong
  in the un-decoded fields (`+0..+7`, `+0xc`). That still needs the stock
  request bytes from the trace or a hardware window.

## Repro

```sh
python3 tools/test_rea_findings.py
```

`U1` is a SKIP when `/home/master/.cache/driver-qa/pmu/pmu_ls.dis` is absent;
G1-G9/C1-C2 need only the driver object.
