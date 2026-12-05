//! Clean-room `#![no_std]` NVKMS 580.178.04 stateful display backend:
//! - Permissions (`GRANT` / `ACQUIRE` / `REVOKE_PERMISSIONS`, cmds 40–42)
//! - Deferred Request FIFOs (`REGISTER` / `UNREGISTER_DEFERRED_REQUEST_FIFO`, cmds 44–45)
//! - Swap-Group lifecycle, membership, clip list & cross-fd sharing (cmds 46–53)
//! - Dpy & Disp Attributes (`SET` / `GET` / `GET_VALID_VALUES`, cmds 22–27)
//! - Vblank Sync Objects & Semaphore Controls, Fliplock, Mux & Cmd 63/64 (cmds 54–64)
//! - Per-file Event Queue & Unicast Event State (cmds 32–34)

use super::{EBUSY, EINVAL, ENOSPC, EPERM, MAX_HEADS_PER_DISP, MAX_RM_DEVICES};

/// Stock 580.178.04 `NvKmsPermissionsType` values (`nvkms-api.h` / `nvidia-drm-ioctl.h`):
/// `1 = FLIPPING`, `2 = MODESET`, `3 = SUB_OWNER`.
pub const PERM_TYPE_FLIPPING: u32 = 1;
pub const PERM_TYPE_MODESET: u32 = 2;
pub const PERM_TYPE_SUB_OWNERSHIP: u32 = 3;
/// Valid bitmask in `REVOKE_PERMISSIONS` (`(1<<1)|(1<<2)|(1<<3) = 0x0e`, verified from `_nv000747kms`).
pub const PERM_REVOKE_VALID_MASK: u32 = (1 << 1) | (1 << 2) | (1 << 3);

pub const MAX_PERM_GRANTS: usize = 32;
pub const MAX_PERM_ACQUIRES: usize = 64;
pub const MAX_DEFERRED_FIFOS: usize = 64;
pub const MAX_SWAP_GROUPS: usize = 32;
pub const MAX_SWAP_GROUP_GRANTS: usize = 32;
pub const MAX_SWAP_GROUP_ACQUIRES: usize = 64;
pub const MAX_SWAP_GROUP_MEMBERS: usize = 64;
pub const MAX_VBLANK_SYNC_OBJS: usize = 32;
pub const MAX_VBLANK_SEM_CTRLS: usize = 32;
pub const MAX_DPY_ATTR_ID: u32 = 34; // 0x22 verified from `_nv002969kms`
pub const MAX_DISP_ATTR_ID: u32 = 8;
pub const MAX_EVENTS_PER_QUEUE: usize = 16;

/// Valid NVKMS event interest bitmask (`bits 0..=5`, matching `enum NvKmsEventType`).
pub const NVKMS_EVENT_INTEREST_VALID_MASK: u32 = 0x3f;

// =========================================================================
// Permissions Registry (cmds 40, 41, 42 + DRM GRANT/REVOKE_PERMISSIONS)
// =========================================================================

#[derive(Debug, Clone, Copy, Default)]
struct PermGrantEntry {
    in_use: bool,
    grant_file_id: u64,
    owner_file_id: u64,
    owner_device_handle: u32,
    rm_device_id: u32,
    perm_type: u32,
    head_mask: u32,
    dpy_mask: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct PermAcquireEntry {
    in_use: bool,
    acquirer_file_id: u64,
    acquirer_device_handle: u32,
    owner_file_id: u64,
    owner_device_handle: u32,
    grant_file_id: u64,
    rm_device_id: u32,
    perm_type: u32,
    head_mask: u32,
    dpy_mask: u32,
}

pub struct PermissionTable {
    grants: [PermGrantEntry; MAX_PERM_GRANTS],
    acquires: [PermAcquireEntry; MAX_PERM_ACQUIRES],
}

impl Default for PermissionTable {
    fn default() -> Self {
        Self::new()
    }
}

impl PermissionTable {
    pub const fn new() -> Self {
        Self {
            grants: [PermGrantEntry {
                in_use: false,
                grant_file_id: 0,
                owner_file_id: 0,
                owner_device_handle: 0,
                rm_device_id: 0,
                perm_type: 0,
                head_mask: 0,
                dpy_mask: 0,
            }; MAX_PERM_GRANTS],
            acquires: [PermAcquireEntry {
                in_use: false,
                acquirer_file_id: 0,
                acquirer_device_handle: 0,
                owner_file_id: 0,
                owner_device_handle: 0,
                grant_file_id: 0,
                rm_device_id: 0,
                perm_type: 0,
                head_mask: 0,
                dpy_mask: 0,
            }; MAX_PERM_ACQUIRES],
        }
    }

