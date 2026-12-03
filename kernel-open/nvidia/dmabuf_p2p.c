// SPDX-License-Identifier: GPL-2.0
/*
 * Native Linux dma-buf + P2PDMA export over GPU BAR1/VRAM bus addresses.
 *
 * Enables zero-copy GPUDirect RDMA (Mellanox ConnectX NICs), GPUDirect Storage
 * (NVMe), and PCIe FPGA DMA directly into nvidia_rs.ko VRAM apertures without
 * proprietary nvidia-peermem or out-of-tree MOFED patches.
 */
#include <linux/dma-buf.h>
#include <linux/dma-mapping.h>
#include <linux/err.h>
#include <linux/math64.h>
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/scatterlist.h>
#include <linux/slab.h>
#include <linux/version.h>
#include "dmabuf_p2p.h"

#if LINUX_VERSION_CODE >= KERNEL_VERSION(6, 13, 0)
MODULE_IMPORT_NS("DMA_BUF");
#elif LINUX_VERSION_CODE >= KERNEL_VERSION(5, 16, 0)
MODULE_IMPORT_NS(DMA_BUF);
#endif

struct nv_rs_dmabuf_priv {
    struct pci_dev *pdev;
    phys_addr_t bar1_phys;
    u64 size;
};

static int nv_rs_dmabuf_attach(struct dma_buf *dmabuf,
                               struct dma_buf_attachment *attachment)
{
    (void)dmabuf;
    if (!attachment || !attachment->dev)
        return -EINVAL;
    return 0;
}

static void nv_rs_dmabuf_detach(struct dma_buf *dmabuf,
                                struct dma_buf_attachment *attachment)
{
    (void)dmabuf;
    (void)attachment;
}

#define NV_RS_DMABUF_MAX_SEG_BYTES (2ULL << 30)

static struct sg_table *nv_rs_dmabuf_map(struct dma_buf_attachment *attachment,
                                         enum dma_data_direction dir)
{
    struct nv_rs_dmabuf_priv *priv = attachment->dmabuf->priv;
    struct sg_table *sgt;
    struct scatterlist *sg;
    u64 nents64, remaining, offset;
    unsigned int nents, mapped = 0;
    int err;

    nents64 = DIV_ROUND_UP_ULL(priv->size, NV_RS_DMABUF_MAX_SEG_BYTES);
    if (nents64 == 0 || nents64 > (u64)UINT_MAX)
        return ERR_PTR(-EINVAL);
    nents = (unsigned int)nents64;

    sgt = kzalloc(sizeof(*sgt), GFP_KERNEL);
    if (!sgt)
        return ERR_PTR(-ENOMEM);

    err = sg_alloc_table(sgt, nents, GFP_KERNEL);
    if (err) {
        kfree(sgt);
        return ERR_PTR(err);
    }

    remaining = priv->size;
    offset = 0;
    for (sg = sgt->sgl; sg && remaining > 0; sg = sg_next(sg)) {
        u64 chunk = remaining > NV_RS_DMABUF_MAX_SEG_BYTES ? NV_RS_DMABUF_MAX_SEG_BYTES : remaining;
        dma_addr_t dma_addr = dma_map_resource(attachment->dev,
                                               priv->bar1_phys + (phys_addr_t)offset,
                                               (size_t)chunk, dir, DMA_ATTR_SKIP_CPU_SYNC);
        if (dma_mapping_error(attachment->dev, dma_addr)) {
            struct scatterlist *unmap_sg;
            unsigned int idx = 0;
            for (unmap_sg = sgt->sgl; unmap_sg && idx < mapped; unmap_sg = sg_next(unmap_sg), idx++) {
                dma_unmap_resource(attachment->dev, sg_dma_address(unmap_sg),
                                   sg_dma_len(unmap_sg), dir, DMA_ATTR_SKIP_CPU_SYNC);
            }
            sg_free_table(sgt);
            kfree(sgt);
            return ERR_PTR(-EIO);
        }
        sg_dma_address(sg) = dma_addr;
        sg_dma_len(sg) = (unsigned int)chunk;
        offset += chunk;
        remaining -= chunk;
        mapped++;
    }

    sgt->nents = mapped;
    return sgt;
}

static void nv_rs_dmabuf_unmap(struct dma_buf_attachment *attachment,
                               struct sg_table *sgt,
                               enum dma_data_direction dir)
{
    struct scatterlist *sg;
    int i;
    if (!sgt)
        return;
    for_each_sgtable_dma_sg(sgt, sg, i) {
        dma_unmap_resource(attachment->dev, sg_dma_address(sg),
                           sg_dma_len(sg), dir, DMA_ATTR_SKIP_CPU_SYNC);
    }
    sg_free_table(sgt);
    kfree(sgt);
}

static void nv_rs_dmabuf_release(struct dma_buf *dmabuf)
{
    struct nv_rs_dmabuf_priv *priv = dmabuf->priv;
    if (priv) {
        pci_dev_put(priv->pdev);
        kfree(priv);
    }
}

static const struct dma_buf_ops nv_rs_dmabuf_ops = {
    .attach = nv_rs_dmabuf_attach,
    .detach = nv_rs_dmabuf_detach,
    .map_dma_buf = nv_rs_dmabuf_map,
    .unmap_dma_buf = nv_rs_dmabuf_unmap,
    .release = nv_rs_dmabuf_release,
};

