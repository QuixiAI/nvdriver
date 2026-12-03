/*
 * C oracle for the physical-mode copy-engine memset block of stock 580.178.04 CeUtils.
 *
 * fill_ce_pb() is channelFillCePb (channel_utils.c:802-854) for a memset
 * (bCeMemcopy = NV_FALSE, no secure copy) of ADDR_FBMEM on AMPERE_DMA_COPY_A, with its
 * helpers channelPushMemoryProperties (1007-1100), channelPushMethod (1102-1168) and
 * channelAddHostSema (718-748), and gp_entry() is the GPFIFO entry of channelFillGpFifo
 * (489-496). The push macros are channel_utils.h:61-114 with MEM_WR32 as a plain store.
 * Every field comes from the shipped class headers (cl906f.h, clb0b5.h, clc5b5.h,
 * clc6b5.h, clc7b5.h, clc8b5.h, clc9b5.h, clcab5.h, clc56f.h, clc86f.h, clc96f.h,
 * clca6f.h). Prints one Rust tuple per case. With "v16" it prints the GA100
 * 16-byte-element blocks of fill_ce_pb_v16(); with "gb202-v16" it prints the GB202
 * BLACKWELL_DMA_COPY_B (0xcab5) / BLACKWELL_CHANNEL_GPFIFO_B (0xca6f) 16-byte-element
 * blocks using NVCA6F_SEM_ADDR_LO..NVCA6F_SEM_EXECUTE (0x5c..0x6c).
 */
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include "nvtypes.h"
#include "nvmisc.h"
#include "class/cl906f.h"
#include "class/clb0b5.h"
#include "class/clc5b5.h"
#include "class/clc6b5.h"
#include "class/clc7b5.h"
#include "class/clc8b5.h"
#include "class/clc9b5.h"
#include "class/clcab5.h"
#include "class/clc56f.h"
#include "class/clc86f.h"
#include "class/clc96f.h"
#include "class/clca6f.h"

/* Public clca6f.h omits legacy SEMAPHOREA..D (stock channelAddHostSema still emits
 * NV906F_SEMAPHOREA..D on Blackwell, while fast scrub and UVM Hopper host HAL use 0x5c..0x6c). */
#ifdef NVCA6F_SEMAPHOREA
#error "clca6f.h unexpectedly defines legacy NVCA6F_SEMAPHOREA"
#endif

#define ORACLE_STATIC_ASSERT(name, cond) typedef char oracle_assert_##name[(cond) ? 1 : -1]
ORACLE_STATIC_ASSERT(cab5_class_id, BLACKWELL_DMA_COPY_B == 0x0000cab5);
ORACLE_STATIC_ASSERT(ca6f_class_id, BLACKWELL_CHANNEL_GPFIFO_B == 0x0000ca6f);
ORACLE_STATIC_ASSERT(cab5_launch_off, NVCAB5_LAUNCH_DMA == NVC8B5_LAUNCH_DMA &&
                                      NVC8B5_LAUNCH_DMA == NVC6B5_LAUNCH_DMA);
ORACLE_STATIC_ASSERT(cab5_launch_pipelined,
                     DRF_DEF(CAB5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _PIPELINED) ==
                     DRF_DEF(C8B5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _PIPELINED));
ORACLE_STATIC_ASSERT(cab5_launch_non_pipelined,
                     DRF_DEF(CAB5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _NON_PIPELINED) ==
                     DRF_DEF(C8B5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _NON_PIPELINED));
ORACLE_STATIC_ASSERT(c8b5_sema_offs,
                     NVC8B5_SET_SEMAPHORE_A == NVC6B5_SET_SEMAPHORE_A &&
                     NVC8B5_SET_SEMAPHORE_B == NVC6B5_SET_SEMAPHORE_B &&
                     NVC8B5_SET_SEMAPHORE_PAYLOAD == NVC6B5_SET_SEMAPHORE_PAYLOAD);
ORACLE_STATIC_ASSERT(c8b5_phys_offs,
                     NVC8B5_SET_DST_PHYS_MODE == NVC6B5_SET_DST_PHYS_MODE &&
                     DRF_DEF(C8B5, _SET_DST_PHYS_MODE, _TARGET, _LOCAL_FB) ==
                     DRF_DEF(C6B5, _SET_DST_PHYS_MODE, _TARGET, _LOCAL_FB) &&
                     NVC8B5_OFFSET_OUT_UPPER == NVC6B5_OFFSET_OUT_UPPER &&
                     NVC8B5_OFFSET_OUT_LOWER == NVC6B5_OFFSET_OUT_LOWER &&
                     NVC8B5_LINE_LENGTH_IN == NVC6B5_LINE_LENGTH_IN);
