#!/usr/bin/env python3
"""Disposable VFIO QEMU/KVM VM runner for testing nvidia_rs.ko on a real physical Tesla V100.

Passes a single IOMMU-isolated V100 (default 0000:b3:00.0) into a lightweight QEMU/KVM VM
running the exact host kernel (5.15.0-204-generic) + 9p mounts of /usr and the repo, loads
kernel-open/nvidia_rs.ko inside the VM, runs cuda-parity-suite (or any custom command), and
powers off the VM.

If nvidia_rs.ko oopses, deadlocks, or panics inside the VM, only the disposable VM exits (~3s);
the host kernel stays 100% untainted and never needs a reboot.
"""
from __future__ import annotations

import argparse
import gzip
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PCI_DEVICES = Path("/sys/bus/pci/devices")
OUT = ROOT / "target/vm-vfio"
FS = OUT / "root"
VMLINUZ = ROOT / "target/vm/vmlinuz"
INITRAMFS = OUT / "initramfs.cpio.gz"
LOG_OUT = ROOT / "reports/vfio-guest-serial.log"
REPORT_OUT = ROOT / "reports/vfio-guest-result.json"
GUEST_KILL_GRACE = 5
HOST_OVERHEAD = 30 + GUEST_KILL_GRACE
HOST_TIMEOUT = Path("/usr/bin/timeout")
DEFAULT_WORKLOAD = '/repo/target/hardware-hello/cuda-parity-suite /repo/target/hardware-hello/native_hello.sm70.cubin "$GPU_BDF"'

KMODS_ORDER = [
    ("netfs", "kernel/fs/netfs/netfs.ko"),
    ("fscache", "kernel/fs/fscache/fscache.ko"),
    ("9pnet", "kernel/net/9p/9pnet.ko"),
    ("9pnet_virtio", "kernel/net/9p/9pnet_virtio.ko"),
    ("9p", "kernel/fs/9p/9p.ko"),
]


def validate_device(bdf: str, no_rebind: bool) -> str | None:
    device = PCI_DEVICES / bdf
    vendor = (device / "vendor").read_text().strip()
    pci_class = int((device / "class").read_text(), 16)
    if vendor != "0x10de" or pci_class >> 16 != 3:
        raise RuntimeError(f"{bdf} is not an NVIDIA display or 3D controller")
    iommu_dir = device / "iommu_group/devices"
    if not iommu_dir.exists():
        raise RuntimeError(f"{bdf} has no IOMMU group (is intel_iommu=on active?)")
    members = sorted(p.name for p in iommu_dir.iterdir())
    if members != [bdf]:
        raise RuntimeError(f"{bdf} IOMMU group is not isolated: {members}")

    drv_link = device / "driver"
    driver = drv_link.resolve().name if drv_link.exists() else None
    if no_rebind and driver != "vfio-pci":
        raise RuntimeError(f"{bdf} is bound to {driver or 'no driver'}; --no-rebind requires vfio-pci")
    return driver


def ensure_vfio_bound(bdf: str, driver: str | None) -> None:
    if driver == "vfio-pci":
        return

    def write_sysfs(path: str, value: str) -> None:
        subprocess.run(["sudo", "-n", "tee", path], input=value + "\n", text=True,
                       stdout=subprocess.DEVNULL, check=True, timeout=20)

    if driver:
        write_sysfs(f"/sys/bus/pci/drivers/{driver}/unbind", bdf)
    write_sysfs(f"/sys/bus/pci/devices/{bdf}/driver_override", "vfio-pci")
    write_sysfs("/sys/bus/pci/drivers/vfio-pci/bind", bdf)


def workload_timeout(host_seconds: int, guest_seconds: int | None) -> int:
    maximum = host_seconds - HOST_OVERHEAD
    if maximum <= 0:
        raise ValueError(f"--timeout must exceed {HOST_OVERHEAD} seconds for boot, kill grace, and teardown")
    if guest_seconds is None:
        return maximum
    if not 0 < guest_seconds <= maximum:
        raise ValueError(f"--guest-timeout must be between 1 and {maximum} seconds")
    return guest_seconds