/*
 * Trusted kernel API. BAR1 runs in physical mode, so bar1_offset is a raw VRAM address:
 * nothing here checks ownership, takes a reference on the backing allocation or applies the
 * P2P policy. Never pass a userspace-chosen offset (the RM ioctl path is gated by
 * dmabuf_export_raw_bar1 in rmapi_node.c). The same holds for nv_rs_p2p_get_pages, which
 * is reachable only from kernel modules (nvidia_rs_peermem's nv_rs_peermem_acquire_bar1).
 */
struct dma_buf *nv_rs_dmabuf_export_bar1(struct pci_dev *pdev,
                                         u64 bar1_offset,
                                         u64 size)
{
    DEFINE_DMA_BUF_EXPORT_INFO(exp_info);
    struct nv_rs_dmabuf_priv *priv;
    resource_size_t bar1_start, bar1_len;
    struct dma_buf *dmabuf;

    if (!pdev || size == 0 || (size & (PAGE_SIZE - 1)) || (bar1_offset & (PAGE_SIZE - 1)))
        return ERR_PTR(-EINVAL);

    bar1_start = pci_resource_start(pdev, 1);
    bar1_len = pci_resource_len(pdev, 1);
    if (!bar1_start || bar1_offset >= (u64)bar1_len || size > (u64)bar1_len - bar1_offset)
        return ERR_PTR(-ERANGE);

    priv = kzalloc(sizeof(*priv), GFP_KERNEL);
    if (!priv)
        return ERR_PTR(-ENOMEM);

    priv->pdev = pci_dev_get(pdev);
    priv->bar1_phys = bar1_start + (resource_size_t)bar1_offset;
    priv->size = size;

    exp_info.ops = &nv_rs_dmabuf_ops;
    exp_info.size = size;
    exp_info.flags = O_RDWR | O_CLOEXEC;
    exp_info.priv = priv;

    dmabuf = dma_buf_export(&exp_info);
    if (IS_ERR(dmabuf)) {
        pci_dev_put(priv->pdev);
        kfree(priv);
    }
    return dmabuf;
}
EXPORT_SYMBOL_GPL(nv_rs_dmabuf_export_bar1);

int nv_rs_dmabuf_export_bar1_fd(struct pci_dev *pdev,
                                u64 bar1_offset,
                                u64 size)
{
    struct dma_buf *dmabuf;
    int fd;

    dmabuf = nv_rs_dmabuf_export_bar1(pdev, bar1_offset, size);
    if (IS_ERR(dmabuf))
        return PTR_ERR(dmabuf);

    fd = dma_buf_fd(dmabuf, O_RDWR | O_CLOEXEC);
    if (fd < 0)
        dma_buf_put(dmabuf);
    return fd;
}
EXPORT_SYMBOL_GPL(nv_rs_dmabuf_export_bar1_fd);

int nv_rs_p2p_get_pages(struct pci_dev *pdev,
                        u64 bar1_offset,
                        u64 length,
                        struct nv_rs_p2p_page_table **page_table)
{
    resource_size_t bar1_start, bar1_len;
    struct nv_rs_p2p_page_table *pt;
    u64 count, i;

    if (!pdev || !page_table || length == 0)
        return -EINVAL;
    if ((bar1_offset & (NV_RS_P2P_PAGE_SIZE_64KB - 1)) ||
        (length & (NV_RS_P2P_PAGE_SIZE_64KB - 1)))
        return -EINVAL;

    bar1_start = pci_resource_start(pdev, 1);
    bar1_len = pci_resource_len(pdev, 1);
    if (!bar1_start || bar1_offset >= (u64)bar1_len || length > (u64)bar1_len - bar1_offset)
        return -ERANGE;

    count = length / NV_RS_P2P_PAGE_SIZE_64KB;
    if (count == 0 || count > (1ULL << 20))
        return -EINVAL;

    pt = kzalloc(sizeof(*pt), GFP_KERNEL);
    if (!pt)
        return -ENOMEM;

    pt->pages = kcalloc((size_t)count, sizeof(struct nv_rs_p2p_page *), GFP_KERNEL);
    if (!pt->pages) {
        kfree(pt);
        return -ENOMEM;
    }

    pt->version = 0x00010000u;
    pt->page_size = NV_RS_P2P_PAGE_SIZE_64KB;
    pt->entries = (u32)count;

    for (i = 0; i < count; i++) {
        pt->pages[i] = kzalloc(sizeof(struct nv_rs_p2p_page), GFP_KERNEL);
        if (!pt->pages[i]) {
            pt->entries = (u32)i;
            nv_rs_p2p_free_page_table(pt);
            return -ENOMEM;
        }
        pt->pages[i]->physical_address =
            (u64)bar1_start + bar1_offset + i * NV_RS_P2P_PAGE_SIZE_64KB;
        pt->pages[i]->registers_volatile = 0;
    }

    *page_table = pt;
    return 0;
}
EXPORT_SYMBOL_GPL(nv_rs_p2p_get_pages);

int nv_rs_p2p_free_page_table(struct nv_rs_p2p_page_table *page_table)
{
    u32 i;
    if (!page_table)
        return -EINVAL;
    if (page_table->pages) {
        for (i = 0; i < page_table->entries; i++)
            kfree(page_table->pages[i]);
        kfree(page_table->pages);
    }
    kfree(page_table);
    return 0;
}
EXPORT_SYMBOL_GPL(nv_rs_p2p_free_page_table);

int nv_rs_p2p_put_pages(struct nv_rs_p2p_page_table *page_table)
{
    return nv_rs_p2p_free_page_table(page_table);
}
EXPORT_SYMBOL_GPL(nv_rs_p2p_put_pages);