ORACLE_STATIC_ASSERT(c8b5_remap_offs,
                     NVC8B5_SET_REMAP_CONST_A == NVC6B5_SET_REMAP_CONST_A &&
                     NVC8B5_SET_REMAP_CONST_B == NVC6B5_SET_REMAP_CONST_B &&
                     NVC8B5_SET_REMAP_COMPONENTS == NVC6B5_SET_REMAP_COMPONENTS &&
                     DRF_DEF(C8B5, _SET_REMAP_COMPONENTS, _DST_X, _CONST_A) ==
                     DRF_DEF(C7B5, _SET_REMAP_COMPONENTS, _DST_X, _CONST_A) &&
                     DRF_DEF(C8B5, _SET_REMAP_COMPONENTS, _DST_Y, _CONST_B) ==
                     DRF_DEF(C7B5, _SET_REMAP_COMPONENTS, _DST_Y, _CONST_B) &&
                     DRF_DEF(C8B5, _SET_REMAP_COMPONENTS, _COMPONENT_SIZE, _FOUR) ==
                     DRF_DEF(C7B5, _SET_REMAP_COMPONENTS, _COMPONENT_SIZE, _FOUR));
ORACLE_STATIC_ASSERT(c8b5_launch_plc_and_phys,
                     DRF_DEF(C8B5, _LAUNCH_DMA, _DISABLE_PLC, _TRUE) ==
                     DRF_DEF(C6B5, _LAUNCH_DMA, _DISABLE_PLC, _TRUE) &&
                     DRF_DEF(C8B5, _LAUNCH_DMA, _DST_TYPE, _PHYSICAL) ==
                     DRF_DEF(C6B5, _LAUNCH_DMA, _DST_TYPE, _PHYSICAL) &&
                     DRF_DEF(C8B5, _LAUNCH_DMA, _REMAP_ENABLE, _TRUE) ==
                     DRF_DEF(C6B5, _LAUNCH_DMA, _REMAP_ENABLE, _TRUE) &&
                     DRF_DEF(C8B5, _LAUNCH_DMA, _SEMAPHORE_TYPE, _RELEASE_ONE_WORD_SEMAPHORE) ==
                     DRF_DEF(C6B5, _LAUNCH_DMA, _SEMAPHORE_TYPE, _RELEASE_ONE_WORD_SEMAPHORE));
ORACLE_STATIC_ASSERT(ca6f_sem_offs,
                     NVCA6F_SET_OBJECT == NVC56F_SET_OBJECT &&
                     NVCA6F_SEM_ADDR_LO == 0x5c &&
                     NVCA6F_SEM_ADDR_HI == 0x60 &&
                     NVCA6F_SEM_PAYLOAD_LO == 0x64 &&
                     NVCA6F_SEM_PAYLOAD_HI == 0x68 &&
                     NVCA6F_SEM_EXECUTE == 0x6c);

#define RM_SUBCHANNEL 0x0

#define NV_PUSH_METHOD(OpType, SubCh, Method, Count)                    \
    (DRF_DEF(906F, _DMA, _SEC_OP, OpType) |                             \
     DRF_NUM(906F, _DMA, _METHOD_ADDRESS, (Method) >> 2) |              \
     DRF_NUM(906F, _DMA, _METHOD_SUBCHANNEL, (SubCh)) |                 \
     DRF_NUM(906F, _DMA, _METHOD_COUNT, (Count)))

#define NV_PUSH_DATA(Data) (*pPtr++ = (NvU32)(Data))

#define _NV_PUSH_INC_1U(SubCh, a1, d1, Count)                           \
    do {                                                                \
        NV_PUSH_DATA(NV_PUSH_METHOD(_INC_METHOD, SubCh, a1, Count));    \
        NV_PUSH_DATA(d1);                                               \
    } while (0)
#define NV_PUSH_INC_1U(SubCh, a1, d1) _NV_PUSH_INC_1U(SubCh, a1, d1, 1)
#define NV_PUSH_INC_2U(SubCh, a1, d1, a2, d2)                           \
    do {                                                                \
        _NV_PUSH_INC_1U(SubCh, a1, d1, 2);                              \
        NV_PUSH_DATA(d2);                                               \
    } while (0)
#define NV_PUSH_INC_3U(SubCh, a1, d1, a2, d2, a3, d3)                   \
    do {                                                                \
        _NV_PUSH_INC_1U(SubCh, a1, d1, 3);                              \
        NV_PUSH_DATA(d2);                                               \
        NV_PUSH_DATA(d3);                                               \
    } while (0)
#define NV_PUSH_INC_4U(SubCh, a1, d1, a2, d2, a3, d3, a4, d4)           \
    do {                                                                \
        _NV_PUSH_INC_1U(SubCh, a1, d1, 4);                              \
        NV_PUSH_DATA(d2);                                               \
        NV_PUSH_DATA(d3);                                               \
        NV_PUSH_DATA(d4);                                               \
    } while (0)

