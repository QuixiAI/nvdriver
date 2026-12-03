// SPDX-License-Identifier: GPL-2.0
#ifdef NV_RS_DMA_HOST_FIXTURE
#include "dma_mock.h"
#else
#include <linux/atomic.h>
#include <linux/device.h>
#include <linux/dma-mapping.h>
#include <linux/errno.h>
#include <linux/kernel.h>
#include <linux/mm.h>
#include <linux/mutex.h>
#include <linux/overflow.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <linux/highmem.h>
#include "pci_adapter.h"
#endif
#include "dma_adapter.h"
#define NV_RS_DMA_SLOTS 1024
#ifdef NV_RS_DMA_HOST_FIXTURE
#define nv_rs_dma_ctx_zalloc(sz) kzalloc((sz), GFP_KERNEL)
#define nv_rs_dma_ctx_free(p)    kfree(p)
#else
#define nv_rs_dma_ctx_zalloc(sz) kvzalloc((sz), GFP_KERNEL)
#define nv_rs_dma_ctx_free(p)    kvfree(p)
#endif
#define NV_RS_DMA_MAX_BYTES (16UL * 1024 * 1024)
struct nv_rs_dma_slot {
    u64 token, bytes, alignment;
    size_t allocated;
    void *cpu;
    dma_addr_t dma;
    bool mapped;
};
struct nv_rs_dma_context {
    struct device *device;
    struct nv_rs_pci *pci;
    struct mutex lock;
    u64 mask;
    struct nv_rs_dma_slot slots[NV_RS_DMA_SLOTS];
};
static atomic64_t nv_rs_dma_next_token = ATOMIC64_INIT(1);
static u64 allocate_token(void)
{
    s64 old = atomic64_read(&nv_rs_dma_next_token);
    for (;;) {
        s64 previous;
        if (old <= 0 || old == S64_MAX) return 0;
        previous = atomic64_cmpxchg(&nv_rs_dma_next_token, old, old + 1);
        if (previous == old) return (u64)old;
        old = previous;
    }
}
int nv_rs_dma_context_create(struct nv_rs_pci *pci, unsigned int bits,
                            struct nv_rs_dma_context **result)
{
    struct nv_rs_dma_context *ctx;
    struct device *dev;
    u64 mask;
    int error;
    BUILD_BUG_ON(sizeof(struct nv_rs_dma_backing) != 40);
    BUILD_BUG_ON(sizeof(struct nv_rs_dma_mapping) != 24);
    if (!result) return -EINVAL;
    *result = NULL;
    if (!pci || !nv_rs_pci_get(pci)) return -ENODEV;
    error = nv_rs_pci_dma_acquire(pci, bits);
    if (error) { nv_rs_pci_put(pci); return error; }
    dev = nv_rs_pci_device(pci);
    if (!dev || !result || bits == 0 || bits > 64 || !dev->dma_mask)
        { nv_rs_pci_dma_release(pci); nv_rs_pci_put(pci); return -EINVAL; }
    if (nv_rs_pci_is_removed(pci)) { nv_rs_pci_dma_release(pci); nv_rs_pci_put(pci); return -ENODEV; }
    mask = DMA_BIT_MASK(bits);
    if (mask > *dev->dma_mask || mask > dev->coherent_dma_mask)
        { nv_rs_pci_dma_release(pci); nv_rs_pci_put(pci); return -ERANGE; }
    ctx = nv_rs_dma_ctx_zalloc(sizeof(*ctx));
    if (!ctx)
        { nv_rs_pci_dma_release(pci); nv_rs_pci_put(pci); return -ENOMEM; }
    ctx->device = dev;
    ctx->pci = pci;
    mutex_init(&ctx->lock);
    ctx->mask = mask;
    *result = ctx;
    return 0;
}
int nv_rs_dma_context_close(struct nv_rs_dma_context *ctx)
{
    unsigned int i;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock);
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i)
        if (ctx->slots[i].cpu) { mutex_unlock(&ctx->lock); return -EBUSY; }
    mutex_unlock(&ctx->lock);
    nv_rs_pci_dma_release(ctx->pci);
    nv_rs_pci_put(ctx->pci);
    nv_rs_dma_ctx_free(ctx);
    return 0;
}
int nv_rs_dma_context_force_close(struct nv_rs_dma_context *ctx, unsigned int *freed)
{
    unsigned int i, count = 0;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock);
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i) {
        struct nv_rs_dma_slot *s = &ctx->slots[i];
        if (!s->cpu) continue;
        dma_free_coherent(ctx->device, s->allocated, s->cpu, s->dma);
        memset(s, 0, sizeof(*s));
        ++count;
    }
    mutex_unlock(&ctx->lock);
    if (freed) *freed = count;
    nv_rs_pci_dma_release(ctx->pci);
    nv_rs_pci_put(ctx->pci);
    nv_rs_dma_ctx_free(ctx);
    return 0;
}
unsigned int nv_rs_dma_context_live(struct nv_rs_dma_context *ctx)
{
    unsigned int i, count = 0;
    if (!ctx) return 0;
    mutex_lock(&ctx->lock);
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i)
        if (ctx->slots[i].cpu) ++count;
    mutex_unlock(&ctx->lock);
    return count;
}
void nv_rs_dma_context_leaked(struct nv_rs_dma_context *ctx)
{
    unsigned int live;
    if (!ctx) return;
    live = nv_rs_dma_context_live(ctx);
    if (live > 0)
        nv_rs_pci_mark_needs_flr(ctx->pci, -EIO);
    dev_warn(ctx->device,
             "nvidia_rs: a DMA context was dropped open with %u allocations; its memory and its PCI reference are kept\n",
             live);
}
static struct nv_rs_dma_slot *lookup(struct nv_rs_dma_context *ctx,
                                     const struct nv_rs_dma_backing *backing)
{
    unsigned int i;
    if (!backing || backing->token == 0 || backing->reserved != 0 || backing->coherent != 1)
        return NULL;
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i) {
        struct nv_rs_dma_slot *s = &ctx->slots[i];
        if (s->cpu && s->token == backing->token &&
            backing->cpu_token == s->token && s->bytes == backing->bytes &&
            s->alignment == backing->alignment)
            return s;
    }
    return NULL;
}
static bool mapping_matches(const struct nv_rs_dma_slot *s,
                             const struct nv_rs_dma_mapping *mapping)
{
    return mapping && mapping->token == s->token && mapping->address == s->dma &&
           mapping->bytes == s->bytes;
}
int nv_rs_dma_allocate(struct nv_rs_dma_context *ctx, u64 bytes, u64 alignment,
                       struct nv_rs_dma_backing *result)
{
    unsigned int i;
    size_t allocated;
    u64 last, token;
    struct nv_rs_dma_slot *s;
    if (!ctx || !result || bytes == 0 || bytes > NV_RS_DMA_MAX_BYTES ||
        alignment < PAGE_SIZE || alignment > NV_RS_DMA_MAX_BYTES ||
        !is_power_of_2(alignment)) return -EINVAL;
    allocated = max_t(size_t, (size_t)bytes, (size_t)alignment);
    mutex_lock(&ctx->lock);
    if (nv_rs_pci_is_removed(ctx->pci)) { mutex_unlock(&ctx->lock); return -ENODEV; }
    token = allocate_token();
    if (!token) { mutex_unlock(&ctx->lock); return -ENOSPC; }
    for (i = 0; i < NV_RS_DMA_SLOTS && ctx->slots[i].cpu; ++i) {}
    if (i == NV_RS_DMA_SLOTS) { mutex_unlock(&ctx->lock); return -ENOSPC; }
    s = &ctx->slots[i];
    s->cpu = dma_alloc_coherent(ctx->device, allocated, &s->dma, GFP_KERNEL);
    if (!s->cpu) { mutex_unlock(&ctx->lock); return -ENOMEM; }
    if (nv_rs_pci_is_removed(ctx->pci)) {
        dma_free_coherent(ctx->device, allocated, s->cpu, s->dma);
        memset(s, 0, sizeof(*s)); mutex_unlock(&ctx->lock); return -ENODEV;
    }
    if (((u64)s->dma & (alignment - 1)) ||
        check_add_overflow((u64)s->dma, bytes - 1, &last) || last > ctx->mask) {
        dma_free_coherent(ctx->device, allocated, s->cpu, s->dma);
        memset(s, 0, sizeof(*s)); mutex_unlock(&ctx->lock); return -ERANGE;
    }
    s->token = token;
    s->bytes = bytes; s->alignment = alignment; s->allocated = allocated; s->mapped = false;
    /* Memory may contain data from earlier allocations; initialize before any
     * caller can publish mappings or DMA descriptors referencing this backing. */
    memset(s->cpu, 0, allocated);
    *result = (struct nv_rs_dma_backing){ .token = s->token, .cpu_token = s->token,
              .bytes = bytes, .alignment = alignment, .coherent = 1 };
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_map(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                  struct nv_rs_dma_mapping *result)
{
    struct nv_rs_dma_slot *s;
    if (!ctx || !result) return -EINVAL;
    mutex_lock(&ctx->lock);
    if (nv_rs_pci_is_removed(ctx->pci)) { mutex_unlock(&ctx->lock); return -ENODEV; }
    s = lookup(ctx, b);
    if (!s || s->mapped) { mutex_unlock(&ctx->lock); return s ? -EBUSY : -EINVAL; }
    /* dma_alloc_coherent already established the actual mapping. */
    dma_wmb(); /* Publish initialized coherent backing before handing out DMA identity. */
    s->mapped = true;
    *result = (struct nv_rs_dma_mapping){.token = s->token, .address = s->dma, .bytes = s->bytes};
    mutex_unlock(&ctx->lock); return 0;
}
static int sync_range(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                      const struct nv_rs_dma_mapping *mapping, u64 offset, u64 bytes,
                      bool for_device)
{
    struct nv_rs_dma_slot *s;
    u64 end;
    if (!ctx || bytes == 0 || check_add_overflow(offset, bytes, &end)) return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || !s->mapped || !mapping_matches(s, mapping) || end > s->bytes) {
        mutex_unlock(&ctx->lock); return -EINVAL;
    }
    /* Coherent memory needs no streaming DMA sync, but ordering remains explicit.
     * Neither barrier waits for GPU work; caller must retain in-flight pins. */
    if (for_device) dma_wmb(); else dma_rmb();
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_sync_device(struct nv_rs_dma_context *c, const struct nv_rs_dma_backing *b,
                          const struct nv_rs_dma_mapping *m, u64 o, u64 n)
{ return sync_range(c, b, m, o, n, true); }
int nv_rs_dma_sync_cpu(struct nv_rs_dma_context *c, const struct nv_rs_dma_backing *b,
                       const struct nv_rs_dma_mapping *m, u64 o, u64 n)
{ return sync_range(c, b, m, o, n, false); }
int nv_rs_dma_unmap(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                    const struct nv_rs_dma_mapping *mapping)
{
    struct nv_rs_dma_slot *s;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || !s->mapped || !mapping_matches(s, mapping)) {
        mutex_unlock(&ctx->lock); return -EINVAL;
    }
    /* Logical unmap only: coherent mapping exists until release. No GPU or IOMMU
     * quiescence is implied. The owner must remove GPU PTEs and drain work first. */
    s->mapped = false;
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_release(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b)
{
    struct nv_rs_dma_slot *s;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || s->mapped) { mutex_unlock(&ctx->lock); return s ? -EBUSY : -EINVAL; }
    dma_free_coherent(ctx->device, s->allocated, s->cpu, s->dma);
    memset(s, 0, sizeof(*s)); mutex_unlock(&ctx->lock); return 0;
}

