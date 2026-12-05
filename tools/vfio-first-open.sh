#!/bin/sh
# VFIO first-open capture of the stock 580.178.04 driver on GPU1.
# Requires: booted with intel_iommu=on (IOMMU groups present), no dead0007.
set -u
export RTK_DISABLED=1
BDF=${BDF:-0000:03:00.0}
cd /home/master/nvdriver-voyager || exit 1

if [ -z "$(ls /sys/kernel/iommu_groups 2>/dev/null)" ]; then
  echo "no IOMMU groups: boot with intel_iommu=on first"; exit 2
fi
if sudo -n dmesg | grep -q "414300ff dead0007"; then
  echo "dead0007: full PSU cold boot first"; exit 2
fi
if [ ! -f target/stock-580-kmods/nvidia.ko ] || [ ! -f target/stock-580-kmods/nvidia-uvm.ko ]; then
  echo "missing target/stock-580-kmods/nvidia.ko / nvidia-uvm.ko"; exit 2
fi

systemctl stop lmchat.service nvidia-persistenced.service netdata.service
pat='forks/prismml-sm70-kernels-native/llama-server'
for i in $(seq 1 30); do
  pids=$(pgrep -f "$pat" || true)
  [ -z "$pids" ] && break
  [ "$i" = 1 ] && kill -TERM $pids 2>/dev/null
  [ "$i" = 5 ] && kill -KILL $pids 2>/dev/null
  sleep 1
done
used=99999
for i in $(seq 1 30); do
  used=$(nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits -i 1 2>/dev/null | tr -d ' ')
  [ -n "${used:-}" ] && [ "$used" -lt 1000 ] && break
  sleep 1
done
echo "gpu1_used=${used:-?}"

python3 tools/vm/run_vfio_guest.py \
  --bdf "$BDF" --driver stock --timeout 600 --trace-regions \
  --cmd 'echo VFIO_STOCK_FIRST_OPEN; sleep 5'
rc=$?
echo "vfio-first-open rc=$rc"
echo "guest log: reports/vfio-guest-$(echo "$BDF" | tr ':.' '__')-stock.log"
echo "region trace: reports/vfio-region-$(echo "$BDF" | tr ':.' '__')-stock.trace"
exit $rc
