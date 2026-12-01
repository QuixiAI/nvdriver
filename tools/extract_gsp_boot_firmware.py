#!/usr/bin/env python3
"""Extract signed GSP-RM boot ucode payloads from an installed 580.178.04 driver object.

Reads the unstripped 580.178.04 `nv-kernel.o_binary` (open-gpu-kernel-modules) and
extracts the decompressed per-chip GSP RISC-V bootloader (`GspRmBoot`) and SEC2 HS
booter load/unload (`BooterLoadUcode` / `BooterUnloadUcode`) bindata archives into a
compact binary container (`NVRSGB01`) loaded by `nvidia_rs.ko` via `request_firmware`.

Only signed GPU ucode data payloads are copied; no x86_64 CPU code is extracted.

Container layout (little endian, all section payloads 8-byte aligned):
  0x00  magic[8]      = b"NVRSGB01"
  0x08  version: u32  = 1
  0x0c  chip_id: u32  = 4=GA102, 5=AD102
  0x10  count: u32    = number of section entries
  0x14  flags: u32    = 0
  0x18  sha256[32]    = SHA-256 of source nv-kernel.o_binary
  0x38  entries[count], 16 bytes each:
          kind: u32   (1=BOOT_DESC_PROD, 2=BOOT_IMG_PROD,
                       3=BOOT_DESC_DBG,  4=BOOT_IMG_DBG,
                       10=LOAD_HDR_PROD, 11=LOAD_IMG_PROD, 12=LOAD_SIG_PROD,
                       13=LOAD_HDR_DBG,  14=LOAD_IMG_DBG,  15=LOAD_SIG_DBG,
                       16=LOAD_PATCH_LOC, 17=LOAD_PATCH_META, 18=LOAD_PATCH_SIG, 19=LOAD_NUM_SIGS,
                       20=UNLOAD_HDR_PROD, 21=UNLOAD_IMG_PROD, 22=UNLOAD_SIG_PROD,
                       23=UNLOAD_HDR_DBG,  24=UNLOAD_IMG_DBG,  25=UNLOAD_SIG_DBG,
                       26=UNLOAD_PATCH_LOC, 27=UNLOAD_PATCH_META, 28=UNLOAD_PATCH_SIG, 29=UNLOAD_NUM_SIGS)
          offset: u32
          size: u32
          reserved: u32
"""
from __future__ import annotations

import argparse
import hashlib
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_OBJECT = Path("/usr/src/nvidia-580.178.04/nvidia/nv-kernel.o_binary")
MAGIC = b"NVRSGB01"
SHT_NOBITS = 8

# Only chips with the full 24-section GA102/AD102 boot pack layout (84-byte RM_RISCV_UCODE_DESC
# + PROD/DBG BooterLoad/BooterUnload RSA-3K archives) are supported here. Turing (76-byte
# unsuffixed UCODE_DESC/UCODE_IMAGE) and GA100 (no FRTS) require their own paths.
CHIPS = {
    "ga102": (4, "GA102"),
    "ad102": (5, "AD102"),
}

# (kind_id, archive_prefix, label_suffix)
SECTION_SPECS = [
    (1, "GspRmBoot", "UCODE_DESC_PROD"),
    (2, "GspRmBoot", "UCODE_IMAGE_PROD"),
    (3, "GspRmBoot", "UCODE_DESC_DBG"),
    (4, "GspRmBoot", "UCODE_IMAGE_DBG"),
    (10, "BooterLoadUcode", "HEADER_PROD"),
    (11, "BooterLoadUcode", "IMAGE_PROD"),
    (12, "BooterLoadUcode", "SIG_PROD"),
    (13, "BooterLoadUcode", "HEADER_DBG"),
    (14, "BooterLoadUcode", "IMAGE_DBG"),
    (15, "BooterLoadUcode", "SIG_DBG"),
    (16, "BooterLoadUcode", "PATCH_LOC"),
    (17, "BooterLoadUcode", "PATCH_META"),
    (18, "BooterLoadUcode", "PATCH_SIG"),
    (19, "BooterLoadUcode", "NUM_SIGS"),
    (20, "BooterUnloadUcode", "HEADER_PROD"),
    (21, "BooterUnloadUcode", "IMAGE_PROD"),
    (22, "BooterUnloadUcode", "SIG_PROD"),
    (23, "BooterUnloadUcode", "HEADER_DBG"),
    (24, "BooterUnloadUcode", "IMAGE_DBG"),
    (25, "BooterUnloadUcode", "SIG_DBG"),
    (26, "BooterUnloadUcode", "PATCH_LOC"),
    (27, "BooterUnloadUcode", "PATCH_META"),
    (28, "BooterUnloadUcode", "PATCH_SIG"),
    (29, "BooterUnloadUcode", "NUM_SIGS"),
]

