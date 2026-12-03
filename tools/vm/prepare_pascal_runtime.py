#!/usr/bin/env python3
"""Stage a normal Pascal runtime guest and emit a launch plan without starting it."""

import argparse
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tempfile

from p104_devinit_guest import parse_sha256
from pascal_runtime_guest import verify_module
from pascal_runtime_smoke import CARDS
from run_vfio_guest import ROOT, build_initramfs, build_qemu_cmd, build_vfio_device_arg


def qemu_plan(out, qemu, card, host_bdf, llama_dir):
    pci = []
    if host_bdf:
        bus_count = int(CARDS[card][0][5:7], 16)
        for i in range(1, bus_count + 1):
            pci += ["-device", f"pcie-root-port,id=rp{i},slot={i},chassis={i},bus=pcie.0"]
        pci += ["-device", build_vfio_device_arg(host_bdf, f"rp{bus_count}")]
    args = build_qemu_cmd(
        [], ram_mb=4096, hole64_gb=64, root=ROOT, extra_args=pci,
        vmlinuz=out / "vmlinuz", initramfs=out / "initramfs.cpio.gz",
        cpu=None if host_bdf else "max",
    )
    args[:3] = [str(qemu)]
    if not host_bdf:
        args[args.index("q35,accel=kvm")] = "q35,accel=tcg"
    share = args.index(f"local,path={ROOT},mount_tag=repo,security_model=none")
    args[share - 1:share + 1] = [
        "-virtfs", f"local,path={llama_dir},mount_tag=llama,security_model=none,readonly=on",
    ]
    args[-1] += " pascal_runtime_smoke_guest=1 firmware_class.path=/kmods"
    return args


def launcher(args, out, card, expected, host_bdf):
    lines = ["#!/bin/sh", "set -eu"]
    if host_bdf:
        lines += [
            f"dev=/sys/bus/pci/devices/{shlex.quote(host_bdf)}",
            '[ "$(basename "$(readlink "$dev/driver")")" = vfio-pci ] || exit 1',
            '[ "$(cat "$dev/vendor")" = 0x10de ] || exit 1',
            f'[ "$(cat "$dev/device")" = {CARDS[card][1]} ] || exit 1',
        ]
    serial = str(out / "serial.log")
    verify = ["python3", "-B", str(Path(__file__).with_name("pascal_runtime_guest.py").resolve()),
              card, expected, "--verify-serial", serial]
    lines += [
        f"mkdir {shlex.quote(str(out / 'started'))}",
        f"rc=0; timeout -k 5s 160s {shlex.join(args)} > {shlex.quote(serial)} 2>&1 || rc=$?",
        f'printf "%s\\n" "$rc" > {shlex.quote(str(out / "qemu-exit-code"))}',
        shlex.join(verify),
        "",
    ]
    return "\n".join(lines)


def prepare(args):
    tool_dir = Path(__file__).resolve().parent
    if not args.qemu.is_file() or not os.access(args.qemu, os.X_OK):
        raise SystemExit("refused: QEMU path is not executable")
    if "," in str(args.llama_dir) or not (args.llama_dir / "llama-completion").is_file():
        raise SystemExit("refused: invalid llama share")
    firmware = {"gp100": "gp100.fw", "gp104": "gp10x.fw"}[args.card]
    with tempfile.TemporaryDirectory(prefix="pascal-runtime-") as work:
        snapshot = Path(work) / "nvidia_rs.ko"
        shutil.copyfile(args.module, snapshot)
        verify_module(snapshot, args.expected_sha256)
        vermagic = subprocess.check_output(["modinfo", "-F", "vermagic", snapshot], text=True)
        if vermagic.split()[0] != os.uname().release:
            raise SystemExit("refused: module and guest kernel release differ")
        args.out.mkdir(parents=True)
        guest_cmd = shlex.join([
            "/usr/bin/python3", "-E", "-B", "/bin/pascal_runtime_guest.py",
            args.card, args.expected_sha256,
        ])
        build_initramfs(
            guest_cmd, "", "pascal-runtime-smoke", args.out, args.out / "initramfs.cpio.gz",
            mount_block=(
                "mkdir -p /llama\n"
                "mount -t 9p -o trans=virtio,version=9p2000.L,ro,msize=1048576 llama /llama"
            ),
            guest_files={
                "bin/pascal_runtime_guest.py": tool_dir / "pascal_runtime_guest.py",
                "bin/pascal_runtime_smoke.py": tool_dir / "pascal_runtime_smoke.py",
                "bin/rmapi_namespace_launcher.py": ROOT / "tools/rmapi_namespace_launcher.py",
                "bin/cuda-smoke.py": args.cuda_smoke,
                "payload/model.gguf": args.model,
                "kmods/nvidia_rs.ko": snapshot,
                f"kmods/nvidia-rs/580.178.04/{firmware}": args.firmware,
            },
            kernel_image=args.out / "vmlinuz",
        )
    launch = args.out / "launch.sh"
    launch.write_text(launcher(qemu_plan(args.out, args.qemu, args.card, args.host_bdf,
                                         args.llama_dir), args.out, args.card,
                               args.expected_sha256, args.host_bdf))
    subprocess.run(["sh", "-n", args.out / "root/init"], check=True)
    subprocess.run(["sh", "-n", launch], check=True)
    print(f"Prepared only. Serial log: {args.out / 'serial.log'}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("card", choices=CARDS)
    parser.add_argument("--expected-sha256", type=parse_sha256, required=True)
    parser.add_argument("--host-bdf", help="omit for a TCG plan without passthrough")
    for option in ("out", "qemu", "module", "firmware", "cuda-smoke", "model", "llama-dir"):
        parser.add_argument("--" + option, type=lambda s: Path(s).absolute(), required=True)
    args = parser.parse_args()
    if args.host_bdf and not re.fullmatch(r"[a-f0-9]{4}:[a-f0-9]{2}:[a-f0-9]{2}\.[0-7]", args.host_bdf):
        parser.error("invalid host PCI BDF")
    prepare(args)


if __name__ == "__main__":
    main()
