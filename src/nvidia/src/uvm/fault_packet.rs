//! Exact 32-byte `NVC369_BUF_ENTRY` hardware MMU fault buffer packet decoder for
//! Volta, Turing, Ampere, Ada, Hopper, and Blackwell (`clc369.h`, `uvm_volta_fault_buffer.c`,
//! `uvm_hopper_fault_buffer.c`, `uvm_blackwell_fault_buffer.c` in NVIDIA 580.178.04).
use crate::gpu::chip_arch::ArchFamily;

/// Hardware fault buffer entry size (`NVC369_BUF_SIZE` = 32 bytes = 8 dwords).
pub const ENTRY_BYTES: usize = 32;

/// `NVC369_BUF_ENTRY_INST_APERTURE_*` (dword 0, bits 9:8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstAperture {
    Video,
    SystemCoherent,
    SystemNonCoherent,
    Unknown(u8),
}

/// `NV_PFAULT_ACCESS_TYPE_*` decoded to UVM access type (`uvm_volta_fault_buffer.c:105-152`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessType {
    Read,
    Write,
    AtomicStrong,
    AtomicWeak,
    Prefetch,
    Unknown(u8),
}

/// `NV_PFAULT_MMU_CLIENT_TYPE_*` (dword 7, bit 20).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientType {
    Gpc,
    Hub,
}

/// Decoded 32-byte `NVC369_BUF_ENTRY` hardware MMU fault packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultPacket {
    pub inst_aperture: InstAperture,
    pub inst_ptr: u64,
    pub addr_phys_aperture: u8,
    pub fault_addr: u64,
    pub timestamp: u64,
    pub engine_id: u16,
    pub fault_type: u8,
    pub replayable: bool,
    pub client_id: u8,
    pub access_type: AccessType,
    pub is_virtual: bool,
    pub client_type: ClientType,
    pub gpc_id: u8,
    pub protected_mode: bool,
    pub replayable_en: bool,
    pub valid: bool,
}

impl FaultPacket {
    /// Returns true if the hardware VALID bit (dword 7, bit 31) is set.
    #[inline]
    pub const fn is_valid_raw(words: &[u32; 8]) -> bool {
        (words[7] >> 31) != 0
    }

    /// Clears the hardware VALID bit (dword 7, bit 31) after consuming the entry.
    #[inline]
    pub fn clear_valid_raw(words: &mut [u32; 8]) {
        words[7] &= !(1u32 << 31);
    }

    /// Decodes an 8-dword (32-byte) `NVC369_BUF_ENTRY` packet.
    pub const fn decode(words: &[u32; 8]) -> Self {
        let inst_ap_raw = ((words[0] >> 8) & 0x3) as u8;
        let inst_aperture = match inst_ap_raw {
            0 => InstAperture::Video,
            2 => InstAperture::SystemCoherent,
            3 => InstAperture::SystemNonCoherent,
            other => InstAperture::Unknown(other),
        };
        let inst_ptr = ((words[1] as u64) << 32) | ((words[0] & !0xfff) as u64);
        let addr_phys_aperture = (words[2] & 0x3) as u8;
        let fault_addr = ((words[3] as u64) << 32) | ((words[2] & !0xfff) as u64);
        let timestamp = ((words[5] as u64) << 32) | (words[4] as u64);
        let engine_id = (words[6] & 0x1ff) as u16;
        let w7 = words[7];
        let fault_type = (w7 & 0x1f) as u8;
        let replayable = ((w7 >> 7) & 1) != 0;
        let client_id = ((w7 >> 8) & 0x7f) as u8;
        let raw_access = ((w7 >> 16) & 0xf) as u8;
        let (access_type, is_virtual) = match raw_access {
            0x0 => (AccessType::Read, true),
            0x1 => (AccessType::Write, true),
            0x2 => (AccessType::AtomicStrong, true),
            0x3 => (AccessType::Prefetch, true),
            0x4 => (AccessType::AtomicWeak, true),
            0x8 => (AccessType::Read, false),
            0x9 => (AccessType::Write, false),
            0xa => (AccessType::AtomicStrong, false),
            0xb => (AccessType::Prefetch, false),
            other => (AccessType::Unknown(other), false),
        };
        let client_type = if ((w7 >> 20) & 1) != 0 {
            ClientType::Hub
        } else {
            ClientType::Gpc
        };
        let gpc_id = ((w7 >> 24) & 0x1f) as u8;
        let protected_mode = ((w7 >> 29) & 1) != 0;
        let replayable_en = ((w7 >> 30) & 1) != 0;
        let valid = (w7 >> 31) != 0;

        Self {
            inst_aperture,
            inst_ptr,
            addr_phys_aperture,
            fault_addr,
            timestamp,
            engine_id,
            fault_type,
            replayable,
            client_id,
            access_type,
            is_virtual,
            client_type,
            gpc_id,
            protected_mode,
            replayable_en,
            valid,
        }
    }