int nv_rs_dma_read(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                    u64 offset, void *destination, u64 bytes)
{
    struct nv_rs_dma_slot *s;
    u64 end;
    if (!ctx || (!destination && bytes) || check_add_overflow(offset, bytes, &end))
        return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || end > s->bytes) { mutex_unlock(&ctx->lock); return -EINVAL; }
    if (bytes) {
#if defined(CONFIG_ARM64) && !defined(NV_RS_DMA_HOST_FIXTURE)
        dma_sync_single_for_cpu(ctx->device, s->dma + offset, (size_t)bytes, DMA_FROM_DEVICE);
#endif
        dma_rmb();
        memcpy(destination, (char *)s->cpu + offset, (size_t)bytes);
    }
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_write(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                     u64 offset, const void *source, u64 bytes)
{
    struct nv_rs_dma_slot *s;
    u64 end;
    if (!ctx || (!source && bytes) || check_add_overflow(offset, bytes, &end))
        return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || end > s->bytes) { mutex_unlock(&ctx->lock); return -EINVAL; }
    if (bytes) {
        memcpy((char *)s->cpu + offset, source, (size_t)bytes);
        dma_wmb();
#if defined(CONFIG_ARM64) && !defined(NV_RS_DMA_HOST_FIXTURE)
        dma_sync_single_for_device(ctx->device, s->dma + offset, (size_t)bytes, DMA_TO_DEVICE);
#endif
    }
    mutex_unlock(&ctx->lock); return 0;
}

