#!/bin/bash
# CLEANEST cold sequence: NEVER let any driver touch PFIFO before falcon boot.
# Run immediately after COLD power-on (ink2 must stay disabled).
# 1. keep D0 -> unbind stock (GPU stays exactly as vBIOS left it, BAR0 live)
# 2. boot FECS/GPCCS on the pristine cold GR
# 3. THEN insmod RS (its takeover churn is serviced by the live falcons)
# 4. CUDA kernel roundtrip
OUT=/home/quack/dev/last-result.txt
{
echo "=== $(date) uptime=$(uptime -p) ==="
sudo systemctl stop ink2 ink2-stat nvidia-persistenced 2>/dev/null
sudo pkill -x nvidia-persistenced 2>/dev/null
sudo fuser -k /dev/nvidia* 2>/dev/null; sleep 1
echo "PF state pre:"; sudo timeout 10 python3 /home/quack/dev/probe_cold.py 2>/dev/null || true
echo on | sudo tee /sys/bus/pci/devices/0000:17:00.0/power/control
echo 0000:17:00.0 | sudo tee /sys/bus/pci/drivers/nvidia/unbind
for m in nvidia_drm nvidia_modeset nvidia_uvm nvidia; do sudo rmmod $m 2>/dev/null; done
sleep 1
echo "bar0 alive check:"; sudo timeout 10 python3 -c "
import mmap,os,struct
fd=os.open('/sys/bus/pci/devices/0000:17:00.0/resource0',os.O_RDWR|os.O_SYNC)
m=mmap.mmap(fd,16<<20,mmap.MAP_SHARED,mmap.PROT_READ)
m.seek(0); print('BOOT0=%08x' % struct.unpack('<I',m.read(4))[0])
"
sudo timeout 60 python3 /home/quack/dev/grboot3c-user.py 2>&1 | tail -4
sudo insmod /home/quack/nvdriver-build/nvdriver/kernel-open/nvidia_rs.ko pci_target="*" runtime_engines=1; echo INSMOD=$?
cd /home/quack/nvdriver-build/nvdriver && for n in nvidia0 nvidiactl nvidia-uvm nvidia-uvm-tools nvidia-modeset; do sudo umount -f /dev/$n 2>/dev/null; sudo rm -f /dev/$n 2>/dev/null; done
sudo bash tools/bind_dev_nodes.sh --bind >/dev/null 2>&1
[ -f /tmp/add1.cubin ] || ptxas -arch=sm_60 -o /tmp/add1.cubin /home/quack/dev/add1.ptx 2>/dev/null
sudo timeout 90 python3 /home/quack/dev/ktest.py; echo PYRC=$?
sudo timeout 12 python3 /home/quack/dev/wall-dump.py 2>&1 | grep -E "2640|MB0|409100|41a100"
sudo dmesg | grep "4c47" | tail -4
} 2>&1 | tee "$OUT"