/* channelPushMemoryProperties: memset (pattern + remap), destination ADDR_FBMEM,
 * bUseVasForCeCopy = NV_FALSE. Returns launchType. */
static NvU32 push_memory_properties(NvU32 **ppPtr, NvU32 pattern, NvU64 dstAddr)
{
    NvU32 *pPtr = *ppPtr;
    NvU32 data, retVal = 0;
    NV_PUSH_INC_1U(RM_SUBCHANNEL, NVB0B5_SET_REMAP_CONST_A, pattern);
    NV_PUSH_INC_1U(RM_SUBCHANNEL, NVB0B5_SET_REMAP_COMPONENTS,
                   DRF_DEF(B0B5, _SET_REMAP_COMPONENTS, _DST_X, _CONST_A) |
                   DRF_DEF(B0B5, _SET_REMAP_COMPONENTS, _COMPONENT_SIZE, _ONE) |
                   DRF_DEF(B0B5, _SET_REMAP_COMPONENTS, _NUM_DST_COMPONENTS, _ONE));
    data = DRF_DEF(B0B5, _SET_DST_PHYS_MODE, _TARGET, _LOCAL_FB);
    NV_PUSH_INC_1U(RM_SUBCHANNEL, NVB0B5_SET_DST_PHYS_MODE, data);
    retVal |= DRF_DEF(B0B5, _LAUNCH_DMA, _DST_TYPE, _PHYSICAL);
    NV_PUSH_INC_2U(RM_SUBCHANNEL,
                   NVB0B5_OFFSET_OUT_UPPER, NvU64_HI32(dstAddr),
                   NVB0B5_OFFSET_OUT_LOWER, NvU64_LO32(dstAddr));
    *ppPtr = pPtr;
    return retVal;
}

/* channelPushMethod for a memset on AMPERE_DMA_COPY_A (hTdCopyClass after VOLTA_DMA_COPY_A:
 * DISABLE_PLC), copyType from channelPushSecureCopyProperties (bSecureCopy = NV_FALSE). */
static void push_method(NvU32 **ppPtr, int bPipelined, int bInsertFinishPayload,
                        NvU32 launchType, NvU32 semaValue)
{
    NvU32 *pPtr = *ppPtr;
    NvU32 copyType = FLD_SET_DRF(C8B5, _LAUNCH_DMA, _COPY_TYPE, _DEFAULT, 0);
    NvU32 pipelinedValue = bPipelined ?
        DRF_DEF(B0B5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _PIPELINED) :
        DRF_DEF(B0B5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _NON_PIPELINED);
    NvU32 flushValue = bInsertFinishPayload ?
        DRF_DEF(B0B5, _LAUNCH_DMA, _FLUSH_ENABLE, _TRUE) :
        DRF_DEF(B0B5, _LAUNCH_DMA, _FLUSH_ENABLE, _FALSE);
    NvU32 disablePlcKind = DRF_DEF(C5B5, _LAUNCH_DMA, _DISABLE_PLC, _TRUE);
    NvU32 launchParams = DRF_DEF(B0B5, _LAUNCH_DMA, _REMAP_ENABLE, _TRUE) | disablePlcKind;
    NV_PUSH_INC_1U(RM_SUBCHANNEL, NVB0B5_LAUNCH_DMA,
                   launchParams |
                   DRF_DEF(B0B5, _LAUNCH_DMA, _SRC_MEMORY_LAYOUT, _PITCH) |
                   DRF_DEF(B0B5, _LAUNCH_DMA, _DST_MEMORY_LAYOUT, _PITCH) |
                   DRF_DEF(B0B5, _LAUNCH_DMA, _MULTI_LINE_ENABLE, _FALSE) |
                   launchType | pipelinedValue | flushValue | semaValue | copyType);
    *ppPtr = pPtr;
}

/* channelAddHostSema. */
static void add_host_sema(NvU32 **ppPtr, NvU64 pSemaAddr, NvU32 putIndex)
{
    NvU32 *pPtr = *ppPtr;
    NvU32 data = DRF_DEF(906F, _SEMAPHORED, _OPERATION, _RELEASE) |
                 DRF_DEF(906F, _SEMAPHORED, _RELEASE_SIZE, _4BYTE) |
                 DRF_DEF(906F, _SEMAPHORED, _RELEASE_WFI, _DIS);
    NV_PUSH_INC_4U(RM_SUBCHANNEL,
                   NV906F_SEMAPHOREA, NvU64_HI32(pSemaAddr),
                   NV906F_SEMAPHOREB, NvU64_LO32(pSemaAddr),
                   NV906F_SEMAPHOREC, putIndex,
                   NV906F_SEMAPHORED, data);
    *ppPtr = pPtr;
}