/* No implicit DMA ordering here: the owner must order valid/payload/GET using
 * sync_cpu/sync_device at the protocol boundaries, not before header reads. */
static int shared_word(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                       const struct nv_rs_dma_mapping *mapping, u64 offset,
                       u32 *value, bool write)
{
    struct nv_rs_dma_slot *s;
    u64 end;
    if (!ctx || !value || (offset & 3) || check_add_overflow(offset, 4ULL, &end))
        return -EINVAL;
    mutex_lock(&ctx->lock);
    if (nv_rs_pci_is_removed(ctx->pci)) { mutex_unlock(&ctx->lock); return -ENODEV; }
    s = lookup(ctx, b);
    if (!s || !s->mapped || !mapping_matches(s, mapping) || end > s->bytes) {
        mutex_unlock(&ctx->lock); return -EINVAL;
    }
    if (write) WRITE_ONCE(*(u32 *)((char *)s->cpu + offset), *value);
    else *value = READ_ONCE(*(u32 *)((char *)s->cpu + offset));
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_read_word(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                        const struct nv_rs_dma_mapping *m, u64 offset, u32 *value)
{ return shared_word(ctx, b, m, offset, value, false); }
int nv_rs_dma_write_word(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                         const struct nv_rs_dma_mapping *m, u64 offset, u32 value)
{ return shared_word(ctx, b, m, offset, &value, true); }

int nv_rs_dma_flush_sysmem(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b)
{
#if !defined(CONFIG_ARM64) && !defined(NV_RS_DMA_HOST_FIXTURE)
    if (!ctx || !b) return -EINVAL;
    /* Exact580 SYSTEM_MEMORY kbusFlushSingle path on coherent x86_64: full CPU fence only.
     * Avoids ctx->lock and the 1024-slot linear scan on every GSP RPC poll. */
    mb();
    return 0;
#else
    struct nv_rs_dma_slot *s;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || !s->mapped) { mutex_unlock(&ctx->lock); return -EINVAL; }
    /* Exact580 SYSTEM_MEMORY kbusFlushSingle path: full CPU fence, plus explicit
     * cache clean on non-coherent ARM64 SBCs (e.g. RK3588). */
    mb();
#if defined(CONFIG_ARM64) && !defined(NV_RS_DMA_HOST_FIXTURE)
    dma_sync_single_for_device(ctx->device, s->dma, (size_t)s->bytes, DMA_BIDIRECTIONAL);
#endif
    mutex_unlock(&ctx->lock); return 0;
#endif
}