    /// Computes the graphics subcontext `ve_id` for `family` (`uvm_hal_*_fault_buffer_get_ve_id`).
    ///
    /// On Hopper and Blackwell, `NV_PFAULT_MMU_ENG_ID_GRAPHICS = 384 (0x180)` (`gh100/dev_fault.h`);
    /// on Volta/Turing/Ampere/Ada, `NV_PFAULT_MMU_ENG_ID_GRAPHICS = 0`.
    pub const fn graphics_ve_id(&self, family: ArchFamily) -> Option<u8> {
        let base: u16 = match family {
            ArchFamily::Hopper
            | ArchFamily::Blackwell1
            | ArchFamily::Blackwell2
            | ArchFamily::Rubin => 384,
            ArchFamily::Volta | ArchFamily::Turing | ArchFamily::Ampere | ArchFamily::Ada => 0,
            ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal => return None,
        };
        if self.engine_id >= base && (self.engine_id - base) < 64 {
            Some((self.engine_id - base) as u8)
        } else {
            None
        }
    }

    /// Decodes raw `NV_PFAULT_FAULT_TYPE_*` for `family`
    /// (`uvm_volta_fault_buffer.c` vs `uvm_blackwell_fault_buffer.c:32-77`).
    ///
    /// On Blackwell (`GB100`/`GB202`), `COMPRESSION_FAILURE` (`0x0b`) is removed and
    /// value `0x0b` encodes `NV_PFAULT_FAULT_TYPE_CC_VIOLATION`.
    pub const fn decode_fault_type(&self, family: ArchFamily) -> FaultType {
        let is_blackwell = matches!(
            family,
            ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin
        );
        match self.fault_type {
            0x00 => FaultType::InvalidPde,
            0x01 => FaultType::PdeSize,
            0x02 => FaultType::InvalidPte,
            0x03 => FaultType::VaLimitViolation,
            0x04 => FaultType::UnboundInstBlock,
            0x05 => FaultType::PrivViolation,
            0x06 => FaultType::Write,
            0x07 => FaultType::Read,
            0x08 => FaultType::PitchMaskViolation,
            0x09 => FaultType::WorkCreation,
            0x0a => FaultType::UnsupportedAperture,
            0x0b if is_blackwell => FaultType::CcViolation,
            0x0b => FaultType::CompressionFailure,
            0x0c => FaultType::UnsupportedKind,
            0x0d => FaultType::RegionViolation,
            0x0e => FaultType::Poisoned,
            0x0f => FaultType::Atomic,
            other => FaultType::Unknown(other),
        }
    }

