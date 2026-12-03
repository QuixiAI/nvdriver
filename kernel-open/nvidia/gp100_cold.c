// SPDX-License-Identifier: MIT
/* Dedicated P100 PCI owner for one manually triggered DEVINIT attempt. */
#include <crypto/sha2.h>
#include <linux/atomic.h>
#include <linux/capability.h>
#include <linux/delay.h>
#include <linux/io.h>
#include <linux/ktime.h>
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/pm_runtime.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#ifdef CONFIG_X86
#include <asm/cpufeature.h>
#endif
#include "gp100_cold.h"
#include "gp100_cold_bounds.h"
#include "gpu_bridge.h"
#include "pci_adapter.h"

#define GP100_DRIVER "nvidia_rs_gp100_cold"
#define GP100_VFIO_BDF "0000:01:00.0"
/* Raw usable FB register measured after stock POST on this exact P100. */
#define GP100_POSTED_FB 0x209
#define GP100_BOOT0 0x130000a1
#define GP100_PROM 0x300000
#define GP100_ROM_SIZE 0x40000
#define GP100_POST 0x2240c
#define GP100_PFB 0x100ce0
#define GP100_MAILBOX 0x10a040

static char *gp100_vfio_target = "";
module_param(gp100_vfio_target, charp, 0400);
MODULE_PARM_DESC(gp100_vfio_target, "P100 VFIO DEVINIT diagnostic (guest 0000:01:00.0 only)");

static const u8 board_digest[SHA256_DIGEST_SIZE] = {
    0xde, 0x19, 0x5f, 0xa0, 0xd5, 0x33, 0xa6, 0xdd,
    0x11, 0x56, 0x13, 0x1e, 0xc7, 0x85, 0x11, 0x7d,
    0x22, 0xe3, 0x0b, 0xc0, 0x72, 0xe7, 0x8a, 0x88,
    0x69, 0x27, 0xcb, 0x6f, 0x77, 0x91, 0x86, 0x98,
};

/* A consumed attempt owns a permanent module reference in the guest. */
static atomic_t epoch_consumed = ATOMIC_INIT(0);

struct gp100_cold {
    struct pci_dev *pdev;
    void __iomem *bar0;
    resource_size_t bar0_length;
    ktime_t deadline;
    u32 phase;
    u32 last_read_reg;
    u32 last_read_value;
    u32 last_write_reg;
    int transport_error;
    bool rom_verified;
    bool run;
    bool consumed;
    const u8 *rom;
    u8 rom_digest[SHA256_DIGEST_SIZE];
};


static bool gp100_vfio_prepare_private;
module_param(gp100_vfio_prepare_private, bool, 0400);
MODULE_PARM_DESC(gp100_vfio_prepare_private, "Prepare a private GP100 owner after verified DEVINIT");

struct gp100_cold_device {
    struct pci_dev *pdev;
    void __iomem *bar0;
    resource_size_t mapped_bytes;
    struct nv_rs_pci *pci;
    void *gpu;
    bool resources_held;
    bool qualified;
};

struct gp100_cold_outcome {
    u32 error;
    u32 state;
    u32 post;
    u32 cstatus;
    u32 memory_ready;
};

struct gp100_identity { u16 vendor, device, subsystem_vendor, subsystem_device; };
struct gp100_physical { u32 boot0, post_status, cstatus; };

extern void nv_rs_gp100_cold_execute(struct gp100_cold *ctx, const u8 *rom,
                                    u8 *scratch, size_t len, bool run,
                                    struct gp100_cold_outcome *out);
void nv_rs_gp100_cold_phase(struct gp100_cold *ctx, u32 phase);
int nv_rs_gp100_cold_read(struct gp100_cold *ctx, u32 offset, u32 *out);
int nv_rs_gp100_cold_write(struct gp100_cold *ctx, u32 offset, u32 value);
int nv_rs_gp100_cold_verify(struct gp100_cold *ctx);
int nv_rs_gp100_cold_consume(struct gp100_cold *ctx);
int nv_rs_gp100_cold_finish(struct gp100_cold *ctx);
int nv_rs_gp100_cold_delay(struct gp100_cold *ctx, u32 us);
int nv_rs_gp100_cold_identity(struct gp100_cold *, struct gp100_identity *);
bool nv_rs_gp100_cold_owner_live(struct gp100_cold *);
bool nv_rs_gp100_cold_dma_active(struct gp100_cold *);
int nv_rs_gp100_cold_sha256(struct gp100_cold *, const u8 *, u8 *);
int nv_rs_gp100_cold_physical(struct gp100_cold *, struct gp100_physical *);

