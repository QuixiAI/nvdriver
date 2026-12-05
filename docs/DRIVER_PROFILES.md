# Driver profiles (GMCAPI-generation GSP-RM: 615.71.09 and later)

nvdriver boots two generations of GSP-RM on the GA10x path:

- **580.178.04** (default): the classic queue framing with checksums, `GET_GSP_STATIC_INFO`, the 580 RM API.
- **The GMCAPI generation** (615.71.09 and later): MCTP/NVDM queue elements with register-held counters, GMCAPI
  `GSP_INIT` carrying NVKV system and static info, `EXEC_HS_BINARY`, and the release's own RM API and UVM
  interface.

The GMCAPI procedure is written once (`gpu/gsp_gmc.rs`, `gpu/msgq_gmc.rs`, `gpu/nvkv.rs`, `gpu/class_list_gmc.rs`,
`gpu/fb_heap_gmc.rs`, `rmapi/abi.rs` with `Abi::Gmc`, the kernel's GA10x path). What one release differs in while
that procedure stays the same is a **driver profile** (`src/nvidia/src/profile.rs`, `DriverProfile`):

| Part | Source in the release |
|---|---|
| version, build identity, changelists | `version.mk`, `nvBldVer.h` (open-kernel build: `changelistNumber` 0) |
| firmware names | `nvidia/<release>/gsp_ga10x.bin`, `ucodes_ga10x.bin` |
| layouts: queue parameters, `GSP_ARGUMENTS_CACHED`, GMCAPI limits and errors, `GspLoadExecHsBinaryParams`, RM blocks the kernel side fills (`NV_CHANNEL_ALLOC_PARAMS`, KGR info, device info table, `GR_GET_INFO_V2`) | headers compiled with the tree's own Makefile flags (`tools/gmc_facts.py`) |
| NVKV keys, engine map, GMCAPI command table | `interface/gmcapi/*.h`, `gpu_engine_type.c`, `gmcapi_table.h` (`tools/gmc_keys.py`) |
| RM API tables (methods, NVOC ancestry, resources) | the open-kernel `nv-kernel.o_binary` (`tools/decode_rmapi_tables.py`) |
| CPU-RM class database per AD10x chip | `generated/g_gpu_class_list.c` (`tools/gmc_class_db.py`) |
| UVM routes that differ from 580, removed ioctls | `uvm_ioctl.h`, `uvm.c` |
| RUSD sizes, commands, poll intervals; registry defaults | `cl00de.h`, `ctrl2080*.h`, `nvrm_registry.h`, `nv-reg.h` |
| oracle vectors | NVIDIA's own functions compiled from the tree (`tools/oracle_gmc_*.py`) |

Profiles live side by side: `src/nvidia/src/profile/v<release>.rs` with `v<release>/{tables,class_db,keys}.rs` and
`v<release>/vectors/*.rs`, all generated; `profile/gmc_keys.rs` (the key struct, the union of every profile's keys;
a key a release lacks is a never-matching sentinel) and the `PROFILES` registry in `profile.rs` are generated too.
The extracted facts are kept in `analysis/driver-profiles/<release>/` (JSON), so `generate` needs no source tree.

## Selecting a profile

Module parameter `ga10x_gsp_rm` (string):

- `580` (default): the 580.178.04 path, no profile.
- `<release>`, e.g. `615.71.09`: that profile.
- `<major>`, e.g. `615`: the newest compiled-in profile of that major.
- `auto`: the newest compiled-in profile whose `nvidia/<release>/gsp_ga10x.bin` is installed (looked up in
  `/lib/firmware/updates`, `/lib/firmware`, `/usr/lib/firmware`; the file is not loaded).

A release without a profile keeps the 580 path and logs the pipeline command. The selected profile is logged at
load (`nvidia_rs: ga10x_gsp_rm=...: driver profile <release>`), with a warning when its report still has open items.
With a profile, `rmapi::abi::current()` is `Gmc`, and `/proc/driver/nvidia/version`, the `auto` driver version,
the firmware names and the RM API all follow it.

## Adding a release

On a machine that has the release's `.run` and network access to GitHub:

```sh
git clone --branch <release> https://github.com/NVIDIA/open-gpu-kernel-modules /path/to/ogkm-<release>
python3 tools/driver_profile.py add --ogkm /path/to/ogkm-<release> --run NVIDIA-Linux-x86_64-<release>.run
```

(`--nv-kernel <.run>/kernel-open/nvidia/nv-kernel.o_binary` or `--rmapi-tables <json>` instead of `--run`.)
`add` extracts every fact, runs the oracle tools into the profile's `vectors/`, renders the Rust, and writes the
report `reports/driver-profiles/<release>.md` against the previous profile. It stops with `MISSING ...` when the
release changed a structure or a function a profile value is read from: that is code to port first.

The report lists, per section, what changed:

1. **Data carried by the profile**: nothing to do.
2. **Invariants**: constants the GMCAPI code is written against (MCTP/NVDM framing, RPC function and event numbers,
   GMCAPI command IDs, the shared 620 constants) changed: code needed.
3. **Oracle vectors**: NVIDIA's reference code behaves differently on the scripted inputs (msgq, element framing,
   NVKV, static info, system info, GMCAPI dispatch, HS binary handler): compare, REA, port.
4. **GMCAPI keys and commands**: keys nvdriver uses that were dropped or changed, new system-info keys (does stock
   send them?), changed GMCAPI commands.
5. **RM controls nvdriver answers itself** whose table entry changed.
6. **UVM ioctls** added, removed or changed (the routes are in the profile; the handlers are not).
7. **Reference functions** nvdriver cites (`kgsp*_IMPL`, `_kgsp*`, ...) whose body changed.

Every item of sections 2 to 7 is ported REA-first (AGENTS.md section 1) or found not to matter, then closed by
adding its id to `analysis/driver-profiles/<release>/reviewed.json`
(`{"<id>": {"evidence": "<digest from the report>", "note": "what was done, commit"}}`) and running
`python3 tools/driver_profile.py generate`. The digest covers the data the item was raised on: when a re-extraction
or another base changes that data, the decision no longer closes the item and it is open again. Until then the profile's `open_items` is non-zero and the
driver warns when it is selected.

Then: `make check` (runs `driver_profile.py generate --check`), `cargo test --workspace`, `make modules`, and a
trial on the card (`sudo GSP_RM=<release> bash tools/ada_single_gpu_trial.sh run` after `prepare` on the stock
driver of that release).

## Regenerating

```sh
python3 tools/driver_profile.py generate            # re-render every profile from analysis/driver-profiles/*
python3 tools/driver_profile.py generate --check    # fail when a rendered file is stale (make check)
python3 tools/driver_profile.py report <release> [--base <release>]
```