    /// Classifies the faulting MMU engine (`Graphics`, `Ce`, `Host`, or `Other`) from
    /// `(client_type, client_id, engine_id)` matching MIT `uvm_*_fault_buffer.c`.
    pub const fn mmu_engine_type(&self, family: ArchFamily) -> MmuEngineType {
        use blackwell_fault_ids as bw;
        let cid = self.client_id;
        let eid = self.engine_id;
        match family {
            ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin => {
                match self.client_type {
                    ClientType::Hub => {
                        let is_ce_client = (cid >= bw::CLIENT_HUB_HSCE0 && cid <= bw::CLIENT_HUB_HSCE7)
                            || cid == bw::CLIENT_HUB_CE0
                            || cid == bw::CLIENT_HUB_CE1
                            || cid == bw::CLIENT_HUB_CE2
                            || cid == bw::CLIENT_HUB_CE3;
                        if is_ce_client && eid >= bw::ENG_ID_CE0 && eid <= bw::ENG_ID_CE19 {
                            return MmuEngineType::Ce;
                        }
                        let is_host_client = cid == bw::CLIENT_HUB_HOST
                            || (cid >= bw::CLIENT_HUB_ESC0 && cid <= bw::CLIENT_HUB_ESC11);
                        if is_host_client
                            && ((eid >= bw::ENG_ID_HOST0 && eid <= bw::ENG_ID_HOST44)
                                || eid >= bw::ENG_ID_GRAPHICS)
                        {
                            return MmuEngineType::Host;
                        }
                        MmuEngineType::Other
                    }
                    ClientType::Gpc => {
                        if cid <= bw::CLIENT_GPC_ROP_3 && eid >= bw::ENG_ID_GRAPHICS {
                            MmuEngineType::Graphics
                        } else {
                            MmuEngineType::Other
                        }
                    }
                }
            }
            ArchFamily::Hopper => match self.client_type {
                ClientType::Hub => {
                    let is_ce_client = (cid >= 0x20 && cid <= 0x29)
                        || (cid >= 0x40 && cid <= 0x45)
                        || cid == bw::CLIENT_HUB_CE0
                        || cid == bw::CLIENT_HUB_CE1
                        || cid == bw::CLIENT_HUB_CE2
                        || cid == bw::CLIENT_HUB_CE3;
                    if is_ce_client && eid >= 43 && eid <= 52 {
                        return MmuEngineType::Ce;
                    }
                    if (cid == bw::CLIENT_HUB_HOST || cid == bw::CLIENT_HUB_ESC0)
                        && eid >= 64
                        && eid <= 108
                    {
                        return MmuEngineType::Host;
                    }
                    MmuEngineType::Other
                }
                ClientType::Gpc => {
                    if cid <= bw::CLIENT_GPC_ROP_3 && eid >= 384 {
                        MmuEngineType::Graphics
                    } else {
                        MmuEngineType::Other
                    }
                }
            },
            ArchFamily::Ampere | ArchFamily::Ada => match self.client_type {
                ClientType::Hub => {
                    let is_ce_client = (cid >= 0x20 && cid <= 0x29)
                        || (cid >= 0x40 && cid <= 0x45)
                        || cid == bw::CLIENT_HUB_CE0
                        || cid == bw::CLIENT_HUB_CE1
                        || cid == bw::CLIENT_HUB_CE2;
                    if is_ce_client && eid >= 15 && eid <= 24 {
                        return MmuEngineType::Ce;
                    }
                    if (cid == bw::CLIENT_HUB_HOST || cid == bw::CLIENT_HUB_ESC0)
                        && eid >= 32
                        && eid <= 63
                    {
                        return MmuEngineType::Host;
                    }
                    MmuEngineType::Other
                }
                ClientType::Gpc => {
                    if cid <= bw::CLIENT_GPC_ROP_3 && eid >= 64 && eid < 128 {
                        MmuEngineType::Graphics
                    } else {
                        MmuEngineType::Other
                    }
                }
            },
            ArchFamily::Volta | ArchFamily::Turing => match self.client_type {
                ClientType::Hub => {
                    let is_ce_client = (cid >= 0x20 && cid <= 0x29)
                        || cid == bw::CLIENT_HUB_CE0
                        || cid == bw::CLIENT_HUB_CE1
                        || cid == bw::CLIENT_HUB_CE2;
                    if is_ce_client && eid >= 15 && eid <= 23 {
                        return MmuEngineType::Ce;
                    }
                    let max_host = if matches!(family, ArchFamily::Turing) { 46 } else { 45 };
                    if (cid == bw::CLIENT_HUB_HOST || cid == 0x07) && eid >= 32 && eid <= max_host {
                        return MmuEngineType::Host;
                    }
                    MmuEngineType::Other
                }
                ClientType::Gpc => {
                    if cid <= 0x60 && eid >= 64 {
                        MmuEngineType::Graphics
                    } else {
                        MmuEngineType::Other
                    }
                }
            },
            ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal => MmuEngineType::Other,
        }
    }
}

