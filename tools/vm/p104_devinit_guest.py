#!/usr/bin/env python3
"""Run the pinned P104 DEVINIT diagnostic inside its dedicated VFIO guest."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import uuid

BDF = "0000:03:00.0"
PCI_IDS = ("0x10de", "0x1b87", "0x10de", "0x1237")
DRIVER = "nvidia_rs_gp104_cold"
PREFIX = f"{DRIVER} {BDF}: cold DEVINIT "
FIELDS = (
    r"error=(\d+) io=(-?\d+) consumed=([01]) phase=(\d+) "
    r"last_read=[0-9a-f]{6}:[0-9a-f]{8} last_write=([0-9a-f]{6}) fb=([0-9a-f]{8})"
)
AFTER = r"after: boot0=134000a1 post=([0-9a-f]{8}) mailbox=([0-9a-f]{8}) pfb=00000208"


class Refused(Exception):
    pass


class AttemptUnconfirmed(Exception):
    pass


def parse_sha256(value):
    if not re.fullmatch(r"[0-9a-fA-F]{64}", value):
        raise argparse.ArgumentTypeError("expected exactly 64 hexadecimal SHA256 digits")
    return value.lower()


def check_pci(dev):
    files = ("vendor", "device", "subsystem_vendor", "subsystem_device")
    if tuple((dev / name).read_text().strip() for name in files) != PCI_IDS:
        raise Refused("wrong PCI or subsystem identity")


def require_binding(dev):
    driver = dev / "driver"
    if not driver.is_symlink() or driver.resolve(strict=True).name != DRIVER:
        raise Refused("dedicated PCI owner is absent")
    attr = dev / "gp104_cold_devinit"
    if not attr.is_file():
        raise Refused("DEVINIT attribute is absent")
    return attr


def round_trip(action, attr, mark, write, read_log):
    token = "p104-devinit-" + uuid.uuid4().hex
    mark(token)
    write_error = None
    try:
        write(attr, action)
    except OSError as error:
        write_error = error

    lines = read_log().splitlines()
    markers = [i for i, line in enumerate(lines) if line.endswith(token)]
    if len(markers) != 1:
        raise AttemptUnconfirmed(f"{action}: kernel log marker missing or ambiguous")
    lines = [line.split(PREFIX, 1)[1] for line in lines[markers[0] + 1 :] if PREFIX in line]
    for line in lines:
        print(f"P104_DEVINIT_LOG {line}", flush=True)

    label = "run" if action == "run-once" else "inspect"
    terminal = [
        match.groups()
        for line in lines
        if (match := re.fullmatch(label + r": " + FIELDS, line))
    ]
    if len(terminal) != 1:
        raise AttemptUnconfirmed(f"{action}: missing or duplicate terminal record, syscall={write_error}")
    error, io, consumed, phase, last_write, fb = terminal[0]
    if action == "inspect":
        if write_error or (error, io, consumed, last_write, fb) != ("0", "0", "0", "000000", "00000000"):
            raise Refused(f"inspect failed before launch, syscall={write_error}")
        return
    if consumed == "0" and last_write == "000000" and (write_error or error != "0" or io != "0"):
        raise Refused(f"run-once refused before consumption, phase={phase}, syscall={write_error}")
    after = [
        match.groups()
        for line in lines
        if (match := re.fullmatch(AFTER, line))
    ]
    if (
        write_error or (error, io, consumed, phase, fb) != ("0", "0", "1", "17", "00000208")
        or last_write == "000000" or len(after) != 1 or after[0][0] != "00000002"
        or after[0][1] == "ffffffff" or after[0][1].startswith("bad")
        or not int(after[0][1], 16) & 0x2000
    ):
        raise AttemptUnconfirmed(f"run-once did not confirm POST, phase={phase}, syscall={write_error}")


def run_guest(mode, dev, module, cmdline, load, mark, write, read_log, *, expected_sha256):
    if mode not in ("inspect", "run-once") or "p104_devinit_guest=1" not in cmdline.split():
        raise Refused("dedicated VFIO guest required")
    if dev.name != BDF:
        raise Refused("wrong guest BDF")
    check_pci(dev)
    if (dev / "driver").is_symlink():
        raise Refused("PCI function already has a driver")
    with module.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != expected_sha256:
            raise Refused("wrong nvidia_rs.ko SHA256")
    load(module)
    round_trip("inspect", require_binding(dev), mark, write, read_log)
    if mode == "run-once":
        attr = require_binding(dev)
        print("P104_DEVINIT_RUN_ISSUED", flush=True)
        try:
            round_trip("run-once", attr, mark, write, read_log)
        except (OSError, subprocess.SubprocessError) as error:
            raise AttemptUnconfirmed(f"run-once transport or log failure: {error}") from error


def write_word(path, word):
    data = (word + "\n").encode()
    fd = os.open(path, os.O_WRONLY | os.O_CLOEXEC)
    try:
        if os.write(fd, data) != len(data):
            raise OSError("short write")
    finally:
        os.close(fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("inspect", "run-once"))
    parser.add_argument("--expected-sha256", required=True, type=parse_sha256)
    args = parser.parse_args()
    try:
        run_guest(
            args.mode, Path("/sys/bus/pci/devices") / BDF, Path("/kmods/nvidia_rs.ko"),
            Path("/proc/cmdline").read_text(),
            lambda module: subprocess.run(
                ["/bin/insmod", str(module), f"gp104_vfio_target={BDF}"],
                check=True, timeout=10,
            ),
            lambda token: write_word(Path("/dev/kmsg"), "<5>" + token),
            write_word,
            lambda: subprocess.check_output(["/bin/dmesg"], text=True, timeout=5),
            expected_sha256=args.expected_sha256,
        )
    except AttemptUnconfirmed as error:
        print(f"P104_DEVINIT_RESULT unconfirmed {error}", flush=True)
        return 2
    except (Refused, OSError, subprocess.SubprocessError) as error:
        print(f"P104_DEVINIT_RESULT refused {error}", flush=True)
        return 1
    print(f"P104_DEVINIT_RESULT {args.mode} ok", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
