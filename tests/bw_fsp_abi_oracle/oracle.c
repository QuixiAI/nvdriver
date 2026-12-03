/*
 * SPDX-License-Identifier: MIT
 *
 * Offline C ABI oracle for Blackwell GB202 FSP COT v2, GSP-FMC, LIBOS 3 WPR
 * metadata, and register definitions compiled directly against MIT-licensed
 * open-gpu-kernel-modules 580.178.04 headers.
 *
 * Emits golden binary fixtures and Rust layout constants so Rust unit tests
 * prove 100% byte-for-byte parity before any live GPU touch.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "nvtypes.h"
#include "nvmisc.h"
#include "fsp/fsp_emem_channels.h"
#include "fsp/fsp_mctp_format.h"
#include "fsp/fsp_nvdm_format.h"
#include "fsp/nvdm_payload_cmd_response.h"
#include "fsp/fsp_caps_query_rpc.h"
#include "fsp/fsp_clock_boost_rpc.h"
#include "gpu/fsp/kern_fsp_cot_payload.h"
#include "gpu/fsp/kern_fsp_retval.h"
#include "gsp/gspifpub.h"
#include "gsp/gsp_fw_wpr_meta.h"
#include "gpu/gsp/gsp_fw_heap.h"
#include "rmRiscvUcode.h"
#include "libos_init_args.h"

#include "published/hopper/gh100/dev_fsp_pri.h"
#include "published/blackwell/gb202/dev_therm.h"
#include "published/blackwell/gb202/dev_therm_addendum.h"
#include "published/blackwell/gb202/dev_xtl_ep_pcfg_gpu.h"
#include "published/blackwell/gb10b/dev_fbhub.h"
#include "published/blackwell/gb100/dev_gsp.h"
#define NV_PGSP_BASE_GH100 0x00110000U
#include "published/hopper/gh100/dev_xtl_ep_pri.h"
#include "published/ampere/ga102/dev_gc6_island.h"
#include "published/ampere/ga102/dev_gc6_island_addendum.h"
#include "published/hopper/gh100/dev_falcon_v4.h"
#include "published/hopper/gh100/dev_riscv_pri.h"
#include "published/hopper/gh100/dev_gc6_island.h"
#include "published/hopper/gh100/dev_gc6_island_addendum.h"


extern size_t probe_sizeof_gsp_system_info(void);
extern size_t probe_off_sysinfo_pci_mirror_base(void);
extern size_t probe_off_sysinfo_pci_mirror_size(void);
extern size_t probe_off_sysinfo_64b_bar0(void);
extern size_t probe_off_sysinfo_sys_timer_offset_ns(void);
extern size_t probe_off_sysinfo_clock_boost(void);
extern size_t probe_off_sysinfo_host_page_size(void);

/* Exact helpers mirroring kern_fsp_gh100.c and kernel_gsp.c */
static NvU32 create_mctp_hdr(NvU8 som, NvU8 eom, NvU8 seid, NvU8 seq)
{
    return REF_NUM(MCTP_HEADER_SOM, som) |
           REF_NUM(MCTP_HEADER_EOM, eom) |
           REF_NUM(MCTP_HEADER_SEID, seid) |
           REF_NUM(MCTP_HEADER_SEQ, seq);
}

static NvU32 create_nvdm_hdr(NvU32 nvdmType)
{
    return REF_DEF(MCTP_MSG_HEADER_TYPE, _VENDOR_PCI) |
           REF_DEF(MCTP_MSG_HEADER_VENDOR_ID, _NV) |
           REF_NUM(MCTP_MSG_HEADER_NVDM_TYPE, nvdmType);
}

static NvU64 gen_init_arg_id(const char *name)
{
    NvU64 id = 0;
    for (NvU32 i = 0; i < 8 && name[i] != 0; ++i) {
        id = (id << 8) | (NvU8)name[i];
    }
    return id;
}