/// Decoded `NV_PFAULT_FAULT_TYPE_*` classification (`uvm_volta_fault_buffer.c`,
/// `uvm_blackwell_fault_buffer.c:32-77`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultType {
    InvalidPde,
    PdeSize,
    InvalidPte,
    VaLimitViolation,
    UnboundInstBlock,
    PrivViolation,
    Write,
    Read,
    PitchMaskViolation,
    WorkCreation,
    UnsupportedAperture,
    CompressionFailure,
    CcViolation,
    UnsupportedKind,
    RegionViolation,
    Poisoned,
    Atomic,
    Unknown(u8),
}

/// UVM faulting MMU engine class (`uvm_mmu_engine_type_t`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmuEngineType {
    Graphics,
    Host,
    Ce,
    Other,
}

/// Blackwell (`GB100`/`GB202`) MMU fault client and engine IDs verified against MIT
/// open-gpu-kernel-modules 580.178.04 `kernel-open/nvidia-uvm/hwref/blackwell/gb100/dev_fault.h`,
/// `src/common/inc/swref/published/blackwell/gb202/dev_fault.h`, and
/// `kernel-open/nvidia-uvm/uvm_blackwell_fault_buffer.c`.
pub mod blackwell_fault_ids {
    // HUB Copy Engine client IDs (`uvm_blackwell_fault_buffer.c:79-93`).
    pub const CLIENT_HUB_CE0: u8 = 0x01;
    pub const CLIENT_HUB_CE1: u8 = 0x02;
    pub const CLIENT_HUB_CE3: u8 = 0x0c;
    pub const CLIENT_HUB_CE2: u8 = 0x18;
    pub const CLIENT_HUB_HSCE0: u8 = 0x20;
    pub const CLIENT_HUB_HSCE7: u8 = 0x27;

    // HUB Host / ESCHED client IDs (`uvm_blackwell_fault_buffer.c:107-113`).
    pub const CLIENT_HUB_HOST: u8 = 0x06;
    pub const CLIENT_HUB_ESC0: u8 = 0x63;
    pub const CLIENT_HUB_ESC11: u8 = 0x6e;

    // Additional Blackwell HUB client IDs (`gb202/dev_fault.h`).
    pub const CLIENT_HUB_GSPLITE1: u8 = 0x49;
    pub const CLIENT_HUB_GSPLITE2: u8 = 0x4a;
    pub const CLIENT_HUB_GSPLITE3: u8 = 0x4b;
    pub const CLIENT_HUB_FSP: u8 = 0x79;
    pub const CLIENT_HUB_GSPLITE0: u8 = 0x7b;

    // GPC ROP client IDs (`uvm_blackwell_fault_buffer.c:117`).
    pub const CLIENT_GPC_ROP_0: u8 = 0x70;
    pub const CLIENT_GPC_ROP_1: u8 = 0x71;
    pub const CLIENT_GPC_ROP_2: u8 = 0x72;
    pub const CLIENT_GPC_ROP_3: u8 = 0x73;