static bool target_matches(struct pci_dev *pdev)
{
    return !strcmp(pci_name(pdev), GP100_VFIO_BDF) && !pdev->is_virtfn &&
           pdev->vendor == 0x10de && pdev->device == 0x15f8 &&
           pdev->subsystem_vendor == 0x10de &&
           pdev->subsystem_device == 0x118f;
}

static bool link_usable(struct pci_dev *pdev)
{
    return !pci_dev_is_disconnected(pdev) && !pci_channel_offline(pdev) &&
           pdev->current_state == PCI_D0;
}

static bool sane_mmio(u32 word)
{
    return word != U32_MAX && (word >> 20) != 0xbad;
}

static int pci_snapshot(struct pci_dev *pdev)
{
    u32 id, subsystem;
    u16 command, device_status;

    if (!target_matches(pdev) || !link_usable(pdev) ||
        pci_read_config_dword(pdev, PCI_VENDOR_ID, &id) ||
        pci_read_config_dword(pdev, PCI_SUBSYSTEM_VENDOR_ID, &subsystem) ||
        pci_read_config_word(pdev, PCI_COMMAND, &command) ||
        id != 0x15f810de || subsystem != 0x118f10de)
        return -ENODEV;

    if (command == U16_MAX || !(command & PCI_COMMAND_MEMORY) ||
        (command & PCI_COMMAND_MASTER) || !pci_is_pcie(pdev) ||
        pcie_capability_read_word(pdev, PCI_EXP_DEVSTA, &device_status) ||
        device_status == U16_MAX || (device_status & PCI_EXP_DEVSTA_TRPND))
        return -EIO;
    return 0;
}

static int note_transport(struct gp100_cold *ctx, int error)
{
    ctx->transport_error = error;
    return error;
}

void nv_rs_gp100_cold_phase(struct gp100_cold *ctx, u32 phase)
{
    ctx->phase = phase;
    dev_info(&ctx->pdev->dev, "cold DEVINIT run phase=%u consumed=%u\n",
             phase, ctx->consumed);
}

int nv_rs_gp100_cold_read(struct gp100_cold *ctx, u32 offset, u32 *out)
{
    switch (offset) {
    case 0:
    case 0x200:
    case GP100_POST:
    case GP100_PFB:
    case GP100_MAILBOX:
    case 0x10a048:
    case 0x10a084:
    case 0x10a104:
    case 0x10a10c:
    case 0x10a180:
    case 0x10a188:
    case 0x10a1c0:
    case 0x10a1c4:
        break;
    default:
        return note_transport(ctx, -EINVAL);
    }

    if (!link_usable(ctx->pdev))
        return note_transport(ctx, -ENODEV);

    *out = readl(ctx->bar0 + offset);
    ctx->last_read_reg = offset;
    ctx->last_read_value = *out;
    return 0;
}

int nv_rs_gp100_cold_write(struct gp100_cold *ctx, u32 offset, u32 value)
{
    switch (offset) {
    case 0x200:
    case 0x10a014:
    case GP100_MAILBOX:
    case 0x10a048:
    case 0x10a084:
    case 0x10a100:
    case 0x10a104:
    case 0x10a10c:
    case 0x10a180:
    case 0x10a184:
    case 0x10a188:
    case 0x10a1c0:
    case 0x10a1c4:
        break;
    default:
        return note_transport(ctx, -EINVAL);
    }

    if (!ctx->run || !ctx->consumed)
        return note_transport(ctx, -EPERM);
    if (!link_usable(ctx->pdev))
        return note_transport(ctx, -ENODEV);
    if (ktime_get() >= ctx->deadline)
        return note_transport(ctx, -ETIMEDOUT);

    writel(value, ctx->bar0 + offset);
    ctx->last_write_reg = offset;
    return 0;
}

