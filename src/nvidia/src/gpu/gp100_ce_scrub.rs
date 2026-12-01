//! Offline encoder for one GP100 physical VRAM zero-fill and completion semaphore.
//! The caller must own the destination and semaphore mapping and prove that the
//! channel executed and retired the push before publishing the allocation.

use super::gv100_ce_scrub::{method_inc, MAX_CHUNK_BYTES, SUBCH_CE};
use super::legacy_hal::chip::{profile_for_chip, ChipId};
use crate::mmu::vram::{Heap, Pin, Range};

const CLASS_PASCAL_DMA_COPY_A: u32 = 0xc0b5;
const GP100_ADDRESS_LIMIT: u64 = 1 << 49;
const REMAP_ZERO_PAIR: u32 = 4 | (5 << 4) | (3 << 16) | (1 << 24);
const LAUNCH_PHYSICAL_REMAP: u32 = 2 | (1 << 7) | (1 << 8) | (1 << 10) | (1 << 13);
const RELEASE_ONE_WORD_FLUSH: u32 = (1 << 2) | (1 << 3);

const PUSH_DWORDS: usize = 28;
const GPFIFO_ADDRESS_LIMIT: u64 = 1 << 40;

/// Encode a C06F queue entry without silently truncating the GPU virtual address.
fn pascal_fifo_entry(push_va: u64, dwords: u32) -> Option<[u32; 2]> {
    if push_va == 0
        || push_va & 3 != 0
        || !(1..=0x1f_ffff).contains(&dwords)
        || push_va.checked_add(4 * u64::from(dwords))? > GPFIFO_ADDRESS_LIMIT
    {
        return None;
    }
    Some([
        push_va as u32,
        (push_va >> 32) as u32 | (1 << 8) | (dwords << 10),
    ])
}

/// Fence-only packet used to qualify the copy channel without a VRAM write.
/// The semaphore is a GPU virtual address in a mapped coherent DMA page.
pub fn pascal_fence_submission(
    chip: ChipId,
    push_va: u64,
    semaphore_va: u64,
    sequence: u32,
) -> Option<([u32; 2], [u32; 8])> {
    if !matches!(chip, ChipId::Gp100 | ChipId::Gp104)
        || semaphore_va == 0
        || semaphore_va & 3 != 0
        || semaphore_va >= GP100_ADDRESS_LIMIT
        || sequence == 0
    {
        return None;
    }
    let push = [
        method_inc(SUBCH_CE, 0, 1),
        profile_for_chip(chip).copy_class,
        method_inc(SUBCH_CE, 0x0240, 3),
        (semaphore_va >> 32) as u32,
        semaphore_va as u32,
        sequence,
        method_inc(SUBCH_CE, 0x0300, 1),
        RELEASE_ONE_WORD_FLUSH,
    ];
    Some((pascal_fifo_entry(push_va, push.len() as u32)?, push))
}

pub const SYS_FIFO_PAGE: u64 = 4096;
pub const SYS_FIFO_VA: u64 = 0x20000;
pub const SYS_FIFO_INSTANCE_OFFSET: u64 = SYS_FIFO_PAGE;
pub const SYS_FIFO_ROOT_OFFSET: u64 = 2 * SYS_FIFO_PAGE;
pub const SYS_FIFO_BAR1_INSTANCE_OFFSET: u64 = 7 * SYS_FIFO_PAGE;
pub const SYS_FIFO_DMA_BYTES: u64 = 8 * SYS_FIFO_PAGE;