/* channelFillCePb. Returns the number of words written. */
static NvU32 fill_ce_pb(NvU32 *out, NvU32 classEngineID, NvU64 dstAddr, NvU32 size,
                        NvU32 pattern, int bPipelined, int bInsertFinishPayload,
                        NvU64 finishSemaVa, NvU32 payload, NvU64 hostSemaVa, NvU32 putIndex)
{
    NvU32 *pPtr = out;
    NvU32 semaValue = 0, launchType;
    NV_PUSH_INC_1U(RM_SUBCHANNEL, NV906F_SET_OBJECT, classEngineID);
    launchType = push_memory_properties(&pPtr, pattern, dstAddr);
    NV_PUSH_INC_1U(RM_SUBCHANNEL, NVB0B5_LINE_LENGTH_IN, size);
    if (bInsertFinishPayload) {
        semaValue = DRF_DEF(B0B5, _LAUNCH_DMA, _SEMAPHORE_TYPE, _RELEASE_ONE_WORD_SEMAPHORE);
        NV_PUSH_INC_3U(RM_SUBCHANNEL,
                       NVB0B5_SET_SEMAPHORE_A, NvU64_HI32(finishSemaVa),
                       NVB0B5_SET_SEMAPHORE_B, NvU64_LO32(finishSemaVa),
                       NVB0B5_SET_SEMAPHORE_PAYLOAD, payload);
    }
    push_method(&pPtr, bPipelined, bInsertFinishPayload, launchType, semaValue);
    add_host_sema(&pPtr, hostSemaVa, putIndex);
    return (NvU32)(pPtr - out);
}

/* GPFIFO entry of channelFillGpFifo for a block at pbPutOffset of methodsLength bytes. */
static NvU64 gp_entry(NvU64 pbPutOffset, NvU32 methodsLength)
{
    NvU32 GpEntry0 = DRF_DEF(906F, _GP_ENTRY0, _NO_CONTEXT_SWITCH, _FALSE) |
                     DRF_NUM(906F, _GP_ENTRY0, _GET, NvU64_LO32(pbPutOffset) >> 2);
    NvU32 GpEntry1 = DRF_NUM(906F, _GP_ENTRY1, _GET_HI, NvU64_HI32(pbPutOffset)) |
                     DRF_NUM(906F, _GP_ENTRY1, _LENGTH, methodsLength >> 2) |
                     DRF_DEF(906F, _GP_ENTRY1, _LEVEL, _MAIN);
    return (NvU64)GpEntry0 | ((NvU64)GpEntry1 << 32);
}

/*
 * 16-byte-element physical memset block of the kernel scrubber (nvidia_rs
 * encode_ce_phys_memset_v16), built only from the AMPERE_CHANNEL_GPFIFO_A (clc56f.h) and
 * AMPERE_DMA_COPY_A (clc6b5.h) field macros. The block has the stock channelFillCePb shape;
 * the remap uses UVM memset_8's CONST_A/CONST_B constants (uvm_volta_ce.c) on all four
 * destination components with 4-byte components, so LINE_LENGTH_IN counts 16-byte elements.
 */
#define C56F_PUSH_INC(SubCh, Method, Count)                             \
    (DRF_DEF(C56F, _DMA, _SEC_OP, _INC_METHOD) |                        \
     DRF_NUM(C56F, _DMA, _METHOD_ADDRESS, (Method) >> 2) |              \
     DRF_NUM(C56F, _DMA, _METHOD_SUBCHANNEL, (SubCh)) |                 \
     DRF_NUM(C56F, _DMA, _METHOD_COUNT, (Count)))