int nv_rs_gp100_cold_verify(struct gp100_cold *ctx)
{
    u32 boot0, post, fb, cpu, interface, mailbox, dmactl;
    int error = pci_snapshot(ctx->pdev);

    if (error)
        return note_transport(ctx, error);
    if (!ctx->rom_verified || atomic_read(&epoch_consumed))
        return note_transport(ctx, -EPERM);

    boot0 = readl(ctx->bar0);
    post = readl(ctx->bar0 + GP100_POST);
    fb = readl(ctx->bar0 + GP100_PFB);
    cpu = readl(ctx->bar0 + 0x10a100);
    interface = readl(ctx->bar0 + 0x10a048);
    mailbox = readl(ctx->bar0 + GP100_MAILBOX);
    dmactl = readl(ctx->bar0 + 0x10a10c);
    dev_info(&ctx->pdev->dev,
             "cold DEVINIT before: boot0=%08x post=%08x cstatus=%08x cpuctl=%08x interface=%08x mailbox=%08x dmactl=%08x\n",
             boot0, post, fb, cpu, interface, mailbox, dmactl);

    if (boot0 != GP100_BOOT0 || !sane_mmio(post) || (post & BIT(1)) ||
        fb || !sane_mmio(cpu) || !sane_mmio(interface) ||
        !sane_mmio(mailbox) || !sane_mmio(dmactl) ||
        readl(ctx->bar0 + GP100_POST) != post ||
        readl(ctx->bar0 + GP100_PFB) != fb || readl(ctx->bar0) != boot0)
        return note_transport(ctx, -EIO);
    return 0;
}

int nv_rs_gp100_cold_consume(struct gp100_cold *ctx)
{
    int error = pci_snapshot(ctx->pdev);

    if (error)
        return note_transport(ctx, error);
    if (!ctx->run || !ctx->rom_verified)
        return note_transport(ctx, -EPERM);
    if (fatal_signal_pending(current))
        return note_transport(ctx, -EINTR);
    if (atomic_cmpxchg(&epoch_consumed, 0, 1))
        return note_transport(ctx, -EBUSY);

    /* The sysfs callback already holds a transient module reference.
     * Hold another through guest shutdown, including on partial writes.
     */
    __module_get(THIS_MODULE);
    ctx->consumed = true;
    ctx->deadline = ktime_add_ms(ktime_get(), 5000);
    return 0;
}

int nv_rs_gp100_cold_finish(struct gp100_cold *ctx)
{
    /*
     * This experiment stops at DEVINIT. Leave the owner quarantined and
     * enforce that the PCI function still cannot initiate host DMA.
     * The external session must monitor the board and arrange recovery.
     */
    return pci_snapshot(ctx->pdev);
}

int nv_rs_gp100_cold_delay(struct gp100_cold *ctx, u32 us)
{
    if (fatal_signal_pending(current))
        return note_transport(ctx, -EINTR);
    if (ktime_get() >= ctx->deadline)
        return note_transport(ctx, -ETIMEDOUT);
    if (us <= 10)
        udelay(us);
    else
        usleep_range(us, us + 25);
    return 0;
}

int nv_rs_gp100_cold_identity(struct gp100_cold *ctx, struct gp100_identity *out)
{
    int error = pci_snapshot(ctx->pdev);
    if (error)
        return note_transport(ctx, error);
    out->vendor = ctx->pdev->vendor;
    out->device = ctx->pdev->device;
    out->subsystem_vendor = ctx->pdev->subsystem_vendor;
    out->subsystem_device = ctx->pdev->subsystem_device;
    return 0;
}

bool nv_rs_gp100_cold_owner_live(struct gp100_cold *ctx)
{
    return pci_snapshot(ctx->pdev) == 0;
}

bool nv_rs_gp100_cold_dma_active(struct gp100_cold *ctx)
{
    u16 command;
    if (pci_read_config_word(ctx->pdev, PCI_COMMAND, &command) || command == U16_MAX)
        return true;
    return command & PCI_COMMAND_MASTER;
}

int nv_rs_gp100_cold_sha256(struct gp100_cold *ctx, const u8 *saved, u8 *out)
{
    u8 digest[SHA256_DIGEST_SIZE];
    if (!ctx->rom_verified || memcmp(saved, ctx->rom, GP100_ROM_SIZE))
        return note_transport(ctx, -EPERM);
    sha256(saved, GP100_ROM_SIZE, digest);
    if (memcmp(digest, board_digest, sizeof(digest)))
        return note_transport(ctx, -EKEYREJECTED);
    memcpy(out, digest, sizeof(digest));
    return 0;
}