void *nv_rs_dma_cpu_ptr(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                        u64 *out_bytes)
{
    struct nv_rs_dma_slot *s;
    void *ptr = NULL;
    if (!ctx || !b) return NULL;
    mutex_lock(&ctx->lock);
    s = lookup(ctx, b);
    if (s && s->mapped) {
        ptr = s->cpu;
        if (out_bytes) *out_bytes = s->bytes;
    }
    mutex_unlock(&ctx->lock);
    return ptr;
}

#ifndef NV_RS_DMA_HOST_FIXTURE
struct nv_rs_dma_radix3 {
    struct device *device;
    u64 total_pages;
    u64 data_bytes;
    struct page **pages;
    dma_addr_t *dmas;
};

int nv_rs_dma_radix3_alloc(struct nv_rs_dma_context *ctx, const void *src, u64 bytes,
                           u64 *out_root_dma, struct nv_rs_dma_radix3 **out_handle)
{
    struct nv_rs_dma_radix3 *r3;
    u64 data_pages, lvl2_pages, lvl1_pages, pt_pages, total_pages;
    u64 i, lvl1_base, lvl2_base, data_base;
    const u8 *src_bytes = (const u8 *)src;
    int err = 0;

    if (!ctx || !src || bytes == 0 || !out_root_dma || !out_handle)
        return -EINVAL;
    *out_root_dma = 0;
    *out_handle = NULL;
    if (nv_rs_pci_is_removed(ctx->pci))
        return -ENODEV;

    data_pages = (bytes + PAGE_SIZE - 1) >> PAGE_SHIFT;
    if (data_pages == 0 || ((data_pages - 1) >> 27) != 0)
        return -ERANGE;
    lvl2_pages = ((data_pages - 1) >> 9) + 1;
    lvl1_pages = ((data_pages - 1) >> 18) + 1;
    pt_pages = 1 + lvl1_pages + lvl2_pages;
    total_pages = pt_pages + data_pages;

    r3 = kzalloc(sizeof(*r3), GFP_KERNEL);
    if (!r3) return -ENOMEM;
    r3->device = get_device(ctx->device);
    r3->pages = kvcalloc((size_t)total_pages, sizeof(struct page *), GFP_KERNEL);
    r3->dmas = kvcalloc((size_t)total_pages, sizeof(dma_addr_t), GFP_KERNEL);
    if (!r3->pages || !r3->dmas) {
        kvfree(r3->pages);
        kvfree(r3->dmas);
        put_device(r3->device);
        kfree(r3);
        return -ENOMEM;
    }
    r3->total_pages = total_pages;
    r3->data_bytes = bytes;

    for (i = 0; i < total_pages; ++i) {
        struct page *pg = alloc_page(GFP_KERNEL | __GFP_ZERO);
        dma_addr_t dma;
        if (!pg) { err = -ENOMEM; goto fail; }
        dma = dma_map_page(ctx->device, pg, 0, PAGE_SIZE, DMA_TO_DEVICE);
        if (dma_mapping_error(ctx->device, dma) || (dma & ~ctx->mask)) {
            if (!dma_mapping_error(ctx->device, dma))
                dma_unmap_page(ctx->device, dma, PAGE_SIZE, DMA_TO_DEVICE);
            __free_page(pg);
            err = -EIO;
            goto fail;
        }
        r3->pages[i] = pg;
        r3->dmas[i] = dma;
    }

    lvl1_base = 1;
    lvl2_base = 1 + lvl1_pages;
    data_base = pt_pages;

    /* Copy firmware payload into data pages. */
    for (i = 0; i < data_pages; ++i) {
        u64 off = i << PAGE_SHIFT;
        size_t chunk = (size_t)min_t(u64, PAGE_SIZE, bytes - off);
        void *va = page_address(r3->pages[data_base + i]);
        memcpy(va, src_bytes + off, chunk);
    }

    /* Populate lvl2 -> data page physical DMA addresses. */
    for (i = 0; i < data_pages; ++i) {
        __le64 *tbl = (__le64 *)page_address(r3->pages[lvl2_base + (i >> 9)]);
        tbl[i & 511] = cpu_to_le64((u64)r3->dmas[data_base + i]);
    }

    /* Populate lvl1 -> lvl2 page physical DMA addresses. */
    for (i = 0; i < lvl2_pages; ++i) {
        __le64 *tbl = (__le64 *)page_address(r3->pages[lvl1_base + (i >> 9)]);
        tbl[i & 511] = cpu_to_le64((u64)r3->dmas[lvl2_base + i]);
    }

    /* Populate lvl0 -> lvl1 page physical DMA addresses. */
    {
        __le64 *tbl = (__le64 *)page_address(r3->pages[0]);
        for (i = 0; i < lvl1_pages; ++i)
            tbl[i] = cpu_to_le64((u64)r3->dmas[lvl1_base + i]);
    }

    dma_wmb();
    for (i = 0; i < total_pages; ++i)
        dma_sync_single_for_device(ctx->device, r3->dmas[i], PAGE_SIZE, DMA_TO_DEVICE);

    *out_root_dma = (u64)r3->dmas[0];
    *out_handle = r3;
    return 0;

fail:
    for (i = 0; i < total_pages; ++i) {
        if (r3->pages[i]) {
            dma_unmap_page(ctx->device, r3->dmas[i], PAGE_SIZE, DMA_TO_DEVICE);
            __free_page(r3->pages[i]);
        }
    }
    kvfree(r3->pages);
    kvfree(r3->dmas);
    put_device(r3->device);
    kfree(r3);
    return err;
}

void nv_rs_dma_radix3_free(struct nv_rs_dma_context *ctx, struct nv_rs_dma_radix3 *r3)
{
    struct device *dev;
    u64 i;
    if (!r3) return;
    dev = r3->device ? r3->device : (ctx ? ctx->device : NULL);
    if (dev && r3->pages && r3->dmas) {
        for (i = 0; i < r3->total_pages; ++i) {
            if (r3->pages[i]) {
                dma_unmap_page(dev, r3->dmas[i], PAGE_SIZE, DMA_TO_DEVICE);
                __free_page(r3->pages[i]);
            }
        }
    }
    kvfree(r3->pages);
    kvfree(r3->dmas);
    put_device(r3->device);
    kfree(r3);
}
#endif