    // Blackwell MMU engine IDs (`gb100/dev_fault.h`, `gb202/dev_fault.h`).
    pub const ENG_ID_FSP: u16 = 7;
    pub const ENG_ID_GSPLITE0: u16 = 20;
    pub const ENG_ID_GSPLITE7: u16 = 27;
    pub const ENG_ID_CE0: u16 = 65;
    pub const ENG_ID_CE19: u16 = 84;
    pub const ENG_ID_HOST0: u16 = 85;
    pub const ENG_ID_HOST44: u16 = 129;
    pub const ENG_ID_BAR1: u16 = 256;
    pub const ENG_ID_BAR2: u16 = 320;
    pub const ENG_ID_GRAPHICS: u16 = 384;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_clc369_volta_and_hopper_fault_packets() {
        // Synthetic valid replayable GPC virtual write fault from Hopper GR subcontext 5 (eng=389)
        let mut words = [0u32; 8];
        // inst_ptr = 0x0000_0007_fdf0_1000, inst_aperture = VID_MEM (0)
        words[0] = 0xfdf0_1000;
        words[1] = 0x0000_0007;
        // fault_addr = 0x0000_7f8d_fac0_2000
        words[2] = 0xfac0_2000;
        words[3] = 0x0000_7f8d;
        // timestamp = 0x0000_0012_3456_789a
        words[4] = 0x3456_789a;
        words[5] = 0x0000_0012;
        // engine_id = 384 + 5 = 389 (Hopper GR subcontext 5)
        words[6] = 389;
        // fault_type=2 (PTE), replayable=1 (bit 7), client=0x03 (bits 14:8),
        // access=1 (VIRT_WRITE, bits 19:16), client_type=0 (GPC, bit 20),
        // gpc_id=4 (bits 28:24), replayable_en=1 (bit 30), valid=1 (bit 31)
        words[7] = 2 | (1 << 7) | (0x03 << 8) | (1 << 16) | (4 << 24) | (1 << 30) | (1 << 31);

        assert!(FaultPacket::is_valid_raw(&words));
        let pkt = FaultPacket::decode(&words);
        assert_eq!(pkt.inst_aperture, InstAperture::Video);
        assert_eq!(pkt.inst_ptr, 0x0000_0007_fdf0_1000);
        assert_eq!(pkt.fault_addr, 0x0000_7f8d_fac0_2000);
        assert_eq!(pkt.timestamp, 0x0000_0012_3456_789a);
        assert_eq!(pkt.engine_id, 389);
        assert_eq!(pkt.fault_type, 2);
        assert!(pkt.replayable);
        assert!(pkt.replayable_en);
        assert!(pkt.valid);
        assert_eq!(pkt.client_id, 0x03);
        assert_eq!(pkt.access_type, AccessType::Write);
        assert!(pkt.is_virtual);
        assert_eq!(pkt.client_type, ClientType::Gpc);
        assert_eq!(pkt.gpc_id, 4);
        assert_eq!(pkt.graphics_ve_id(ArchFamily::Hopper), Some(5));
        assert_eq!(pkt.graphics_ve_id(ArchFamily::Blackwell1), Some(5));
        assert_eq!(pkt.graphics_ve_id(ArchFamily::Volta), None);

        FaultPacket::clear_valid_raw(&mut words);
        assert!(!FaultPacket::is_valid_raw(&words));
    }