int nv_rs_gp100_cold_physical(struct gp100_cold *ctx, struct gp100_physical *out)
{
    int error = pci_snapshot(ctx->pdev);
    if (error)
        return note_transport(ctx, error);
    out->boot0 = readl(ctx->bar0);
    out->post_status = readl(ctx->bar0 + GP100_POST);
    out->cstatus = readl(ctx->bar0 + GP100_PFB);
    if (!sane_mmio(out->boot0) || !sane_mmio(out->post_status) ||
        !sane_mmio(out->cstatus))
        return note_transport(ctx, -EIO);
    return 0;
}

static int read_board_rom(struct gp100_cold *ctx, u8 *rom, u8 *second)
{
    u8 second_digest[SHA256_DIGEST_SIZE];
    unsigned int offset;

    if (readl(ctx->bar0) != GP100_BOOT0)
        return -ENODEV;

    for (offset = 0; offset < GP100_ROM_SIZE; offset += sizeof(u32)) {
        u32 value = readl(ctx->bar0 + GP100_PROM + offset);
        __le32 *words = (__le32 *)rom;

        words[offset / sizeof(u32)] = cpu_to_le32(value);
    }
    for (offset = 0; offset < GP100_ROM_SIZE; offset += sizeof(u32)) {
        u32 value = readl(ctx->bar0 + GP100_PROM + offset);
        ((__le32 *)second)[offset / sizeof(u32)] = cpu_to_le32(value);
    }
    if (memcmp(rom, second, GP100_ROM_SIZE))
        return -EAGAIN;

    sha256(rom, GP100_ROM_SIZE, ctx->rom_digest);
    sha256(second, GP100_ROM_SIZE, second_digest);
    if (memcmp(ctx->rom_digest, second_digest, sizeof(second_digest)) ||
        memcmp(ctx->rom_digest, board_digest, sizeof(ctx->rom_digest))) {
        dev_err(&ctx->pdev->dev, "cold DEVINIT: live PROM digest mismatch: %*phN\n",
                SHA256_DIGEST_SIZE, ctx->rom_digest);
        return -EKEYREJECTED;
    }
    ctx->rom = rom;
    ctx->rom_verified = true;
    return 0;
}

static int gp100_handoff_read(void *opaque, u32 offset, u32 *value)
{
    struct gp100_cold *ctx = opaque;
    if (!ctx || !value || !GP100_BAR0_COVERS(ctx->bar0_length, offset) ||
        pci_snapshot(ctx->pdev))
        return -EIO;
    *value = readl(ctx->bar0 + offset);
    return sane_mmio(*value) ? 0 : -EIO;
}

static int release_private_handoff(struct gp100_cold_device *cold)
{
    int error;

    if (!cold || !cold->resources_held || !cold->gpu || !cold->pci)
        return -EINVAL;
    error = nv_rs_gpu_close(cold->gpu);
    if (error)
        return error;
    kfree(cold->gpu);
    nv_rs_pci_put(cold->pci);
    cold->gpu = NULL;
    cold->pci = NULL;
    cold->resources_held = false;
    cold->qualified = false;
    return 0;
}

static int prepare_private_handoff(struct gp100_cold_device *cold,
                                   struct gp100_cold *ctx, u64 *bytes)
{
    struct nv_rs_gp100_handoff_snapshot first = {}, second = {};
    struct nv_rs_gp100_pre_acr_sample pre_acr = {};
    struct nv_rs_probe_info info = {};
    struct nv_rs_pci *pci = NULL;
    void *gpu = NULL;
    int error;

