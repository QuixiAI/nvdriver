#!/usr/bin/env python3
"""Extract the GA100 Booter Load / Booter Unload / GSP-RM boot ucode from the
580.178.04 open-gpu-kernel-modules generated bindata C sources and emit the raw
(decompressed) images plus a generated Rust table for `nv-rs-core`.

Usage:
  tools/gen_gsp_booter_ga100.py --ref <dir with g_bindata_kgspGetBinArchive*_GA100.c> \
      --out src/nvidia/src/gpu/gsp_booter_ga100

The bindata "compressed" payloads are raw DEFLATE streams (RM inflates them with
its gzip helper); everything is stored decompressed so the kernel module never
has to inflate or copy them.
"""
import argparse
import hashlib
import pathlib
import re
import struct
import sys
import zlib

BLOCK_RE = re.compile(
    r"// FUNCTION: (?P<fn>\w+)\(\"(?P<label>\w+)\"\)\n"
    r"// FILE NAME: (?P<fname>[^\n]*)\n"
    r"// FILE TYPE: [^\n]*\n"
    r"// VAR NAME: (?P<var>[^\n]*)\n"
    r"// COMPRESSION: (?P<comp>\w+)\n"
    r"// COMPLEX_STRUCT: \w+\n"
    r"// DATA SIZE \(bytes\): (?P<dsize>\d+)\n"
    r"// COMPRESSED SIZE \(bytes\): (?P<csize>\S+)\n"
    r"//\n"
    r"static BINDATA_CONST NvU8 \w+\[\] = *\n\{(?P<body>[^}]*)\};"
)


def parse_archive(path):
    text = pathlib.Path(path).read_text()
    out = {}
    for m in BLOCK_RE.finditer(text):
        raw = bytes(int(x, 16) for x in re.findall(r"0x([0-9a-fA-F]{2})", m["body"]))
        dsize = int(m["dsize"])
        if m["comp"] == "YES":
            if len(raw) != int(m["csize"]):
                raise SystemExit(f"{path}:{m['label']}: compressed size mismatch")
            data = zlib.decompress(raw, -15)
        else:
            data = raw
        if len(data) != dsize:
            raise SystemExit(f"{path}:{m['label']}: size {len(data)} != {dsize}")
        out[m["label"]] = data
    return out