def workload_script(guest_cmd: str, guest_timeout: int) -> str:
    return f'''set -- /bin/sh -c {shlex.quote(guest_cmd)}
if [ -x /usr/bin/timeout ] && /usr/bin/timeout -k 1 1 /bin/busybox true 2>/dev/null; then
    /usr/bin/timeout -k {GUEST_KILL_GRACE} {guest_timeout} "$@"
else
    /bin/busybox timeout -s KILL {guest_timeout} "$@"
fi'''


def stage_busybox(fs: Path, binary: Path) -> None:
    shutil.copy2(binary, fs / "bin/busybox")
    dependencies = subprocess.run(["ldd", str(binary)], capture_output=True, text=True, timeout=10,
                                  env={**os.environ, "LC_ALL": "C"})
    output = dependencies.stdout + dependencies.stderr
    if output.strip() in ("statically linked", "not a dynamic executable"):
        return
    if dependencies.returncode or "=> not found" in output:
        raise RuntimeError(f"cannot stage BusyBox dependencies: {output.strip()}")
    for line in output.splitlines():
        resolved = line.split("=>", 1)[-1].strip().split(" (", 1)[0]
        library = Path(resolved)
        if library.is_absolute():
            destination = (fs / library.relative_to("/")).resolve()
            if not destination.is_relative_to(fs.resolve()):
                raise RuntimeError(f"BusyBox dependency escapes the initramfs: {library}")
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(library, destination)


