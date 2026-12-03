#!/usr/bin/env python3
"""Run the pinned GP100 PCI DEVINIT probe once inside a dedicated VFIO guest."""

import argparse
import hashlib
from pathlib import Path
import re
import subprocess
import uuid

from p104_devinit_guest import parse_sha256, write_word

BDF = "0000:01:00.0"
PCI = {
    "vendor": "0x10de", "device": "0x15f8",
    "subsystem_vendor": "0x10de", "subsystem_device": "0x118f",
    "class": "0x030200",
}
DRIVER = "nvidia_rs_gp100_cold"
RESULT = "P100_DEVINIT_RESULT"
PREFIX = f"{DRIVER} {BDF}: cold DEVINIT "
FIELDS = (
    r"(?P<action>inspect|run): error=(?P<error>\d+) state=(?P<state>\d+) "
    r"io=(?P<io>-?\d+) consumed=(?P<consumed>[01]) phase=(?P<phase>\d+) "
    r"last_read=[0-9a-f]{6}:[0-9a-f]{8} last_write=(?P<last_write>[0-9a-f]{6}) "
    r"post=(?P<post>[0-9a-f]{8}) cstatus=(?P<cstatus>[0-9a-f]{8}) "
    r"memory_ready=(?P<memory_ready>[01])"
)
AFTER = r"after: boot0=130000a1 post=00000002 mailbox=([0-9a-f]{8}) pfb=00000209"


class Refused(Exception):
    pass


class Unconfirmed(Exception):
    pass


def evidence(log, marker, action, write_error):
    messages = [re.sub(r"^\[\s*\d+\.\d+\]\s+", "", line) for line in log.splitlines()]
    markers = [i for i, line in enumerate(messages) if line == marker]
    if len(markers) != 1:
        raise Unconfirmed(f"{action}: kernel marker missing or ambiguous")
    records = [
        line.removeprefix(PREFIX) for line in messages[markers[0] + 1:]
        if line.startswith(PREFIX)
    ]
    for record in records:
        print(f"P100_DEVINIT_LOG {record}", flush=True)

    terminal = [(i, match.groupdict()) for i, line in enumerate(records)
                if (match := re.fullmatch(FIELDS, line))]
    if len(terminal) != 1 or terminal[0][1]["action"] != action:
        raise Unconfirmed(f"{action}: expected exactly one matching terminal, syscall={write_error}")
    index, result = terminal[0]
    inactive = result["consumed"] == "0" and result["last_write"] == "000000"
    success = write_error is None and (result["error"], result["io"]) == ("0", "0")
    physical = (result["post"], result["cstatus"], result["memory_ready"])
    if action == "inspect":
        if not (success and inactive and result["state"] == "1"
                and physical == ("00000000", "00000000", "0")):
            raise Refused("inspect did not verify cold state without writes")
        return

    if inactive and not success:
        raise Refused(f"run refused before writes, phase={result['phase']}, syscall={write_error}")
    samples = [(i, re.fullmatch(AFTER, line)) for i, line in enumerate(records)
               if line.startswith("after: ")]
    if not (success and (result["state"], result["phase"], result["consumed"]) == ("5", "9", "1")
            and result["last_write"] != "000000" and physical == ("00000002", "00000209", "1")
            and len(samples) == 1 and samples[0][0] > index and samples[0][1]):
        raise Unconfirmed(f"run did not confirm POST and VRAM checkpoint, phase={result['phase']}, syscall={write_error}")
    mailbox = samples[0][1].group(1)
    if mailbox == "ffffffff" or mailbox.startswith("badf"):
        raise Unconfirmed("run read an unavailable POST mailbox")


def check_device(root, dev, *, bound):
    if any((dev / name).read_text().strip() != value for name, value in PCI.items()):
        raise Refused("wrong PCI or subsystem identity")
    with (dev / "config").open("rb", buffering=0) as config:
        header = config.read(6)
    if len(header) != 6 or header[:4] != bytes.fromhex("de10f815") or int.from_bytes(header[4:], "little") & 4:
        raise Refused("PCI config identity or clear Bus Master Enable could not be verified")
    driver = dev / "driver"
    if (driver.is_symlink() and driver.resolve(strict=True).name != DRIVER) or driver.is_symlink() != bound:
        raise Refused("unexpected PCI owner")
    if any((root / "dev").glob("nvidia*")) or any((root / "sys/class/misc").glob("nvidia*")):
        raise Refused("an NVIDIA device node is present")
    if any((root / "sys/module" / name).exists() for name in ("nvidia", "nvidia_uvm", "nvidia_rs_uvm")):
        raise Refused("stock NVIDIA or UVM module is present")


def run_guest(mode, root, module, expected_sha, cmdline, load, mark, write, read_log):
    if "p100_devinit_guest=1" not in cmdline.split():
        raise Refused("dedicated GP100 VFIO guest required")
    dev = root / "sys/bus/pci/devices" / BDF
    with module.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != expected_sha:
            raise Refused("wrong nvidia_rs.ko SHA-256")
    check_device(root, dev, bound=False)
    load(module)
    attr = dev / "gp100_cold_devinit"
    if not attr.is_file():
        raise Refused("DEVINIT attribute is absent")
    for action in (("inspect", "run") if mode == "run-once" else ("inspect",)):
        check_device(root, dev, bound=True)
        marker = f"p100-devinit-{action}-{uuid.uuid4().hex}"
        mark(marker)
        error = None
        try:
            write(attr, "run-once" if action == "run" else "inspect")
        except OSError as exc:
            error = exc
        try:
            evidence(read_log(), marker, action, error)
        except (OSError, subprocess.SubprocessError) as exc:
            if action == "run":
                raise Unconfirmed(f"run issued but kernel log is unavailable: {exc}") from exc
            raise
        try:
            check_device(root, dev, bound=True)
        except (OSError, Refused) as exc:
            if action == "run":
                raise Unconfirmed(f"run completed but PCI isolation is unconfirmed: {exc}") from exc
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("inspect", "run-once"))
    parser.add_argument("--expected-sha256", type=parse_sha256, required=True)
    args = parser.parse_args()
    try:
        run_guest(
            args.mode, Path("/"), Path("/kmods/nvidia_rs.ko"), args.expected_sha256,
            Path("/proc/cmdline").read_text(),
            lambda module: subprocess.run(
                ["/bin/insmod", str(module), f"gp100_vfio_target={BDF}"],
                check=True, timeout=10,
            ),
            lambda marker: write_word(Path("/dev/kmsg"), "<5>" + marker),
            write_word,
            lambda: subprocess.check_output(["/bin/dmesg"], text=True, timeout=5),
        )
    except Unconfirmed as error:
        print(f"{RESULT} unconfirmed {error}", flush=True)
        return 2
    except (Refused, OSError, subprocess.SubprocessError) as error:
        print(f"{RESULT} refused {error}", flush=True)
        return 1
    print(f"{RESULT} {args.mode} ok", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