# AD10x additionally requires SEC2 SecurescrubUcode (`kgspExecuteScrubberIfNeeded_AD102`,
# `ksec2GetBinArchiveSecurescrubUcode_AD10X`) before FWSEC-FRTS.
AD10X_SCRUBBER_SPECS = [
    (30, "SecurescrubUcode", "HEADER_PROD"),
    (31, "SecurescrubUcode", "IMAGE_PROD"),
    (32, "SecurescrubUcode", "SIG_PROD"),
    (33, "SecurescrubUcode", "HEADER_DBG"),
    (34, "SecurescrubUcode", "IMAGE_DBG"),
    (35, "SecurescrubUcode", "SIG_DBG"),
    (36, "SecurescrubUcode", "PATCH_LOC"),
    (37, "SecurescrubUcode", "PATCH_META"),
    (38, "SecurescrubUcode", "PATCH_SIG"),
    (39, "SecurescrubUcode", "NUM_SIGS"),
]


def _parse_elf_bindata(
    blob: bytes,
) -> tuple[dict[str, tuple[int, int, bytes]], dict[tuple[int, int], tuple[int, int, bool]]]:
    """Parse bindata data symbols and their `BINDATA_STORAGE_PVT` metadata from ELF64.

    Returns:
      - `syms`: symbol_name -> `(shndx, st_val, raw_bytes)` (validated file-backed ranges only)
      - `storage_by_loc`: `(shndx, data_offset)` -> `(actual_size, compressed_size, is_compressed)`
    """
    if len(blob) < 64 or blob[:4] != b"\x7fELF" or blob[4] != 2 or blob[5] != 1:
        raise SystemExit("input is not a little-endian ELF64 object")
    (e_shoff,) = struct.unpack_from("<Q", blob, 40)
    e_shentsize, e_shnum, e_shstrndx = struct.unpack_from("<HHH", blob, 58)
    if e_shentsize < 64 or e_shoff + e_shnum * e_shentsize > len(blob) or e_shstrndx >= e_shnum:
        raise SystemExit("corrupt ELF64 section header table")

    def sh(idx: int) -> tuple[int, ...]:
        return struct.unpack_from("<IIQQQQIIQQ", blob, e_shoff + idx * e_shentsize)

    shstr = sh(e_shstrndx)
    shstr_off, shstr_sz = shstr[4], shstr[5]
    if shstr[1] == SHT_NOBITS or shstr_off + shstr_sz > len(blob):
        raise SystemExit("corrupt ELF64 .shstrtab")

    # idx -> (name, sh_type, sh_offset, sh_size, sh_info)
    secs: dict[int, tuple[str, int, int, int, int]] = {}
    for idx in range(e_shnum):
        s = sh(idx)
        name_off = shstr_off + s[0]
        if name_off >= shstr_off + shstr_sz:
            raise SystemExit("corrupt section name offset")
        end = blob.index(b"\0", name_off, shstr_off + shstr_sz)
        secs[idx] = (blob[name_off:end].decode("ascii", "replace"), s[1], s[4], s[5], s[7])

    sym_entry = next((v for v in secs.values() if v[0] == ".symtab"), None)
    str_entry = next((v for v in secs.values() if v[0] == ".strtab"), None)
    if sym_entry is None or str_entry is None:
        raise SystemExit(
            "input object lacks .symtab/.strtab (must be unstripped open nv-kernel.o_binary)"
        )

    _, sym_type, sym_off, sym_sz, _ = sym_entry
    _, str_type, str_off, str_sz, _ = str_entry
    if sym_type == SHT_NOBITS or str_type == SHT_NOBITS:
        raise SystemExit("corrupt .symtab/.strtab section type")
    if sym_off + sym_sz > len(blob) or str_off + str_sz > len(blob):
        raise SystemExit("truncated .symtab/.strtab")

    all_syms: list[tuple[str, int, int, int]] = []
    out: dict[str, tuple[int, int, bytes]] = {}
    archive_syms: dict[str, tuple[int, int, int]] = {}
    for off in range(sym_off, sym_off + sym_sz, 24):
        st_name, _info, _other, st_shndx, st_val, st_size = struct.unpack_from("<IBBHQQ", blob, off)
        name = ""
        if st_name != 0:
            n_off = str_off + st_name
            if n_off >= str_off + str_sz:
                raise SystemExit("corrupt symbol string offset")
            end = blob.index(b"\0", n_off, str_off + str_sz)
            name = blob[n_off:end].decode("ascii", "replace")
        all_syms.append((name, st_shndx, st_val, st_size))
        if not name or st_shndx not in secs:
            continue
        sec_name, sec_type, sec_off, sec_sz, _ = secs[st_shndx]
        if (
            name.startswith("kgspBinArchive") or name.startswith("ksec2BinArchive")
        ) and name.endswith("_data"):
            if sec_type == SHT_NOBITS:
                raise SystemExit(f"bindata symbol {name} lives in SHT_NOBITS section {sec_name}")
            if st_val + st_size > sec_sz or sec_off + st_val + st_size > len(blob):
                raise SystemExit(
                    f"bindata symbol {name} exceeds file-backed section {sec_name} bounds"
                )
            raw = blob[sec_off + st_val : sec_off + st_val + st_size]
            if len(raw) != st_size:
                raise SystemExit(f"truncated read for bindata symbol {name}")
            out[name] = (st_shndx, st_val, raw)
        elif name.startswith("__kgspGetBinArchive") or name.startswith("__ksec2GetBinArchive"):
            if sec_type != SHT_NOBITS and st_val + st_size <= sec_sz:
                archive_syms[name] = (st_shndx, st_val, st_size)

    # Parse .rela.* relocations targeting each section so we can resolve
    # BINDATA_ARCHIVE -> BINDATA_STORAGE_PVT -> data symbol offset & exact compression metadata.
    relocs_by_sec: dict[int, dict[int, tuple[int, int]]] = {}
    for _idx, (_sname, stype, soff, ssz, sinfo) in secs.items():
        if stype != 4:  # SHT_RELA
            continue
        if soff + ssz > len(blob):
            continue
        sec_relocs = relocs_by_sec.setdefault(sinfo, {})
        for off in range(soff, soff + ssz, 24):
            r_offset, r_info, r_addend = struct.unpack_from("<QQq", blob, off)
            r_sym = r_info >> 32
            if r_sym < len(all_syms):
                _, target_shndx, target_val, _ = all_syms[r_sym]
                sec_relocs[r_offset] = (target_shndx, target_val + r_addend)

    storage_by_loc: dict[tuple[int, int], tuple[int, int, bool]] = {}
    for _aname, (a_shndx, a_val, a_sz) in archive_syms.items():
        if a_sz < 8 or a_shndx not in secs:
            continue
        _, _, a_sec_off, a_sec_sz, _ = secs[a_shndx]
        if a_sec_off + a_val + a_sz > len(blob):
            continue
        (entry_count,) = struct.unpack_from("<Q", blob, a_sec_off + a_val)
        a_relocs = relocs_by_sec.get(a_shndx, {})
        for i in range(entry_count):
            entry_val = a_val + 8 + i * 16
            if entry_val + 16 > a_val + a_sz:
                break
            st_target = a_relocs.get(entry_val + 8)
            if not st_target:
                continue
            st_shndx, st_off = st_target
            if st_shndx not in secs:
                continue
            _, st_type, st_sec_off, st_sec_sz, _ = secs[st_shndx]
            if st_type == SHT_NOBITS or st_off < 0 or st_off + 24 > st_sec_sz:
                continue
            actual_sz, comp_sz, _ptr, flags, _pad = struct.unpack_from(
                "<IIQII", blob, st_sec_off + st_off
            )
            data_target = relocs_by_sec.get(st_shndx, {}).get(st_off + 8)
            if not data_target:
                continue
            is_compressed = (flags & 1) != 0
            storage_by_loc[data_target] = (actual_sz, comp_sz, is_compressed)

    return out, storage_by_loc