static NvU32 fill_ce_pb_v16(NvU32 *out, NvU32 classEngineID, NvU64 dstAddr, NvU32 elements,
                            NvU64 pattern, int bPipelined, int bFinish, NvU64 ceSemaVa,
                            NvU32 payload, NvU64 hostSemaVa, NvU32 hostPayload)
{
    NvU32 *p = out;
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC56F_SET_OBJECT, 1);
    *p++ = DRF_NUM(C56F, _SET_OBJECT, _NVCLASS, classEngineID);
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC6B5_SET_REMAP_CONST_A, 3);
    *p++ = DRF_NUM(C6B5, _SET_REMAP_CONST_A, _V, NvU64_LO32(pattern));
    *p++ = DRF_NUM(C6B5, _SET_REMAP_CONST_B, _V, NvU64_HI32(pattern));
    *p++ = DRF_DEF(C6B5, _SET_REMAP_COMPONENTS, _DST_X, _CONST_A) |
           DRF_DEF(C6B5, _SET_REMAP_COMPONENTS, _DST_Y, _CONST_B) |
           DRF_DEF(C6B5, _SET_REMAP_COMPONENTS, _DST_Z, _CONST_A) |
           DRF_DEF(C6B5, _SET_REMAP_COMPONENTS, _DST_W, _CONST_B) |
           DRF_DEF(C6B5, _SET_REMAP_COMPONENTS, _COMPONENT_SIZE, _FOUR) |
           DRF_DEF(C6B5, _SET_REMAP_COMPONENTS, _NUM_SRC_COMPONENTS, _ONE) |
           DRF_DEF(C6B5, _SET_REMAP_COMPONENTS, _NUM_DST_COMPONENTS, _FOUR);
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC6B5_SET_DST_PHYS_MODE, 1);
    *p++ = DRF_DEF(C6B5, _SET_DST_PHYS_MODE, _TARGET, _LOCAL_FB);
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC6B5_OFFSET_OUT_UPPER, 2);
    *p++ = DRF_NUM(C6B5, _OFFSET_OUT_UPPER, _UPPER, NvU64_HI32(dstAddr));
    *p++ = DRF_NUM(C6B5, _OFFSET_OUT_LOWER, _VALUE, NvU64_LO32(dstAddr));
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC6B5_LINE_LENGTH_IN, 1);
    *p++ = DRF_NUM(C6B5, _LINE_LENGTH_IN, _VALUE, elements);
    if (bFinish) {
        *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC6B5_SET_SEMAPHORE_A, 3);
        *p++ = DRF_NUM(C6B5, _SET_SEMAPHORE_A, _UPPER, NvU64_HI32(ceSemaVa));
        *p++ = DRF_NUM(C6B5, _SET_SEMAPHORE_B, _LOWER, NvU64_LO32(ceSemaVa));
        *p++ = DRF_NUM(C6B5, _SET_SEMAPHORE_PAYLOAD, _PAYLOAD, payload);
    }
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC6B5_LAUNCH_DMA, 1);
    *p++ = (bPipelined ? DRF_DEF(C6B5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _PIPELINED)
                       : DRF_DEF(C6B5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _NON_PIPELINED)) |
           (bFinish ? DRF_DEF(C6B5, _LAUNCH_DMA, _FLUSH_ENABLE, _TRUE)
                    : DRF_DEF(C6B5, _LAUNCH_DMA, _FLUSH_ENABLE, _FALSE)) |
           (bFinish ? DRF_DEF(C6B5, _LAUNCH_DMA, _SEMAPHORE_TYPE, _RELEASE_ONE_WORD_SEMAPHORE)
                    : DRF_DEF(C6B5, _LAUNCH_DMA, _SEMAPHORE_TYPE, _NONE)) |
           DRF_DEF(C6B5, _LAUNCH_DMA, _INTERRUPT_TYPE, _NONE) |
           DRF_DEF(C6B5, _LAUNCH_DMA, _SRC_MEMORY_LAYOUT, _PITCH) |
           DRF_DEF(C6B5, _LAUNCH_DMA, _DST_MEMORY_LAYOUT, _PITCH) |
           DRF_DEF(C6B5, _LAUNCH_DMA, _MULTI_LINE_ENABLE, _FALSE) |
           DRF_DEF(C6B5, _LAUNCH_DMA, _REMAP_ENABLE, _TRUE) |
           DRF_DEF(C6B5, _LAUNCH_DMA, _SRC_TYPE, _VIRTUAL) |
           DRF_DEF(C6B5, _LAUNCH_DMA, _DST_TYPE, _PHYSICAL) |
           DRF_DEF(C6B5, _LAUNCH_DMA, _DISABLE_PLC, _TRUE);
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC56F_SEMAPHOREA, 4);
    *p++ = DRF_NUM(C56F, _SEMAPHOREA, _OFFSET_UPPER, NvU64_HI32(hostSemaVa));
    *p++ = DRF_NUM(C56F, _SEMAPHOREB, _OFFSET_LOWER, NvU64_LO32(hostSemaVa) >> 2);
    *p++ = DRF_NUM(C56F, _SEMAPHOREC, _PAYLOAD, hostPayload);
    *p++ = DRF_DEF(C56F, _SEMAPHORED, _OPERATION, _RELEASE) |
           DRF_DEF(C56F, _SEMAPHORED, _RELEASE_WFI, _DIS) |
           DRF_DEF(C56F, _SEMAPHORED, _RELEASE_SIZE, _4BYTE);
    return (NvU32)(p - out);
}

