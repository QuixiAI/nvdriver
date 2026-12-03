#!/bin/bash
# ink2-ON-RS: cold-boot sequence that ends with the production ink2.service
# running on nvidia_rs. Run within minutes of a COLD power-on with
# ink2/ink2-stat DISABLED (systemctl disable). One falcon boot per cold boot.
OUT=/home/quack/dev/ink2-on-rs.log
{
echo "=== $(date) uptime=$(uptime -p) ==="
systemctl is-enabled ink2 | grep -q disabled || echo "WARNING: ink2 still enabled at boot - it will have touched the GPU"
sudo systemctl stop ink2 ink2-stat nvidia-persistenced 2>/dev/null
sudo pkill -x nvidia-persistenced 2>/dev/null
sudo fuser -k /dev/nvidia* 2>/dev/null; sleep 1
echo on | sudo tee /sys/bus/pci/devices/0000:17:00.0/power/control
echo 0000:17:00.0 | sudo tee /sys/bus/pci/drivers/nvidia/unbind
for m in nvidia_drm nvidia_modeset nvidia_uvm nvidia; do sudo rmmod $m 2>/dev/null; done
sleep 1
sudo timeout 10 python3 -c "
import mmap,os,struct
fd=os.open('/sys/bus/pci/devices/0000:17:00.0/resource0',os.O_RDWR|os.O_SYNC)
m=mmap.mmap(fd,16<<20,mmap.MAP_SHARED,mmap.PROT_READ)
m.seek(0); print('BOOT0=%08x' % struct.unpack('<I',m.read(4))[0])
"
echo "--- falcon boot (pristine cold GR) ---"
sudo timeout 60 python3 /home/quack/dev/grboot3c-user.py 2>&1 | tail -3
echo "--- insmod RS ---"
sudo insmod /home/quack/nvdriver-build/nvdriver/kernel-open/nvidia_rs.ko pci_target="*" runtime_engines=1; echo INSMOD=$?
cd /home/quack/nvdriver-build/nvdriver && for n in nvidia0 nvidiactl nvidia-uvm nvidia-uvm-tools nvidia-modeset; do sudo umount -f /dev/$n 2>/dev/null; sudo rm -f /dev/$n 2>/dev/null; done
sudo bash tools/bind_dev_nodes.sh --bind >/dev/null 2>&1
echo "--- inkprobe (feature gate) ---"
sudo timeout 120 /home/quack/dev/inkprobe; echo PROBE_RC=$?
echo "--- starting ink2.service on RS ---"
sudo systemctl start ink2
for i in $(seq 1 60); do sleep 5; ss -ltn 2>/dev/null | grep -q :8090 && break; done
ss -ltn 2>/dev/null | grep -q :8090 && echo INK2-LISTENING || echo INK2-NO-SOCKET
curl -s -m 5 http://localhost:8090/v1/models | head -c 80; echo
journalctl -u ink2 --no-pager -n 12 | tail -12
echo "--- wall ---"
sudo timeout 12 python3 /home/quack/dev/wall-dump.py 2>&1 | grep -E "2640|MB0|409100"
nvidia-smi --query-gpu=memory.used --format=csv,noheader 2>/dev/null | head -1
} 2>&1 | tee "$OUT"
