/* Host fixtures for the actual PCI adapter source; no physical device access. */
#include <stdint.h>
#include <stdbool.h>
#include <stdlib.h>
#include <stddef.h>
#include <string.h>
#include <limits.h>
#include <errno.h>
#include <assert.h>
typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;
typedef uint64_t resource_size_t;
#define __iomem
#define GFP_KERNEL 0
#define IORESOURCE_MEM 0x200
#define PCI_BASE_CLASS_DISPLAY 3
#define PCIBIOS_SUCCESSFUL 0
#define PCI_DEVFN(slot,function) (((slot)<<3)|(function))
#define DMA_BIT_MASK(bits) ((bits)==64?UINT64_MAX:((1ULL<<(bits))-1))
#define READ_ONCE(v) (v)
#define WRITE_ONCE(v,n) ((v)=(n))
#define container_of(ptr,type,field) ((type*)((char*)(ptr)-offsetof(type,field)))
struct mutex {int placeholder;};
static void mutex_init(struct mutex*m){(void)m;}
static void mutex_lock(struct mutex*m){(void)m;}
static void mutex_unlock(struct mutex*m){(void)m;}
typedef struct { bool held; } raw_spinlock_t;
#define raw_spin_lock_init(lock) ((lock)->held = false)
#define raw_spin_lock_irqsave(lock, flags) do { \
    assert(!(lock)->held); (lock)->held = true; (flags) = 1; \
} while (0)
#define raw_spin_unlock_irqrestore(lock, flags) do { \
    assert((lock)->held && (flags) == 1); (lock)->held = false; \
} while (0)
/* RCU: read-side sections must be balanced, and a grace period may not start inside one
 * (single-threaded, so that is the whole contract the fixtures can check). */