/* AMPERE_CHANNEL_GPFIFO_A GPFIFO entry (clc56f.h NVC56F_GP_ENTRY*). */
static NvU64 gp_entry_c56f(NvU64 pbVa, NvU32 bytes)
{
    NvU32 e0 = DRF_DEF(C56F, _GP_ENTRY0, _FETCH, _UNCONDITIONAL) |
               DRF_NUM(C56F, _GP_ENTRY0, _GET, NvU64_LO32(pbVa) >> 2);
    NvU32 e1 = DRF_NUM(C56F, _GP_ENTRY1, _GET_HI, NvU64_HI32(pbVa)) |
               DRF_DEF(C56F, _GP_ENTRY1, _LEVEL, _MAIN) |
               DRF_NUM(C56F, _GP_ENTRY1, _LENGTH, bytes >> 2) |
               DRF_DEF(C56F, _GP_ENTRY1, _SYNC, _PROCEED);
    return (NvU64)e0 | ((NvU64)e1 << 32);
}

/* Kernel scrubber ring layout (nv_rs_core::gpu::ce_scrub_channel). */
#define V16_RING_VA   0x120000000ULL
#define V16_BLOCK     128ULL
#define V16_CE_SEMA   (V16_RING_VA + 0x4400ULL)
#define V16_HOST_SEMA (V16_RING_VA + 0x4410ULL)
#define V16_ADDR_LIMIT (1ULL << 49)

static int main_v16(void)
{
    static const NvU64 dsts[] = { 0x200000ULL, 0x123456000ULL, 0x2ffff0000ULL,
                                  V16_ADDR_LIMIT - 0x40000000ULL };
    static const NvU32 elements[] = { 0x100U, 0x10000U, 0x4000000U, 0xffffffffU };
    static const NvU64 patterns[] = { 0ULL, 0x0123456789abcdefULL };
    static const NvU32 payloads[] = { 1U, 0x80000000U, 0xffffffffU };
    static const NvU32 slots[] = { 0U, 5U, 127U };
    unsigned i, j, k;
    int flags;
    for (i = 0; i < sizeof(dsts) / sizeof(dsts[0]); i++)
    for (j = 0; j < sizeof(elements) / sizeof(elements[0]); j++)
    for (flags = 0; flags < 4; flags++)
    {
        int bPipelined = flags & 1, bFinish = (flags >> 1) & 1;
        NvU64 pattern = patterns[(i + j + flags) % 2];
        NvU32 payload = payloads[(i + j) % 3];
        NvU32 slot = slots[(i + 2 * j + flags) % 3];
        NvU32 words[32] = {0};
        NvU32 n;
        NvU64 gp;
        if (dsts[i] + (NvU64)elements[j] * 16ULL > V16_ADDR_LIMIT)
            continue;
        n = fill_ce_pb_v16(words, AMPERE_DMA_COPY_A, dsts[i], elements[j], pattern,
                           bPipelined, bFinish, V16_CE_SEMA, payload, V16_HOST_SEMA, payload);
        gp = gp_entry_c56f(V16_RING_VA + slot * V16_BLOCK, n * 4);
        printf("(0x%llx,0x%x,0x%llx,%s,%s,0x%x,0x%x,0x%x,0x%llx,&[",
               (unsigned long long)dsts[i], elements[j], (unsigned long long)pattern,
               bPipelined ? "true" : "false", bFinish ? "true" : "false",
               AMPERE_DMA_COPY_A, payload, slot, (unsigned long long)gp);
        for (k = 0; k < n; k++)
            printf("%s0x%08x", k ? "," : "", words[k]);
        printf("]),\n");
    }
    return 0;
}

/* GB202 BLACKWELL_DMA_COPY_B (0xcab5, inheriting clc8b5.h / clc7b5.h) +
 * BLACKWELL_CHANNEL_GPFIFO_B (0xca6f, clca6f.h) 16-byte-element physical-mode memset block.
 * Trailing host semaphore uses the Hopper+ NVCA6F_SEM_ADDR_LO..NVCA6F_SEM_EXECUTE form
 * (0x5c..0x6c, 32-bit NOWFI release, 25 words max = 100 bytes <= 128-byte scrubber block)
 * used by stock fast scrub (channelFillPbFastScrub) and the UVM Hopper host HAL. */
