#!/usr/bin/env python3
# GR falcon boot v3b: v3 (gm200 RM protocol) + GR power ladder first.
import mmap, os, struct, sys, time

D = "/home/quack/nvdriver-build/nvdriver/src/nvidia/kernel/ucode/gp100_gr"
blob = lambda n: open(D + "/" + n, "rb").read()
fi, fd_, gi, gd = blob("fecs_inst.bin"), blob("fecs_data.bin"), blob("gpccs_inst.bin"), blob("gpccs_data.bin")
fd = os.open("/sys/bus/pci/devices/0000:17:00.0/resource0", os.O_RDWR)
m = mmap.mmap(fd, 16 << 20, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE)
def r(a): m.seek(a); return struct.unpack("<I", m.read(4))[0]
def w(a, v): m.seek(a); m.write(struct.pack("<I", v & 0xFFFFFFFF))
def mask(a, msk, val): w(a, (r(a) & ~msk) & 0xFFFFFFFF | val)
def P(s): print(s, flush=True)

P("pre  2640=%08x 409614=%08x 409100=%08x MB0=%08x" % (r(0x2640), r(0x409614), r(0x409100), r(0x409800)))

# GR power ladder: floorsweep must answer (0x409604 gpc mask non-zero) or
# every GPCCS access reads badf3000 and its boot dies.
w(0x200, r(0x200) | 0x1000)
for _try in range(6):
    w(0x404170, 0x12); time.sleep(0.01); w(0x404170, 0x10); time.sleep(0.01)
    fs = r(0x409604)
    if fs and fs != 0xbadf1200:
        break
P("floorsweep 409604=%08x 40060c=%08x 41a100=%08x" % (r(0x409604), r(0x40060C), r(0x41a100)))

w(0x409614, 0x70); time.sleep(0.01); w(0x409614, r(0x409614) | 0x700); time.sleep(0.01)

for b in (0x409000, 0x41a000):
    mask(b + 0x048, 3, 0)
    w(b + 0x014, 0xffffffff)
t0 = time.time()
while time.time() - t0 < 2:
    if r(0x40910C) & 6 == 0 and r(0x41a10C) & 6 == 0: break
    time.sleep(0.001)
mask(0x409000 + 0x048, 3, 1)
mask(0x41a000 + 0x048, 3, 1)
t0 = time.time()
while time.time() - t0 < 2:
    if r(0x409100) & 0x10 and r(0x41a100) & 0x10: break
    time.sleep(0.001)
P("halted: 409100=%08x 41a100=%08x (t=%.3f)" % (r(0x409100), r(0x41a100), time.time() - t0))
boot0 = r(0)
w(0x409084, boot0); w(0x41a084, boot0)
t0 = time.time()
while time.time() - t0 < 2:
    if r(0x40910C) & 6 == 0 and r(0x41a10C) & 6 == 0: break
    time.sleep(0.001)

def dmem(base, data):
    w(base + 0x1C0, 1 << 24)
    for i in range(len(data) // 4): w(base + 0x1C4, struct.unpack_from("<I", data, i * 4)[0])
def imem(base, data):
    w(base + 0x180, 1 << 24)
    words, tag = len(data) // 4, 0
    for i in range(words):
        if i & 0x3F == 0: w(base + 0x188, tag); tag += 1
        w(base + 0x184, struct.unpack_from("<I", data, i * 4)[0])
    while words & 0x3F: w(base + 0x184, 0); words += 1

w(0x260, 0)
dmem(0x41a000, gd); imem(0x41a000, gi)
dmem(0x409000, fd_); imem(0x409000, fi)
w(0x260, 1)

w(0x409040, 0xcafebeef); w(0x41a040, 0xcafebeef)
w(0x41a104, 0); w(0x41a100, 2)
t0 = time.time()
while time.time() - t0 < 3:
    if r(0x41a100) & 0x10: break
    time.sleep(0.002)
P("gpccs booted: 41a100=%08x (t=%.2f)" % (r(0x41a100), time.time() - t0))
w(0x409104, 0); w(0x409100, 2)
t0 = time.time()
while time.time() - t0 < 3:
    if r(0x409100) & 0x10: break
    time.sleep(0.002)
P("fecs booted: 409100=%08x (t=%.2f)" % (r(0x409100), time.time() - t0))
# Clear the boot-complete irq (0x004 = irq clear, bit4 of status) like
# gm200_flcn_fw_boot(irqsclr) - an uncleared boot irq may vector the
# fuc code into an uninitialized handler and kill it before MB0.
w(0x41a004, 0xffffffff); w(0x409004, 0xffffffff)
t0 = time.time(); mb = 0
while time.time() - t0 < 4:
    mb = r(0x409800)
    if mb & 1: break
    time.sleep(0.005)
P("MB0=%08x ready=%s 2640=%08x" % (mb, bool(mb & 1), r(0x2640)))
if mb & 1:
    w(0x409800, 0); w(0x409500, 0x7FFFFFFF); w(0x409504, 0x21)
    w(0x409800, 0); w(0x409500, 0); w(0x409504, 0x10)
    t0 = time.time(); sz = 0
    while time.time() - t0 < 4:
        sz = r(0x409800)
        if sz: break
        time.sleep(0.005)
    P("MAIN CTX SIZE = %08x" % sz)
