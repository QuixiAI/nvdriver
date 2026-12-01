#!/bin/bash
# Safe headless live bringup & test runner for GA102 (RTX 3080 Ti, 0000:01:00.0).
#
# Run from a virtual TTY (Ctrl+Alt+F3) or SSH session!
# Because 0000:01:00.0 is the sole GPU on single-GPU desktops, pass --stop-display
# to cleanly stop GDM and unload the stock nvidia stack first.
#
# Usage:
#   sudo ./tools/test_ga102_live.sh [--bdf 0000:01:00.0] [--stop-display] [--restore]
#
# Logs are written and fsync'd to reports/ga102-live-<timestamp>/ after every phase.
set -uo pipefail

REPO_ROOT="$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"
BDF="0000:01:00.0"
STOP_DISPLAY=0
RESTORE=0

while [ $# -gt 0 ]; do
    case "$1" in
        --bdf) BDF="$2"; shift 2 ;;
        --stop-display) STOP_DISPLAY=1; shift ;;
        --restore) RESTORE=1; shift ;;
        -h|--help)
            sed -n '2,12p' "$0"
            exit 0
            ;;
        *) echo "Unknown argument: $1" >&2; exit 2 ;;
    esac
done

if [ "$(id -u)" -ne 0 ]; then
    echo "ERROR: must run as root (sudo)." >&2
    exit 1
fi

# Reject an already-loaded nvidia_rs BEFORE any destructive action or trap setup
# so a refused run never disrupts an existing driver session.
if [ -d /sys/module/nvidia_rs ]; then
    echo "ERROR: nvidia_rs is already loaded; refusing to disturb active session." >&2
    exit 1
fi

KO="$REPO_ROOT/kernel-open/nvidia_rs.ko"
GSP_FW="/lib/firmware/nvidia/580.178.04/gsp_ga10x.bin"
BOOT_FW="/lib/firmware/nvidia-rs/580.178.04/ga102_boot.fw"

for f in "$KO" "$GSP_FW" "$BOOT_FW"; do
    if [ ! -f "$f" ]; then
        echo "ERROR: missing required file: $f" >&2
        exit 1
    fi
done

if mokutil --sb-state 2>/dev/null | grep -qi enabled; then
    if ! modinfo -F sig_key "$KO" 2>/dev/null | grep -q '[0-9A-F]'; then
        echo "ERROR: Secure Boot is enabled and $KO is unsigned." >&2
        echo "Sign it with:" >&2
        echo "  /usr/src/linux-headers-\$(uname -r)/scripts/sign-file sha256 /var/lib/shim-signed/mok/MOK.priv /var/lib/shim-signed/mok/MOK.der $KO" >&2
        exit 1
    fi
fi

TS="$(date +%Y%m%d-%H%M%S)"
LOGDIR="$REPO_ROOT/reports/ga102-live-$TS"
mkdir -p "$LOGDIR"
echo "Logging to: $LOGDIR"

dump_dmesg() {
    local outfile="$1"
    dmesg -T | tail -n 250 > "$outfile" 2>&1 || true
    sync
}

STALE_DEV_DIR="/run/nv-rs-stale-devs"
ACQUIRED_MODULE=0
ACQUIRED_BIND=0
MOVED_STALE_DEVS=0
STOPPED_DISPLAY=0

cleanup() {
    if [ "$ACQUIRED_BIND" -eq 1 ] || [ "$ACQUIRED_MODULE" -eq 1 ] || [ "$MOVED_STALE_DEVS" -eq 1 ]; then
        echo "=== Phase 4: Clean teardown & unload ===" | tee -a "$LOGDIR/run.log"
    fi
    if [ "$ACQUIRED_BIND" -eq 1 ]; then
        "$REPO_ROOT/tools/bind_dev_nodes.sh" --unbind >> "$LOGDIR/run.log" 2>&1 || true
    fi
    if [ "$ACQUIRED_MODULE" -eq 1 ]; then
        if [ -e "/sys/bus/pci/drivers/nvidia_rs/$BDF" ]; then
            echo "$BDF" > /sys/bus/pci/drivers/nvidia_rs/unbind 2>>"$LOGDIR/run.log" || true
            sleep 1
        fi
        if [ -d /sys/module/nvidia_rs ]; then
            rmmod nvidia_rs >> "$LOGDIR/run.log" 2>&1 || echo "WARN: rmmod nvidia_rs returned $?" | tee -a "$LOGDIR/run.log"
        fi
    fi
    if [ "$MOVED_STALE_DEVS" -eq 1 ]; then
        for devname in nvidia-modeset nvidia-uvm-tools; do
            if [ -e "$STALE_DEV_DIR/$devname" ] && [ ! -e "/dev/$devname" ]; then
                mv "$STALE_DEV_DIR/$devname" "/dev/$devname" 2>/dev/null || true
            fi
        done
        rmdir "$STALE_DEV_DIR" 2>/dev/null || true
    fi
    if [ "$ACQUIRED_MODULE" -eq 1 ]; then
        dump_dmesg "$LOGDIR/04_teardown_dmesg.log"
        grep -E 'nvidia_rs|nv_rs|gsp' "$LOGDIR/04_teardown_dmesg.log" | tail -n 60 | tee -a "$LOGDIR/run.log" || true
    fi
    if [ "$RESTORE" -eq 1 ] && [ "$STOPPED_DISPLAY" -eq 1 ]; then
        echo "=== Restoring stock nvidia + display manager ===" | tee -a "$LOGDIR/run.log"
        modprobe -a nvidia nvidia_uvm nvidia_modeset nvidia_drm >> "$LOGDIR/run.log" 2>&1 || true
        for v in /sys/class/vtconsole/vtcon*; do
            [ -f "$v/name" ] || continue
            if grep -qi "frame buffer" "$v/name" 2>/dev/null; then
                echo 1 > "$v/bind" 2>/dev/null || true
            fi
        done
        systemctl start gdm 2>/dev/null || systemctl start gdm3 2>/dev/null || true
    fi
    sync
    echo "Done. All logs saved in $LOGDIR"
}
trap cleanup EXIT

