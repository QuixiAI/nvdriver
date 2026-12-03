#!/usr/bin/env python3
"""Extract the GB202 GSP-RM boot and FSP GSP-FMC prod-signed ucode from the
580.178.04 open-gpu-kernel-modules generated bindata C sources (MIT) and emit
the raw (decompressed) images plus a generated Rust table for `nv-rs-core`.

Usage:
  tools/gen_gsp_fsp_gb202.py --ref <dir with g_bindata_kgspGetBinArchive*_GB202.c> \
      --out src/nvidia/src/gpu/fsp_cot_gb202

The bindata compressed descriptors are raw DEFLATE streams; everything is stored
decompressed so the kernel module never has to inflate or copy them onto the stack.
"""
import argparse
import hashlib
import pathlib
import re
import struct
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

DESC_FIELDS = (
    "version",
    "bootloader_offset",
    "bootloader_size",
    "bootloader_param_offset",
    "bootloader_param_size",
    "riscv_elf_offset",
    "riscv_elf_size",
    "app_version",
    "manifest_offset",
    "manifest_size",
    "monitor_data_offset",
    "monitor_data_size",
    "monitor_code_offset",
    "monitor_code_size",
    "is_monitor_enabled",
    "swbrom_code_offset",
    "swbrom_code_size",
    "swbrom_data_offset",
    "swbrom_data_size",
    "fb_reserved_size",
    "signed_as_code",
)


def parse_archive(path):
    text = pathlib.Path(path).read_text()
    out = {}
    for m in BLOCK_RE.finditer(text):
        raw = bytes(int(x, 16) for x in re.findall(r"0x([0-9a-fA-F]{2})", m["body"]))
        dsize = int(m["dsize"])
        if m["comp"] == "YES":
            if len(raw) != int(m["csize"]):
                raise SystemExit(f"{path}:{m[label]}: compressed size mismatch")
            data = zlib.decompress(raw, -15)
        else:
            data = raw
        if len(data) != dsize:
            raise SystemExit(f"{path}:{m[label]}: size {len(data)} != {dsize}")
        out[m["label"]] = data
    return out


