#!/bin/bash
# rs-up.service payload: bring the GPU up on nvidia_rs the proven cold way.
# Order matters (falcon boot only works on a pristine cold GR, see memory
# "GOAL ACHIEVED: P100 CUDA works on nvidia_rs"). Safe on warm boots too:
# it reports failure instead of half-swapping.
set -uo pipefail
LOG=/home/quack/dev/rs-up.log
{
echo "=== rs-up $(date) ==="
if lsmod | grep -q "^nvidia_rs"; then
  DR0=$(basename "$(readlink /sys/bus/pci/devices/0000:17:00.0/driver 2>/dev/null)")
  if [ "$DR0" = nvidia_rs ]; then echo "rs-up: already loaded and bound"; exit 0; fi
  echo "rs-up: nvidia_rs loaded but device driven by $DR0 - redoing the swap"
  systemctl stop nvidia-persistenced 2>/dev/null || true
  fuser -k /dev/nvidia* 2>/dev/null || true; sleep 1
  echo 0000:17:00.0 | tee /sys/bus/pci/drivers/nvidia/unbind 2>/dev/null || true
fi
systemctl stop nvidia-persistenced 2>/dev/null || true
pkill -x nvidia-persistenced 2>/dev/null || true
fuser -k /dev/nvidia* 2>/dev/null || true; sleep 1
echo on | tee /sys/bus/pci/devices/0000:17:00.0/power/control >/dev/null
if [ -e /sys/bus/pci/drivers/nvidia/0000:17:00.0 ]; then
  echo 0000:17:00.0 | tee /sys/bus/pci/drivers/nvidia/unbind >/dev/null
fi
for m in nvidia_drm nvidia_modeset nvidia_uvm nvidia; do rmmod $m 2>/dev/null || true; done
# HOLD THE LINE: something auto-loads stock nvidia.ko during the rmmod->insmod
# gap (udev/modprobe, 2026-12-03: stock grabbed the device in 1 s and the
# whole session ran on stock while we believed it was RS). Loop until clear.
for i in 1 2 3 4 5 6; do
  lsmod | grep -q '^nvidia ' || break
  rmmod nvidia_drm nvidia_modeset nvidia_uvm nvidia 2>/dev/null || true
  sleep 0.5
done
sleep 1
BOOT0=$(timeout 10 python3 -c "
import mmap,os,struct
fd=os.open('/sys/bus/pci/devices/0000:17:00.0/resource0',os.O_RDWR|os.O_SYNC)
m=mmap.mmap(fd,16<<20,mmap.MAP_SHARED,mmap.PROT_READ)
m.seek(0); print('%08x' % struct.unpack('<I',m.read(4))[0])
")
echo "BOOT0=$BOOT0"
fallback_to_stock() {
  echo "rs-up: falling back to stock driver"
  modprobe nvidia 2>/dev/null || true
  echo "rs-up: STOCK-FALLBACK done"
}
[ "$BOOT0" = "130000a1" ] || { echo "rs-up: GPU not readable"; fallback_to_stock; exit 0; }
timeout 60 python3 /home/quack/dev/grboot3c-user.py 2>&1 | tail -2
MB0=$(timeout 10 python3 -c "
import mmap,os,struct
fd=os.open('/sys/bus/pci/devices/0000:17:00.0/resource0',os.O_RDWR|os.O_SYNC)
m=mmap.mmap(fd,16<<20,mmap.MAP_SHARED,mmap.PROT_READ)
m.seek(0x409800); print(struct.unpack('<I',m.read(4))[0])
")
echo "MB0=$MB0"
if [ $((MB0 & 1)) -ne 1 ]; then
  echo "rs-up: FECS not alive (MB0=$MB0) - GR was not pristine (warm boot?)"
  fallback_to_stock
  exit 0
fi
insmod /home/quack/nvdriver-build/nvdriver/kernel-open/nvidia_rs.ko pci_target="*" runtime_engines=1
cd /home/quack/nvdriver-build/nvdriver || exit 1
for n in nvidia0 nvidiactl nvidia-uvm nvidia-uvm-tools nvidia-modeset; do umount -f /dev/$n 2>/dev/null || true; rm -f /dev/$n 2>/dev/null || true; done
bash tools/bind_dev_nodes.sh --bind >/dev/null 2>&1
# VERIFIED BIND: the device itself must be driven by nvidia_rs - not the
# module merely being loaded.
for i in 1 2 3; do
  DR=$(basename "$(readlink /sys/bus/pci/devices/0000:17:00.0/driver 2>/dev/null)")
  [ "$DR" = nvidia_rs ] && break
  rmmod nvidia_drm nvidia_modeset nvidia_uvm nvidia 2>/dev/null || true
  echo 0000:17:00.0 > /sys/bus/pci/drivers/nvidia_rs/bind 2>/dev/null || true
  sleep 1
done
DR=$(basename "$(readlink /sys/bus/pci/devices/0000:17:00.0/driver 2>/dev/null)")
[ "$DR" = nvidia_rs ] || { echo "rs-up: device driven by $DR, not nvidia_rs"; fallback_to_stock; exit 0; }
rmmod nvidia_drm nvidia_modeset nvidia_uvm nvidia 2>/dev/null || true
echo "rs-up: DONE nvidia_rs live AND BOUND, FECS golden"
} > "$LOG" 2>&1
tail -3 "$LOG"
grep -q "DONE" "$LOG"