    if (!cold)
        return -EINVAL;
    if (cold->resources_held || cold->qualified || cold->pci || cold->gpu)
        return -EBUSY;
    error = pci_snapshot(cold->pdev);
    if (error)
        return error;
    error = nv_rs_pci_borrow_bar0(cold->pdev, cold->bar0,
                                  cold->mapped_bytes, &pci);
    if (error)
        return error;
    error = nv_rs_gp100_capture_handoff_snapshot(ctx, gp100_handoff_read,
            (u64)(uintptr_t)cold, (u64)(uintptr_t)pci, &first);
    if (!error)
        error = nv_rs_gp100_capture_handoff_snapshot(ctx, gp100_handoff_read,
                (u64)(uintptr_t)cold, (u64)(uintptr_t)pci, &second);
    if (error)
        goto out_pci;
    info.vendor = cold->pdev->vendor;
    info.device = cold->pdev->device;
    info.subvendor = cold->pdev->subsystem_vendor;
    info.subdevice = cold->pdev->subsystem_device;
    info.boot0 = readl(cold->bar0);
    info.boot1 = readl(cold->bar0 + 4);
    info.boot42 = readl(cold->bar0 + 0xa00);
    if (!sane_mmio(info.boot0) || !sane_mmio(info.boot1) ||
        !sane_mmio(info.boot42)) {
        error = -EIO;
        goto out_pci;
    }
    if (nv_rs_gpu_state_align() > ARCH_KMALLOC_MINALIGN ||
        nv_rs_gpu_state_size() > 65536) {
        error = -EINVAL;
        goto out_pci;
    }
    gpu = kzalloc(nv_rs_gpu_state_size(), GFP_KERNEL);
    if (!gpu) {
        error = -ENOMEM;
        goto out_pci;
    }
    error = nv_rs_gpu_prepare_private_gp100_handoff(pci, &info, gpu,
            (u64)(uintptr_t)cold, &first, &second, bytes);
    if (error)
        goto out_gpu;
    cold->pci = pci;
    cold->gpu = gpu;
    cold->resources_held = true;
    error = pci_snapshot(cold->pdev);
    if (!error)
        error = nv_rs_gpu_private_gp100_pre_acr_check(gpu, pci, &pre_acr);
    if (!error)
        error = pci_snapshot(cold->pdev);
    if (error)
        goto out_close_held;
    dev_info(&cold->pdev->dev,
             "cold DEVINIT pre-ACR checkpoint: boot0=%08x post=%08x cstatus=%08x dma=absent runtime=blocked\n",
             pre_acr.boot0, pre_acr.post, pre_acr.cstatus);
    dev_info(&cold->pdev->dev,
             "cold DEVINIT firmware checkpoint: records=%u image=%u metadata=%u signatures=%x runtime=blocked\n",
             pre_acr.records, pre_acr.image_decoded_bytes,
             pre_acr.metadata_bytes, pre_acr.signature_mask);
    cold->qualified = true;
    return 0;
out_close_held:
    {
        int cleanup = release_private_handoff(cold);
        if (cleanup) {
            dev_err(&cold->pdev->dev,
                    "cold DEVINIT: pre-ACR errno=%d cleanup=%d resources=retained\n",
                    error, cleanup);
            return error;
        }
        return error;
    }
out_gpu:
    kfree(gpu);
out_pci:
    nv_rs_pci_put(pci);
    return error;
}