def build_initramfs(guest_cmd: str, extra_modparams: str, driver: str, out_dir: Path,
                    initramfs_path: Path, guest_timeout: int) -> None:
    fs = out_dir / "root"
    if fs.exists():
        shutil.rmtree(fs)
    for d in ("bin", "dev", "etc", "proc", "sys", "tmp", "usr", "repo", "run", "kmods"):
        (fs / d).mkdir(parents=True, exist_ok=True)
    for link_name, target in (("lib", "usr/lib"), ("lib64", "usr/lib64"), ("sbin", "usr/sbin")):
        (fs / link_name).symlink_to(target)

    stage_busybox(fs, Path("/usr/bin/busybox"))
    shutil.copy2("/etc/ld.so.cache", fs / "etc/ld.so.cache")

    kver = os.uname().release
    kbase = Path(f"/lib/modules/{kver}")
    for _, rel in KMODS_ORDER:
        src = kbase / rel
        if not src.exists():
            raise FileNotFoundError(f"Missing host kernel module: {src}")
        shutil.copy2(src, fs / "kmods" / src.name)

    if not VMLINUZ.exists():
        VMLINUZ.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=VMLINUZ.parent) as staging:
            image_path = Path(staging) / "vmlinuz"
            with image_path.open("wb") as image:
                subprocess.run(["sudo", "-n", "cat", f"/boot/vmlinuz-{kver}"], stdout=image,
                               check=True, timeout=60)
            image_path.replace(VMLINUZ)

    if driver == "stock":
        load_block = f"""
STOCK_DIR="/usr/lib/modules/{kver}/updates/dkms"
[ -f "$STOCK_DIR/nvidia.ko" ] || STOCK_DIR="/repo/target/stock-580-kmods"
insmod /usr/lib/modules/{kver}/kernel/drivers/gpu/drm/drm.ko && \\
insmod "$STOCK_DIR/nvidia.ko" {extra_modparams} && \\
insmod "$STOCK_DIR/nvidia-uvm.ko" && \\
echo "NV_RS_VFIO_INSMOD_OK $GPU_BDFS stock" || {{ echo "NV_RS_VFIO_INSMOD_FAIL $GPU_BDFS stock"; dmesg | tail -n 40; poweroff -f; }}
mknod -m 666 /dev/nvidiactl c 195 255 2>/dev/null || true
i=0
while [ "$i" -lt "$GPU_COUNT" ]; do
    mknod -m 666 "/dev/nvidia$i" c 195 "$i" 2>/dev/null || true
    i=$((i + 1))
done
UVM_MAJ=$(awk '$2=="nvidia-uvm"{{print $1}}' /proc/devices)
[ -n "$UVM_MAJ" ] && mknod -m 666 /dev/nvidia-uvm c "$UVM_MAJ" 0 2>/dev/null || true
"""
        unload_block = """
rmmod nvidia_uvm 2>/dev/null || true
if rmmod nvidia; then echo "NV_RS_VFIO_RMMOD_OK"; else echo "NV_RS_VFIO_RMMOD_FAIL"; fi
"""
    else:
        load_block = f"""
if insmod /repo/kernel-open/nvidia_rs.ko pci_target="$GPU_BDFS" runtime_engines=1 {extra_modparams}; then
    echo "NV_RS_VFIO_INSMOD_OK $GPU_BDFS"
else
    echo "NV_RS_VFIO_INSMOD_FAIL $GPU_BDFS"
    dmesg | tail -n 40
    poweroff -f
fi

# Expose standalone /dev/nvidia* character device nodes + /proc/driver/nvidia/params + /sys/module/nvidia*/initstate
touch /dev/nvidiactl /dev/nvidia-uvm
mount --bind /dev/nvidia-rs-rmapi-ctl /dev/nvidiactl
mount --bind /dev/nvidia-rs-uvm /dev/nvidia-uvm
ln -sf ../nvidiactl /dev/char/195:255
i=0
while [ "$i" -lt "$GPU_COUNT" ]; do
    if [ -e "/dev/nvidia-rs-rmapi-gpu$i" ]; then
        touch "/dev/nvidia$i"
        mount --bind "/dev/nvidia-rs-rmapi-gpu$i" "/dev/nvidia$i"
        ln -sf "../nvidia$i" "/dev/char/195:$i"
    fi
    i=$((i + 1))
done

mkdir -p /tmp/proc_driver/nvidia/gpus
for bdf in $GPU_BDF_LIST; do
    mkdir -p "/tmp/proc_driver/nvidia/gpus/$bdf"
done
printf 'ModifyDeviceFiles: 0\\nDeviceFileUID: 0\\nDeviceFileGID: 0\\nDeviceFileMode: 438\\n' > /tmp/proc_driver/nvidia/params
mount --bind /tmp/proc_driver /proc/driver

mkdir -p /tmp/sys_module/nvidia /tmp/sys_module/nvidia_uvm
echo live > /tmp/sys_module/nvidia/initstate
echo live > /tmp/sys_module/nvidia_uvm/initstate
mount --bind /tmp/sys_module /sys/module
"""
        unload_block = """
for bdf in $GPU_BDF_LIST; do
    echo "$bdf" > /sys/bus/pci/drivers/nvidia_rs/unbind 2>/dev/null || true
done
if rmmod nvidia_rs; then
    echo "NV_RS_VFIO_RMMOD_OK"
else
    echo "NV_RS_VFIO_RMMOD_FAIL"
fi
"""

    init_script = f"""#!/bin/busybox sh
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
mkdir -p /dev/pts /dev/shm /dev/char /tmp
mount -t devpts devpts /dev/pts
mount -t tmpfs -o mode=1777 tmpfs /dev/shm
mount -t tmpfs tmpfs /tmp

echo "NV_RS_VFIO_BOOT_OK"
insmod /kmods/netfs.ko
insmod /kmods/fscache.ko
insmod /kmods/9pnet.ko
insmod /kmods/9pnet_virtio.ko
insmod /kmods/9p.ko

mount -t 9p -o trans=virtio,version=9p2000.L,ro,msize=1048576 hostusr /usr || poweroff -f
mount -t 9p -o trans=virtio,version=9p2000.L,ro,msize=1048576 repo /repo || poweroff -f
export PATH="/bin:/usr/bin:/usr/sbin"
export LD_LIBRARY_PATH="/usr/lib/x86_64-linux-gnu:/usr/local/cuda/lib64"

echo "NV_RS_VFIO_PCI_DEVICES:"
ls -la /sys/bus/pci/devices/
GPU_BDF=""
GPU_BDFS=""
GPU_BDF_LIST=""
GPU_COUNT=0
for p in /sys/bus/pci/devices/*; do
    v=$(cat "$p/vendor" 2>/dev/null || true)
    d=$(cat "$p/device" 2>/dev/null || true)
    if [ "$v" = "0x10de" ]; then
        bdf=$(basename "$p")
        if [ -z "$GPU_BDF" ]; then
            GPU_BDF="$bdf"
            GPU_BDFS="$bdf"
        else
            GPU_BDFS="$GPU_BDFS,$bdf"
        fi
        GPU_BDF_LIST="$GPU_BDF_LIST $bdf"
        GPU_COUNT=$((GPU_COUNT + 1))
        echo "NV_RS_VFIO_FOUND_GPU $bdf vendor=$v device=$d index=$((GPU_COUNT - 1))"
    fi
done

if [ "$GPU_COUNT" -eq 0 ]; then
    echo "NV_RS_VFIO_ERROR no_nvidia_gpu_found"
    poweroff -f
fi
{load_block}
echo "NV_RS_VFIO_RUN_START"
export GPU_BDF GPU_BDFS GPU_BDF_LIST GPU_COUNT
{workload_script(guest_cmd, guest_timeout)}
RC=$?
printf '\\nNV_RS_VFIO_RUN_END rc=%s\\n' "$RC"
{unload_block}
dmesg | grep -E 'nvidia_rs|NVRM|4752001a|BUG|Oops' | tail -n 80
sync
poweroff -f
"""
    init_path = fs / "init"
    init_path.write_text(init_script)
    init_path.chmod(0o755)
    with tempfile.TemporaryDirectory(dir=out_dir) as staging:
        archive_path = Path(staging) / "initramfs.gz"
        with tempfile.TemporaryFile() as files, tempfile.TemporaryFile() as archive:
            subprocess.run(["find", ".", "-print0"], cwd=fs, stdout=files, check=True, timeout=60)
            files.seek(0)
            subprocess.run(["cpio", "--null", "-o", "-H", "newc"], cwd=fs, stdin=files,
                           stdout=archive, check=True, timeout=60)
            archive.seek(0)
            with archive_path.open("wb") as output:
                with gzip.GzipFile(filename="", mode="wb", fileobj=output, mtime=0,
                                   compresslevel=1) as compressed:
                    shutil.copyfileobj(archive, compressed)
        archive_path.replace(initramfs_path)