static NvU32 fill_ce_pb_gb202_v16(NvU32 *out, NvU32 classEngineID, NvU64 dstAddr, NvU32 elements,
                                  NvU64 pattern, int bPipelined, int bFinish, NvU64 ceSemaVa,
                                  NvU32 payload, NvU64 hostSemaVa, NvU32 hostPayload)
{
    NvU32 *p = out;
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVCA6F_SET_OBJECT, 1);
    *p++ = DRF_NUM(C56F, _SET_OBJECT, _NVCLASS, classEngineID);
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC8B5_SET_REMAP_CONST_A, 3);
    *p++ = NvU64_LO32(pattern);
    *p++ = NvU64_HI32(pattern);
    *p++ = DRF_DEF(C8B5, _SET_REMAP_COMPONENTS, _DST_X, _CONST_A) |
           DRF_DEF(C8B5, _SET_REMAP_COMPONENTS, _DST_Y, _CONST_B) |
           DRF_DEF(C7B5, _SET_REMAP_COMPONENTS, _DST_Z, _CONST_A) |
           DRF_DEF(C7B5, _SET_REMAP_COMPONENTS, _DST_W, _CONST_B) |
           DRF_DEF(C8B5, _SET_REMAP_COMPONENTS, _COMPONENT_SIZE, _FOUR) |
           DRF_DEF(C7B5, _SET_REMAP_COMPONENTS, _NUM_SRC_COMPONENTS, _ONE) |
           DRF_DEF(C7B5, _SET_REMAP_COMPONENTS, _NUM_DST_COMPONENTS, _FOUR);
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC8B5_SET_DST_PHYS_MODE, 1);
    *p++ = DRF_DEF(C8B5, _SET_DST_PHYS_MODE, _TARGET, _LOCAL_FB);
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC8B5_OFFSET_OUT_UPPER, 2);
    *p++ = DRF_NUM(C8B5, _OFFSET_OUT_UPPER, _UPPER, NvU64_HI32(dstAddr));
    *p++ = DRF_NUM(C8B5, _OFFSET_OUT_LOWER, _VALUE, NvU64_LO32(dstAddr));
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC8B5_LINE_LENGTH_IN, 1);
    *p++ = elements;
    if (bFinish) {
        *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVC8B5_SET_SEMAPHORE_A, 3);
        *p++ = DRF_NUM(C8B5, _SET_SEMAPHORE_A, _UPPER, NvU64_HI32(ceSemaVa));
        *p++ = DRF_NUM(C8B5, _SET_SEMAPHORE_B, _LOWER, NvU64_LO32(ceSemaVa));
        *p++ = payload;
    }
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVCAB5_LAUNCH_DMA, 1);
    *p++ = (bPipelined ? DRF_DEF(CAB5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _PIPELINED)
                       : DRF_DEF(CAB5, _LAUNCH_DMA, _DATA_TRANSFER_TYPE, _NON_PIPELINED)) |
           (bFinish ? DRF_DEF(C8B5, _LAUNCH_DMA, _FLUSH_ENABLE, _TRUE)
                    : DRF_DEF(C8B5, _LAUNCH_DMA, _FLUSH_ENABLE, _FALSE)) |
           (bFinish ? DRF_DEF(C8B5, _LAUNCH_DMA, _SEMAPHORE_TYPE, _RELEASE_ONE_WORD_SEMAPHORE)
                    : 0U) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _SRC_MEMORY_LAYOUT, _PITCH) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _DST_MEMORY_LAYOUT, _PITCH) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _MULTI_LINE_ENABLE, _FALSE) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _REMAP_ENABLE, _TRUE) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _DST_TYPE, _PHYSICAL) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _COPY_TYPE, _DEFAULT) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _MEMORY_SCRUB_ENABLE, _FALSE) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _DISABLE_PLC, _TRUE) |
           DRF_DEF(C8B5, _LAUNCH_DMA, _SEMAPHORE_PAYLOAD_SIZE, _ONE_WORD);
    *p++ = C56F_PUSH_INC(RM_SUBCHANNEL, NVCA6F_SEM_ADDR_LO, 5);
    *p++ = DRF_NUM(CA6F, _SEM_ADDR_LO, _OFFSET, NvU64_LO32(hostSemaVa) >> 2);
    *p++ = DRF_NUM(CA6F, _SEM_ADDR_HI, _OFFSET, NvU64_HI32(hostSemaVa));
    *p++ = hostPayload;
    *p++ = 0U;
    *p++ = DRF_DEF(CA6F, _SEM_EXECUTE, _OPERATION, _RELEASE) |
           DRF_DEF(CA6F, _SEM_EXECUTE, _RELEASE_WFI, _DIS) |
           DRF_DEF(CA6F, _SEM_EXECUTE, _PAYLOAD_SIZE, _32BIT);
    return (NvU32)(p - out);
}

/* BLACKWELL_CHANNEL_GPFIFO_B GPFIFO entry (clca6f.h NVCA6F_GP_ENTRY*). */
static NvU64 gp_entry_ca6f(NvU64 pbVa, NvU32 bytes)
{
    NvU32 e0 = DRF_DEF(CA6F, _GP_ENTRY0, _FETCH, _UNCONDITIONAL) |
               DRF_NUM(CA6F, _GP_ENTRY0, _GET, NvU64_LO32(pbVa) >> 2);
    NvU32 e1 = DRF_NUM(CA6F, _GP_ENTRY1, _GET_HI, NvU64_HI32(pbVa)) |
               DRF_DEF(CA6F, _GP_ENTRY1, _LEVEL, _MAIN) |
               DRF_NUM(CA6F, _GP_ENTRY1, _LENGTH, bytes >> 2) |
               DRF_DEF(CA6F, _GP_ENTRY1, _SYNC, _PROCEED);
    return (NvU64)e0 | ((NvU64)e1 << 32);
}