/// One isolated 4 KiB scratch mapping. All values use the bus address of
/// the coherent DMA allocation. The image is unpublished and nonreplayable.
pub fn pascal_sys_fifo_vm_image(dma: u64) -> Option<[(u64, u64); 9]> {
    use super::legacy_hal::mmu_v2_pascal::{self as mmu, Aperture};
    use crate::mmu::ramin;

    if dma == 0
        || dma & (SYS_FIFO_PAGE - 1) != 0
        || dma.checked_add(SYS_FIFO_DMA_BYTES)? > 1u64 << 32
    {
        return None;
    }
    let pde = |page| {
        mmu::encode_pde_single(mmu::PdeSingleParams {
            aperture: Aperture::SysMemCoh,
            volatile: true,
            addr: dma + page * SYS_FIFO_PAGE,
        })
    };
    let dual = mmu::encode_pde_multi(mmu::PdeMultiParams {
        aperture_big: Aperture::Invalid,
        vol_big: false,
        addr_big: 0,
        aperture_small: Aperture::SysMemCoh,
        vol_small: true,
        addr_small: dma + 6 * SYS_FIFO_PAGE,
    });
    let pte = mmu::encode_pte(mmu::PteParams {
        valid: true,
        aperture: Aperture::SysMemCoh,
        volatile: true,
        encrypted: false,
        privilege: false,
        read_only: false,
        atomic_disable: true,
        phys_addr: dma,
        peer_id: 0,
        comptagline: 0,
        kind: 0,
    });
    let root = ramin::encode_pdb(
        Some(ramin::RootDescriptor {
            dma_address: dma + SYS_FIFO_ROOT_OFFSET,
            aperture: ramin::Aperture::SystemCoherent,
            volatile: true,
        }),
        ramin::Target::Base,
        false,
        ramin::BaseFeatures {
            version2: true,
            big_page_64k: true,
        },
    )
    .ok()?;
    Some([
        (SYS_FIFO_ROOT_OFFSET, pde(3)),
        (3 * SYS_FIFO_PAGE, pde(4)),
        (4 * SYS_FIFO_PAGE, pde(5)),
        (5 * SYS_FIFO_PAGE + 8, dual[1]),
        (6 * SYS_FIFO_PAGE + (SYS_FIFO_VA >> 12) * 8, pte),
        (
            SYS_FIFO_INSTANCE_OFFSET + u64::from(root.low.offset),
            u64::from(root.low.value) | (u64::from(root.high.value) << 32),
        ),
        (
            SYS_FIFO_INSTANCE_OFFSET + 0x208,
            SYS_FIFO_VA + SYS_FIFO_PAGE - 1,
        ),
        (
            SYS_FIFO_BAR1_INSTANCE_OFFSET + u64::from(root.low.offset),
            u64::from(root.low.value) | (u64::from(root.high.value) << 32),
        ),
        (
            SYS_FIFO_BAR1_INSTANCE_OFFSET + 0x208,
            SYS_FIFO_VA + SYS_FIFO_PAGE - 1,
        ),
    ])
}

/// Read back the PDB and walk the published-to-CPU VM image without asking the
/// GPU to fetch anything. Returns the DMA byte address only for valid SYS PTEs.
pub fn pascal_sys_fifo_translate(
    dma: u64,
    va: u64,
    mut read64: impl FnMut(u64) -> Option<u64>,
) -> Option<u64> {
    use super::legacy_hal::mmu_v2_pascal::{self as mmu, Aperture};

    if va > read64(SYS_FIFO_INSTANCE_OFFSET + 0x208)? {
        return None;
    }
    let walk = mmu::walk_va(va).ok()?;
    let pdb = read64(SYS_FIFO_INSTANCE_OFFSET + 0x200)?;
    // System-coherent, volatile, MMU v2 with 64 KiB big-page selection.
    if pdb & 0xfff != 0xc06 {
        return None;
    }
    let mut read_table = |addr: u64, index: u64| {
        let start = addr.checked_sub(dma)?;
        let offset = start.checked_add(index)?;
        if start & (SYS_FIFO_PAGE - 1) != 0
            || index > SYS_FIFO_PAGE - 8
            || offset > SYS_FIFO_DMA_BYTES - 8
        {
            return None;
        }
        read64(offset)
    };
    let mut addr = pdb & !0xfff;
    for index in [walk.pde3, walk.pde2, walk.pde1] {
        let entry = mmu::decode_pde_single(read_table(addr, u64::from(index) * 8)?);
        if entry.aperture != Aperture::SysMemCoh {
            return None;
        }
        addr = entry.addr;
    }
    let small = mmu::decode_pde_single(read_table(addr, u64::from(walk.pde0) * 16 + 8)?);
    if small.aperture != Aperture::SysMemCoh {
        return None;
    }
    let page = mmu::decode_pte(read_table(small.addr, u64::from(walk.pte_4k) * 8)?);
    if !page.valid || page.aperture != Aperture::SysMemCoh || page.phys_addr != dma {
        return None;
    }
    page.phys_addr.checked_add(va & (SYS_FIFO_PAGE - 1))
}