static void read_exact(const char *path, void *dst, size_t expected)
{
    FILE *fp = fopen(path, "rb");
    if (!fp) {
        fprintf(stderr, "failed to open %s\n", path);
        exit(1);
    }
    size_t n = fread(dst, 1, expected, fp);
    int extra = fgetc(fp);
    fclose(fp);
    if (n != expected || extra != EOF) {
        fprintf(stderr, "%s: expected %zu bytes, got %zu (extra=%d)\n", path, expected, n, extra);
        exit(1);
    }
}

static void write_bin(const char *dir, const char *name, const void *buf, size_t len)
{
    char path[512];
    snprintf(path, sizeof(path), "%s/%s", dir, name);
    FILE *fp = fopen(path, "wb");
    if (!fp) {
        fprintf(stderr, "failed to write %s\n", path);
        exit(1);
    }
    if (fwrite(buf, 1, len, fp) != len) {
        fprintf(stderr, "short write to %s\n", path);
        fclose(fp);
        exit(1);
    }
    fclose(fp);
}

/* Compile-time assertions on critical ABI sizes */
_Static_assert(sizeof(MCTP_HEADER) == 7, "MCTP_HEADER must be 7 bytes");
_Static_assert(sizeof(NVDM_PAYLOAD_COT) == 860, "NVDM_PAYLOAD_COT must be 860 bytes");
_Static_assert(sizeof(NVDM_PAYLOAD_COMMAND_RESPONSE) == 12, "NVDM_PAYLOAD_COMMAND_RESPONSE must be 12 bytes");
_Static_assert(sizeof(FSP_CAPS_QUERY_RPC_PAYLOAD_PARAMS) == 1, "FSP_CAPS_QUERY_RPC_PAYLOAD_PARAMS must be 1 byte");
_Static_assert(sizeof(FSP_CLOCK_BOOST_RPC_PAYLOAD_PARAMS) == 1, "FSP_CLOCK_BOOST_RPC_PAYLOAD_PARAMS must be 1 byte");
_Static_assert(sizeof(GspFwWprMeta) == 256, "GspFwWprMeta must be 256 bytes");
_Static_assert(sizeof(RM_RISCV_UCODE_DESC) == 84, "RM_RISCV_UCODE_DESC must be 84 bytes");
_Static_assert(sizeof(LibosMemoryRegionInitArgument) == 32, "LibosMemoryRegionInitArgument must be 32 bytes");

