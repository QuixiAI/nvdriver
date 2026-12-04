// SPDX-License-Identifier: GPL-2.0
/*
 * Read-only grab of the live GPU VBIOS image (BAR0 NV_PROM_DATA) and the
 * stock PMU super-surface window (PCI resource 3) that holds the posted
 * board-object groups.  No config-space write, no register write, no reset.
 */
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/io.h>
#include <linux/vmalloc.h>
#include <linux/debugfs.h>

#define PROM_OFF 0x300000UL
#define PROM_LEN 0x80000UL

/* V100 super-surface: PCI resource 3, window around the THERM surfaces. */
#define SURF_BAR 3
#define SURF_OFF 0x00000UL
#define SURF_LEN 0x48000UL

static struct pci_dev *g_pdev;
static void __iomem *g_bar0;
static void __iomem *g_surf;
static u8 *g_buf;
static u8 *g_sbuf;
static struct debugfs_blob_wrapper g_blob;
static struct debugfs_blob_wrapper g_sblob;
static struct dentry *g_dent;
static struct dentry *g_sdent;

static int __init vbios_grab_init(void)
{
	unsigned int i;

	g_pdev = pci_get_domain_bus_and_slot(0, 0x02, 0);
	if (!g_pdev)
		return -ENODEV;

	if (pci_resource_len(g_pdev, 0) < PROM_OFF + PROM_LEN)
		goto fail_pdev;

	g_bar0 = pci_iomap(g_pdev, 0, 0);
	if (!g_bar0)
		goto fail_pdev;

	g_buf = vmalloc(PROM_LEN);
	if (!g_buf)
		goto fail_bar0;

	for (i = 0; i < PROM_LEN; i += 4) {
		u32 v = readl(g_bar0 + PROM_OFF + i);

		memcpy(g_buf + i, &v, 4);
	}
	g_blob.data = g_buf;
	g_blob.size = PROM_LEN;
	g_dent = debugfs_create_blob("vbios_prom", 0400, NULL, &g_blob);

	/* Resource 3 is the 32 MiB PMU super-surface aperture. */
	if (pci_resource_len(g_pdev, SURF_BAR) >= SURF_OFF + SURF_LEN) {
		g_surf = pci_iomap_range(g_pdev, SURF_BAR, SURF_OFF, SURF_LEN);
		if (g_surf) {
			g_sbuf = vmalloc(SURF_LEN);
			if (g_sbuf) {
				for (i = 0; i < SURF_LEN; i += 4) {
					u32 v = readl(g_surf + i);

					memcpy(g_sbuf + i, &v, 4);
				}
				g_sblob.data = g_sbuf;
				g_sblob.size = SURF_LEN;
				g_sdent = debugfs_create_blob("bar2_surface", 0400,
							      NULL, &g_sblob);
			}
		}
	}

	pr_info("vbios_grab: prom=%u surf=%u (debugfs prom=%s surf=%s)\n",
		PROM_LEN, SURF_LEN, g_dent ? "yes" : "no",
		g_sdent ? "yes" : "no");
	return 0;

fail_bar0:
	pci_iounmap(g_pdev, g_bar0);
	g_bar0 = NULL;
fail_pdev:
	pci_dev_put(g_pdev);
	g_pdev = NULL;
	return -ENOMEM;
}

static void __exit vbios_grab_exit(void)
{
	debugfs_remove(g_sdent);
	debugfs_remove(g_dent);
	vfree(g_sbuf);
	vfree(g_buf);
	if (g_surf)
		pci_iounmap(g_pdev, g_surf);
	pci_iounmap(g_pdev, g_bar0);
	pci_dev_put(g_pdev);
	pr_info("vbios_grab: unloaded\n");
}

module_init(vbios_grab_init);
module_exit(vbios_grab_exit);

MODULE_LICENSE("GPL");
MODULE_DESCRIPTION("Read-only VBIOS PROM and PMU super-surface grab");