    pub fn grant(
        &mut self,
        owner_file_id: u64,
        owner_device_handle: u32,
        rm_device_id: u32,
        grant_file_id: u64,
        perm_type: u32,
        head_mask: u32,
        dpy_mask: u32,
    ) -> Result<(), i32> {
        if owner_file_id == 0
            || owner_device_handle == 0
            || rm_device_id >= MAX_RM_DEVICES
            || grant_file_id == 0
            || grant_file_id == owner_file_id
        {
            return Err(EINVAL);
        }
        if !(PERM_TYPE_FLIPPING..=PERM_TYPE_SUB_OWNERSHIP).contains(&perm_type) {
            return Err(EINVAL);
        }
        let mut free_idx = None;
        for (idx, g) in self.grants.iter().enumerate() {
            if g.in_use && g.grant_file_id == grant_file_id {
                return Err(EINVAL);
            }
            if !g.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        self.grants[idx] = PermGrantEntry {
            in_use: true,
            grant_file_id,
            owner_file_id,
            owner_device_handle,
            rm_device_id,
            perm_type,
            head_mask,
            dpy_mask,
        };
        Ok(())
    }

    pub fn grant_rm_device(&self, grant_file_id: u64) -> Result<u32, i32> {
        if grant_file_id == 0 {
            return Err(EINVAL);
        }
        for g in &self.grants {
            if g.in_use && g.grant_file_id == grant_file_id {
                return Ok(g.rm_device_id);
            }
        }
        Err(EINVAL)
    }

    pub fn acquire(
        &mut self,
        acquirer_file_id: u64,
        acquirer_device_handle: u32,
        acquirer_rm_device_id: u32,
        grant_file_id: u64,
    ) -> Result<(u32, u32, u32), i32> {
        if acquirer_file_id == 0 || acquirer_device_handle == 0 || grant_file_id == 0 {
            return Err(EINVAL);
        }
        let mut grant_idx = None;
        for (idx, g) in self.grants.iter().enumerate() {
            if g.in_use && g.grant_file_id == grant_file_id {
                if g.rm_device_id != acquirer_rm_device_id {
                    return Err(EINVAL);
                }
                grant_idx = Some(idx);
                break;
            }
        }
        let gi = grant_idx.ok_or(EINVAL)?;
        let g = self.grants[gi];

        let mut free_idx = None;
        for (idx, a) in self.acquires.iter().enumerate() {
            if !a.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let ai = free_idx.ok_or(ENOSPC)?;
        self.acquires[ai] = PermAcquireEntry {
            in_use: true,
            acquirer_file_id,
            acquirer_device_handle,
            owner_file_id: g.owner_file_id,
            owner_device_handle: g.owner_device_handle,
            grant_file_id: g.grant_file_id,
            rm_device_id: g.rm_device_id,
            perm_type: g.perm_type,
            head_mask: g.head_mask,
            dpy_mask: g.dpy_mask,
        };
        // Consume one-shot grant fd once acquired.
        self.grants[gi].in_use = false;
        Ok((g.perm_type, g.head_mask, g.dpy_mask))
    }

    /// Transactional rollback for `ACQUIRE_PERMISSIONS` if reply copyout faults:
    /// removes the acquired row and restores the exact one-shot grant so retry succeeds.
    pub fn rollback_acquire(
        &mut self,
        acquirer_file_id: u64,
        acquirer_device_handle: u32,
        grant_file_id: u64,
    ) {
        let mut target = None;
        for (idx, a) in self.acquires.iter().enumerate() {
            if a.in_use
                && a.acquirer_file_id == acquirer_file_id
                && a.acquirer_device_handle == acquirer_device_handle
                && a.grant_file_id == grant_file_id
            {
                target = Some((idx, *a));
                break;
            }
        }
        let Some((ai, a)) = target else {
            return;
        };
        self.acquires[ai].in_use = false;
        for g in &mut self.grants {
            if !g.in_use {
                *g = PermGrantEntry {
                    in_use: true,
                    grant_file_id: a.grant_file_id,
                    owner_file_id: a.owner_file_id,
                    owner_device_handle: a.owner_device_handle,
                    rm_device_id: a.rm_device_id,
                    perm_type: a.perm_type,
                    head_mask: a.head_mask,
                    dpy_mask: a.dpy_mask,
                };
                break;
            }
        }
    }

    /// Selective revocation for `REVOKE_PERMISSIONS` when `typeMask == 0` (explicit
    /// `NvKmsPermissions` record matching `perm_type`, `head_mask`, and `dpy_mask`).
    pub fn revoke_explicit(
        &mut self,
        owner_file_id: u64,
        rm_device_id: u32,
        perm_type: u32,
        head_mask: u32,
        dpy_mask: u32,
    ) -> Result<(), i32> {
        if owner_file_id == 0
            || rm_device_id >= MAX_RM_DEVICES
            || !(PERM_TYPE_FLIPPING..=PERM_TYPE_SUB_OWNERSHIP).contains(&perm_type)
        {
            return Err(EINVAL);
        }
        for g in &mut self.grants {
            if g.in_use
                && g.owner_file_id == owner_file_id
                && g.rm_device_id == rm_device_id
                && g.perm_type == perm_type
                && (head_mask == 0 || (g.head_mask & head_mask) != 0)
                && (dpy_mask == 0 || (g.dpy_mask & dpy_mask) != 0)
            {
                g.in_use = false;
            }
        }
        for a in &mut self.acquires {
            if a.in_use
                && a.owner_file_id == owner_file_id
                && a.rm_device_id == rm_device_id
                && a.perm_type == perm_type
                && (head_mask == 0 || (a.head_mask & head_mask) != 0)
                && (dpy_mask == 0 || (a.dpy_mask & dpy_mask) != 0)
            {
                a.in_use = false;
            }
        }
        Ok(())
    }

    pub fn revoke(
        &mut self,
        owner_file_id: u64,
        rm_device_id: u32,
        type_mask: u32,
        dpy_mask: u32,
    ) -> Result<(), i32> {
        if owner_file_id == 0 || rm_device_id >= MAX_RM_DEVICES {
            return Err(EINVAL);
        }
        if type_mask == 0 || (type_mask & !PERM_REVOKE_VALID_MASK) != 0 {
            return Err(EINVAL);
        }
        for g in &mut self.grants {
            if g.in_use
                && g.owner_file_id == owner_file_id
                && g.rm_device_id == rm_device_id
                && ((type_mask & (1u32 << g.perm_type)) != 0)
                && (dpy_mask == 0 || (g.dpy_mask & dpy_mask) != 0)
            {
                g.in_use = false;
            }
        }
        for a in &mut self.acquires {
            if a.in_use
                && a.owner_file_id == owner_file_id
                && a.rm_device_id == rm_device_id
                && ((type_mask & (1u32 << a.perm_type)) != 0)
                && (dpy_mask == 0 || (a.dpy_mask & dpy_mask) != 0)
            {
                a.in_use = false;
            }
        }
        Ok(())
    }

    pub fn has_permission(&self, file_id: u64, rm_device_id: u32, perm_type: u32) -> bool {
        for a in &self.acquires {
            if a.in_use
                && a.acquirer_file_id == file_id
                && a.rm_device_id == rm_device_id
                && a.perm_type == perm_type
            {
                return true;
            }
        }
        false
    }

    pub fn has_head_permission(
        &self,
        file_id: u64,
        rm_device_id: u32,
        perm_type: u32,
        head: u32,
    ) -> bool {
        if head >= MAX_HEADS_PER_DISP {
            return false;
        }
        let bit = 1u32 << head;
        for a in &self.acquires {
            if a.in_use
                && a.acquirer_file_id == file_id
                && a.rm_device_id == rm_device_id
                && a.perm_type == perm_type
                && (a.head_mask == 0 || (a.head_mask & bit) != 0)
            {
                return true;
            }
        }
        false
    }

    pub fn release_device(&mut self, file_id: u64, device_handle: u32) {
        for g in &mut self.grants {
            if g.in_use && g.owner_file_id == file_id && g.owner_device_handle == device_handle {
                g.in_use = false;
            }
        }
        for a in &mut self.acquires {
            if a.in_use
                && ((a.acquirer_file_id == file_id && a.acquirer_device_handle == device_handle)
                    || (a.owner_file_id == file_id && a.owner_device_handle == device_handle))
            {
                a.in_use = false;
            }
        }
    }

    pub fn release_file(&mut self, file_id: u64) {
        for g in &mut self.grants {
            if g.in_use && (g.owner_file_id == file_id || g.grant_file_id == file_id) {
                g.in_use = false;
            }
        }
        for a in &mut self.acquires {
            if a.in_use && (a.acquirer_file_id == file_id || a.owner_file_id == file_id) {
                a.in_use = false;
            }
        }
    }
}

// =========================================================================
// Deferred Request FIFO Registry (cmds 44, 45)
// =========================================================================

#[derive(Debug, Clone, Copy, Default)]
struct DeferredFifoEntry {
    in_use: bool,
    file_id: u64,
    device_handle: u32,
    surface_handle: u32,
    fifo_handle: u32,
}

pub struct DeferredFifoRegistry {
    next_handle: u32,
    entries: [DeferredFifoEntry; MAX_DEFERRED_FIFOS],
}

impl Default for DeferredFifoRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DeferredFifoRegistry {
    pub const fn new() -> Self {
        Self {
            next_handle: 1,
            entries: [DeferredFifoEntry {
                in_use: false,
                file_id: 0,
                device_handle: 0,
                surface_handle: 0,
                fifo_handle: 0,
            }; MAX_DEFERRED_FIFOS],
        }
    }

    pub fn register(
        &mut self,
        file_id: u64,
        device_handle: u32,
        surface_handle: u32,
    ) -> Result<u32, i32> {
        if file_id == 0 || device_handle == 0 || surface_handle == 0 {
            return Err(EINVAL);
        }
        let mut free_idx = None;
        for (idx, e) in self.entries.iter().enumerate() {
            if !e.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        let handle = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1);
        if self.next_handle == 0 {
            self.next_handle = 1;
        }
        self.entries[idx] = DeferredFifoEntry {
            in_use: true,
            file_id,
            device_handle,
            surface_handle,
            fifo_handle: handle,
        };
        Ok(handle)
    }

    pub fn unregister(
        &mut self,
        file_id: u64,
        device_handle: u32,
        fifo_handle: u32,
    ) -> Result<(), i32> {
        if file_id == 0 || device_handle == 0 || fifo_handle == 0 {
            return Err(EINVAL);
        }
        for e in &mut self.entries {
            if e.in_use
                && e.file_id == file_id
                && e.device_handle == device_handle
                && e.fifo_handle == fifo_handle
            {
                e.in_use = false;
                return Ok(());
            }
        }
        Err(EINVAL)
    }

    pub fn exists(&self, file_id: u64, device_handle: u32, fifo_handle: u32) -> bool {
        self.surface_for_fifo(file_id, device_handle, fifo_handle)
            .is_some()
    }

    pub fn surface_for_fifo(
        &self,
        file_id: u64,
        device_handle: u32,
        fifo_handle: u32,
    ) -> Option<u32> {
        for e in &self.entries {
            if e.in_use
                && e.file_id == file_id
                && e.device_handle == device_handle
                && e.fifo_handle == fifo_handle
            {
                return Some(e.surface_handle);
            }
        }
        None
    }

    pub fn release_device(&mut self, file_id: u64, device_handle: u32) {
        for e in &mut self.entries {
            if e.in_use && e.file_id == file_id && e.device_handle == device_handle {
                e.in_use = false;
            }
        }
    }

    pub fn release_file(&mut self, file_id: u64) {
        for e in &mut self.entries {
            if e.in_use && e.file_id == file_id {
                e.in_use = false;
            }
        }
    }
}

// =========================================================================
// Swap-Group Registry (cmds 46..=53)
// =========================================================================

#[derive(Debug, Clone, Copy, Default)]
struct SwapGroupEntry {
    in_use: bool,
    group_id: u32,
    owner_file_id: u64,
    owner_device_handle: u32,
    rm_device_id: u32,
    owner_handle: u32,
    head_mask_disp0: u32,
    clip_rects_count: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct SwapGroupGrantEntry {
    in_use: bool,
    grant_file_id: u64,
    group_id: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct SwapGroupAcquireEntry {
    in_use: bool,
    acquirer_file_id: u64,
    acquirer_device_handle: u32,
    acquirer_handle: u32,
    group_id: u32,
    grant_file_id: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct SwapGroupMemberEntry {
    in_use: bool,
    group_id: u32,
    file_id: u64,
    device_handle: u32,
    handle: u32,
    member_id: u32,
}

pub struct SwapGroupRegistry {
    next_id: u32,
    next_handle: u32,
    groups: [SwapGroupEntry; MAX_SWAP_GROUPS],
    grants: [SwapGroupGrantEntry; MAX_SWAP_GROUP_GRANTS],
    acquires: [SwapGroupAcquireEntry; MAX_SWAP_GROUP_ACQUIRES],
    members: [SwapGroupMemberEntry; MAX_SWAP_GROUP_MEMBERS],
}

impl Default for SwapGroupRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SwapGroupRegistry {
    pub const fn new() -> Self {
        Self {
            next_id: 1,
            next_handle: 1,
            groups: [SwapGroupEntry {
                in_use: false,
                group_id: 0,
                owner_file_id: 0,
                owner_device_handle: 0,
                rm_device_id: 0,
                owner_handle: 0,
                head_mask_disp0: 0,
                clip_rects_count: 0,
            }; MAX_SWAP_GROUPS],
            grants: [SwapGroupGrantEntry {
                in_use: false,
                grant_file_id: 0,
                group_id: 0,
            }; MAX_SWAP_GROUP_GRANTS],
            acquires: [SwapGroupAcquireEntry {
                in_use: false,
                acquirer_file_id: 0,
                acquirer_device_handle: 0,
                acquirer_handle: 0,
                group_id: 0,
                grant_file_id: 0,
            }; MAX_SWAP_GROUP_ACQUIRES],
            members: [SwapGroupMemberEntry {
                in_use: false,
                group_id: 0,
                file_id: 0,
                device_handle: 0,
                handle: 0,
                member_id: 0,
            }; MAX_SWAP_GROUP_MEMBERS],
        }
    }

    fn alloc_handle(&mut self) -> u32 {
        let h = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1);
        if self.next_handle == 0 {
            self.next_handle = 1;
        }
        h
    }

    fn find_group_id(&self, file_id: u64, device_handle: u32, handle: u32) -> Option<u32> {
        for g in &self.groups {
            if g.in_use
                && g.owner_file_id == file_id
                && g.owner_device_handle == device_handle
                && g.owner_handle == handle
            {
                return Some(g.group_id);
            }
        }
        for a in &self.acquires {
            if a.in_use
                && a.acquirer_file_id == file_id
                && a.acquirer_device_handle == device_handle
                && a.acquirer_handle == handle
            {
                return Some(a.group_id);
            }
        }
        None
    }

    pub fn alloc(
        &mut self,
        owner_file_id: u64,
        owner_device_handle: u32,
        rm_device_id: u32,
        head_masks: &[u32; 8],
        num_disps: u32,
        num_heads: u32,
    ) -> Result<u32, i32> {
        if owner_file_id == 0 || owner_device_handle == 0 || rm_device_id >= MAX_RM_DEVICES {
            return Err(EINVAL);
        }
        let valid_head_bits = if num_heads >= 32 {
            u32::MAX
        } else {
            (1u32 << num_heads).saturating_sub(1)
        };
        let mut i = 0;
        while i < 8 {
            if (i as u32) >= num_disps {
                if head_masks[i] != 0 {
                    return Err(EINVAL);
                }
            } else if (head_masks[i] & !valid_head_bits) != 0 {
                return Err(EINVAL);
            }
            i += 1;
        }
        let mut free_idx = None;
        for (idx, g) in self.groups.iter().enumerate() {
            if !g.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        let gid = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let handle = self.alloc_handle();
        self.groups[idx] = SwapGroupEntry {
            in_use: true,
            group_id: gid,
            owner_file_id,
            owner_device_handle,
            rm_device_id,
            owner_handle: handle,
            head_mask_disp0: head_masks[0],
            clip_rects_count: 0,
        };
        Ok(handle)
    }

    pub fn free(&mut self, owner_file_id: u64, device_handle: u32, handle: u32) -> Result<(), i32> {
        let mut target_gid = None;
        for g in &mut self.groups {
            if g.in_use
                && g.owner_file_id == owner_file_id
                && g.owner_device_handle == device_handle
                && g.owner_handle == handle
            {
                target_gid = Some(g.group_id);
                g.in_use = false;
                break;
            }
        }
        let gid = target_gid.ok_or(EINVAL)?;
        for gr in &mut self.grants {
            if gr.in_use && gr.group_id == gid {
                gr.in_use = false;
            }
        }
        for ac in &mut self.acquires {
            if ac.in_use && ac.group_id == gid {
                ac.in_use = false;
            }
        }
        for m in &mut self.members {
            if m.in_use && m.group_id == gid {
                m.in_use = false;
            }
        }
        Ok(())
    }

    pub fn grant(
        &mut self,
        owner_file_id: u64,
        device_handle: u32,
        handle: u32,
        grant_file_id: u64,
    ) -> Result<(), i32> {
        if grant_file_id == 0 || grant_file_id == owner_file_id {
            return Err(EINVAL);
        }
        let mut gid = None;
        for g in &self.groups {
            if g.in_use
                && g.owner_file_id == owner_file_id
                && g.owner_device_handle == device_handle
                && g.owner_handle == handle
            {
                gid = Some(g.group_id);
                break;
            }
        }
        let gid = gid.ok_or(EINVAL)?;
        let mut free_idx = None;
        for (idx, gr) in self.grants.iter().enumerate() {
            if gr.in_use && gr.grant_file_id == grant_file_id {
                return Err(EINVAL);
            }
            if !gr.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        self.grants[idx] = SwapGroupGrantEntry {
            in_use: true,
            grant_file_id,
            group_id: gid,
        };
        Ok(())
    }

    pub fn grant_rm_device(&self, grant_file_id: u64) -> Result<u32, i32> {
        for gr in &self.grants {
            if gr.in_use && gr.grant_file_id == grant_file_id {
                for g in &self.groups {
                    if g.in_use && g.group_id == gr.group_id {
                        return Ok(g.rm_device_id);
                    }
                }
            }
        }
        Err(EINVAL)
    }

    pub fn acquire(
        &mut self,
        acquirer_file_id: u64,
        acquirer_device_handle: u32,
        acquirer_rm_device_id: u32,
        grant_file_id: u64,
    ) -> Result<u32, i32> {
        if acquirer_file_id == 0 || acquirer_device_handle == 0 || grant_file_id == 0 {
            return Err(EINVAL);
        }
        let mut grant_idx = None;
        let mut gid = 0u32;
        for (idx, gr) in self.grants.iter().enumerate() {
            if gr.in_use && gr.grant_file_id == grant_file_id {
                grant_idx = Some(idx);
                gid = gr.group_id;
                break;
            }
        }
        let gi = grant_idx.ok_or(EINVAL)?;
        let mut valid_dev = false;
        for g in &self.groups {
            if g.in_use && g.group_id == gid && g.rm_device_id == acquirer_rm_device_id {
                valid_dev = true;
                break;
            }
        }
        if !valid_dev {
            return Err(EINVAL);
        }
        let mut free_idx = None;
        for (idx, ac) in self.acquires.iter().enumerate() {
            if !ac.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let ai = free_idx.ok_or(ENOSPC)?;
        let handle = self.alloc_handle();
        self.acquires[ai] = SwapGroupAcquireEntry {
            in_use: true,
            acquirer_file_id,
            acquirer_device_handle,
            acquirer_handle: handle,
            group_id: gid,
            grant_file_id,
        };
        self.grants[gi].in_use = false;
        Ok(handle)
    }

    /// Transactional rollback for `ACQUIRE_SWAP_GROUP` if reply copyout faults:
    /// removes the acquired handle and restores the exact one-shot grant fd.
    pub fn rollback_acquire(&mut self, acquirer_file_id: u64, device_handle: u32, handle: u32) {
        let mut target = None;
        for (idx, ac) in self.acquires.iter().enumerate() {
            if ac.in_use
                && ac.acquirer_file_id == acquirer_file_id
                && ac.acquirer_device_handle == device_handle
                && ac.acquirer_handle == handle
            {
                target = Some((idx, *ac));
                break;
            }
        }
        let Some((ai, ac)) = target else {
            return;
        };
        self.acquires[ai].in_use = false;
        for gr in &mut self.grants {
            if !gr.in_use {
                *gr = SwapGroupGrantEntry {
                    in_use: true,
                    grant_file_id: ac.grant_file_id,
                    group_id: ac.group_id,
                };
                break;
            }
        }
    }

    pub fn release(
        &mut self,
        acquirer_file_id: u64,
        device_handle: u32,
        handle: u32,
    ) -> Result<(), i32> {
        let mut found_gid = None;
        for ac in &mut self.acquires {
            if ac.in_use
                && ac.acquirer_file_id == acquirer_file_id
                && ac.acquirer_device_handle == device_handle
                && ac.acquirer_handle == handle
            {
                found_gid = Some(ac.group_id);
                ac.in_use = false;
                break;
            }
        }
        let gid = found_gid.ok_or(EINVAL)?;
        // Remove memberships acquired through this released handle without disturbing
        // memberships held via another live handle on the same device.
        for m in &mut self.members {
            if m.in_use
                && m.group_id == gid
                && m.file_id == acquirer_file_id
                && m.device_handle == device_handle
                && m.handle == handle
            {
                m.in_use = false;
            }
        }
        Ok(())
    }

    pub fn join(
        &mut self,
        file_id: u64,
        device_handle: u32,
        handle: u32,
        member_id: u32,
    ) -> Result<(), i32> {
        let gid = self
            .find_group_id(file_id, device_handle, handle)
            .ok_or(EINVAL)?;
        let mut free_idx = None;
        for (idx, m) in self.members.iter().enumerate() {
            if m.in_use
                && m.group_id == gid
                && m.file_id == file_id
                && m.device_handle == device_handle
                && m.handle == handle
                && m.member_id == member_id
            {
                return Ok(());
            }
            if !m.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        self.members[idx] = SwapGroupMemberEntry {
            in_use: true,
            group_id: gid,
            file_id,
            device_handle,
            handle,
            member_id,
        };
        Ok(())
    }

    pub fn leave(
        &mut self,
        file_id: u64,
        device_handle: u32,
        handle: u32,
        member_id: u32,
    ) -> Result<(), i32> {
        let gid = self
            .find_group_id(file_id, device_handle, handle)
            .ok_or(EINVAL)?;
        for m in &mut self.members {
            if m.in_use
                && m.group_id == gid
                && m.file_id == file_id
                && m.device_handle == device_handle
                && m.handle == handle
                && (member_id == 0 || m.member_id == member_id)
            {
                m.in_use = false;
                return Ok(());
            }
        }
        Err(EINVAL)
    }

    pub fn set_clip_list(
        &mut self,
        file_id: u64,
        device_handle: u32,
        handle: u32,
        n_clip_rects: u32,
    ) -> Result<(), i32> {
        let gid = self
            .find_group_id(file_id, device_handle, handle)
            .ok_or(EINVAL)?;
        for g in &mut self.groups {
            if g.in_use && g.group_id == gid {
                g.clip_rects_count = n_clip_rects;
                return Ok(());
            }
        }
        Err(EINVAL)
    }

    pub fn head_mask_disp0(&self, file_id: u64, device_handle: u32, handle: u32) -> Option<u32> {
        let gid = self.find_group_id(file_id, device_handle, handle)?;
        for g in &self.groups {
            if g.in_use && g.group_id == gid {
                return Some(g.head_mask_disp0);
            }
        }
        None
    }

    pub fn release_device(&mut self, file_id: u64, device_handle: u32) {
        let mut owned_gids = [0u32; MAX_SWAP_GROUPS];
        let mut n_gids = 0usize;
        for g in &mut self.groups {
            if g.in_use && g.owner_file_id == file_id && g.owner_device_handle == device_handle {
                if n_gids < owned_gids.len() {
                    owned_gids[n_gids] = g.group_id;
                    n_gids += 1;
                }
                g.in_use = false;
            }
        }
        for ac in &mut self.acquires {
            if ac.in_use
                && ac.acquirer_file_id == file_id
                && ac.acquirer_device_handle == device_handle
            {
                ac.in_use = false;
            }
        }
        for m in &mut self.members {
            if m.in_use && m.file_id == file_id && m.device_handle == device_handle {
                m.in_use = false;
            }
        }
        for &gid in &owned_gids[..n_gids] {
            for gr in &mut self.grants {
                if gr.in_use && gr.group_id == gid {
                    gr.in_use = false;
                }
            }
            for ac in &mut self.acquires {
                if ac.in_use && ac.group_id == gid {
                    ac.in_use = false;
                }
            }
            for m in &mut self.members {
                if m.in_use && m.group_id == gid {
                    m.in_use = false;
                }
            }
        }
    }

    pub fn release_file(&mut self, file_id: u64) {
        let mut owned_gids = [0u32; MAX_SWAP_GROUPS];
        let mut n_gids = 0usize;
        for g in &mut self.groups {
            if g.in_use && g.owner_file_id == file_id {
                if n_gids < owned_gids.len() {
                    owned_gids[n_gids] = g.group_id;
                    n_gids += 1;
                }
                g.in_use = false;
            }
        }
        for gr in &mut self.grants {
            if gr.in_use && gr.grant_file_id == file_id {
                gr.in_use = false;
            }
        }
        for ac in &mut self.acquires {
            if ac.in_use && ac.acquirer_file_id == file_id {
                ac.in_use = false;
            }
        }
        for m in &mut self.members {
            if m.in_use && m.file_id == file_id {
                m.in_use = false;
            }
        }
        for &gid in &owned_gids[..n_gids] {
            for gr in &mut self.grants {
                if gr.in_use && gr.group_id == gid {
                    gr.in_use = false;
                }
            }
            for ac in &mut self.acquires {
                if ac.in_use && ac.group_id == gid {
                    ac.in_use = false;
                }
            }
            for m in &mut self.members {
                if m.in_use && m.group_id == gid {
                    m.in_use = false;
                }
            }
        }
    }
}

// =========================================================================
// Dpy / Disp Attribute State, Vblank Sync & Sem Controls, Mux, Cmd 63/64
// =========================================================================

/// C-ABI valid-values descriptor matching 580.178.04 `NvKmsAttributeValidValuesCommonReply`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NvkmsAttrValidValues {
    /// 0 = RANGE, 1 = BITMASK, 2 = BOOLEAN
    pub value_type: u32,
    /// Bit 0 = readable, Bit 1 = writable
    pub flags: u32,
    pub min_or_mask: i64,
    pub max_val: i64,
}

const ATTR_FLAG_READ: u32 = 1 << 0;
const ATTR_FLAG_WRITE: u32 = 1 << 1;

/// Returns the exact 580 attribute metadata `(default_val, valid_values)` for a DPY attribute.
pub const fn dpy_attr_spec(attr: u32) -> Option<(i64, NvkmsAttrValidValues)> {
    let rw = ATTR_FLAG_READ | ATTR_FLAG_WRITE;
    let ro = ATTR_FLAG_READ;
    match attr {
        0 => Some((
            100,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 100,
            },
        )), // BacklightBrightness
        1 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 8192,
            },
        )), // Scanline
        2 | 3 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 3,
            },
        )), // HwHead / Head
        4 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 2,
            },
        )), // RequestedDithering
        5 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 4,
            },
        )), // RequestedDitheringMode
        6 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 3,
            },
        )), // RequestedDitheringDepth
        7 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 2,
                flags: ro,
                min_or_mask: 0,
                max_val: 1,
            },
        )), // CurrentDithering
        8 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 4,
            },
        )), // CurrentDitheringMode
        9 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 3,
            },
        )), // CurrentDitheringDepth
        10 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: -1024,
                max_val: 1023,
            },
        )), // DigitalVibrance
        11 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 100,
            },
        )), // ImageSharpening
        12 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 3,
            },
        )), // RequestedColorSpace
        13 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 3,
            },
        )), // CurrentColorSpace
        14 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 1,
            },
        )), // RequestedColorRange
        15 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 1,
            },
        )), // CurrentColorRange
        16 => Some((
            8,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 6,
                max_val: 12,
            },
        )), // CurrentColorBpc
        17 => Some((
            5,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 7,
            },
        )), // DigitalSignal (DP)
        18 => Some((
            1,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 2,
            },
        )), // DigitalLinkType
        19 => Some((
            20,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 30,
            },
        )), // DisplayportLinkRate
        20 => Some((
            540,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 2000,
            },
        )), // DisplayportLinkRate10MHz
        21 => Some((
            1,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 4,
            },
        )), // DisplayportConnectorType
        22 | 23 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 2,
                flags: ro,
                min_or_mask: 0,
                max_val: 1,
            },
        )), // DisplayportIsMultiStream / SinkIsAudioCapable
        24 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 2,
                flags: rw,
                min_or_mask: 0,
                max_val: 1,
            },
        )), // NoScanout
        25 => Some((
            1,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 4,
            },
        )), // NumberOfHardwareHeadsUsed
        26 => Some((
            48,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 240,
            },
        )), // VrrMinRefreshRate
        27 | 28 => Some((
            60_000,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: ro,
                min_or_mask: 0,
                max_val: 480_000,
            },
        )), // RefreshRate / FrameRate (mHz)
        29..=MAX_DPY_ATTR_ID => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 100,
            },
        )),
        _ => None,
    }
}