int main(int argc, char **argv)
{
    if (argc != 3) {
        fprintf(stderr, "usage: %s <bindata_dir> <out_dir>\n", argv[0]);
        return 2;
    }
    const char *bindata_dir = argv[1];
    const char *out_dir = argv[2];

    char path[512];
    uint8_t hash384[48];
    uint8_t sig96[96];
    uint8_t pkey97[97];
    RM_RISCV_UCODE_DESC desc;

    snprintf(path, sizeof(path), "%s/gsp_fmc_gfw_prod_hash.bin", bindata_dir);
    read_exact(path, hash384, sizeof(hash384));
    snprintf(path, sizeof(path), "%s/gsp_fmc_gfw_prod_sig.bin", bindata_dir);
    read_exact(path, sig96, sizeof(sig96));
    snprintf(path, sizeof(path), "%s/gsp_fmc_gfw_prod_pkey.bin", bindata_dir);
    read_exact(path, pkey97, sizeof(pkey97));
    snprintf(path, sizeof(path), "%s/gsp_rm_boot_desc_prod.bin", bindata_dir);
    read_exact(path, &desc, sizeof(desc));

    /* Canonical 52-bit DMA test addresses (above 47-bit boundary to prove 52-bit fidelity) */
    const uint64_t fmc_dma          = 0x000a123456789000ULL;
    const uint64_t boot_params_dma  = 0x000b987654321000ULL;
    const uint64_t wpr_meta_dma     = 0x000c112233445000ULL;
    const uint64_t libos_args_dma   = 0x000d556677889000ULL;
    const uint64_t radix3_elf_dma   = 0x000e102030405000ULL;
    const uint64_t bootloader_dma   = 0x000f0a0b0c0d0000ULL;
    const uint64_t signature_dma    = 0x0009fedcba987000ULL;
    const uint64_t fb_size_96g      = 97887ULL << 20; /* RTX PRO 6000 Blackwell 97,887 MiB */
    const uint64_t fw_elf_size      = 0x4783000ULL;   /* gsp_ga10x.bin .fwimage */
    const uint64_t boot_bin_size    = 217088ULL;      /* GspRmBoot_GB202 PROD */
    const uint64_t sig_size         = 0x1000ULL;      /* .fwsignature_gb20x */

    /* PMU self-init reserved memory (kern_pmu.c + g_kern_pmu_nvoc.h) */
    const uint32_t pmu_reserved =
        (uint32_t)NV_ALIGN_UP64(0x900000ULL + 0x1000000ULL + 0x1000ULL, 128ULL << 10);
    /* FRTS vidmem offset from end of FB (kern_fsp_gh100.c + mem_mgr_gb100.c) */
    const uint64_t frts_vidmem_off = NV_ALIGN_UP64(0x220000ULL + (uint64_t)pmu_reserved, 0x200000ULL);
    const uint32_t frts_size =
        NV_PGC6_AON_FRTS_INPUT_WPR_SIZE_SECURE_SCRATCH_GROUP_03_0_WPR_SIZE_1MB_IN_4K << 12;

    /* 1. Build NVDM_PAYLOAD_COT v2 + MCTP/NVDM single-packet wire frame */
    NVDM_PAYLOAD_COT cot;
    memset(&cot, 0, sizeof(cot));
    cot.version = 2;
    cot.size = (NvU16)sizeof(NVDM_PAYLOAD_COT);
    cot.gspFmcSysmemOffset = fmc_dma;
    cot.frtsSysmemOffset = 0;
    cot.frtsSysmemSize = 0;
    cot.frtsVidmemOffset = frts_vidmem_off;
    cot.frtsVidmemSize = frts_size;
    memcpy(cot.hash384, hash384, sizeof(hash384));
    memcpy(cot.publicKey, pkey97, sizeof(pkey97));
    memcpy(cot.signature, sig96, sizeof(sig96));
    cot.gspBootArgsSysmemOffset = boot_params_dma;

    uint8_t cot_pkt[8 + sizeof(NVDM_PAYLOAD_COT)];
    memset(cot_pkt, 0, sizeof(cot_pkt));
    uint32_t mctp_hdr = create_mctp_hdr(1, 1, 0, 0);
    uint32_t nvdm_hdr = create_nvdm_hdr(NVDM_TYPE_COT);
    memcpy(cot_pkt + 0, &mctp_hdr, 4);
    memcpy(cot_pkt + 4, &nvdm_hdr, 4);
    memcpy(cot_pkt + 8, &cot, sizeof(cot));
    write_bin(out_dir, "cot_v2_packet.bin", cot_pkt, sizeof(cot_pkt));

    /* 2. Build NVDM_TYPE_FSP_RESPONSE OK packet (20 bytes) */
    uint8_t rsp_pkt[8 + sizeof(NVDM_PAYLOAD_COMMAND_RESPONSE)];
    memset(rsp_pkt, 0, sizeof(rsp_pkt));
    uint32_t rsp_mctp = create_mctp_hdr(1, 1, 0, 0);
    uint32_t rsp_nvdm = create_nvdm_hdr(NVDM_TYPE_FSP_RESPONSE);
    NVDM_PAYLOAD_COMMAND_RESPONSE rsp;
    memset(&rsp, 0, sizeof(rsp));
    rsp.taskId = 2;
    rsp.commandNvdmType = NVDM_TYPE_COT;
    rsp.errorCode = FSP_OK;
    memcpy(rsp_pkt + 0, &rsp_mctp, 4);
    memcpy(rsp_pkt + 4, &rsp_nvdm, 4);
    memcpy(rsp_pkt + 8, &rsp, sizeof(rsp));
    write_bin(out_dir, "fsp_response_ok.bin", rsp_pkt, sizeof(rsp_pkt));

    /* Verify kern_fsp.c receive-side byte slicing matches MCTP_HEADER (7 B) */
    if (rsp_pkt[sizeof(MCTP_HEADER)] != NVDM_TYPE_FSP_RESPONSE) {
        fprintf(stderr, "MCTP_HEADER offset mismatch!\n");
        return 1;
    }
    NVDM_PAYLOAD_COMMAND_RESPONSE rsp_check;
    memcpy(&rsp_check, rsp_pkt + sizeof(MCTP_HEADER) + 1, sizeof(rsp_check));
    if (rsp_check.taskId != 2 || rsp_check.commandNvdmType != NVDM_TYPE_COT || rsp_check.errorCode != 0) {
        fprintf(stderr, "FSP response decode check failed!\n");
        return 1;
    }

    /* 3. Build GSP_FMC_BOOT_PARAMS */
    GSP_FMC_BOOT_PARAMS fmc_params;
    memset(&fmc_params, 0, sizeof(fmc_params));
    fmc_params.bootGspRmParams.target = GSP_DMA_TARGET_COHERENT_SYSTEM;
    fmc_params.bootGspRmParams.gspRmDescSize = (NvU32)sizeof(GspFwWprMeta);
    fmc_params.bootGspRmParams.gspRmDescOffset = wpr_meta_dma;
    fmc_params.bootGspRmParams.bIsGspRmBoot = NV_TRUE;
    fmc_params.gspRmParams.target = GSP_DMA_TARGET_COHERENT_SYSTEM;
    fmc_params.gspRmParams.bootArgsOffset = libos_args_dma;
    write_bin(out_dir, "gsp_fmc_boot_params.bin", &fmc_params, sizeof(fmc_params));

    /* 4. Build GB202 GspFwWprMeta (LIBOS 3, 96 GiB FB) */
    const uint32_t mem_size_gb = (uint32_t)(NV_ALIGN_UP64(fb_size_96g, 1ULL << 30) >> 30);
    uint64_t heap_size = (uint64_t)GSP_FW_HEAP_PARAM_OS_SIZE_LIBOS3_BAREMETAL +
                         (uint64_t)GSP_FW_HEAP_PARAM_BASE_RM_SIZE_GH100 +
                         NV_ALIGN_UP64((uint64_t)GSP_FW_HEAP_PARAM_SIZE_PER_GB * mem_size_gb, 1ULL << 20) +
                         NV_ALIGN_UP64((uint64_t)GSP_FW_HEAP_PARAM_CLIENT_ALLOC_SIZE, 1ULL << 20);
    if (heap_size < (88ULL << 20)) heap_size = (88ULL << 20);
    if (heap_size > (280ULL << 20)) heap_size = (280ULL << 20);

    GspFwWprMeta wpr;
    memset(&wpr, 0, sizeof(wpr));
    wpr.vgaWorkspaceSize = 128 * 1024;
    wpr.pmuReservedSize = pmu_reserved;
    wpr.sizeOfBootloader = boot_bin_size;
    wpr.sysmemAddrOfBootloader = bootloader_dma;
    wpr.sizeOfRadix3Elf = fw_elf_size;
    wpr.sysmemAddrOfRadix3Elf = radix3_elf_dma;
    wpr.bootloaderCodeOffset = desc.monitorCodeOffset;
    wpr.bootloaderDataOffset = desc.monitorDataOffset;
    wpr.bootloaderManifestOffset = desc.manifestOffset;
    wpr.sysmemAddrOfSignature = signature_dma;
    wpr.sizeOfSignature = sig_size;
    wpr.nonWprHeapSize = 2293760ULL; /* kgspGetNonWprHeapSize_ad951d = 0x23_0000 */
    wpr.gspFwHeapSize = heap_size;
    wpr.frtsSize = frts_size;
    wpr.gspFwHeapVfPartitionCount = 0;
    wpr.revision = GSP_FW_WPR_META_REVISION;
    wpr.magic = GSP_FW_WPR_META_MAGIC;
    wpr.flags = 0;
    write_bin(out_dir, "wpr_meta_gb202.bin", &wpr, sizeof(wpr));

    /* 5. Build LIBOS 3 LibosMemoryRegionInitArgument table (7 logs + RMARGS + terminator = 9 * 32 = 288 B) */
    LibosMemoryRegionInitArgument args[9];
    memset(args, 0, sizeof(args));
    static const struct { const char *name; uint64_t pa; uint64_t size; } log_specs[8] = {
        { "LOGINIT", 0x0001000000010000ULL, 0x10000ULL },
        { "LOGINTR", 0x0001000000020000ULL, 0x10000ULL },
        { "LOGRM",   0x0001000000030000ULL, 0x10000ULL },
        { "LOGMNOC", 0x0001000000040000ULL, 0x10000ULL },
        { "LOGDBG",  0x0001000000050000ULL, 0x10000ULL },
        { "LOGROOT", 0x0001000000060000ULL, 0x01000ULL },
        { "LOGKRNL", 0x0001000000070000ULL, 0x10000ULL },
        { "RMARGS",  0x0001000000080000ULL, 0x01000ULL },
    };
    for (size_t i = 0; i < 8; ++i) {
        args[i].id8 = gen_init_arg_id(log_specs[i].name);
        args[i].pa = log_specs[i].pa;
        args[i].size = log_specs[i].size;
        args[i].kind = LIBOS_MEMORY_REGION_CONTIGUOUS;
        args[i].loc = LIBOS_MEMORY_REGION_LOC_SYSMEM;
    }
    write_bin(out_dir, "libos3_init_args.bin", args, sizeof(args));

    /* 6. Build CAPS_QUERY (clock boost) and CLOCK_BOOST enable packets */
    uint8_t caps_pkt[8 + sizeof(FSP_CAPS_QUERY_RPC_PAYLOAD_PARAMS)];
    uint32_t caps_nvdm = create_nvdm_hdr(NVDM_TYPE_CAPS_QUERY);
    FSP_CAPS_QUERY_RPC_PAYLOAD_PARAMS caps_pl = { .subMessageId = NVDM_TYPE_CLOCK_BOOST };
    memcpy(caps_pkt + 0, &mctp_hdr, 4);
    memcpy(caps_pkt + 4, &caps_nvdm, 4);
    memcpy(caps_pkt + 8, &caps_pl, sizeof(caps_pl));
    write_bin(out_dir, "caps_query_clock_boost_packet.bin", caps_pkt, sizeof(caps_pkt));

    uint8_t cb_pkt[8 + sizeof(FSP_CLOCK_BOOST_RPC_PAYLOAD_PARAMS)];
    uint32_t cb_nvdm = create_nvdm_hdr(NVDM_TYPE_CLOCK_BOOST);
    FSP_CLOCK_BOOST_RPC_PAYLOAD_PARAMS cb_pl = { .subMessageId = FSP_CLOCK_BOOST_FEATURE_ENABLE_SUBMESSAGE_ID };
    memcpy(cb_pkt + 0, &mctp_hdr, 4);
    memcpy(cb_pkt + 4, &cb_nvdm, 4);
    memcpy(cb_pkt + 8, &cb_pl, sizeof(cb_pl));
    write_bin(out_dir, "clock_boost_enable_packet.bin", cb_pkt, sizeof(cb_pkt));

    /* 7. Print complete layout report & emit golden_layout.rs */
    snprintf(path, sizeof(path), "%s/golden_layout.rs", out_dir);
    FILE *rs = fopen(path, "w");
    if (!rs) {
        fprintf(stderr, "failed to write %s\n", path);
        return 1;
    }
    fprintf(rs, "// @generated by tests/bw_fsp_abi_oracle/oracle.c against open-gpu-kernel-modules 580.178.04 (MIT).\n");
    fprintf(rs, "pub const SIZEOF_MCTP_HEADER: usize = %zu;\n", sizeof(MCTP_HEADER));
    fprintf(rs, "pub const SIZEOF_NVDM_PAYLOAD_COT: usize = %zu;\n", sizeof(NVDM_PAYLOAD_COT));
    fprintf(rs, "pub const OFF_COT_VERSION: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, version));
    fprintf(rs, "pub const OFF_COT_SIZE: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, size));
    fprintf(rs, "pub const OFF_COT_GSP_FMC_SYSMEM_OFFSET: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, gspFmcSysmemOffset));
    fprintf(rs, "pub const OFF_COT_FRTS_SYSMEM_OFFSET: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, frtsSysmemOffset));
    fprintf(rs, "pub const OFF_COT_FRTS_SYSMEM_SIZE: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, frtsSysmemSize));
    fprintf(rs, "pub const OFF_COT_FRTS_VIDMEM_OFFSET: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, frtsVidmemOffset));
    fprintf(rs, "pub const OFF_COT_FRTS_VIDMEM_SIZE: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, frtsVidmemSize));
    fprintf(rs, "pub const OFF_COT_HASH384: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, hash384));
    fprintf(rs, "pub const OFF_COT_PUBLIC_KEY: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, publicKey));
    fprintf(rs, "pub const OFF_COT_SIGNATURE: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, signature));
    fprintf(rs, "pub const OFF_COT_GSP_BOOT_ARGS_SYSMEM_OFFSET: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COT, gspBootArgsSysmemOffset));

    fprintf(rs, "pub const SIZEOF_NVDM_CMD_RESPONSE: usize = %zu;\n", sizeof(NVDM_PAYLOAD_COMMAND_RESPONSE));
    fprintf(rs, "pub const OFF_RSP_TASK_ID: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COMMAND_RESPONSE, taskId));
    fprintf(rs, "pub const OFF_RSP_CMD_NVDM_TYPE: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COMMAND_RESPONSE, commandNvdmType));
    fprintf(rs, "pub const OFF_RSP_ERROR_CODE: usize = %zu;\n", offsetof(NVDM_PAYLOAD_COMMAND_RESPONSE, errorCode));

    fprintf(rs, "pub const SIZEOF_GSP_FMC_BOOT_PARAMS: usize = %zu;\n", sizeof(GSP_FMC_BOOT_PARAMS));
    fprintf(rs, "pub const OFF_FMC_INIT_REGKEYS: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, initParams.regkeys));
    fprintf(rs, "pub const OFF_FMC_BOOT_TARGET: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.target));
    fprintf(rs, "pub const OFF_FMC_BOOT_DESC_SIZE: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.gspRmDescSize));
    fprintf(rs, "pub const OFF_FMC_BOOT_DESC_OFFSET: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.gspRmDescOffset));
    fprintf(rs, "pub const OFF_FMC_BOOT_WPR_CARVEOUT_OFFSET: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.wprCarveoutOffset));
    fprintf(rs, "pub const OFF_FMC_BOOT_WPR_CARVEOUT_SIZE: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.wprCarveoutSize));
    fprintf(rs, "pub const OFF_FMC_BOOT_IS_GSP_RM_BOOT: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.bIsGspRmBoot));
    fprintf(rs, "pub const OFF_FMC_RM_TARGET: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, gspRmParams.target));
    fprintf(rs, "pub const OFF_FMC_RM_BOOT_ARGS_OFFSET: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, gspRmParams.bootArgsOffset));
    fprintf(rs, "pub const OFF_FMC_SPDM_TARGET: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, gspSpdmParams.target));
    fprintf(rs, "pub const OFF_FMC_SPDM_PAYLOAD_OFFSET: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, gspSpdmParams.payloadBufferOffset));
    fprintf(rs, "pub const OFF_FMC_SPDM_PAYLOAD_SIZE: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, gspSpdmParams.payloadBufferSize));
    fprintf(rs, "pub const OFF_FMC_MEM_FLUSH_LO: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, gspRmMemParams.flushSysmemAddrValLo));
    fprintf(rs, "pub const OFF_FMC_MEM_FLUSH_HI: usize = %zu;\n", offsetof(GSP_FMC_BOOT_PARAMS, gspRmMemParams.flushSysmemAddrValHi));

    fprintf(rs, "pub const SIZEOF_GSP_FW_WPR_META: usize = %zu;\n", sizeof(GspFwWprMeta));
    fprintf(rs, "pub const SIZEOF_RM_RISCV_UCODE_DESC: usize = %zu;\n", sizeof(RM_RISCV_UCODE_DESC));
    fprintf(rs, "pub const SIZEOF_LIBOS_INIT_ARG: usize = %zu;\n", sizeof(LibosMemoryRegionInitArgument));

    fprintf(rs, "pub const GB202_PMU_RESERVED_BYTES: u32 = 0x%x;\n", pmu_reserved);
    fprintf(rs, "pub const GB202_FRTS_VIDMEM_OFFSET: u64 = 0x%llx;\n", (unsigned long long)frts_vidmem_off);
    fprintf(rs, "pub const GB202_FRTS_SIZE: u32 = 0x%x;\n", frts_size);
    fprintf(rs, "pub const GB202_HEAP_SIZE_96G: u64 = 0x%llx;\n", (unsigned long long)heap_size);

    /* Exact register addresses from open-gpu-kernel-modules 580.178.04 published headers */
    fprintf(rs, "pub const REG_PFSP_EMEMC0: u32 = 0x%08x;\n", NV_PFSP_EMEMC(0));
    fprintf(rs, "pub const REG_PFSP_EMEMD0: u32 = 0x%08x;\n", NV_PFSP_EMEMD(0));
    fprintf(rs, "pub const REG_PFSP_QUEUE_HEAD0: u32 = 0x%08x;\n", NV_PFSP_QUEUE_HEAD(0));
    fprintf(rs, "pub const REG_PFSP_QUEUE_TAIL0: u32 = 0x%08x;\n", NV_PFSP_QUEUE_TAIL(0));
    fprintf(rs, "pub const REG_PFSP_MSGQ_HEAD0: u32 = 0x%08x;\n", NV_PFSP_MSGQ_HEAD(0));
    fprintf(rs, "pub const REG_PFSP_MSGQ_TAIL0: u32 = 0x%08x;\n", NV_PFSP_MSGQ_TAIL(0));
    fprintf(rs, "pub const REG_THERM_I2CS_SCRATCH: u32 = 0x%08x;\n", NV_THERM_I2CS_SCRATCH);
    fprintf(rs, "pub const REG_CFG_VSEC_DEBUG_SEC_2: u32 = 0x%08x;\n", NV_EP_PCFG_GPU_VSEC_DEBUG_SEC_2);
    fprintf(rs, "pub const REG_USABLE_FB_SIZE_IN_MB: u32 = 0x%08x;\n", NV_USABLE_FB_SIZE_IN_MB);
    fprintf(rs, "pub const REG_FBHUB0_PCIE_FLUSH_LO: u32 = 0x%08x;\n", NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO);
    fprintf(rs, "pub const REG_FBHUB0_PCIE_FLUSH_HI: u32 = 0x%08x;\n", NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI);
    fprintf(rs, "pub const REG_EP_PCFGM_BASE: u32 = 0x%08x;\n", DEVICE_BASE(NV_EP_PCFGM));
    fprintf(rs, "pub const REG_EP_PCFGM_SIZE: u32 = 0x%08x;\n", DEVICE_EXTENT(NV_EP_PCFGM) - DEVICE_BASE(NV_EP_PCFGM) + 1);
    fprintf(rs, "pub const REG_PGSP_FALCON_ENGINE: u32 = 0x%08x;\n", NV_PGSP_FALCON_ENGINE);
    fprintf(rs, "pub const REG_PGSP_FALCON_RESET_PLM: u32 = 0x%08x;\n", NV_PGSP_FALCON_RESET_PRIV_LEVEL_MASK);
    fprintf(rs, "pub const REG_PGSP_FALCON_HWCFG2: u32 = 0x%08x;\n", NV_PGSP_BASE_GH100 + NV_PFALCON_FALCON_HWCFG2);
    fprintf(rs, "pub const REG_PGSP_RISCV_CPUCTL: u32 = 0x%08x;\n", 0x00111000u + NV_PRISCV_RISCV_CPUCTL);
    fprintf(rs, "pub const REG_PGC6_SCI_SEC_TIMER_TIME_0: u32 = 0x%08x;\n", NV_PGC6_SCI_SEC_TIMER_TIME_0);
    fprintf(rs, "pub const REG_PGC6_SCI_SEC_TIMER_TIME_1: u32 = 0x%08x;\n", NV_PGC6_SCI_SEC_TIMER_TIME_1);
    fprintf(rs, "pub const REG_PGC6_SCI_SYS_TIMER_OFFSET_0: u32 = 0x%08x;\n", NV_PGC6_SCI_SYS_TIMER_OFFSET_0);
    fprintf(rs, "pub const REG_PGC6_SCI_SYS_TIMER_OFFSET_1: u32 = 0x%08x;\n", NV_PGC6_SCI_SYS_TIMER_OFFSET_1);

    fprintf(rs, "pub const SIZEOF_GSP_SYSTEM_INFO: usize = %zu;\n", probe_sizeof_gsp_system_info());
    fprintf(rs, "pub const OFF_SYSINFO_PCI_MIRROR_BASE: usize = 0x%zx;\n", probe_off_sysinfo_pci_mirror_base());
    fprintf(rs, "pub const OFF_SYSINFO_PCI_MIRROR_SIZE: usize = 0x%zx;\n", probe_off_sysinfo_pci_mirror_size());
    fprintf(rs, "pub const OFF_SYSINFO_64B_BAR0: usize = 0x%zx;\n", probe_off_sysinfo_64b_bar0());
    fprintf(rs, "pub const OFF_SYSINFO_SYS_TIMER_OFFSET_NS: usize = 0x%zx;\n", probe_off_sysinfo_sys_timer_offset_ns());
    fprintf(rs, "pub const OFF_SYSINFO_CLOCK_BOOST: usize = 0x%zx;\n", probe_off_sysinfo_clock_boost());
    fprintf(rs, "pub const OFF_SYSINFO_HOST_PAGE_SIZE: usize = 0x%zx;\n", probe_off_sysinfo_host_page_size());
    fclose(rs);


    printf("ORACLE OK: sizeof(NVDM_PAYLOAD_COT)=%zu sizeof(GSP_FMC_BOOT_PARAMS)=%zu sizeof(GspFwWprMeta)=%zu\n",
           sizeof(NVDM_PAYLOAD_COT), sizeof(GSP_FMC_BOOT_PARAMS), sizeof(GspFwWprMeta));
    printf("  GSP_FMC_BOOT_PARAMS offsets: regkeys=%zu boot.target=%zu descSize=%zu descOff=%zu wprOff=%zu wprSz=%zu isGspRm=%zu rm.target=%zu rm.bootArgs=%zu spdm.target=%zu spdm.off=%zu spdm.sz=%zu mem.lo=%zu mem.hi=%zu\n",
           offsetof(GSP_FMC_BOOT_PARAMS, initParams.regkeys),
           offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.target),
           offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.gspRmDescSize),
           offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.gspRmDescOffset),
           offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.wprCarveoutOffset),
           offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.wprCarveoutSize),
           offsetof(GSP_FMC_BOOT_PARAMS, bootGspRmParams.bIsGspRmBoot),
           offsetof(GSP_FMC_BOOT_PARAMS, gspRmParams.target),
           offsetof(GSP_FMC_BOOT_PARAMS, gspRmParams.bootArgsOffset),
           offsetof(GSP_FMC_BOOT_PARAMS, gspSpdmParams.target),
           offsetof(GSP_FMC_BOOT_PARAMS, gspSpdmParams.payloadBufferOffset),
           offsetof(GSP_FMC_BOOT_PARAMS, gspSpdmParams.payloadBufferSize),
           offsetof(GSP_FMC_BOOT_PARAMS, gspRmMemParams.flushSysmemAddrValLo),
           offsetof(GSP_FMC_BOOT_PARAMS, gspRmMemParams.flushSysmemAddrValHi));
    printf("  GB202 sizes: pmuReserved=0x%x frtsVidmemOff=0x%llx frtsSize=0x%x heap96G=0x%llx (%llu MiB)\n",
           pmu_reserved, (unsigned long long)frts_vidmem_off, frts_size,
           (unsigned long long)heap_size, (unsigned long long)(heap_size >> 20));
    return 0;
}