def fnv1a(data):
    h = 0xCBF29CE484222325
    for b in data:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ref", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    ref = pathlib.Path(args.ref)
    outdir = pathlib.Path(args.out)
    outdir.mkdir(parents=True, exist_ok=True)

    boot = parse_archive(ref / "g_bindata_kgspGetBinArchiveGspRmBoot_GB202.c")
    fmc = parse_archive(ref / "g_bindata_kgspGetBinArchiveGspRmFmcGfwProdSigned_GB202.c")

    boot_img = boot["BINDATA_LABEL_UCODE_IMAGE_PROD"]
    boot_desc = boot["BINDATA_LABEL_UCODE_DESC_PROD"]
    if len(boot_desc) != 84:
        raise SystemExit(f"unexpected RM_RISCV_UCODE_DESC size: {len(boot_desc)}")
    desc_vals = struct.unpack("<21I", boot_desc)

    fmc_img = fmc["BINDATA_LABEL_UCODE_IMAGE"]
    fmc_hash = fmc["BINDATA_LABEL_UCODE_HASH"]
    fmc_sig = fmc["BINDATA_LABEL_UCODE_SIG"]
    fmc_pkey = fmc["BINDATA_LABEL_UCODE_PKEY"]

    if len(fmc_hash) != 48:
        raise SystemExit(f"unexpected UCODE_HASH size: {len(fmc_hash)}")
    if len(fmc_sig) != 96:
        raise SystemExit(f"unexpected UCODE_SIG size: {len(fmc_sig)}")
    if len(fmc_pkey) != 97:
        raise SystemExit(f"unexpected UCODE_PKEY size: {len(fmc_pkey)}")
    if hashlib.sha384(fmc_img).digest() != fmc_hash:
        raise SystemExit("UCODE_HASH does not match SHA-384 of UCODE_IMAGE")

    (outdir / "gsp_rm_boot_prod.bin").write_bytes(boot_img)
    (outdir / "gsp_rm_boot_desc_prod.bin").write_bytes(boot_desc)
    (outdir / "gsp_fmc_gfw_prod.bin").write_bytes(fmc_img)
    (outdir / "gsp_fmc_gfw_prod_hash.bin").write_bytes(fmc_hash)
    (outdir / "gsp_fmc_gfw_prod_sig.bin").write_bytes(fmc_sig)
    (outdir / "gsp_fmc_gfw_prod_pkey.bin").write_bytes(fmc_pkey)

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
        "// @generated by tools/gen_gsp_fsp_gb202.py from the 580.178.04",
        "// open-gpu-kernel-modules bindata (MIT). Do not edit by hand.",
        "#![forbid(unsafe_code)]",
        "",
        "/// 84-byte `RM_RISCV_UCODE_DESC` (v5) parsed from `BINDATA_LABEL_UCODE_DESC_PROD`.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq)]",
        "pub struct RiscvUcodeDescV5 {",
    ]
    for fname in DESC_FIELDS:
        lines.append(f"    pub {fname}: u32,")
    lines.extend([
        "}",
        "",
        "/// GB202 GSP-RM bootloader binary (`kgspGetBinArchiveGspRmBoot_GB202`, PROD).",
        "#[derive(Debug)]",
        "pub struct GspRmBootGb202 {",
        "    pub image: &\x27static [u8],",
        "    pub desc_bytes: &\x27static [u8],",
        "    pub desc: RiscvUcodeDescV5,",
        "}",
        "",
        "/// GB202 FSP-verified GSP-FMC ucode archive (`kgspGetBinArchiveGspRmFmcGfwProdSigned_GB202`).",
        "#[derive(Debug)]",
        "pub struct GspFmcGfwProdGb202 {",
        "    pub image: &\x27static [u8],",
        "    pub hash384: &\x27static [u8; 48],",
        "    pub signature: &\x27static [u8; 96],",
        "    pub public_key: &\x27static [u8; 97],",
        "}",
        "",
        f"/// `GspRmBoot_GB202` PROD image: {len(boot_img)} bytes, sha256 {hashlib.sha256(boot_img).hexdigest()}.",
        f"/// `GspRmBoot_GB202` PROD desc: {len(boot_desc)} bytes, sha256 {hashlib.sha256(boot_desc).hexdigest()}.",
        "pub static GSP_RM_BOOT_GB202_PROD: GspRmBootGb202 = GspRmBootGb202 {",
        "    image: include_bytes!(\"gsp_rm_boot_prod.bin\"),",
        "    desc_bytes: include_bytes!(\"gsp_rm_boot_desc_prod.bin\"),",
        "    desc: RiscvUcodeDescV5 {",
    ])
    for fname, val in zip(DESC_FIELDS, desc_vals):
        lines.append(f"        {fname}: {val:#x},")
    lines.extend([
        "    },",
        "};",
        f"pub const GSP_RM_BOOT_GB202_PROD_FNV1A: u64 = {fnv1a(boot_img):#018x};",
        f"pub const GSP_RM_BOOT_GB202_DESC_FNV1A: u64 = {fnv1a(boot_desc):#018x};",
        "",
        f"/// `GspRmFmcGfwProdSigned_GB202` image: {len(fmc_img)} bytes, sha256 {hashlib.sha256(fmc_img).hexdigest()}.",
        f"/// SHA-384 hash: {fmc_hash.hex()}.",
        "pub static GSP_FMC_GFW_PROD_GB202: GspFmcGfwProdGb202 = GspFmcGfwProdGb202 {",
        "    image: include_bytes!(\"gsp_fmc_gfw_prod.bin\"),",
        "    hash384: include_bytes!(\"gsp_fmc_gfw_prod_hash.bin\"),",
        "    signature: include_bytes!(\"gsp_fmc_gfw_prod_sig.bin\"),",
        "    public_key: include_bytes!(\"gsp_fmc_gfw_prod_pkey.bin\"),",
        "};",
        f"pub const GSP_FMC_GFW_PROD_GB202_IMG_FNV1A: u64 = {fnv1a(fmc_img):#018x};",
        f"pub const GSP_FMC_GFW_PROD_GB202_HASH_FNV1A: u64 = {fnv1a(fmc_hash):#018x};",
        f"pub const GSP_FMC_GFW_PROD_GB202_SIG_FNV1A: u64 = {fnv1a(fmc_sig):#018x};",
        f"pub const GSP_FMC_GFW_PROD_GB202_PKEY_FNV1A: u64 = {fnv1a(fmc_pkey):#018x};",
        "",
    ])
    (outdir / "mod.rs").write_text("\n".join(lines))
    print(f"Generated {outdir}: boot={len(boot_img)}B desc={len(boot_desc)}B fmc={len(fmc_img)}B hash={len(fmc_hash)}B sig={len(fmc_sig)}B pkey={len(fmc_pkey)}B")


if __name__ == "__main__":
    main()