{
    echo "=== Host & PCI pre-check ==="
    uname -a
    lspci -nn -s "$BDF"
    sha256sum "$KO" "$BOOT_FW"
} | tee "$LOGDIR/00_precheck.log"
sync

if [ "$STOP_DISPLAY" -eq 1 ]; then
    echo "=== Stopping display manager & unloading stock nvidia ===" | tee -a "$LOGDIR/run.log"
    STOPPED_DISPLAY=1
    systemctl stop gdm 2>/dev/null || systemctl stop gdm3 2>/dev/null || true
    systemctl stop nvidia-persistenced 2>/dev/null || true
    sleep 2
    for v in /sys/class/vtconsole/vtcon*; do
        [ -f "$v/name" ] || continue
        if grep -qi "frame buffer" "$v/name" 2>/dev/null; then
            echo 0 > "$v/bind" 2>/dev/null || true
        fi
    done
    fuser -k /dev/nvidia* /dev/dri/card* 2>/dev/null || true
    sleep 1
    for attempt in 1 2 3; do
        for m in nvidia_drm nvidia_modeset nvidia_uvm nvidia; do
            if [ -d "/sys/module/$m" ]; then
                rmmod "$m" 2>&1 | tee -a "$LOGDIR/run.log" || true
            fi
        done
        [ ! -d /sys/module/nvidia ] && break
        sleep 1
    done
fi

if [ -d /sys/module/nvidia ]; then
    echo "ERROR: stock nvidia.ko is still loaded! Stop your display manager first or pass --stop-display." | tee -a "$LOGDIR/run.log"
    exit 1
fi

echo "=== Phase 1: Loading nvidia_rs.ko on $BDF (gsp_abi=580 runtime_engines=1) ===" | tee -a "$LOGDIR/run.log"
mkdir -p "$STALE_DEV_DIR"
for devname in nvidia-modeset nvidia-uvm-tools; do
    if [ -c "/dev/$devname" ] && ! mountpoint -q "/dev/$devname" 2>/dev/null; then
        mv "/dev/$devname" "$STALE_DEV_DIR/$devname" 2>/dev/null && MOVED_STALE_DEVS=1 || true
    fi
done
if ! insmod "$KO" "pci_target=$BDF" gsp_abi=580 runtime_engines=1 driver_version=580.178.04 2>&1 | tee -a "$LOGDIR/run.log"; then
    echo "ERROR: insmod $KO failed." | tee -a "$LOGDIR/run.log"
    exit 1
fi
ACQUIRED_MODULE=1
ls -la /dev/nvidia-rs* 2>&1 | tee -a "$LOGDIR/run.log"
if ! "$REPO_ROOT/tools/bind_dev_nodes.sh" --bind 2>&1 | tee -a "$LOGDIR/run.log"; then
    echo "ERROR: bind_dev_nodes.sh --bind failed." | tee -a "$LOGDIR/run.log"
    exit 1
fi
ACQUIRED_BIND=1
ls -la /dev/nvidia* 2>&1 | tee -a "$LOGDIR/run.log"
sync

echo "=== Phase 1b: Triggering first-open GA102 GSP-RM boot on /dev/nvidia0 ===" | tee -a "$LOGDIR/run.log"
timeout 60 python3 -c '
import os, sys
try:
    fd = os.open("/dev/nvidia0", os.O_RDWR)
    print("FIRST_OPEN_OK fd=", fd)
    os.close(fd)
except OSError as e:
    print("FIRST_OPEN_ERR:", e, file=sys.stderr)
    sys.exit(1)
