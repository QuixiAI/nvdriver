//! Reusable `no_std` growable kernel slab (`KernelVec<T>`) backed by
//! `nv_rs_uvm_kvzalloc` / `nv_rs_uvm_kvfree`.
//!
//! Growth and insertion copy bytes via word-wise 8-byte `u64` loops with
//! `core::hint::black_box` (`copy_nonoverlapping_words`) so LLVM never emits
//! `memcpy`/`memset`/`memmove` GOT relocations or SIMD instructions in `nvidia_rs.ko`.
use core::ffi::c_void;
use core::mem::{self, MaybeUninit};
use core::{ptr, slice};

extern "C" {
    fn nv_rs_uvm_kvzalloc(size: usize) -> *mut c_void;
    fn nv_rs_uvm_kvfree(ptr: *mut c_void);
}

const INITIAL_CAP: usize = 8;

/// Copies `len` bytes from `src` to disjoint `dst` using 8-byte `u64` words plus trailing
/// bytes, preserving `MaybeUninit` padding semantics and blocking LLVM `LoopIdiomRecognize`
/// via `core::hint::black_box` so no `memcpy` GOT relocation or SIMD instruction is emitted.
///
/// # Safety
/// `src` must be valid for reads of `len` bytes, `dst` must be valid for writes of `len`
/// bytes, and `[src, src + len)` must not overlap `[dst, dst + len)`.
#[inline]
pub(crate) unsafe fn copy_nonoverlapping_words(
    dst: *mut MaybeUninit<u8>,
    src: *const MaybeUninit<u8>,
    len: usize,
) {
    let mut off = 0usize;
    while off + 8 <= len {
        // SAFETY: caller guarantees `off + 8 <= len` bytes readable at `src` and writable at `dst`.
        let word = ptr::read_unaligned(src.add(off).cast::<MaybeUninit<u64>>());
        ptr::write_unaligned(
            core::hint::black_box(dst.add(off)).cast::<MaybeUninit<u64>>(),
            word,
        );
        off += 8;
    }
    while off < len {
        // SAFETY: caller guarantees `off < len` bytes readable at `src` and writable at `dst`.
        let byte = ptr::read(src.add(off));
        ptr::write(core::hint::black_box(dst.add(off)), byte);
        off += 1;
    }
}

/// Growable kernel-heap array with zero static BSS footprint.
pub struct KernelVec<T> {
    ptr: *mut T,
    len: usize,
    cap: usize,
}