pub const SYS_FIFO_GPFIFO_OFFSET: u64 = 0x100;
pub const SYS_FIFO_USERD_OFFSET: u64 = 0x800;
pub const SYS_FIFO_ENTRIES: u32 = 8;

/// Build the legacy RAMFC fields for the unpublished system-memory channel.
pub fn pascal_sys_ramfc(dma: u64, channel: u32) -> Option<[(u32, u32); 14]> {
    use crate::{fifo, mmu::ramin::Aperture};

    if dma == 0
        || dma & (SYS_FIFO_PAGE - 1) != 0
        || dma.checked_add(SYS_FIFO_DMA_BYTES)? > 1u64 << 32
        || channel >= 4096
    {
        return None;
    }
    let userd = fifo::userd_words(dma + SYS_FIFO_USERD_OFFSET, Aperture::SystemCoherent).ok()?;
    let gp_base = SYS_FIFO_VA + SYS_FIFO_GPFIFO_OFFSET;
    Some([
        (0x08, userd[0]),
        (0x0c, userd[1]),
        (0x10, 0xface),
        (0x30, 0xffff_f902),
        (0x48, gp_base as u32),
        (
            0x4c,
            ((gp_base >> 32) as u32) | (SYS_FIFO_ENTRIES.trailing_zeros() << 16),
        ),
        (0x84, 0x2040_0000),
        (0x94, 0x3000_0001),
        (0x9c, 0x0000_0100),
        (0xac, 0x0000_001f),
        (0xe4, 0x20),
        (0xe8, channel),
        (0xf8, 0x1000_3080),
        (0xfc, 0x1000_0010),
    ])
}

pub struct ScrubRequest {
    pub destination: u64,
    pub bytes: u64,
    pub push_va: u64,
    pub semaphore_va: u64,
    pub sequence: u32,
}

pub struct ScrubSubmission {
    pub push: [u32; PUSH_DWORDS],
    pub gpfifo: [u32; 2],
}

/// Builds one privileged C06F queue entry and its pushbuffer. The kernel caller
/// must own and map the pushbuffer and semaphore, and keep the destination pin
/// held through channel completion and retirement.
pub fn encode_pascal_submission<const N: usize>(
    chip: ChipId,
    heap: &Heap<'_, N>,
    pin: &Pin,
    request: ScrubRequest,
) -> Option<ScrubSubmission> {
    if !matches!(chip, ChipId::Gp100 | ChipId::Gp104) {
        return None;
    }
    let gpfifo = pascal_fifo_entry(request.push_va, PUSH_DWORDS as u32)?;
    let push = encode_zero_chunk_for_class(
        profile_for_chip(chip).copy_class,
        heap.pinned_range(pin).ok()?,
        request.destination,
        request.bytes,
        request.semaphore_va,
        request.sequence,
    )?;
    Some(ScrubSubmission { push, gpfifo })
}