/// Returns metadata `(default_val, valid_values)` for a DISP attribute (`0..=8`).
pub const fn disp_attr_spec(attr: u32) -> Option<(i64, NvkmsAttrValidValues)> {
    let rw = ATTR_FLAG_READ | ATTR_FLAG_WRITE;
    let ro = ATTR_FLAG_READ;
    match attr {
        0 => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 2,
                flags: ro,
                min_or_mask: 0,
                max_val: 1,
            },
        )), // Stereo / Framelock capable
        1..=MAX_DISP_ATTR_ID => Some((
            0,
            NvkmsAttrValidValues {
                value_type: 0,
                flags: rw,
                min_or_mask: 0,
                max_val: 255,
            },
        )),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct DpyAttrOverride {
    in_use: bool,
    rm_device_id: u32,
    dpy_id: u32,
    attr: u32,
    value: i64,
}

#[derive(Debug, Clone, Copy, Default)]
struct DispAttrOverride {
    in_use: bool,
    rm_device_id: u32,
    disp_handle: u32,
    attr: u32,
    value: i64,
}

#[derive(Debug, Clone, Copy, Default)]
struct VblankSyncEntry {
    in_use: bool,
    file_id: u64,
    device_handle: u32,
    rm_device_id: u32,
    head: u32,
    handle: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct VblankSemEntry {
    in_use: bool,
    file_id: u64,
    device_handle: u32,
    rm_device_id: u32,
    head: u32,
    handle: u32,
    accelerated: bool,
}

pub struct DisplayControlState {
    dpy_attrs: [DpyAttrOverride; 64],
    disp_attrs: [DispAttrOverride; 32],
    next_vblank_sync_handle: u32,
    vblank_syncs: [VblankSyncEntry; MAX_VBLANK_SYNC_OBJS],
    next_vblank_sem_handle: u32,
    vblank_sems: [VblankSemEntry; MAX_VBLANK_SEM_CTRLS],
    fliplock_group: [[u32; MAX_HEADS_PER_DISP as usize]; MAX_RM_DEVICES as usize],
    mux_state: [u32; MAX_RM_DEVICES as usize],
    cmd64_marks: [[u8; 32]; MAX_RM_DEVICES as usize], // 256-bit bitmap per device
}

impl Default for DisplayControlState {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayControlState {
    pub const fn new() -> Self {
        Self {
            dpy_attrs: [DpyAttrOverride {
                in_use: false,
                rm_device_id: 0,
                dpy_id: 0,
                attr: 0,
                value: 0,
            }; 64],
            disp_attrs: [DispAttrOverride {
                in_use: false,
                rm_device_id: 0,
                disp_handle: 0,
                attr: 0,
                value: 0,
            }; 32],
            next_vblank_sync_handle: 1,
            vblank_syncs: [VblankSyncEntry {
                in_use: false,
                file_id: 0,
                device_handle: 0,
                rm_device_id: 0,
                head: 0,
                handle: 0,
            }; MAX_VBLANK_SYNC_OBJS],
            next_vblank_sem_handle: 1,
            vblank_sems: [VblankSemEntry {
                in_use: false,
                file_id: 0,
                device_handle: 0,
                rm_device_id: 0,
                head: 0,
                handle: 0,
                accelerated: false,
            }; MAX_VBLANK_SEM_CTRLS],
            fliplock_group: [[0; MAX_HEADS_PER_DISP as usize]; MAX_RM_DEVICES as usize],
            mux_state: [1; MAX_RM_DEVICES as usize], // 1 = discrete GPU active
            cmd64_marks: [[0; 32]; MAX_RM_DEVICES as usize],
        }
    }