impl<T> KernelVec<T> {
    pub const fn new() -> Self {
        Self {
            ptr: ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            // SAFETY: `self.ptr` points to `self.cap >= self.len` initialized elements
            // allocated via `nv_rs_uvm_kvzalloc`.
            unsafe { slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        if self.ptr.is_null() || self.len == 0 {
            &mut []
        } else {
            // SAFETY: exclusive `&mut self`; `self.ptr` holds `self.len` initialized elements.
            unsafe { slice::from_raw_parts_mut(self.ptr, self.len) }
        }
    }

    #[inline]
    pub fn iter(&self) -> slice::Iter<'_, T> {
        self.as_slice().iter()
    }

    #[inline]
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, T> {
        self.as_mut_slice().iter_mut()
    }

    /// Ensures capacity for at least one additional element, doubling capacity on growth.
    /// Returns `false` if allocation fails or overflows.
    #[inline(never)]
    pub fn reserve_one(&mut self) -> bool {
        if self.len < self.cap {
            return true;
        }
        let elem_size = mem::size_of::<T>();
        if elem_size == 0 {
            return false;
        }
        let new_cap = if self.cap == 0 {
            INITIAL_CAP
        } else {
            match self.cap.checked_mul(2) {
                Some(c) => c,
                None => return false,
            }
        };
        let Some(new_bytes) = new_cap.checked_mul(elem_size) else {
            return false;
        };
        // SAFETY: `nv_rs_uvm_kvzalloc` returns zeroed `kvzalloc` memory or NULL on OOM.
        let new_raw = unsafe { nv_rs_uvm_kvzalloc(new_bytes) };
        if new_raw.is_null() {
            return false;
        }
        if !self.ptr.is_null() && self.len > 0 {
            let old_bytes = self.len * elem_size;
            let src = self.ptr.cast::<MaybeUninit<u8>>();
            let dst = new_raw.cast::<MaybeUninit<u8>>();
            // SAFETY: `src` has `old_bytes` valid bytes and `dst` has `new_bytes >= old_bytes`
            // writable bytes; allocations are disjoint.
            unsafe {
                copy_nonoverlapping_words(dst, src, old_bytes);
            }
        }
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` was allocated by `nv_rs_uvm_kvzalloc`.
            unsafe { nv_rs_uvm_kvfree(self.ptr.cast()) };
        }
        self.ptr = new_raw.cast::<T>();
        self.cap = new_cap;
        true
    }

    /// Appends `value` to the end of the slab, growing if needed, and returns its index.
    #[inline(never)]
    pub fn push(&mut self, value: T) -> Option<usize> {
        if !self.reserve_one() {
            return None;
        }
        let idx = self.len;
        let elem_size = mem::size_of::<T>();
        let src = ptr::addr_of!(value).cast::<MaybeUninit<u8>>();
        // SAFETY: `idx < self.cap` and `self.ptr` is valid for `self.cap` elements.
        let dst = unsafe { self.ptr.add(idx) }.cast::<MaybeUninit<u8>>();
        // SAFETY: copying `elem_size` bytes from live local `value` into disjoint slot.
        unsafe {
            copy_nonoverlapping_words(dst, src, elem_size);
        }
        mem::forget(value);
        self.len += 1;
        Some(idx)
    }

    /// Appends an element whose bytes are all zero, written in place word by word: no stack
    /// temporary for the compiler to zero-fill with a `memset` call. Returns its index.
    ///
    /// # Safety
    /// All-zero bytes must be a valid `T` (null raw pointers, zero numbers, `false`, an enum
    /// whose discriminant 0 is a variant).
    #[inline(never)]
    #[allow(dead_code)]
    pub unsafe fn push_zeroed(&mut self) -> Option<usize> {
        if !self.reserve_one() {
            return None;
        }
        let idx = self.len;
        let elem_size = mem::size_of::<T>();
        // SAFETY: `idx < self.cap` and `self.ptr` is valid for `self.cap` elements.
        let dst = self.ptr.add(idx).cast::<MaybeUninit<u8>>();
        let mut off = 0usize;
        while off + 8 <= elem_size {
            ptr::write_unaligned(core::hint::black_box(dst.add(off)).cast::<u64>(), 0u64);
            off += 8;
        }
        while off < elem_size {
            ptr::write(core::hint::black_box(dst.add(off)), MaybeUninit::new(0u8));
            off += 1;
        }
        self.len += 1;
        Some(idx)
    }

    /// Frees the backing kernel allocation and resets length/capacity to 0.
    /// Caller is responsible for releasing any resources owned by elements first.
    pub fn clear_and_free(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` was allocated by `nv_rs_uvm_kvzalloc`.
            unsafe { nv_rs_uvm_kvfree(self.ptr.cast()) };
        }
        self.ptr = ptr::null_mut();
        self.len = 0;
        self.cap = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::MaybeUninit;

    #[no_mangle]
    extern "C" fn nv_rs_uvm_kvzalloc(size: usize) -> *mut c_void {
        if size == 0 {
            return ptr::null_mut();
        }
        let layout = std::alloc::Layout::from_size_align(size, 16).unwrap();
        // SAFETY: non-zero layout allocated via std global allocator for host unit tests.
        unsafe { std::alloc::alloc_zeroed(layout).cast::<c_void>() }
    }

    #[no_mangle]
    extern "C" fn nv_rs_uvm_kvfree(_ptr: *mut c_void) {
        // Test-only stub: leaked allocations in short-lived test process keep mock trivial
        // without tracking per-pointer sizes.
    }

    #[test]
    fn copy_nonoverlapping_words_odd_sizes_and_unaligned_offsets() {
        for len in [0usize, 1, 2, 3, 7, 8, 9, 15, 16, 17, 23, 24, 25, 31, 63, 64, 65, 137] {
            for src_off in 0..8usize {
                for dst_off in 0..8usize {
                    let mut src_buf = [MaybeUninit::new(0xaau8); 160];
                    let mut dst_buf = [MaybeUninit::new(0x55u8); 160];
                    for i in 0..len {
                        src_buf[src_off + i] = MaybeUninit::new(((i * 37 + 13) & 0xff) as u8);
                    }
                    unsafe {
                        copy_nonoverlapping_words(
                            dst_buf.as_mut_ptr().add(dst_off),
                            src_buf.as_ptr().add(src_off),
                            len,
                        );
                    }
                    for i in 0..dst_off {
                        assert_eq!(unsafe { dst_buf[i].assume_init() }, 0x55);
                    }
                    for i in 0..len {
                        assert_eq!(
                            unsafe { dst_buf[dst_off + i].assume_init() },
                            ((i * 37 + 13) & 0xff) as u8
                        );
                    }
                    for i in (dst_off + len)..160 {
                        assert_eq!(unsafe { dst_buf[i].assume_init() }, 0x55);
                    }
                }
            }
        }
    }

    #[test]
    fn kernel_vec_word_copy_growth_with_odd_and_padded_types() {
        // Odd 3-byte element (align 1, size 3): exercises trailing byte loop and unaligned writes.
        let mut small = KernelVec::<[u8; 3]>::new();
        for i in 0..37u8 {
            assert_eq!(small.push([i, i.wrapping_add(1), i.wrapping_mul(3)]), Some(i as usize));
        }
        assert_eq!(small.len(), 37);
        for i in 0..37u8 {
            assert_eq!(small.as_slice()[i as usize], [i, i.wrapping_add(1), i.wrapping_mul(3)]);
        }
        small.clear_and_free();

        // Padded 24-byte struct (align 8, internal + tail padding): exercises multi-word growth.
        #[repr(C)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        struct OddPadded {
            tag: u8,
            val: u64,
            tail: [u8; 3],
        }
        assert_eq!(mem::size_of::<OddPadded>(), 24);
        let mut big = KernelVec::<OddPadded>::new();
        for i in 0..65u64 {
            let item = OddPadded {
                tag: (i as u8).wrapping_mul(5),
                val: 0xdead_0000_0000_0000 | (i * 0x101),
                tail: [i as u8, (i as u8).wrapping_add(7), (i as u8).wrapping_add(13)],
            };
            assert_eq!(big.push(item), Some(i as usize));
        }
        assert_eq!(big.len(), 65);
        for i in 0..65u64 {
            let got = big.as_slice()[i as usize];
            assert_eq!(got.tag, (i as u8).wrapping_mul(5));
            assert_eq!(got.val, 0xdead_0000_0000_0000 | (i * 0x101));
            assert_eq!(got.tail, [i as u8, (i as u8).wrapping_add(7), (i as u8).wrapping_add(13)]);
        }
        big.clear_and_free();
    }
}