' 2>&1 | tee -a "$LOGDIR/01_first_open.log"
OPEN_RC="${PIPESTATUS[0]}"
dump_dmesg "$LOGDIR/01_boot_dmesg.log"
grep -E 'nvidia_rs|nv_rs|gsp' "$LOGDIR/01_boot_dmesg.log" | tail -n 80 | tee -a "$LOGDIR/run.log" || true

if [ "$OPEN_RC" -ne 0 ]; then
    echo "First-open boot failed (rc=$OPEN_RC). Check $LOGDIR/01_boot_dmesg.log." | tee -a "$LOGDIR/run.log"
    exit "$OPEN_RC"
fi

FAIL=0

echo "=== Phase 2: Running nvidia-smi ===" | tee -a "$LOGDIR/run.log"
timeout 30 nvidia-smi 2>&1 | tee "$LOGDIR/02_nvidia_smi.log"
SMI_RC="${PIPESTATUS[0]}"
if [ "$SMI_RC" -ne 0 ]; then
    echo "FAIL: nvidia-smi exited with $SMI_RC" | tee -a "$LOGDIR/run.log"
    FAIL=1
fi
timeout 30 nvidia-smi -q > "$LOGDIR/02_nvidia_smi_q.log" 2>&1
SMI_Q_RC=$?
if [ "$SMI_Q_RC" -ne 0 ]; then
    echo "FAIL: nvidia-smi -q exited with $SMI_Q_RC" | tee -a "$LOGDIR/run.log"
    FAIL=1
fi
dump_dmesg "$LOGDIR/02_dmesg.log"

echo "=== Phase 3a: Running supported CUDA Driver API init/device probe ===" | tee -a "$LOGDIR/run.log"
timeout 30 python3 - <<'PYEOF' 2>&1 | tee "$LOGDIR/03_cuda_probe.log"
import ctypes
lib = ctypes.CDLL("libcuda.so.1")
def chk(name, rc):
    print(f"{name}: rc={rc}")
    if rc != 0:
        raise SystemExit(rc)

chk("cuInit", lib.cuInit(0))
cnt = ctypes.c_int(0)
chk("cuDeviceGetCount", lib.cuDeviceGetCount(ctypes.byref(cnt)))
print("device_count =", cnt.value)
dev = ctypes.c_int(0)
chk("cuDeviceGet", lib.cuDeviceGet(ctypes.byref(dev), 0))
name = ctypes.create_string_buffer(128)
chk("cuDeviceGetName", lib.cuDeviceGetName(name, 128, dev))
print("device_name =", name.value.decode(errors="replace"))
total = ctypes.c_size_t(0)
chk("cuDeviceTotalMem_v2", lib.cuDeviceTotalMem_v2(ctypes.byref(total), dev))
print("total_mem_mib =", total.value // (1024 * 1024))
PYEOF
CUDA_INIT_RC="${PIPESTATUS[0]}"
if [ "$CUDA_INIT_RC" -ne 0 ]; then
    echo "FAIL: CUDA init/device probe exited with $CUDA_INIT_RC" | tee -a "$LOGDIR/run.log"
    FAIL=1
fi

echo "=== Phase 3b: Running CUDA context/memory probe (informational until compute wiring lands) ===" | tee -a "$LOGDIR/run.log"
timeout 30 python3 - <<'PYEOF' 2>&1 | tee "$LOGDIR/03b_cuda_ctx_probe.log" || true
import ctypes
lib = ctypes.CDLL("libcuda.so.1")
def chk(name, rc):
    print(f"{name}: rc={rc}")
    if rc != 0:
        raise SystemExit(rc)

chk("cuInit", lib.cuInit(0))
dev = ctypes.c_int(0)
chk("cuDeviceGet", lib.cuDeviceGet(ctypes.byref(dev), 0))
ctx = ctypes.c_void_p()
chk("cuCtxCreate_v2", lib.cuCtxCreate_v2(ctypes.byref(ctx), 0, dev))
dptr = ctypes.c_uint64(0)
chk("cuMemAlloc_v2", lib.cuMemAlloc_v2(ctypes.byref(dptr), 4096))
src = (ctypes.c_uint32 * 16)(*range(100, 116))
dst = (ctypes.c_uint32 * 16)()
chk("cuMemcpyHtoD_v2", lib.cuMemcpyHtoD_v2(dptr, src, ctypes.sizeof(src)))
chk("cuMemcpyDtoH_v2", lib.cuMemcpyDtoH_v2(dst, dptr, ctypes.sizeof(dst)))
assert list(dst) == list(src), f"mismatch: {list(dst)} != {list(src)}"
print("CUDA H2D/D2H roundtrip OK:", list(dst[:4]))
chk("cuMemFree_v2", lib.cuMemFree_v2(dptr))
chk("cuCtxDestroy_v2", lib.cuCtxDestroy_v2(ctx))
PYEOF
dump_dmesg "$LOGDIR/03_dmesg.log"

exit "$FAIL"