    #[test]
    fn decodes_blackwell_fault_types_and_client_engine_ids() {
        use blackwell_fault_ids as bw;

        let make = |engine_id: u16, fault_type: u8, client_id: u8, is_hub: bool| -> FaultPacket {
            let mut w = [0u32; 8];
            w[6] = u32::from(engine_id);
            w[7] = u32::from(fault_type & 0x1f)
                | (u32::from(client_id & 0x7f) << 8)
                | (if is_hub { 1 << 20 } else { 0 })
                | (1 << 31);
            FaultPacket::decode(&w)
        };

        // 0x0b: CC_VIOLATION on Blackwell (COMPRESSION_FAILURE removed), CompressionFailure on Hopper/Ampere.
        let cc = make(bw::ENG_ID_GRAPHICS, 0x0b, 0x00, false);
        assert_eq!(cc.decode_fault_type(ArchFamily::Blackwell1), FaultType::CcViolation);
        assert_eq!(cc.decode_fault_type(ArchFamily::Blackwell2), FaultType::CcViolation);
        assert_eq!(cc.decode_fault_type(ArchFamily::Hopper), FaultType::CompressionFailure);
        assert_eq!(cc.decode_fault_type(ArchFamily::Ampere), FaultType::CompressionFailure);

        // Blackwell HUB Copy Engine clients: HSCE0..7 and CE0..3 with ENG_ID_CE0..19 (65..=84).
        for cid in [
            bw::CLIENT_HUB_CE0,
            bw::CLIENT_HUB_CE1,
            bw::CLIENT_HUB_CE2,
            bw::CLIENT_HUB_CE3,
            bw::CLIENT_HUB_HSCE0,
            bw::CLIENT_HUB_HSCE7,
        ] {
            let p_lo = make(bw::ENG_ID_CE0, 0x02, cid, true);
            let p_hi = make(bw::ENG_ID_CE19, 0x02, cid, true);
            assert_eq!(p_lo.mmu_engine_type(ArchFamily::Blackwell2), MmuEngineType::Ce);
            assert_eq!(p_hi.mmu_engine_type(ArchFamily::Blackwell2), MmuEngineType::Ce);
        }
        // HSCE8 (0x28) was removed in Blackwell CE list.
        assert_eq!(
            make(bw::ENG_ID_CE0, 0x02, 0x28, true).mmu_engine_type(ArchFamily::Blackwell2),
            MmuEngineType::Other
        );

        // Blackwell HUB Host clients: HUB_HOST + HUB_ESC0..11 with HOST0..44 (85..=129) or GRAPHICS (>= 384).
        for cid in [bw::CLIENT_HUB_HOST, bw::CLIENT_HUB_ESC0, bw::CLIENT_HUB_ESC11] {
            assert_eq!(
                make(bw::ENG_ID_HOST0, 0x00, cid, true).mmu_engine_type(ArchFamily::Blackwell2),
                MmuEngineType::Host
            );
            assert_eq!(
                make(bw::ENG_ID_HOST44, 0x00, cid, true).mmu_engine_type(ArchFamily::Blackwell2),
                MmuEngineType::Host
            );
            assert_eq!(
                make(bw::ENG_ID_GRAPHICS + 3, 0x00, cid, true)
                    .mmu_engine_type(ArchFamily::Blackwell2),
                MmuEngineType::Host
            );
        }

        // Blackwell GPC Graphics clients (<= ROP_3 = 0x73, engine_id >= 384).
        let gr = make(bw::ENG_ID_GRAPHICS + 11, 0x0f, bw::CLIENT_GPC_ROP_3, false);
        assert_eq!(gr.mmu_engine_type(ArchFamily::Blackwell2), MmuEngineType::Graphics);
        assert_eq!(gr.graphics_ve_id(ArchFamily::Blackwell2), Some(11));
        assert_eq!(gr.decode_fault_type(ArchFamily::Blackwell2), FaultType::Atomic);

        // Ampere GA100 regression check: CE0..9 (15..=24), HOST0..31 (32..=63), GR (64..128).
        assert_eq!(
            make(24, 0x02, 0x29, true).mmu_engine_type(ArchFamily::Ampere),
            MmuEngineType::Ce
        );
        assert_eq!(
            make(63, 0x02, bw::CLIENT_HUB_HOST, true).mmu_engine_type(ArchFamily::Ampere),
            MmuEngineType::Host
        );
        assert_eq!(
            make(64, 0x02, bw::CLIENT_GPC_ROP_3, false).mmu_engine_type(ArchFamily::Ampere),
            MmuEngineType::Graphics
        );
    }
}