def fnv1a(data):
    h = 0xCBF29CE484222325
    for b in data:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def u32s(b):
    return struct.unpack("<%dI" % (len(b) // 4), b)


def booter(arch, name, outdir, lines):
    for kind in ("PROD", "DBG"):
        image = arch[f"BINDATA_LABEL_IMAGE_{kind}"]
        header = arch[f"BINDATA_LABEL_HEADER_{kind}"]
        sig = arch[f"BINDATA_LABEL_SIG_{kind}"]
        (patch_loc,) = u32s(arch["BINDATA_LABEL_PATCH_LOC"])
        (patch_sig,) = u32s(arch["BINDATA_LABEL_PATCH_SIG"])
        fuse_ver, engine_id, ucode_id = u32s(arch["BINDATA_LABEL_PATCH_META"])
        (num_sigs,) = u32s(arch["BINDATA_LABEL_NUM_SIGS"])
        if len(header) != 36:
            raise SystemExit("unexpected booter header size")
        h = u32s(header)
        stem = f"{name}_{kind.lower()}"
        (outdir / f"{stem}.bin").write_bytes(image)
        (outdir / f"{stem}_sig.bin").write_bytes(sig)
        const = stem.upper()
        lines.append(f"/// `{name}` {kind} image: {len(image)} bytes, sha256 {hashlib.sha256(image).hexdigest()}.")
        lines.append(f"pub static {const}: BooterUcode = BooterUcode {{")
        lines.append(f"    image: include_bytes!(\"{stem}.bin\"),")
        lines.append(f"    signatures: include_bytes!(\"{stem}_sig.bin\"),")
        lines.append("    header: BooterHeader {")
        for fname, val in zip(
            ("os_code_offset", "os_code_size", "os_data_offset", "os_data_size", "num_apps",
             "app_code_offset", "app_code_size", "app_data_offset", "app_data_size"), h):
            lines.append(f"        {fname}: {val:#x},")
        lines.append("    },")
        lines.append(f"    num_sigs: {num_sigs},")
        lines.append(f"    patch_loc: {patch_loc:#x},")
        lines.append(f"    patch_sig: {patch_sig:#x},")
        lines.append(f"    patch_fuse_ver: {fuse_ver:#x},")
        lines.append(f"    patch_engine_id: {engine_id:#x},")
        lines.append(f"    patch_ucode_id: {ucode_id:#x},")
        lines.append("};")
        lines.append(f"/// FNV-1a 64 of the image and of the signature blob (checked by unit tests).")
        lines.append(f"pub const {const}_FNV1A: u64 = {fnv1a(image):#018x};")
        lines.append(f"pub const {const}_SIG_FNV1A: u64 = {fnv1a(sig):#018x};")
        lines.append("")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ref", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    ref = pathlib.Path(args.ref)
    outdir = pathlib.Path(args.out)
    outdir.mkdir(parents=True, exist_ok=True)

    load = parse_archive(ref / "g_bindata_kgspGetBinArchiveBooterLoadUcode_GA100.c")
    unload = parse_archive(ref / "g_bindata_kgspGetBinArchiveBooterUnloadUcode_GA100.c")
    boot = parse_archive(ref / "g_bindata_kgspGetBinArchiveGspRmBoot_GA100.c")

    lines = [
        "/*\n"
        " * SPDX-FileCopyrightText: Copyright (c) 2016-2022 NVIDIA CORPORATION & AFFILIATES. All rights reserved.\n"
        " * SPDX-License-Identifier: MIT\n"
        " *\n"
        " * Permission is hereby granted, free of charge, to any person obtaining a\n"
        " * copy of this software and associated documentation files (the \"Software\"),\n"
        " * to deal in the Software without restriction, including without limitation\n"
        " * the rights to use, copy, modify, merge, publish, distribute, sublicense,\n"
        " * and/or sell copies of the Software, and to permit persons to whom the\n"
        " * Software is furnished to do so, subject to the following conditions:\n"
        " *\n"
        " * The above copyright notice and this permission notice shall be included in\n"
        " * all copies or substantial portions of the Software.\n"
        " *\n"
        " * THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR\n"
        " * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,\n"
        " * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL\n"
        " * THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER\n"
        " * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING\n"
        " * FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER\n"
        " * DEALINGS IN THE SOFTWARE.\n"
        " */\n\n"
        "// @generated by tools/gen_gsp_booter_ga100.py from the 580.178.04",
        "// open-gpu-kernel-modules bindata (MIT). Do not edit by hand.",
        "use super::{BooterHeader, BooterUcode, GspRmBootUcode, RiscvUcodeDesc};",
        "",
    ]
    booter(load, "booter_load", outdir, lines)
    booter(unload, "booter_unload", outdir, lines)

    image = boot["BINDATA_LABEL_UCODE_IMAGE"]
    desc = boot["BINDATA_LABEL_UCODE_DESC"]
    (outdir / "gsp_rm_boot.bin").write_bytes(image)
    (outdir / "gsp_rm_boot_desc.bin").write_bytes(desc)
    d = u32s(desc)
    names = ("version", "bootloader_offset", "bootloader_size", "bootloader_param_offset",
             "bootloader_param_size", "riscv_elf_offset", "riscv_elf_size", "app_version",
             "manifest_offset", "manifest_size", "monitor_data_offset", "monitor_data_size",
             "monitor_code_offset", "monitor_code_size", "is_monitor_enabled",
             "swbrom_code_offset", "swbrom_code_size", "swbrom_data_offset", "swbrom_data_size")
    # The GA100 descriptor blob is 76 bytes: it predates the two trailing
    # RM_RISCV_UCODE_DESC fields (fbReservedSize, bSignedAsCode), which the
    # Turing-class boot path never reads.
    if len(d) != len(names):
        raise SystemExit(f"unexpected RM_RISCV_UCODE_DESC size {len(desc)}")
    lines.append(f"/// GSP-RM boot binary (`GspRmBoot_GA100`): {len(image)} bytes, sha256 {hashlib.sha256(image).hexdigest()}.")
    lines.append("pub static GSP_RM_BOOT: GspRmBootUcode = GspRmBootUcode {")
    lines.append("    image: include_bytes!(\"gsp_rm_boot.bin\"),")
    lines.append("    desc: RiscvUcodeDesc {")
    for fname, val in zip(names, d):
        lines.append(f"        {fname}: {val:#x},")
    lines.append("    },")
    lines.append("};")
    lines.append(f"pub const GSP_RM_BOOT_FNV1A: u64 = {fnv1a(image):#018x};")
    lines.append(f"pub const GSP_RM_BOOT_DESC_BYTES: &[u8] = include_bytes!(\"gsp_rm_boot_desc.bin\");")
    lines.append("")
    (outdir / "data.rs").write_text("\n".join(lines))

    for label, arch in (("load", load), ("unload", unload), ("boot", boot)):
        for k, v in arch.items():
            print(f"{label:6s} {k:28s} {len(v):6d} {hashlib.sha256(v).hexdigest()[:16]}"
                  + (f"  {[hex(x) for x in u32s(v)]}" if len(v) <= 96 and len(v) % 4 == 0 else ""))


if __name__ == "__main__":
    sys.exit(main())
