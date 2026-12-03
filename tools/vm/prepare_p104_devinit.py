#!/usr/bin/env python3
"""Stage a P104 DEVINIT guest and emit a launch script without running QEMU."""

import argparse
import hashlib
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile

from p104_devinit_guest import (
    BDF, FIRMWARE_ROOT, MODES, OWNER_MODES, RESERVATION_MODES, SIGNED_INPUTS,
    add_reservation_options, owner_result, parse_sha256, reservation_parameters, signed_input_valid,
)
from run_vfio_guest import ROOT, build_initramfs, build_qemu_cmd, build_vfio_device_arg


def qemu_plan(out, qemu, *, signed=False):
    ports = [f"pcie-root-port,id=rp{i},slot={i + 1},chassis={i + 1},bus=pcie.0" for i in range(3)]
    pci = [word for port in ports for word in ("-device", port)]
    pci += ["-device", build_vfio_device_arg(BDF, "rp2")]
    args = build_qemu_cmd(
        [], ram_mb=4096, hole64_gb=64, root=ROOT, extra_args=pci,
        vmlinuz=out / "vmlinuz", initramfs=out / "initramfs.cpio.gz",
    )
    args[2:3] = ["/usr/bin/timeout", "-k", "5s", "90s", str(qemu)]
    repo_share = args.index(f"local,path={ROOT},mount_tag=repo,security_model=none")
    del args[repo_share - 1 : repo_share + 1]
    args[-1] += " p104_devinit_guest=1"
    if signed:
        args[-1] += f" firmware_class.path={FIRMWARE_ROOT}"
    return args


def guarded_launcher(args, out, mode, *, pci_path=Path("/sys/bus/pci/devices") / BDF):
    serial = shlex.quote(str(out / 'serial.log'))
    stage_only = mode in OWNER_MODES
    verdict = shlex.quote(owner_result(mode) if stage_only else f"P104_DEVINIT_RESULT {mode} ok")
    result_filter = (
        "grep -E '^P104_(SAME_OWNER|DEVINIT)_RESULT '" if stage_only else "grep '^P104_DEVINIT_RESULT '"
    )
    group_guard = """members=$(ls -1 "$dev/iommu_group/devices") || exit 1
[ "$members" = "$(basename "$dev")" ] || {
    echo 'Refused: the P104 must be the only function in its host IOMMU group' >&2
    exit 1
}""" if stage_only else ""
    return "\n".join((
        "#!/bin/sh",
        "set -eu",
        f"dev={shlex.quote(str(pci_path))}",
        """[ "$(cat "$dev/vendor")" = 0x10de ] &&
[ "$(cat "$dev/device")" = 0x1b87 ] &&
[ "$(cat "$dev/subsystem_vendor")" = 0x10de ] &&
[ "$(cat "$dev/subsystem_device")" = 0x1237 ] &&
[ "$(basename "$(readlink "$dev/driver")")" = vfio-pci ] || {
    echo 'Refused: expected the exact P104 already owned by vfio-pci' >&2
    exit 1
}""",
        group_guard,
        f"mkdir {shlex.quote(str(out / 'started'))}",
        f"echo 'Serial log:' {serial}",
        f"{shlex.join(args)} > {serial} 2>&1 || exit 2",
        f"result=$(tr -d '\\r' < {serial} | {result_filter} || true)",
        f'[ "$result" = {verdict} ] || {{ printf "%s\\n" "$result" >&2; exit 2; }}',
        'printf "%s\\n" "$result"',
        "",
    ))


def prepare(mode, out, qemu, module, expected_sha256, *, reservation=(), signed_inputs=()):
    signed = mode == "signed-only"
    if (signed and len(signed_inputs) != len(SIGNED_INPUTS)) or (not signed and signed_inputs):
        raise SystemExit("refused: both firmware inputs are required only for signed-only")
    if not qemu.is_file() or not os.access(qemu, os.X_OK):
        raise SystemExit("refused: QEMU path is not executable")

    # Hash and package the same snapshot, even if the build replaces its .ko
    # while staging. The guest verifies the archived bytes before insmod.
    with tempfile.TemporaryDirectory(prefix="p104-devinit-") as work:
        snapshot = Path(work) / "nvidia_rs.ko"
        shutil.copyfile(module, snapshot)
        with snapshot.open("rb") as stream:
            actual = hashlib.file_digest(stream, "sha256").hexdigest()
        if actual != expected_sha256:
            raise SystemExit(f"refused: module SHA256 {actual} differs from --expected-sha256")
        vermagic = subprocess.check_output(["modinfo", "-F", "vermagic", snapshot], text=True)
        if vermagic.split()[0] != os.uname().release:
            raise SystemExit("refused: module and guest kernel release differ")

        out.mkdir(parents=True)
        guest_cmd = shlex.join([
            "/usr/bin/python3", "-I", "-B", "/bin/p104_devinit_guest.py",
            mode, "--expected-sha256", expected_sha256, *reservation,
        ])
        guest_files = {
            "bin/p104_devinit_guest.py": Path(__file__).with_name("p104_devinit_guest.py"),
            "kmods/nvidia_rs.ko": snapshot,
        }
        if signed:
            for source, (name, size, digest) in zip(signed_inputs, SIGNED_INPUTS, strict=True):
                captured = Path(work) / name
                shutil.copyfile(source, captured)
                if not signed_input_valid(captured, size, digest):
                    raise SystemExit(f"refused: invalid signed SEC2 input {name}")
                guest_files[f"{FIRMWARE_ROOT.lstrip('/')}/nvidia-rs/gp104-signed/{name}"] = captured
        build_initramfs(
            guest_cmd, "", "gp104-devinit", out, out / "initramfs.cpio.gz",
            guest_files=guest_files,
            kernel_image=out / "vmlinuz",
        )

    launcher = out / "launch.sh"
    launcher.write_text(guarded_launcher(qemu_plan(out, qemu, signed=signed), out, mode))
    subprocess.run(["sh", "-n", out / "root/init"], check=True)
    subprocess.run(["sh", "-n", launcher], check=True)
    print(f"Prepared only. Future launch: sh {shlex.quote(str(launcher))}")
    print(f"Serial log: {out / 'serial.log'}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", required=True, choices=MODES)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--qemu", required=True, type=Path)
    parser.add_argument("--module", type=Path, default=ROOT / "kernel-open/nvidia_rs.ko")
    parser.add_argument("--expected-sha256", required=True, type=parse_sha256)
    add_reservation_options(parser)
    parser.add_argument("--firmware-pack", type=Path)
    parser.add_argument("--wpr-image", type=Path)
    args = parser.parse_args()
    supplied = (args.firmware_pack, args.wpr_image)
    if args.mode == "signed-only" and None in supplied:
        parser.error("signed-only requires --firmware-pack and --wpr-image")
    if args.mode != "signed-only" and any(supplied):
        parser.error("firmware inputs require signed-only")
    reservation_parameters(parser, args)
    reservation = ()
    if args.mode in RESERVATION_MODES:
        reservation = (
            "--scratch-mb", str(args.scratch_mb), "--confirmed-fb-mb", str(args.confirmed_fb_mb),
            "--vram-limit-mb", str(args.vram_limit_mb),
        )
    prepare(args.mode, args.out.resolve(), args.qemu.absolute(), args.module, args.expected_sha256,
            reservation=reservation, signed_inputs=supplied if args.mode == "signed-only" else ())


if __name__ == "__main__":
    main()
