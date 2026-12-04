//! Replay the VBIOS PMU Devinit on the Maxwell/Pascal pre-GSP path.
//!
//! On real hardware the system POST runs board Devinit before any driver loads, so a
//! Pascal driver can assume an initialized framebuffer. A VFIO guest attaches the device
//! after the host driver released it and no POST happens, so the same driver sees
//! `DEVINIT_COMPLETED` clear, `LOCAL_MEMORY_RANGE` reading zero and a framebuffer that
//! answers every store with `0xbad0fbXX`. This module replays the signed Devinit
//! application from the board's own ROM through the PMU Falcon, using the cold sequence
//! that `gp104_devinit` already implements and tests, with a minimal I/O adapter over the
//! caller's register guard.
use core::ffi::c_void;

use nv_rs_abi::NvStatus;
use nv_rs_core::gpu::{
    gp104_devinit::{self, DevinitError, DevinitIo, Phase},
    legacy_hal::chip::ChipId,
    registers::RegisterIo,
    rom,
    vbios_devinit::{self, GV100_DEVINIT_PROM_BYTES},
};

use crate::gpu::LockedGpuRegisters;

const NOTE_PHASE: u32 = 0x4c47_005c;
const NOTE_ERROR: u32 = 0x4c47_005d;
const NOTE_FB: u32 = 0x4c47_005e;

unsafe extern "C" {
    fn nv_rs_bringup_note(pci: *mut c_void, code: u32, value: u32);
    fn nv_rs_os_busy_us(microseconds: u32);
    fn nv_rs_clock_store_alloc(bytes: usize) -> *mut c_void;
    fn nv_rs_clock_store_free(pointer: *mut c_void) -> i32;
}

/// Owned kernel heap buffer for the ROM image, the same allocator the GV100 devinit stage
/// uses. The ROM read happens under the register lock, which may not sleep, so the buffer
/// is allocated and freed outside it.
struct RomBuffer {
    ptr: *mut u8,
    len: usize,
}

impl RomBuffer {
    fn alloc(len: usize) -> Option<Self> {
        let ptr = unsafe { nv_rs_clock_store_alloc(len) } as *mut u8;
        if ptr.is_null() {
            return None;
        }
        let buffer = Self { ptr, len };
        for byte in unsafe { core::slice::from_raw_parts_mut(ptr, len) } {
            *byte = core::hint::black_box(0);
        }
        Some(buffer)
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    fn as_slice(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for RomBuffer {
    fn drop(&mut self) {
        unsafe { nv_rs_clock_store_free(self.ptr.cast()) };
    }
}

/// The PCI device a Pascal chip id is expected to present in its board ROM.
const fn device_for(chip: ChipId) -> u16 {
    match chip {
        ChipId::Gp100 => 0x15f8,
        ChipId::Gp104 => 0x1b87,
        _ => 0,
    }
}

struct LegacyIo<'a> {
    guard: &'a mut LockedGpuRegisters,
    pci: *mut c_void,
    device: u16,
    verified: bool,
    consumed: bool,
}

impl RegisterIo for LegacyIo<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        RegisterIo::read32(self.guard, offset)
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        RegisterIo::write32(self.guard, offset, value)
    }
}

impl DevinitIo for LegacyIo<'_> {
    fn phase(&mut self, phase: Phase) {
        unsafe { nv_rs_bringup_note(self.pci, NOTE_PHASE, phase as u32) }
    }

    /// The ROM bytes were read from this device's own PROM window under the same register
    /// lock, so provenance is the read itself: there is no cached or user-supplied buffer
    /// that could belong to another board.
    fn verify_cold_board_rom(&mut self, rom_bytes: &[u8]) -> Result<(), NvStatus> {
        let pcir = read_rom_word(self.guard, 0x18)? as usize;
        let device = read_rom_word(self.guard, pcir as u32 + 6)? as u16;
        if device != self.device || rom_bytes.len() != GV100_DEVINIT_PROM_BYTES {
            return Err(NvStatus(0x16));
        }
        // The signature must be present where the reader looked, not assumed.
        let sig = read_rom_word(self.guard, rom::PROM_BASE)?;
        if sig & 0xffff != 0xaa55 {
            return Err(NvStatus(0x16));
        }
        self.verified = true;
        Ok(())
    }

    /// One-shot: the caller must not repeat a Devinit attempt on the same device without a
    /// fresh cold state, which is why the flag latches before the first PMU write.
    fn quarantine_before_pmu_write(&mut self) -> Result<(), NvStatus> {
        if !self.verified || self.consumed {
            return Err(NvStatus(0x16));
        }
        self.consumed = true;
        Ok(())
    }

    fn delay_us(&mut self, microseconds: u32) -> Result<(), NvStatus> {
        unsafe { nv_rs_os_busy_us(microseconds) };
        Ok(())
    }

    /// No board-specific PRE_OS or fan policy is applied here: the original driver leaves
    /// both to later stages, and inventing one would change hardware state without support.
    fn finish_devinit(&mut self) -> Result<(), NvStatus> {
        Ok(())
    }
}

fn read_rom_word(guard: &mut LockedGpuRegisters, offset: u32) -> Result<u32, NvStatus> {
    RegisterIo::read32(guard, rom::PROM_BASE + offset)
}

/// Read the board ROM through the PROM window into `buffer`.
fn read_board_rom(guard: &mut LockedGpuRegisters, buffer: &mut [u8]) -> Result<(), NvStatus> {
    for (index, chunk) in buffer.chunks_exact_mut(4).enumerate() {
        let word = read_rom_word(guard, (index as u32) * 4)?;
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    Ok(())
}

fn outcome_code(error: DevinitError) -> u32 {
    match error {
        DevinitError::Rom(_) => 1,
        DevinitError::Register(_) => 2,
        DevinitError::Imem(_) => 3,
        DevinitError::State => 4,
        DevinitError::Layout => 5,
        DevinitError::Timeout => 6,
        DevinitError::NotPosted => 7,
    }
}

/// Returns 0 on success, otherwise an encoded failure (0x8000_0000 | code).
pub(crate) fn run_on_legacy_path(guard: &mut LockedGpuRegisters, chip: ChipId) -> u32 {
    let pci = guard.pci_token();
    let device = device_for(chip);
    if device == 0 {
        return 0x8000_0000 | 0x20;
    }
    let Some(mut rom_buffer) = RomBuffer::alloc(GV100_DEVINIT_PROM_BYTES) else {
        return 0x8000_0000 | 0x21;
    };
    let rom_bytes = rom_buffer.as_mut_slice();
    if read_board_rom(guard, rom_bytes).is_err() {
        return 0x8000_0000 | 0x22;
    }
    // Validate the ROM shape before any PMU write, so a wrong board can never consume the
    // one-shot attempt.
    if vbios_devinit::parse_board_devinit(rom_bytes, device).is_err() {
        return 0x8000_0000 | 0x23;
    }
    let mut io = LegacyIo {
        guard,
        pci,
        device,
        verified: false,
        consumed: false,
    };
    match gp104_devinit::run_board_cold_devinit(&mut io, rom_buffer.as_slice(), device) {
        Ok(raw) => {
            unsafe { nv_rs_bringup_note(pci, NOTE_FB, raw) };
            0
        }
        Err(error) => {
            let code = outcome_code(error);
            unsafe { nv_rs_bringup_note(pci, NOTE_ERROR, code) };
            0x8000_0000 | code
        }
    }
}