/// Builds a zero-fill packet for memory pinned by this heap. The caller must
/// keep the pin and semaphore mapping live until the channel has retired.
pub fn encode_pinned_zero_chunk<const N: usize>(
    heap: &Heap<'_, N>,
    pin: &Pin,
    dst: u64,
    bytes: u64,
    semaphore_va: u64,
    sequence: u32,
) -> Option<[u32; 28]> {
    encode_zero_chunk(
        heap.pinned_range(pin).ok()?,
        dst,
        bytes,
        semaphore_va,
        sequence,
    )
}

/// Encodes one bounded, eight-byte aligned chunk. `region.end` is exclusive.
/// Method order follows NVIDIA UVM's Maxwell memset and Pascal host and CE HALs.
fn encode_zero_chunk(
    region: Range,
    dst: u64,
    bytes: u64,
    semaphore_va: u64,
    sequence: u32,
) -> Option<[u32; 28]> {
    encode_zero_chunk_for_class(
        CLASS_PASCAL_DMA_COPY_A,
        region,
        dst,
        bytes,
        semaphore_va,
        sequence,
    )
}

fn encode_zero_chunk_for_class(
    copy_class: u32,
    region: Range,
    dst: u64,
    bytes: u64,
    semaphore_va: u64,
    sequence: u32,
) -> Option<[u32; PUSH_DWORDS]> {
    let end = dst.checked_add(bytes)?;
    if bytes == 0
        || bytes > MAX_CHUNK_BYTES
        || dst & 7 != 0
        || bytes & 7 != 0
        || dst < region.start
        || end > region.end
        || end > GP100_ADDRESS_LIMIT
        || semaphore_va == 0
        || semaphore_va & 3 != 0
        || semaphore_va >= GP100_ADDRESS_LIMIT
        || sequence == 0
    {
        return None;
    }
    Some([
        method_inc(SUBCH_CE, 0x0000, 1),
        copy_class,
        method_inc(SUBCH_CE, 0x0700, 3), // remap constants A, B and components
        0,
        0,
        REMAP_ZERO_PAIR,
        method_inc(SUBCH_CE, 0x0264, 1), // destination aperture: local framebuffer
        0,
        method_inc(SUBCH_CE, 0x0408, 2), // destination upper/lower
        (dst >> 32) as u32,
        dst as u32,
        method_inc(SUBCH_CE, 0x0418, 1), // element count, not byte count
        (bytes / 8) as u32,
        method_inc(SUBCH_CE, 0x0300, 1),
        LAUNCH_PHYSICAL_REMAP,
        method_inc(0, 0x0078, 1), // host wait for idle
        0,
        method_inc(0, 0x0028, 4), // Pascal MEM_OP_A through MEM_OP_D
        0,
        0,
        0, // SYS_MEMBAR
        5 << 27,
        method_inc(SUBCH_CE, 0x0240, 3), // semaphore address and payload
        (semaphore_va >> 32) as u32,
        semaphore_va as u32,
        sequence,
        method_inc(SUBCH_CE, 0x0300, 1),
        RELEASE_ONE_WORD_FLUSH,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGION: Range = Range {
        start: 0x4_0000_0000,
        end: 0x4_1000_0000,
    };
    const SEM: u64 = 0x12_3456_7800;

    #[test]
    fn pascal_sys_ramfc_points_to_coherent_userd_and_gpfifo() {
        let words = pascal_sys_ramfc(0x1234_0000, 4095).unwrap();
        assert_eq!(words[0..2], [(8, 0x1234_0802), (12, 0)]);
        assert_eq!(words[4..6], [(0x48, 0x20100), (0x4c, 0x30000)]);
        assert_eq!(words[11], (0xe8, 4095));
        assert!(pascal_sys_ramfc(0x1234_0001, 0).is_none());
        assert!(pascal_sys_ramfc(0x1234_0000, 4096).is_none());
    }

    #[test]
    fn pascal_sys_fifo_vm_maps_only_its_scratch_page() {
        let dma = 0x1234_0000;
        let mut words = pascal_sys_fifo_vm_image(dma).unwrap();
        let read = |offset| {
            Some(
                words
                    .iter()
                    .find(|pair| pair.0 == offset)
                    .map_or(0, |pair| pair.1),
            )
        };
        for offset in [0x100, 0x200, 0x300] {
            assert_eq!(
                pascal_sys_fifo_translate(dma, SYS_FIFO_VA + offset, read),
                Some(dma + offset)
            );
        }
        assert_eq!(pascal_sys_fifo_translate(dma, SYS_FIFO_VA - 4, read), None);
        assert_eq!(
            pascal_sys_fifo_translate(dma, SYS_FIFO_VA + SYS_FIFO_PAGE, read),
            None
        );
        words[0].1 = 0;
        let read = |offset| {
            Some(
                words
                    .iter()
                    .find(|pair| pair.0 == offset)
                    .map_or(0, |pair| pair.1),
            )
        };
        assert_eq!(pascal_sys_fifo_translate(dma, SYS_FIFO_VA, read), None);
        assert!(pascal_sys_fifo_vm_image((1 << 32) - SYS_FIFO_PAGE).is_none());
    }

    #[test]
    fn pascal_fence_packet_uses_the_selected_copy_class() {
        let gp100 = pascal_fence_submission(ChipId::Gp100, 0x20200, 0x20300, 0x17).unwrap();
        let gp104 = pascal_fence_submission(ChipId::Gp104, 0x20200, 0x20300, 0x17).unwrap();
        assert_eq!(gp100.0, [0x20200, 0x2100]);
        assert_eq!(
            gp100.1,
            [0x20018000, 0xc0b5, 0x20038090, 0, 0x20300, 0x17, 0x200180c0, 0xc]
        );
        assert_eq!(gp104.1[1], 0xc1b5);
        assert!(pascal_fence_submission(ChipId::Gp104, 0x20200, 0x20300, 0).is_none());
    }

    #[test]
    fn encodes_gp100_context_chunk_and_orders_completion() {
        assert_eq!(
            encode_zero_chunk(REGION, REGION.start, 0x20_0000, SEM, 42),
            Some([
                0x2001_8000,
                0xc0b5,
                0x2003_81c0,
                0,
                0,
                0x0103_0054,
                0x2001_8099,
                0,
                0x2002_8102,
                4,
                0,
                0x2001_8106,
                0x40000,
                0x2001_80c0,
                0x2582,
                0x2001_001e,
                0,
                0x2004_000a,
                0,
                0,
                0,
                0x2800_0000,
                0x2003_8090,
                0x12,
                0x3456_7800,
                42,
                0x2001_80c0,
                0xc,
            ])
        );
    }

    #[test]
    fn rejects_invalid_chunks_and_fences() {
        for (addr, size) in [
            (REGION.start, 0),
            (REGION.start + 1, 8),
            (REGION.start, 7),
            (REGION.start - 8, 8),
            (REGION.end - 8, 16),
            (REGION.start, MAX_CHUNK_BYTES + 8),
            (u64::MAX - 7, 8),
        ] {
            assert!(encode_zero_chunk(REGION, addr, size, SEM, 1).is_none());
        }
        for (semaphore, sequence) in [(0, 1), (SEM + 1, 1), (GP100_ADDRESS_LIMIT, 1), (SEM, 0)] {
            assert!(encode_zero_chunk(REGION, REGION.start, 8, semaphore, sequence).is_none());
        }
        let range = Range {
            start: GP100_ADDRESS_LIMIT,
            end: GP100_ADDRESS_LIMIT + 8,
        };
        assert!(encode_zero_chunk(range, range.start, 8, SEM, 1).is_none());
    }

    #[test]
    fn accepts_the_exact_chunk_and_region_boundary() {
        let words = encode_zero_chunk(REGION, REGION.start, MAX_CHUNK_BYTES, SEM, 1).unwrap();
        assert_eq!(words[12], (MAX_CHUNK_BYTES / 8) as u32);
    }
}