static int main_gb202_v16(void)
{
    static const NvU64 dsts[] = { 0x200000ULL, 0x123456000ULL, 0x1700000000ULL,
                                  V16_ADDR_LIMIT - 0x40000000ULL };
    static const NvU32 elements[] = { 0x100U, 0x10000U, 0x4000000U, 0xffffffffU };
    static const NvU64 patterns[] = { 0ULL, 0x0123456789abcdefULL };
    static const NvU32 payloads[] = { 1U, 0x80000000U, 0xffffffffU };
    static const NvU32 slots[] = { 0U, 5U, 127U };
    unsigned i, j, k;
    int flags;
    for (i = 0; i < sizeof(dsts) / sizeof(dsts[0]); i++)
    for (j = 0; j < sizeof(elements) / sizeof(elements[0]); j++)
    for (flags = 0; flags < 4; flags++)
    {
        int bPipelined = flags & 1, bFinish = (flags >> 1) & 1;
        NvU64 pattern = patterns[(i + j + flags) % 2];
        NvU32 payload = payloads[(i + j) % 3];
        NvU32 slot = slots[(i + 2 * j + flags) % 3];
        NvU32 words[32] = {0};
        NvU32 n;
        NvU64 gp;
        if (dsts[i] + (NvU64)elements[j] * 16ULL > V16_ADDR_LIMIT)
            continue;
        n = fill_ce_pb_gb202_v16(words, BLACKWELL_DMA_COPY_B, dsts[i], elements[j], pattern,
                                 bPipelined, bFinish, V16_CE_SEMA, payload, V16_HOST_SEMA, payload);
        gp = gp_entry_ca6f(V16_RING_VA + slot * V16_BLOCK, n * 4);
        printf("(0x%llx,0x%x,0x%llx,%s,%s,0x%x,0x%x,0x%x,0x%llx,&[",
               (unsigned long long)dsts[i], elements[j], (unsigned long long)pattern,
               bPipelined ? "true" : "false", bFinish ? "true" : "false",
               BLACKWELL_DMA_COPY_B, payload, slot, (unsigned long long)gp);
        for (k = 0; k < n; k++)
            printf("%s0x%08x", k ? "," : "", words[k]);
        printf("]),\n");
    }
    return 0;
}

int main(int argc, char **argv)
{
    static const NvU64 dsts[] = { 0x200000ULL, 0x123456000ULL, 0x2ffff0000ULL, 0x1fffffffff000ULL };
    static const NvU32 sizes[] = { 0x1000U, 0x100000U, 0x40000000U, 0xfffff000U };
    static const NvU32 payloads[] = { 1U, 0x80000000U, 0xffffffffU };
    static const NvU32 puts[] = { 0U, 5U, 127U };
    const NvU64 pbBase = 0x120000000ULL, blockBytes = 128ULL;
    const NvU64 hostSema = pbBase + 0x4400ULL, ceSema = pbBase + 0x4440ULL;
    unsigned i, j, k;
    int flags;
    if (argc > 1 && strcmp(argv[1], "v16") == 0)
        return main_v16();
    if (argc > 1 && strcmp(argv[1], "gb202-v16") == 0)
        return main_gb202_v16();
    for (i = 0; i < sizeof(dsts) / sizeof(dsts[0]); i++)
    for (j = 0; j < sizeof(sizes) / sizeof(sizes[0]); j++)
    for (flags = 0; flags < 4; flags++)
    {
        int bPipelined = flags & 1, bFinish = (flags >> 1) & 1;
        NvU32 payload = payloads[(i + j) % 3];
        NvU32 put = puts[(i + 2 * j + flags) % 3];
        NvU32 pattern = (i == 2) ? 0xa5a5a5a5U : 0U;
        NvU32 words[32] = {0};
        NvU32 n = fill_ce_pb(words, AMPERE_DMA_COPY_A, dsts[i], sizes[j], pattern,
                             bPipelined, bFinish, ceSema, payload, hostSema, put);
        NvU64 gp = gp_entry(pbBase + put * blockBytes, n * 4);
        printf("(0x%llx,0x%x,0x%x,%s,%s,0x%x,0x%x,0x%x,0x%llx,&[",
               (unsigned long long)dsts[i], sizes[j], pattern,
               bPipelined ? "true" : "false", bFinish ? "true" : "false",
               AMPERE_DMA_COPY_A, payload, put, (unsigned long long)gp);
        for (k = 0; k < n; k++)
            printf("%s0x%08x", k ? "," : "", words[k]);
        printf("]),\n");
    }
    return 0;
}