static ssize_t gp100_cold_devinit_store(struct device *dev,
                                      struct device_attribute *attr,
                                      const char *buf, size_t count)
{
    struct pci_dev *pdev = to_pci_dev(dev);
    struct gp100_cold_device *cold;
    struct gp100_cold_outcome outcome = {};
    struct gp100_cold ctx = { .pdev = pdev };
    const char *stage = "device-lock";
    ssize_t result;
    u8 *rom, *scratch;

    if (!capable(CAP_SYS_RAWIO))
        return -EPERM;
    if (strlen(buf) != count)
        return -EINVAL;
    if (sysfs_streq(buf, "run-once"))
        ctx.run = true;
    else if (!sysfs_streq(buf, "inspect"))
        return -EINVAL;

    if (!try_module_get(THIS_MODULE))
        return -ENODEV;

    /* Removal holds the device lock while it drains this sysfs file. */
    if (!device_trylock(dev)) {
        result = -EBUSY;
        goto out_put;
    }

    stage = "owner";
    cold = pci_get_drvdata(pdev);
    ctx.bar0 = cold ? cold->bar0 : NULL;
    ctx.bar0_length = cold ? cold->mapped_bytes : 0;
    /* A failed cleanup may be retried without executing the consumed ROM. */
    if (cold && ctx.run && cold->resources_held && !cold->qualified) {
        stage = "private-cleanup";
        result = release_private_handoff(cold);
        if (!result)
            result = -EUCLEAN;
        goto out_unlock;
    }
    if (!ctx.bar0 || atomic_read(&epoch_consumed)) {
        result = -EBUSY;
        goto out_unlock;
    }
    stage = "pci-snapshot";
    result = pci_snapshot(pdev);
    if (result)
        goto out_unlock;

    stage = "read-buffers";
    rom = kvmalloc(GP100_ROM_SIZE, GFP_KERNEL);
    if (!rom) {
        result = -ENOMEM;
        goto out_unlock;
    }
    scratch = kvmalloc(GP100_ROM_SIZE, GFP_KERNEL);
    if (!scratch) {
        result = -ENOMEM;
        goto out_free;
    }

    stage = "board-prom";
    result = read_board_rom(&ctx, rom, scratch);
    if (result)
        goto out_scratch;

    stage = NULL;
    nv_rs_gp100_cold_execute(&ctx, rom, scratch, GP100_ROM_SIZE, ctx.run, &outcome);
    dev_info(dev,
             "cold DEVINIT %s: error=%u state=%u io=%d consumed=%u phase=%u last_read=%06x:%08x last_write=%06x post=%08x cstatus=%08x memory_ready=%u\n",
             ctx.run ? "run" : "inspect", outcome.error, outcome.state,
             ctx.transport_error, ctx.consumed, ctx.phase, ctx.last_read_reg,
             ctx.last_read_value, ctx.last_write_reg, outcome.post,
             outcome.cstatus, outcome.memory_ready);
    if (ctx.consumed && !pci_snapshot(pdev))
        dev_info(dev, "cold DEVINIT after: boot0=%08x post=%08x mailbox=%08x pfb=%08x\n",
                 readl(ctx.bar0), readl(ctx.bar0 + GP100_POST),
                 readl(ctx.bar0 + GP100_MAILBOX), readl(ctx.bar0 + GP100_PFB));

    if (ctx.transport_error)
        result = ctx.transport_error;
    else if (outcome.error)
        result = -EIO;
    else if (ctx.run && !outcome.memory_ready)
        result = -EUCLEAN;
    else if (ctx.run && gp100_vfio_prepare_private) {
        u64 bytes = 0;
        result = prepare_private_handoff(cold, &ctx, &bytes);
        if (!result) {
            dev_info(dev, "cold DEVINIT handoff: bytes=%llu runtime=blocked\n",
                     bytes);
            result = count;
        } else
            dev_err(dev, "cold DEVINIT handoff: errno=%zd runtime=blocked\n",
                    result);
    } else
        result = count;
out_scratch:
    kvfree(scratch);
out_free:
    kvfree(rom);
out_unlock:
    device_unlock(dev);
out_put:
    if (stage)
        dev_info(dev, "cold DEVINIT refusal: action=%s stage=%s errno=%zd consumed=0\n",
                 ctx.run ? "run" : "inspect", stage, result);
    module_put(THIS_MODULE);
    return result;
}
static DEVICE_ATTR_WO(gp100_cold_devinit);

static int gp100_cold_probe(struct pci_dev *pdev, const struct pci_device_id *id)
{
    const char *stage = "identity";
    struct gp100_cold_device *cold;
    size_t mapped_bytes = gp100_vfio_prepare_private ?
        GP100_BAR0_MAPPED_BYTES : GP100_PROM + GP100_ROM_SIZE;
    void __iomem *bar0;
    int error;

    if (!target_matches(pdev) || atomic_read(&epoch_consumed)) {
        error = -ENODEV;
        goto refuse;
    }
    stage = "bar0-resource";
    if (!(pci_resource_flags(pdev, 0) & IORESOURCE_MEM) ||
        pci_resource_len(pdev, 0) < mapped_bytes) {
        error = -ENXIO;
        goto refuse;
    }

    stage = "owner-allocation";
    cold = kzalloc(sizeof(*cold), GFP_KERNEL);
    if (!cold) {
        error = -ENOMEM;
        goto refuse;
    }
    cold->pdev = pdev;
    stage = "enable-memory";
    error = pci_enable_device_mem(pdev);
    if (error)
        goto free_cold;
    stage = "pci-snapshot";
    error = pci_snapshot(pdev);
    if (error)
        goto disable;
    stage = "bar0-claim";
    error = pci_request_selected_regions_exclusive(pdev, BIT(0), GP100_DRIVER);
    if (error)
        goto disable;
    stage = "bar0-map";
    bar0 = pci_iomap_range(pdev, 0, 0, mapped_bytes);
    if (!bar0) {
        error = -ENOMEM;
        goto release;
    }

    pm_runtime_get_noresume(&pdev->dev);
    cold->bar0 = bar0;
    cold->mapped_bytes = mapped_bytes;
    pci_set_drvdata(pdev, cold);
    stage = "sysfs";
    error = device_create_file(&pdev->dev, &dev_attr_gp100_cold_devinit);
    if (!error)
        return 0;

    pci_set_drvdata(pdev, NULL);
    pm_runtime_put_noidle(&pdev->dev);
    pci_iounmap(pdev, bar0);
release:
    pci_release_selected_regions(pdev, BIT(0));
disable:
    pci_disable_device(pdev);
free_cold:
    kfree(cold);
refuse:
    dev_info(&pdev->dev, "cold DEVINIT probe refusal: stage=%s errno=%d\n", stage, error);
    return error;
}