static int rcu_readers;static unsigned int rcu_grace_periods,rcu_mmio,unmap_grace_period;
static void rcu_read_lock(void){rcu_readers++;}
static void rcu_read_unlock(void){assert(rcu_readers>0);rcu_readers--;}
static void synchronize_rcu(void){assert(rcu_readers==0);rcu_grace_periods++;}
struct kref {unsigned int count;};
static void kref_init(struct kref*k){k->count=1;}
static bool kref_get_unless_zero(struct kref*k){if(!k->count)return false;k->count++;return true;}
static void kref_put(struct kref*k,void(*release)(struct kref*)){assert(k->count);if(!--k->count)release(k);}
struct device {u64 mask;};
struct pci_driver {const char *name;};
struct pci_dev {struct pci_driver *driver;unsigned int vendor,class,domain,bus,slot,function;struct device dev;int references,enables,region,mappings;bool disconnected,master;resource_size_t start,length;unsigned long flags;};
static int fail_at,allocations,warnings;
static struct pci_dev *current,*lookup_device;
static unsigned int lookup_calls,lookup_gets,lookup_puts,mmio_reads,mmio_writes;
#ifndef NV_RS_PCI_MOCK_MMIO_DWORDS
#define NV_RS_PCI_MOCK_MMIO_DWORDS 1024
#endif
static u32 mmio[NV_RS_PCI_MOCK_MMIO_DWORDS],config_space[1024];
static unsigned int config_reads;
static int config_read_error;
/* Mock FLR + post-FLR BAR0 gate state for Hopper+/GA100 probe/remove/reset_done fixtures. */
typedef struct { int v; } atomic_t;
static void atomic_set(atomic_t *a, int v){a->v=v;}
static int atomic_read(const atomic_t *a){return a->v;}
static void atomic_inc(atomic_t *a){a->v++;}
static void atomic_dec(atomic_t *a){a->v--;}
#define THIS_MODULE ((void*)1)
#define PCI_VENDOR_ID 0x00u
static int mock_module_refs;
static bool mock_module_available=true;
static bool try_module_get(void *m){(void)m;if(!mock_module_available)return false;mock_module_refs++;return true;}
static void module_put(void *m){(void)m;mock_module_refs--;assert(mock_module_refs>=0);}
static int mock_save_rc,mock_flr_rc,mock_vid_rc,mock_cfg2b8_rc;
static unsigned int mock_save_calls,mock_flr_calls,mock_restore_calls,mock_msleeps;
static u64 mock_slept_ms,mock_bar0_read_min_slept_ms=UINT64_MAX;
static u16 mock_vendor_id=0x10deu;
static u32 mock_cfg2b8=0,mock_cfg2b8_during_poll=(1u<<24);
static u32 mock_wpr2_hi,mock_fsp_done=0xffu,mock_fsp_transient=0;
static unsigned int mock_vid_ready_after,mock_vid_reads;
static unsigned int mock_cfg2b8_ready_after,mock_cfg2b8_reads;
static unsigned int mock_fsp_ready_after,mock_fsp_reads;
static bool mock_flr_clears_gate,mock_post_flr_active;
static u32 mock_post_flr_boot42;
static void msleep(unsigned int ms){mock_msleeps++;mock_slept_ms+=ms;}
static int pci_save_state(struct pci_dev *p){(void)p;mock_save_calls++;return mock_save_rc;}
static void pci_restore_state(struct pci_dev *p){(void)p;mock_restore_calls++;}
static int pcie_reset_flr(struct pci_dev *p, bool probe){
    (void)p;assert(!probe);mock_flr_calls++;
    mock_post_flr_active=true;
    mock_bar0_read_min_slept_ms=UINT64_MAX;
    mock_vid_reads=0;mock_cfg2b8_reads=0;mock_fsp_reads=0;
    if(!mock_flr_rc && mock_flr_clears_gate){
        mock_wpr2_hi=0;mock_fsp_done=0xffu;
        if(mock_post_flr_boot42)mmio[0xa00/4]=mock_post_flr_boot42;
    }
    return mock_flr_rc;
}
static int pci_read_config_word(struct pci_dev *p, unsigned int offset, u16 *value){
    (void)p;assert(offset==PCI_VENDOR_ID);
    if(mock_vid_rc){*value=0xffffu;return mock_vid_rc;}
    mock_vid_reads++;
    if(mock_post_flr_active && mock_vid_reads<=mock_vid_ready_after){*value=0xffffu;return 0;}
    *value=mock_vendor_id;
    return 0;
}
static u32 nv_rs_mock_high_bar0_read(u32 off){
    if(off==0x001fa828u)return mock_wpr2_hi;
    if(off==0x00ad00bcu || off==0x000200bcu){
        if(mock_post_flr_active){
            mock_fsp_reads++;
            if(mock_fsp_reads<=mock_fsp_ready_after)return mock_fsp_transient;
        }
        return mock_fsp_done;
    }
    return 0;
}
#define WARN_ON_ONCE(v) ((v)?(++warnings,true):false)
static void *kzalloc(size_t n,int flags){(void)flags;if(fail_at==1)return NULL;void*p=calloc(1,n);if(p)allocations++;return p;}
static void kfree(void*p){if(p){allocations--;free(p);}}
static struct pci_dev*pci_dev_get(struct pci_dev*p){p->references++;return p;}
static void pci_dev_put(struct pci_dev*p){assert(p->references>1);p->references--;if(p==lookup_device)lookup_puts++;}
static struct pci_dev*pci_get_domain_bus_and_slot(int domain,unsigned int bus,unsigned int devfn){
 assert(domain>=0&&bus<=255&&devfn<=255);lookup_calls++;
 if(!lookup_device || lookup_device->domain!=(unsigned int)domain || lookup_device->bus!=bus || PCI_DEVFN(lookup_device->slot,lookup_device->function)!=devfn)return NULL;
 lookup_gets++;return pci_dev_get(lookup_device);
}
static int pci_read_config_dword(struct pci_dev*p,unsigned int offset,u32*value){
 if(offset==0x2b8u && p!=lookup_device){
  if(mock_cfg2b8_rc){*value=UINT32_MAX;return mock_cfg2b8_rc;}
  if(mock_post_flr_active){
   mock_cfg2b8_reads++;
   if(mock_cfg2b8_reads<=mock_cfg2b8_ready_after){*value=mock_cfg2b8_during_poll;return 0;}
  }
  *value=mock_cfg2b8;return 0;
 }
 assert(p==lookup_device&&offset<=0xffc&&!(offset&3));config_reads++;
 *value=config_read_error?UINT32_MAX:config_space[offset/4];return config_read_error;
}
static unsigned long pci_resource_flags(struct pci_dev*p,int bar){(void)bar;return p->flags;}
static resource_size_t pci_resource_start(struct pci_dev*p,int bar){(void)bar;return p->start;}
static resource_size_t pci_resource_len(struct pci_dev*p,int bar){(void)bar;return p->length;}
static int pci_enable_device_mem(struct pci_dev*p){if(fail_at==2)return -EIO;p->enables++;return 0;}
static void pci_disable_device(struct pci_dev*p){assert(p->enables);p->enables--;}
static int pci_request_region(struct pci_dev*p,int bar,const char*name){(void)bar;(void)name;if(fail_at==3||p->region)return -EBUSY;p->region=1;return 0;}
static void pci_release_region(struct pci_dev*p,int bar){(void)bar;assert(p->region);p->region=0;}
static void*pci_iomap(struct pci_dev*p,int bar,int length){(void)bar;(void)length;if(fail_at==4)return NULL;p->mappings++;return mmio;}
/* A partial mapping of one BAR; the mock has a single window. */
static void*pci_iomap_range(struct pci_dev*p,int bar,unsigned long offset,unsigned long length){(void)offset;return pci_iomap(p,bar,(int)length);}
/* unmap_grace_period: grace periods completed before the latest unmap. */
static void pci_iounmap(struct pci_dev*p,void*mem){assert(mem==mmio&&p->mappings);p->mappings--;unmap_grace_period=rcu_grace_periods;}
static int dma_set_mask_and_coherent(struct device*d,u64 mask){if(fail_at==5)return -EIO;d->mask=mask;return 0;}
static bool pci_dev_is_disconnected(struct pci_dev*p){return p->disconnected;}
static void pci_set_master(struct pci_dev*p){p->master=true;}
static void pci_clear_master(struct pci_dev*p){p->master=false;}
#ifdef NV_RS_PCI_MOCK_FALCON
static u32 nv_rs_fixture_mmio_read(const u32 *address);
#endif
static u32 readl(const void *address)
{
    mmio_reads++;
    if (rcu_readers) rcu_mmio++;
    assert(address >= (void *)mmio && (const char *)address < (const char *)mmio + sizeof mmio);
#ifdef NV_RS_PCI_MOCK_FALCON
    return nv_rs_fixture_mmio_read(address);
#else
    return *(const u32 *)address;
#endif
}
static void writel(u32 value,void*address){mmio_writes++;if(rcu_readers)rcu_mmio++;assert(address>=(void*)mmio&&(char*)address<(char*)mmio+sizeof mmio);*(u32*)address=value;}