def _decode_bindata(
    sym: str,
    raw: bytes,
    meta: tuple[int, int, bool] | None,
) -> bytes:
    if meta is None:
        raise SystemExit(f"missing BINDATA_STORAGE metadata for {sym}")
    actual_sz, comp_sz, is_compressed = meta
    if len(raw) != comp_sz:
        raise SystemExit(
            f"bindata size mismatch for {sym}: symbol has {len(raw)} bytes, metadata expects {comp_sz}"
        )
    if is_compressed:
        try:
            decoded = zlib.decompress(raw, -15)
        except zlib.error as exc:
            raise SystemExit(f"failed to decompress compressed bindata {sym}: {exc}") from exc
    else:
        decoded = raw
    if len(decoded) != actual_sz:
        raise SystemExit(
            f"decoded size mismatch for {sym}: got {len(decoded)} bytes, metadata expects {actual_sz}"
        )
    return decoded


def build_pack(
    blob: bytes,
    syms: dict[str, tuple[int, int, bytes]],
    storage_by_loc: dict[tuple[int, int], tuple[int, int, bool]],
    chip_key: str,
) -> bytes:
    if chip_key not in CHIPS:
        raise SystemExit(f"unsupported chip: {chip_key}")
    chip_id, chip_upper = CHIPS[chip_key]
    sections: list[tuple[int, bytes]] = []
    for kind, archive, label in SECTION_SPECS:
        sym = f"kgspBinArchive{archive}_{chip_upper}_BINDATA_LABEL_{label}_data"
        if sym not in syms:
            raise SystemExit(f"missing expected bindata symbol: {sym}")
        shndx, st_val, raw = syms[sym]
        decoded = _decode_bindata(sym, raw, storage_by_loc.get((shndx, st_val)))
        sections.append((kind, decoded))
    if chip_key == "ad102":
        for kind, archive, label in AD10X_SCRUBBER_SPECS:
            sym = f"ksec2BinArchive{archive}_AD10X_BINDATA_LABEL_{label}_data"
            if sym not in syms:
                raise SystemExit(f"missing expected bindata symbol: {sym}")
            shndx, st_val, raw = syms[sym]
            decoded = _decode_bindata(sym, raw, storage_by_loc.get((shndx, st_val)))
            sections.append((kind, decoded))

    header_size = 0x38 + len(sections) * 16
    offset = (header_size + 7) & ~7
    table = bytearray()
    body = bytearray()
    for kind, data in sections:
        table += struct.pack("<IIII", kind, offset, len(data), 0)
        body += data
        pad = (-len(data)) & 7
        if pad:
            body += b"\x00" * pad
        offset += len(data) + pad

    digest = hashlib.sha256(blob).digest()
    hdr = struct.pack("<8sIIII", MAGIC, 1, chip_id, len(sections), 0) + digest
    pad_hdr = b"\x00" * (((header_size + 7) & ~7) - header_size)
    return bytes(hdr + table + pad_hdr + body)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--rm-object", type=Path, default=DEFAULT_OBJECT)
    ap.add_argument("--chip", choices=sorted(CHIPS), default="ga102")
    ap.add_argument("--out", type=Path, default=None)
    args = ap.parse_args()

    out_path = args.out or (ROOT / f"target/firmware/nvidia-rs/580.178.04/{args.chip}_boot.fw")
    blob = args.rm_object.read_bytes()
    syms, storage_by_loc = _parse_elf_bindata(blob)
    pack = build_pack(blob, syms, storage_by_loc, args.chip)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(pack)
    print(f"wrote {out_path} ({len(pack)} bytes, sha256={hashlib.sha256(pack).hexdigest()[:16]}...)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