def guest_result(output: str) -> tuple[int | None, bool, dict | None]:
    lines = [line.strip() for line in output.splitlines()]
    starts = [index for index, line in enumerate(lines) if line == "NV_RS_VFIO_RUN_START"]
    ends = [index for index, line in enumerate(lines) if line.startswith("NV_RS_VFIO_RUN_END")]
    if len(starts) != 1 or len(ends) != 1 or starts[0] >= ends[0]:
        return None, False, None
    start, end = starts[0], ends[0]
    status = re.fullmatch(r"NV_RS_VFIO_RUN_END rc=([0-9]{1,3})", lines[end])
    unloads = [(index, line) for index, line in enumerate(lines)
               if line in ("NV_RS_VFIO_RMMOD_OK", "NV_RS_VFIO_RMMOD_FAIL")]
    rmmod_ok = len(unloads) == 1 and unloads[0][0] > end and unloads[0][1] == "NV_RS_VFIO_RMMOD_OK"
    suite = None
    for line in lines[start + 1:end]:
        if not line.startswith("{") or '"passed"' not in line:
            continue
        try:
            result = json.loads(line)
        except json.JSONDecodeError:
            return None, rmmod_ok, None
        # Custom workloads can report several subtests. Preserve the first
        # unsuccessful report so that a later success cannot hide it.
        if isinstance(result, dict) and "passed" in result and (suite is None or suite["passed"] is True):
            suite = result
    return int(status[1]) if status else None, rmmod_ok, suite