static void gp100_cold_remove(struct pci_dev *pdev)
{
    struct gp100_cold_device *cold = pci_get_drvdata(pdev);
    void __iomem *bar0 = cold ? cold->bar0 : NULL;

    device_remove_file(&pdev->dev, &dev_attr_gp100_cold_devinit);
    if (cold && cold->resources_held) {
        if (release_private_handoff(cold)) {
            dev_err(&pdev->dev,
                    "cold DEVINIT: private handoff close failed; qualified=%u resources=retained\n",
                    cold->qualified);
            return;
        }
    }
    pci_set_drvdata(pdev, NULL);
    pci_iounmap(pdev, bar0);
    pci_release_selected_regions(pdev, BIT(0));
    pci_disable_device(pdev);
    pm_runtime_put_noidle(&pdev->dev);
    kfree(cold);
}

#ifdef CONFIG_PM_SLEEP
static int gp100_cold_suspend(struct device *dev)
{
    return -EBUSY;
}

static const struct dev_pm_ops gp100_cold_pm = {
    .suspend = gp100_cold_suspend,
    .freeze = gp100_cold_suspend,
    .poweroff = gp100_cold_suspend,
};
#endif

static const struct pci_device_id gp100_cold_ids[] = {
    { PCI_DEVICE_SUB(0x10de, 0x15f8, 0x10de, 0x118f) },
    {}
};

static struct pci_driver gp100_cold_driver = {
    .name = GP100_DRIVER,
    .id_table = gp100_cold_ids,
    .probe = gp100_cold_probe,
    .remove = gp100_cold_remove,
    .driver = {
        .suppress_bind_attrs = true,
#ifdef CONFIG_PM_SLEEP
        .pm = &gp100_cold_pm,
#endif
    },
};

bool nv_rs_gp100_cold_enabled(void)
{
    return gp100_vfio_target[0] != '\0';
}

bool nv_rs_gp100_cold_options_valid(void)
{
    return !gp100_vfio_prepare_private || nv_rs_gp100_cold_enabled();
}

int nv_rs_gp100_cold_register(void)
{
    struct pci_dev *pdev;
    int error;

#ifdef CONFIG_X86
    if (!boot_cpu_has(X86_FEATURE_HYPERVISOR))
        return -EOPNOTSUPP;
#else
    return -EOPNOTSUPP;
#endif
    if (strcmp(gp100_vfio_target, GP100_VFIO_BDF))
        return -EINVAL;

    pdev = pci_get_domain_bus_and_slot(0, 1, PCI_DEVFN(0, 0));
    if (!pdev)
        return -ENODEV;
    if (!target_matches(pdev)) {
        error = -ENODEV;
        goto put;
    }

    error = pci_register_driver(&gp100_cold_driver);
    if (error)
        goto put;
    /* Registering the driver alone succeeds even if probe rejected the
     * board or some other driver owns it.
     */
    device_lock(&pdev->dev);
    error = pdev->driver == &gp100_cold_driver ? 0 : -ENODEV;
    device_unlock(&pdev->dev);
    if (error)
        pci_unregister_driver(&gp100_cold_driver);
put:
    pci_dev_put(pdev);
    return error;
}

void nv_rs_gp100_cold_unregister(void)
{
    pci_unregister_driver(&gp100_cold_driver);
}