    pub fn set_dpy_attr(
        &mut self,
        rm_device_id: u32,
        dpy_id: u32,
        attr: u32,
        value: i64,
    ) -> Result<(), i32> {
        if rm_device_id >= MAX_RM_DEVICES || dpy_id == 0 {
            return Err(EINVAL);
        }
        let (_, spec) = dpy_attr_spec(attr).ok_or(EINVAL)?;
        if (spec.flags & ATTR_FLAG_WRITE) == 0 {
            return Err(EPERM);
        }
        if value < spec.min_or_mask || value > spec.max_val {
            return Err(EINVAL);
        }
        let mut free_idx = None;
        for (idx, e) in self.dpy_attrs.iter_mut().enumerate() {
            if e.in_use && e.rm_device_id == rm_device_id && e.dpy_id == dpy_id && e.attr == attr {
                e.value = value;
                return Ok(());
            }
            if !e.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        self.dpy_attrs[idx] = DpyAttrOverride {
            in_use: true,
            rm_device_id,
            dpy_id,
            attr,
            value,
        };
        Ok(())
    }

    pub fn get_dpy_attr(&self, rm_device_id: u32, dpy_id: u32, attr: u32) -> Result<i64, i32> {
        if rm_device_id >= MAX_RM_DEVICES || dpy_id == 0 {
            return Err(EINVAL);
        }
        let (default_val, _) = dpy_attr_spec(attr).ok_or(EINVAL)?;
        for e in &self.dpy_attrs {
            if e.in_use && e.rm_device_id == rm_device_id && e.dpy_id == dpy_id && e.attr == attr {
                return Ok(e.value);
            }
        }
        Ok(default_val)
    }

    pub fn set_disp_attr(
        &mut self,
        rm_device_id: u32,
        disp_handle: u32,
        attr: u32,
        value: i64,
    ) -> Result<(), i32> {
        if rm_device_id >= MAX_RM_DEVICES || disp_handle == 0 {
            return Err(EINVAL);
        }
        let (_, spec) = disp_attr_spec(attr).ok_or(EINVAL)?;
        if (spec.flags & ATTR_FLAG_WRITE) == 0 {
            return Err(EPERM);
        }
        if value < spec.min_or_mask || value > spec.max_val {
            return Err(EINVAL);
        }
        let mut free_idx = None;
        for (idx, e) in self.disp_attrs.iter_mut().enumerate() {
            if e.in_use
                && e.rm_device_id == rm_device_id
                && e.disp_handle == disp_handle
                && e.attr == attr
            {
                e.value = value;
                return Ok(());
            }
            if !e.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        self.disp_attrs[idx] = DispAttrOverride {
            in_use: true,
            rm_device_id,
            disp_handle,
            attr,
            value,
        };
        Ok(())
    }

    pub fn get_disp_attr(
        &self,
        rm_device_id: u32,
        disp_handle: u32,
        attr: u32,
    ) -> Result<i64, i32> {
        if rm_device_id >= MAX_RM_DEVICES || disp_handle == 0 {
            return Err(EINVAL);
        }
        let (default_val, _) = disp_attr_spec(attr).ok_or(EINVAL)?;
        for e in &self.disp_attrs {
            if e.in_use
                && e.rm_device_id == rm_device_id
                && e.disp_handle == disp_handle
                && e.attr == attr
            {
                return Ok(e.value);
            }
        }
        Ok(default_val)
    }

    pub fn enable_vblank_sync(
        &mut self,
        file_id: u64,
        device_handle: u32,
        rm_device_id: u32,
        head: u32,
    ) -> Result<u32, i32> {
        if file_id == 0
            || device_handle == 0
            || rm_device_id >= MAX_RM_DEVICES
            || head >= MAX_HEADS_PER_DISP
        {
            return Err(EINVAL);
        }
        let mut free_idx = None;
        for (idx, e) in self.vblank_syncs.iter().enumerate() {
            if !e.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        let h = self.next_vblank_sync_handle;
        self.next_vblank_sync_handle = self.next_vblank_sync_handle.wrapping_add(1);
        if self.next_vblank_sync_handle == 0 {
            self.next_vblank_sync_handle = 1;
        }
        self.vblank_syncs[idx] = VblankSyncEntry {
            in_use: true,
            file_id,
            device_handle,
            rm_device_id,
            head,
            handle: h,
        };
        Ok(h)
    }

    pub fn disable_vblank_sync(
        &mut self,
        file_id: u64,
        device_handle: u32,
        head: u32,
        handle: u32,
    ) -> Result<(), i32> {
        if file_id == 0 || device_handle == 0 || head >= MAX_HEADS_PER_DISP || handle == 0 {
            return Err(EINVAL);
        }
        for e in &mut self.vblank_syncs {
            if e.in_use
                && e.file_id == file_id
                && e.device_handle == device_handle
                && e.head == head
                && e.handle == handle
            {
                e.in_use = false;
                return Ok(());
            }
        }
        Err(EINVAL)
    }

    pub fn active_vblank_syncs_for_head(&self, rm_device_id: u32, head: u32) -> u32 {
        let mut count = 0u32;
        for e in &self.vblank_syncs {
            if e.in_use && e.rm_device_id == rm_device_id && e.head == head {
                count += 1;
            }
        }
        count
    }

    pub fn enable_vblank_sem(
        &mut self,
        file_id: u64,
        device_handle: u32,
        rm_device_id: u32,
        head: u32,
    ) -> Result<u32, i32> {
        if file_id == 0
            || device_handle == 0
            || rm_device_id >= MAX_RM_DEVICES
            || head >= MAX_HEADS_PER_DISP
        {
            return Err(EINVAL);
        }
        let mut free_idx = None;
        for (idx, e) in self.vblank_sems.iter().enumerate() {
            if !e.in_use && free_idx.is_none() {
                free_idx = Some(idx);
            }
        }
        let idx = free_idx.ok_or(ENOSPC)?;
        let h = self.next_vblank_sem_handle;
        self.next_vblank_sem_handle = self.next_vblank_sem_handle.wrapping_add(1);
        if self.next_vblank_sem_handle == 0 {
            self.next_vblank_sem_handle = 1;
        }
        self.vblank_sems[idx] = VblankSemEntry {
            in_use: true,
            file_id,
            device_handle,
            rm_device_id,
            head,
            handle: h,
            accelerated: false,
        };
        Ok(h)
    }

    pub fn disable_vblank_sem(
        &mut self,
        file_id: u64,
        device_handle: u32,
        head: u32,
        handle: u32,
    ) -> Result<(), i32> {
        if file_id == 0 || device_handle == 0 || head >= MAX_HEADS_PER_DISP || handle == 0 {
            return Err(EINVAL);
        }
        for e in &mut self.vblank_sems {
            if e.in_use
                && e.file_id == file_id
                && e.device_handle == device_handle
                && e.head == head
                && e.handle == handle
            {
                e.in_use = false;
                return Ok(());
            }
        }
        Err(EINVAL)
    }

    pub fn accel_vblank_sems(&mut self, rm_device_id: u32, head_mask: u32) -> Result<u32, i32> {
        if rm_device_id >= MAX_RM_DEVICES {
            return Err(EINVAL);
        }
        let mut count = 0u32;
        for e in &mut self.vblank_sems {
            if e.in_use && e.rm_device_id == rm_device_id && ((head_mask & (1u32 << e.head)) != 0) {
                e.accelerated = true;
                count += 1;
            }
        }
        Ok(count)
    }

    pub fn set_fliplock_group(
        &mut self,
        rm_device_id: u32,
        head: u32,
        group_id: u32,
    ) -> Result<(), i32> {
        if rm_device_id >= MAX_RM_DEVICES || head >= MAX_HEADS_PER_DISP {
            return Err(EINVAL);
        }
        self.fliplock_group[rm_device_id as usize][head as usize] = group_id;
        Ok(())
    }

    pub fn switch_mux(&mut self, rm_device_id: u32, target_state: u32) -> Result<(), i32> {
        if rm_device_id >= MAX_RM_DEVICES || target_state > 2 {
            return Err(EINVAL);
        }
        if target_state != 0 {
            self.mux_state[rm_device_id as usize] = target_state;
        }
        Ok(())
    }

    pub fn get_mux_state(&self, rm_device_id: u32) -> Result<u32, i32> {
        if rm_device_id >= MAX_RM_DEVICES {
            return Err(EINVAL);
        }
        Ok(self.mux_state[rm_device_id as usize])
    }

    /// Stock 580 `cmd = 64` (`_nv003283kms`): sets `device.slot[index] = 1` for `index <= 255`.
    pub fn mark_cmd64_slot(&mut self, rm_device_id: u32, index: u32) -> Result<(), i32> {
        if rm_device_id >= MAX_RM_DEVICES {
            return Err(EINVAL);
        }
        if index <= 0xff {
            let byte = (index / 8) as usize;
            let bit = 1u8 << (index % 8);
            self.cmd64_marks[rm_device_id as usize][byte] |= bit;
        }
        Ok(())
    }

    pub fn is_cmd64_marked(&self, rm_device_id: u32, index: u32) -> bool {
        if rm_device_id >= MAX_RM_DEVICES || index > 0xff {
            return false;
        }
        let byte = (index / 8) as usize;
        let bit = 1u8 << (index % 8);
        (self.cmd64_marks[rm_device_id as usize][byte] & bit) != 0
    }

    pub fn release_device(&mut self, file_id: u64, device_handle: u32) {
        for e in &mut self.vblank_syncs {
            if e.in_use && e.file_id == file_id && e.device_handle == device_handle {
                e.in_use = false;
            }
        }
        for e in &mut self.vblank_sems {
            if e.in_use && e.file_id == file_id && e.device_handle == device_handle {
                e.in_use = false;
            }
        }
    }

    pub fn release_file(&mut self, file_id: u64) {
        for e in &mut self.vblank_syncs {
            if e.in_use && e.file_id == file_id {
                e.in_use = false;
            }
        }
        for e in &mut self.vblank_sems {
            if e.in_use && e.file_id == file_id {
                e.in_use = false;
            }
        }
    }
}

/// Validates `NVKMS_IOCTL_DECLARE_EVENT_INTEREST` (`cmd = 33`) with full 580 event mask support.
pub const fn validate_event_interest_mask(address: u64, size: u32, mask: u32) -> Result<(), i32> {
    if address == 0 || size != 8 {
        return Err(EINVAL);
    }
    if (mask & !NVKMS_EVENT_INTEREST_VALID_MASK) != 0 {
        return Err(EINVAL);
    }
    Ok(())
}

/// Validates `NVKMS_IOCTL_ALLOC_SWAP_GROUP` (`cmd = 46`, 40 B) against live disp/head counts.
pub const fn validate_alloc_swap_group_live(
    address: u64,
    size: u32,
    head_masks: &[u32; 8],
    num_disps: u32,
    num_heads: u32,
) -> Result<(), i32> {
    if address == 0 || size != 40 {
        return Err(EINVAL);
    }
    let valid_head_bits = if num_heads >= 32 {
        u32::MAX
    } else if num_heads == 0 {
        0
    } else {
        (1u32 << num_heads) - 1
    };
    let mut i = 0;
    while i < 8 {
        if (i as u32) >= num_disps {
            if head_masks[i] != 0 {
                return Err(EINVAL);
            }
        } else if (head_masks[i] & !valid_head_bits) != 0 {
            return Err(EINVAL);
        }
        i += 1;
    }
    Ok(())
}

/// Helper verifying `EBUSY` is re-exported cleanly (kept for ownership/state callers).
pub const fn _state_error_codes_check() -> i32 {
    EBUSY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_grant_acquire_revoke_lifecycle() {
        let mut pt = PermissionTable::new();
        assert_eq!(pt.grant(10, 1, 0, 20, PERM_TYPE_MODESET, 0x1, 0x1), Ok(()));
        assert_eq!(pt.grant_rm_device(20), Ok(0));
        // Duplicate grant on same fd rejected.
        assert_eq!(
            pt.grant(10, 1, 0, 20, PERM_TYPE_FLIPPING, 0x1, 0x1),
            Err(EINVAL)
        );
        // Wrong device fails acquire.
        assert_eq!(pt.acquire(30, 2, 1, 20), Err(EINVAL));
        // Matching device succeeds and consumes grant fd.
        assert_eq!(pt.acquire(30, 2, 0, 20), Ok((PERM_TYPE_MODESET, 0x1, 0x1)));
        assert!(pt.has_permission(30, 0, PERM_TYPE_MODESET));
        assert_eq!(pt.acquire(30, 2, 0, 20), Err(EINVAL));
        // Transactional rollback restores exact grant for retry.
        pt.rollback_acquire(30, 2, 20);
        assert!(!pt.has_permission(30, 0, PERM_TYPE_MODESET));
        assert_eq!(pt.acquire(30, 2, 0, 20), Ok((PERM_TYPE_MODESET, 0x1, 0x1)));
        // Freeing grantor device clears acquired permissions from that device handle only.
        assert_eq!(pt.grant(10, 2, 0, 21, PERM_TYPE_FLIPPING, 0x1, 0x1), Ok(()));
        assert_eq!(pt.acquire(31, 3, 0, 21), Ok((PERM_TYPE_FLIPPING, 0x1, 0x1)));
        pt.release_device(10, 1);
        assert!(!pt.has_permission(30, 0, PERM_TYPE_MODESET));
        assert!(pt.has_permission(31, 0, PERM_TYPE_FLIPPING));
        // Explicit selective revocation (typeMask == 0).
        assert_eq!(
            pt.revoke_explicit(10, 0, PERM_TYPE_FLIPPING, 0x1, 0x1),
            Ok(())
        );
        assert!(!pt.has_permission(31, 0, PERM_TYPE_FLIPPING));
        // Revoke removes acquired permission by type mask.
        assert_eq!(pt.grant(10, 2, 0, 22, PERM_TYPE_MODESET, 0x1, 0x1), Ok(()));
        assert_eq!(pt.acquire(30, 2, 0, 22), Ok((PERM_TYPE_MODESET, 0x1, 0x1)));
        assert_eq!(pt.revoke(10, 0, 1 << PERM_TYPE_MODESET, 0x1), Ok(()));
        assert!(!pt.has_permission(30, 0, PERM_TYPE_MODESET));
        // Invalid revoke mask rejected.
        assert_eq!(pt.revoke(10, 0, 0x100, 0), Err(EINVAL));
    }

    #[test]
    fn deferred_fifo_register_unregister_and_cleanup() {
        let mut reg = DeferredFifoRegistry::new();
        let h1 = reg.register(10, 1, 5).unwrap();
        assert!(reg.exists(10, 1, h1));
        assert_eq!(reg.unregister(10, 1, h1), Ok(()));
        assert!(!reg.exists(10, 1, h1));
        assert_eq!(reg.unregister(10, 1, h1), Err(EINVAL));
        let h2 = reg.register(10, 1, 6).unwrap();
        reg.release_file(10);
        assert!(!reg.exists(10, 1, h2));
    }

    #[test]
    fn swap_group_full_lifecycle_and_sharing() {
        let mut sg = SwapGroupRegistry::new();
        let mut masks = [0u32; 8];
        masks[0] = 0x1;
        // Rejected when num_disps == 0.
        assert_eq!(sg.alloc(10, 1, 0, &masks, 0, 0), Err(EINVAL));
        // Accepted when num_disps == 1, num_heads == 1.
        let h = sg.alloc(10, 1, 0, &masks, 1, 1).unwrap();
        assert_eq!(sg.join(10, 1, h, 77), Ok(()));
        assert_eq!(sg.set_clip_list(10, 1, h, 4), Ok(()));
        assert_eq!(sg.grant(10, 1, h, 99), Ok(()));
        assert_eq!(sg.grant_rm_device(99), Ok(0));
        let ah = sg.acquire(20, 2, 0, 99).unwrap();
        // Rollback restores grant for retry.
        sg.rollback_acquire(20, 2, ah);
        let ah = sg.acquire(20, 2, 0, 99).unwrap();
        assert_eq!(sg.join(20, 2, ah, 88), Ok(()));
        // Releasing acquired handle removes its memberships without needing explicit leave.
        assert_eq!(sg.release(20, 2, ah), Ok(()));
        assert_eq!(sg.leave(10, 1, h, 77), Ok(()));
        assert_eq!(sg.free(10, 1, h), Ok(()));
        assert_eq!(sg.free(10, 1, h), Err(EINVAL));
    }

    #[test]
    fn display_attrs_vblank_mux_and_cmd64_state() {
        let mut st = DisplayControlState::new();
        assert_eq!(st.get_dpy_attr(0, 1, 10), Ok(0)); // DigitalVibrance default
        assert_eq!(st.set_dpy_attr(0, 1, 10, 256), Ok(()));
        assert_eq!(st.get_dpy_attr(0, 1, 10), Ok(256));
        assert_eq!(st.set_dpy_attr(0, 1, 10, 5000), Err(EINVAL)); // out of range
        assert_eq!(st.set_dpy_attr(0, 1, 1, 10), Err(EPERM)); // Scanline read-only
        assert_eq!(st.get_dpy_attr(0, 1, 99), Err(EINVAL));

        assert_eq!(st.get_disp_attr(0, 1, 1), Ok(0));
        assert_eq!(st.set_disp_attr(0, 1, 1, 42), Ok(()));
        assert_eq!(st.get_disp_attr(0, 1, 1), Ok(42));

        let vs = st.enable_vblank_sync(10, 1, 0, 0).unwrap();
        assert_eq!(st.disable_vblank_sync(10, 1, 0, vs), Ok(()));
        let vsem = st.enable_vblank_sem(10, 1, 0, 0).unwrap();
        assert_eq!(st.accel_vblank_sems(0, 0x1), Ok(1));
        assert_eq!(st.disable_vblank_sem(10, 1, 0, vsem), Ok(()));

        assert_eq!(st.set_fliplock_group(0, 0, 3), Ok(()));
        assert_eq!(st.get_mux_state(0), Ok(1));
        assert_eq!(st.switch_mux(0, 2), Ok(()));
        assert_eq!(st.get_mux_state(0), Ok(2));
        assert_eq!(st.switch_mux(0, 0), Ok(()));
        assert_eq!(st.get_mux_state(0), Ok(2));
        assert_eq!(st.switch_mux(0, 3), Err(EINVAL));

        assert!(!st.is_cmd64_marked(0, 5));
        assert_eq!(st.mark_cmd64_slot(0, 5), Ok(()));
        assert!(st.is_cmd64_marked(0, 5));
    }
}