def main() -> int:
    ap = argparse.ArgumentParser(description="Run nvidia_rs.ko or stock nvidia.ko on one or more VFIO-passed V100s inside a disposable QEMU/KVM VM")
    ap.add_argument(
        "--bdf",
        action="append",
        default=None,
        help="Host PCI BDF to pass through (may be repeated; default: 0000:b3:00.0)",
    )
    ap.add_argument("--driver", choices=("rust", "stock"), default="rust", help="Driver to load inside the VM")
    ap.add_argument("--timeout", type=int, default=90 + HOST_OVERHEAD, help="QEMU wall-clock timeout in seconds")
    ap.add_argument("--guest-timeout", type=int, help="Guest workload deadline, defaulting to --timeout minus 35 seconds")
    ap.add_argument("--no-rebind", action="store_true", help="Require GPUs already bound to vfio-pci")
    ap.add_argument("--modparams", default="", help="Extra kernel module parameters")
    ap.add_argument(
        "--cmd",
        default=DEFAULT_WORKLOAD,
        help="Command to execute inside the guest VM with /repo read-only and /tmp writable ($GPU_BDF is the first GPU BDF, $GPU_BDFS is comma-separated)",
    )
    args = ap.parse_args()
    bdfs = [bdf.lower() for bdf in args.bdf] if args.bdf else ["0000:b3:00.0"]
    if any(not re.fullmatch(r"[0-9a-f]{4}:[0-9a-f]{2}:[01][0-9a-f]\.[0-7]", bdf) for bdf in bdfs):
        ap.error("--bdf requires a full PCI address of the form dddd:bb:dd.f")
    if len(set(bdfs)) != len(bdfs):
        ap.error("each PCI address may only be selected once")
    try:
        guest_seconds = workload_timeout(args.timeout, args.guest_timeout)
    except ValueError as err:
        ap.error(str(err))

    taint = int(Path("/proc/sys/kernel/tainted").read_text().strip())
    if taint & 128:
        print(f"ABORT: host kernel has oops taint bit set ({taint})")
        return 1
    tasks = subprocess.check_output(["ps", "-eo", "stat=,comm="], text=True, timeout=5)
    if any(re.match(r"\s*D\S*\s+\S*(?:nv_open_q|nvidia)", line) for line in tasks.splitlines()):
        print("ABORT: an NVIDIA task is in uninterruptible sleep")
        return 1

    try:
        drivers = [validate_device(bdf, args.no_rebind) for bdf in bdfs]
    except (OSError, ValueError, RuntimeError) as err:
        print(f"ABORT: cannot pass through selected GPUs: {err}", file=sys.stderr)
        return 1
    if not Path("/dev/kvm").exists() or not shutil.which("qemu-system-x86_64"):
        print("ABORT: KVM and qemu-system-x86_64 are required", file=sys.stderr)
        return 1
    try:
        subprocess.run([HOST_TIMEOUT, "-k", "1", "1", "/bin/true"], check=True,
                       capture_output=True, timeout=5)
    except (OSError, subprocess.SubprocessError):
        print(f"ABORT: host timeout with -k support is required at {HOST_TIMEOUT}", file=sys.stderr)
        return 1

    tag = "-".join(b.replace(":", "_").replace(".", "_") for b in bdfs) + f"-{args.driver}"
    out_dir = OUT / tag
    out_dir.mkdir(parents=True, exist_ok=True)
    initramfs_path = out_dir / "initramfs.cpio.gz"
    log_out = ROOT / f"reports/vfio-guest-{tag}.log"
    report_out = ROOT / f"reports/vfio-guest-{tag}.json"

    try:
        build_initramfs(args.cmd, args.modparams, args.driver, out_dir, initramfs_path, guest_seconds)
    except (OSError, RuntimeError, subprocess.SubprocessError) as err:
        print(f"ABORT: cannot prepare guest: {err}", file=sys.stderr)
        return 1
    try:
        current_drivers = [validate_device(bdf, args.no_rebind) for bdf in bdfs]
    except (OSError, ValueError, RuntimeError) as err:
        print(f"ABORT: selected GPU changed during guest preparation: {err}", file=sys.stderr)
        return 1
    if current_drivers != drivers:
        print("ABORT: selected GPU bindings changed during guest preparation", file=sys.stderr)
        return 1
    if not args.no_rebind:
        for bdf, driver in zip(bdfs, drivers):
            ensure_vfio_bound(bdf, driver)

    hole64_gb = max(64, 64 * len(bdfs))
    ram_mb = max(4096, 2048 * len(bdfs))
    qemu_cmd = [
        "sudo", "-n", "--", str(HOST_TIMEOUT), "-k", str(GUEST_KILL_GRACE), str(args.timeout),
        "qemu-system-x86_64",
        "-machine", "q35,accel=kvm",
        "-cpu", "host,host-phys-bits=on",
        "-m", str(ram_mb),
        "-smp", "4",
        "-nodefaults",
        "-display", "none",
        "-serial", "stdio",
        "-monitor", "none",
        "-no-reboot",
        "-nic", "none",
        "-global", f"q35-pcihost.pci-hole64-size={hole64_gb}G",
    ]
    if len(bdfs) >= 2:
        # Place all multi-GPU VFIO devices behind a common virtual PCIe switch so
        # direct PCIe BAR1 P2P is supported across every GPU pair in stock & Rust drivers.
        qemu_cmd += [
            "-device", "pcie-root-port,id=rp0,slot=1,chassis=1",
            "-device", "x3130-upstream,id=sw_up,bus=rp0",
        ]
        for idx, bdf in enumerate(bdfs):
            slot = idx + 1
            qemu_cmd += [
                "-device", f"xio3130-downstream,id=sw_dn{idx},bus=sw_up,slot={slot},chassis={slot + 1}",
                "-device", f"vfio-pci,host={bdf},bus=sw_dn{idx}",
            ]
    else:
        for idx, bdf in enumerate(bdfs):
            slot = idx + 1
            qemu_cmd += [
                "-device", f"pcie-root-port,id=rp{idx},slot={slot},chassis={slot}",
                "-device", f"vfio-pci,host={bdf},bus=rp{idx}",
            ]
    qemu_cmd += [
        "-virtfs", f"local,path={ROOT},mount_tag=repo,security_model=none,readonly=on",
        "-virtfs", "local,path=/usr,mount_tag=hostusr,security_model=none,readonly=on",
        "-kernel", str(VMLINUZ),
        "-initrd", str(initramfs_path),
        "-append", "console=ttyS0 rdinit=/init panic=-1 nokaslr pci=realloc",
    ]

    t0 = time.monotonic()
    timed_out = False
    launch_error = None
    try:
        # Run the deadline at the same privilege level as QEMU so a timed
        # out unprivileged caller doesn't leave a root-owned VM running.
        proc = subprocess.run(qemu_cmd, capture_output=True, encoding="utf-8", errors="replace",
                              timeout=args.timeout + GUEST_KILL_GRACE + 10)
        serial, diagnostics = proc.stdout, proc.stderr
        rc = proc.returncode
        timed_out = rc in (124, 137)
    except subprocess.TimeoutExpired as e:
        timed_out = True
        serial = (e.stdout or b"").decode(errors="replace")
        diagnostics = (e.stderr or b"").decode(errors="replace")
        rc = None
    except OSError as e:
        launch_error = str(e)
        serial, diagnostics = "", launch_error
        rc = None
    elapsed_ms = round((time.monotonic() - t0) * 1000.0, 1)

    log_out.write_text(serial + ("\n[QEMU stderr]\n" + diagnostics if diagnostics else ""))
    run_rc, rmmod_ok, suite_json = guest_result(serial)
    clean_unload = ("4752001a 00000000" in serial) if args.driver == "rust" else True
    suite_ok = suite_json.get("passed") is True if suite_json is not None else args.cmd != DEFAULT_WORKLOAD
    passed = (not timed_out) and (rc == 0) and (run_rc == 0) and rmmod_ok and clean_unload and (
        suite_ok
    )
    report = {
        "passed": passed,
        "bdf": bdfs[0] if len(bdfs) == 1 else ",".join(bdfs),
        "bdfs": bdfs,
        "driver": args.driver,
        "elapsed_ms": elapsed_ms,
        "host_timeout_seconds": args.timeout,
        "guest_timeout_seconds": guest_seconds,
        "timed_out": timed_out,
        "qemu_launch_error": launch_error,
        "qemu_rc": rc,
        "guest_run_rc": run_rc,
        "rmmod_ok": rmmod_ok,
        "clean_unload": clean_unload,
        "suite_result": suite_json,
        "log": str(log_out),
    }
    report_out.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
