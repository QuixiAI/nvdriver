//! Selected GV100 framebuffer ranges and unpublished allocation ownership.
//! LOCAL_MEMORY_RANGE is the original041679/043988 source, not BAR1 length.
//! Owning an arena does not initialize DRAM, scrub VPR, stop engines, or remove
//! OS framebuffer users. A kernel supplier must prove those before admission.
use super::pramin::Registers;
use core::{
    num::NonZeroU64,
    sync::atomic::{AtomicU64, Ordering},
};
use nv_rs_abi::NvStatus;
static NEXT: AtomicU64 = AtomicU64::new(1);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: u64,
    pub end: u64,
}
impl Range {
    fn overlap(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Register(NvStatus),
    VprScrubRequired,
    Geometry,
    Busy,
    Capacity,
    Invalid,
    Foreign,
}
/// Original041679: register100ce0, ECC consumes one-sixteenth of the lower
/// range. This is addressable usable size, not a proof of trained/live memory.
pub fn usable_bytes(raw: u32) -> u64 {
    let bytes = u64::from((raw >> 4) & 0x3f) << ((raw & 15) + 20);
    if raw & (1 << 30) != 0 {
        bytes / 16 * 15
    } else {
        bytes
    }
}
/// Reads a Pascal framebuffer capacity in bytes. GP100 additionally checks
/// enabled HBM partitions. GP104 uses the GP102 framebuffer capacity register
/// path, which already reports addressable capacity, including the ECC limit.
pub fn pascal_framebuffer_bytes(
    chip: crate::gpu::legacy_hal::chip::ChipId,
    mut read: impl FnMut(u32) -> Option<u32>,
) -> Option<u64> {
    use crate::gpu::legacy_hal::chip::ChipId;

    let mut read = |reg| read(reg).filter(|word| *word != u32::MAX && *word >> 20 != 0xbad);
    let report = read(0x100ce0)?;
    let capacity = usable_bytes(report);
    if capacity == 0 {
        return None;
    }
    match chip {
        ChipId::Gp104 => Some(capacity),
        ChipId::Gp100 => {
            let count = read(0x22438)?;
            let per_fbp = read(0x22458)?;
            if !(1..=8).contains(&count) || per_fbp != 2 {
                return None;
            }
            let disabled_fbp = read(0x21d38)?;
            let disabled_fbpa = read(0x21c14)?;
            let mut raw_mib = 0u64;
            for fbp in 0..count {
                if disabled_fbp & (1 << fbp) != 0 {
                    continue;
                }
                for fbpa in fbp * per_fbp..(fbp + 1) * per_fbp {
                    if disabled_fbpa & (1 << fbpa) != 0 {
                        continue;
                    }
                    let mib = read(0x90020c + fbpa * 0x4000)?;
                    if !(1..=0xffff).contains(&mib) {
                        return None;
                    }
                    raw_mib += u64::from(mib);
                }
            }
            // Partition registers report installed capacity. Compare against
            // the effective report after applying its ECC reduction.
            let expected = if report & (1 << 30) != 0 {
                (raw_mib * 15) << 16
            } else {
                raw_mib << 20
            };
            (expected == capacity).then_some(capacity)
        }
        _ => None,
    }
}

/// Decode the GP100/GP104 WPR1 bounds reported by the GM200 ACR block.
pub fn pascal_wpr1_range(capacity: u64, words: [u32; 2]) -> Result<Range, Error> {
    let [first, last] = words;
    if [first, last]
        .into_iter()
        .any(|word| word == u32::MAX || word >> 20 == 0xbad)
        || first & 15 != 2
        || last & 15 != 3
    {
        return Err(Error::Invalid);
    }
    let start = u64::from(first & 0xffff_ff00) << 8;
    let last = u64::from(last & 0xffff_ff00) << 8;
    let end = last + 0x20000;
    if start > last || end > capacity {
        return Err(Error::Geometry);
    }
    Ok(Range { start, end })
}

/// Canonical snapshot seen on GP100/GP104 and in the original GV100
/// first-open trace. This distinguishes an unconfigured signature from other
/// reversed bounds without authorizing allocations.
pub fn pascal_wpr1_reset_signature(words: [u32; 4]) -> bool {
    words == [0x0800_0000, 0x0800_0001, 0x00ff_fe02, 0x0000_0003]
}

/// Reject a proposed window when a known WPR1 range intersects it or when
/// the hardware observations are inconclusive. The caller still needs
/// exclusive ownership and evidence for the other reservations.
pub fn check_pascal_vram_window(
    capacity: u64,
    vpr_status: u32,
    wpr1: [u32; 2],
    window: Range,
) -> Result<(), Error> {
    if vpr_status == u32::MAX || vpr_status >> 20 == 0xbad || vpr_status & 3 != 2 {
        return Err(Error::Invalid);
    }
    if vpr_status & 16 != 0 {
        return Err(Error::VprScrubRequired);
    }
    let protected = pascal_wpr1_range(capacity, wpr1)?;
    if window.start >= window.end || window.end > capacity || window.overlap(protected) {
        return Err(Error::Geometry);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Discovered {
    bytes: u64,
    partitions: u32,
    wpr: [Option<Range>; 2],
}
impl Discovered {
    pub fn bytes(self) -> u64 {
        self.bytes
    }
    pub fn partitions(self) -> u32 {
        self.partitions
    }
    pub fn protected(self) -> [Option<Range>; 2] {
        self.wpr
    }
}
#[derive(Default)]
pub struct Probe {
    wpr_selector: Option<u32>,
    vpr_selector: Option<u32>,
}
impl Probe {
    pub const fn new() -> Self {
        Self {
            wpr_selector: None,
            vpr_selector: None,
        }
    }
    pub fn recovery_required(&self) -> bool {
        self.wpr_selector.is_some() || self.vpr_selector.is_some()
    }
    pub fn recover(&mut self, io: &mut impl Registers) -> Result<(), Error> {
        if let Some(selector) = self.wpr_selector {
            io.write32(0x100cd4, selector).map_err(Error::Register)?;
            self.wpr_selector = None;
        }
        if let Some(selector) = self.vpr_selector {
            io.write32(0x100cd0, selector).map_err(Error::Register)?;
            self.vpr_selector = None;
        }
        Ok(())
    }
    /// Caller serializes the entire selector sequence. Uncertain register IO
    /// retains original selector values and requires recover before retry.
    pub fn discover(&mut self, io: &mut impl Registers) -> Result<Discovered, Error> {
        if self.recovery_required() {
            return Err(Error::Busy);
        }
        let bytes = usable_bytes(io.read32(0x100ce0).map_err(Error::Register)?);
        let partitions = io.read32(0x12006c).map_err(Error::Register)? & 0x1f;
        if !(0x200000..=1u64 << 40).contains(&bytes) || partitions == 0 {
            return Err(Error::Geometry);
        }
        self.vpr_selector = Some(io.read32(0x100cd0).map_err(Error::Register)? & 15);
        io.write32(0x100cd0, 2).map_err(Error::Register)?;
        let scrub = io.read32(0x100cd0).map_err(Error::Register)? & 16 != 0;
        self.recover(io)?;
        if scrub {
            return Err(Error::VprScrubRequired);
        }
        self.wpr_selector = Some(io.read32(0x100cd4).map_err(Error::Register)? & 15);
        let mut wpr = [None; 2];
        for (index, slot) in wpr.iter_mut().enumerate() {
            // Exact016745 start/end decoding; supported region count2 is the
            // executed005947+148→016916 and016731 constructor result.
            io.write32(0x100cd4, (index as u32 + 1) * 2)
                .map_err(Error::Register)?;
            let start = u64::from(io.read32(0x100cd4).map_err(Error::Register)? >> 4) << 12;
            io.write32(0x100cd4, (index as u32 + 1) * 2 + 1)
                .map_err(Error::Register)?;
            let last = u64::from(io.read32(0x100cd4).map_err(Error::Register)? >> 4) << 12;
            if start <= last {
                *slot = Some(Range {
                    start,
                    end: last.checked_add(0x20000).ok_or(Error::Geometry)?,
                });
            }
        }
        self.recover(io)?;
        Ok(Discovered {
            bytes,
            partitions,
            wpr,
        })
    }
}
struct Record {
    generation: u64,
    range: Range,
    pins: u32,
}
static NEXT_ALLOCATION: AtomicU64 = AtomicU64::new(1);
/// Opaque allocation identity; it is not a GPU VA or a CPU mapping.
pub struct Allocation {
    owner: u64,
    slot: usize,
    generation: u64,
}
pub struct Pin {
    owner: u64,
    slot: usize,
    generation: u64,
}
/// Stable caller-owned slot storage. Kernel owners allocate it separately and
/// initialize each slot directly; no large array crosses a return-value ABI.
pub struct Slot {
    record: Option<Record>,
}
impl Slot {
    pub const fn empty() -> Self {
        Self { record: None }
    }
}
pub struct Heap<'a, const N: usize> {
    owner: NonZeroU64,
    window: Range,
    facts: Discovered,
    records: &'a mut [Slot; N],
}
impl<'a, const N: usize> Heap<'a, N> {
    /// Borrow exclusive initialized slot storage for the complete heap lifetime.
    /// Active records cannot be replaced, moved, or aliased by another heap.
    pub fn new(facts: Discovered, records: &'a mut [Slot; N]) -> Result<Self, Error> {
        let window = Range {
            start: 0x40000,
            end: facts.bytes.checked_sub(0x100000).ok_or(Error::Geometry)?,
        };
        Self::new_in_owned_window(facts, window, records)
    }

    /// The caller must independently own the supplied physical VRAM window.
    /// Memory discovery identifies bounds and exclusions, not ownership.
    pub fn new_in_owned_window(
        facts: Discovered,
        window: Range,
        records: &'a mut [Slot; N],
    ) -> Result<Self, Error> {
        if window.start >= window.end || window.end > facts.bytes {
            return Err(Error::Geometry);
        }
        if records.iter().any(|slot| slot.record.is_some()) {
            return Err(Error::Busy);
        }
        let owner = NonZeroU64::new(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
                .map_err(|_| Error::Capacity)?,
        )
        .ok_or(Error::Capacity)?;
        Ok(Self {
            owner,
            window,
            facts,
            records,
        })
    }
    fn index(&self, a: &Allocation) -> Result<usize, Error> {
        if a.owner != self.owner.get() {
            return Err(Error::Foreign);
        }
        self.records
            .get(a.slot)
            .and_then(|slot| slot.record.as_ref())
            .filter(|r| r.generation == a.generation)
            .map(|_| a.slot)
            .ok_or(Error::Foreign)
    }
    pub fn pin_count(&self, a: &Allocation) -> Result<u32, Error> {
        Ok(self.records[self.index(a)?]
            .record
            .as_ref()
            .ok_or(Error::Foreign)?
            .pins)
    }
    pub fn range(&self, a: &Allocation) -> Result<Range, Error> {
        Ok(self.records[self.index(a)?]
            .record
            .as_ref()
            .ok_or(Error::Foreign)?
            .range)
    }
    pub fn allocate(&mut self, bytes: u64, alignment: u64) -> Result<Allocation, Error> {
        if bytes == 0 || alignment < 256 || !alignment.is_power_of_two() {
            return Err(Error::Invalid);
        }
        let slot = self
            .records
            .iter()
            .position(|slot| slot.record.is_none())
            .ok_or(Error::Capacity)?;
        let mut at = self.window.start;
        loop {
            at = at
                .checked_add(alignment - 1)
                .map(|v| v & !(alignment - 1))
                .ok_or(Error::Capacity)?;
            let end = at.checked_add(bytes).ok_or(Error::Capacity)?;
            if end > self.window.end {
                return Err(Error::Capacity);
            }
            let candidate = Range { start: at, end };
            let mut next = at;
            for reserved in self.facts.wpr.iter().flatten().copied().chain(
                self.records
                    .iter()
                    .filter_map(|slot| slot.record.as_ref())
                    .map(|r| r.range),
            ) {
                if candidate.overlap(reserved) {
                    next = next.max(reserved.end);
                }
            }
            if next == at {
                let generation = NEXT_ALLOCATION
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
                    .map_err(|_| Error::Capacity)?;
                self.records[slot].record = Some(Record {
                    generation,
                    range: candidate,
                    pins: 0,
                });
                return Ok(Allocation {
                    owner: self.owner.get(),
                    slot,
                    generation,
                });
            }
            at = next;
        }
    }
    pub fn pin(&mut self, a: &Allocation) -> Result<Pin, Error> {
        let i = self.index(a)?;
        let r = self.records[i].record.as_mut().ok_or(Error::Foreign)?;
        r.pins = r.pins.checked_add(1).ok_or(Error::Capacity)?;
        Ok(Pin {
            owner: a.owner,
            slot: a.slot,
            generation: a.generation,
        })
    }
    /// Returns the range held by a live pin issued by this heap.
    pub fn pinned_range(&self, pin: &Pin) -> Result<Range, Error> {
        let identity = Allocation {
            owner: pin.owner,
            slot: pin.slot,
            generation: pin.generation,
        };
        let record = self.records[self.index(&identity)?]
            .record
            .as_ref()
            .ok_or(Error::Foreign)?;
        if record.pins == 0 {
            return Err(Error::Invalid);
        }
        Ok(record.range)
    }
    pub fn unpin(&mut self, p: Pin) -> Result<(), (Error, Pin)> {
        let a = Allocation {
            owner: p.owner,
            slot: p.slot,
            generation: p.generation,
        };
        let i = match self.index(&a) {
            Ok(i) => i,
            Err(e) => return Err((e, p)),
        };
        let Some(r) = self.records[i].record.as_mut() else {
            return Err((Error::Foreign, p));
        };
        if r.pins == 0 {
            return Err((Error::Invalid, p));
        }
        r.pins -= 1;
        Ok(())
    }
    pub fn free(&mut self, a: &Allocation) -> Result<(), Error> {
        let i = self.index(a)?;
        if self.records[i].record.as_ref().ok_or(Error::Foreign)?.pins != 0 {
            return Err(Error::Busy);
        }
        self.records[i].record = None;
        Ok(())
    }
    pub fn empty(&self) -> bool {
        self.records.iter().all(|slot| slot.record.is_none())
    }
}
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    struct Io {
        wpr: u32,
        vpr: u32,
        calls: usize,
        fail: usize,
        scrub: bool,
    }
    impl Registers for Io {
        fn read32(&mut self, o: u32) -> Result<u32, NvStatus> {
            self.calls += 1;
            if self.calls == self.fail {
                return Err(NvStatus(0x65));
            }
            Ok(match o {
                0x100ce0 => 0x80,
                0x12006c => 2,
                0x100cd0 => self.vpr | if self.scrub { 16 } else { 0 },
                0x100cd4 => {
                    self.wpr
                        | match self.wpr {
                            2 => 0x1000,
                            3 => 0x1200,
                            4 => 0x3000,
                            _ => 0,
                        }
                }
                _ => panic!("unexpectedread"),
            })
        }
        fn write32(&mut self, o: u32, v: u32) -> Result<(), NvStatus> {
            self.calls += 1;
            match o {
                0x100cd0 => self.vpr = v,
                0x100cd4 => self.wpr = v,
                _ => panic!("unexpectedwrite"),
            };
            if self.calls == self.fail {
                Err(NvStatus(0x65))
            } else {
                Ok(())
            }
        }
    }
    fn io() -> Io {
        Io {
            wpr: 5,
            vpr: 7,
            calls: 0,
            fail: 0,
            scrub: false,
        }
    }
    #[test]
    fn gp100_scrub_accepts_only_the_pinned_range_in_the_owning_heap() {
        use crate::gpu::gp100_ce_scrub::encode_pinned_zero_chunk;

        let facts = Probe::new().discover(&mut io()).unwrap();
        let mut storage = [Slot::empty()];
        let mut other_storage = [Slot::empty()];
        let mut heap = Heap::new(facts, &mut storage).unwrap();
        let other_heap = Heap::new(facts, &mut other_storage).unwrap();
        let allocation = heap.allocate(0x1000, 0x1000).unwrap();
        let range = heap.range(&allocation).unwrap();
        let pin = heap.pin(&allocation).unwrap();

        assert!(encode_pinned_zero_chunk(&heap, &pin, range.start, 0x1000, 0x4000, 1).is_some());
        assert!(encode_pinned_zero_chunk(&heap, &pin, range.end, 8, 0x4000, 1).is_none());
        assert!(encode_pinned_zero_chunk(&other_heap, &pin, range.start, 8, 0x4000, 1).is_none());
        assert_eq!(heap.free(&allocation), Err(Error::Busy));
        assert!(heap.unpin(pin).is_ok());
        assert_eq!(heap.free(&allocation), Ok(()));
    }

    #[test]
    fn owned_window_bounds_a_pinned_gp100_scrub() {
        use crate::gpu::{
            gp100_ce_scrub::{encode_pascal_submission, encode_pinned_zero_chunk, ScrubRequest},
            legacy_hal::chip::ChipId,
        };

        let mut facts = Probe::new().discover(&mut io()).unwrap();
        facts.bytes = 16 << 30;
        let window = Range {
            start: 0x100000,
            end: 0x600000,
        };
        let mut slots = [const { Slot::empty() }; 2];
        assert!(matches!(
            Heap::new_in_owned_window(
                facts,
                Range {
                    start: window.end,
                    end: window.start
                },
                &mut slots
            ),
            Err(Error::Geometry)
        ));
        assert!(matches!(
            Heap::new_in_owned_window(
                facts,
                Range {
                    start: facts.bytes - 8,
                    end: facts.bytes + 8
                },
                &mut slots
            ),
            Err(Error::Geometry)
        ));
        let mut heap = Heap::new_in_owned_window(facts, window, &mut slots).unwrap();
        // The window includes a modeled WPR interval below the first 2 MiB boundary.
        let first = heap.allocate(0x200000, 0x200000).unwrap();
        let second = heap.allocate(0x200000, 0x200000).unwrap();
        assert_eq!(
            heap.range(&first),
            Ok(Range {
                start: 0x200000,
                end: 0x400000
            })
        );
        assert_eq!(
            heap.range(&second),
            Ok(Range {
                start: 0x400000,
                end: 0x600000
            })
        );
        let pin = heap.pin(&second).unwrap();
        assert!(encode_pinned_zero_chunk(&heap, &pin, 0x400000, 0x200000, 0x4000, 1).is_some());
        assert!(encode_pinned_zero_chunk(&heap, &pin, 0x400000, 0x200008, 0x4000, 1).is_none());
        let request = |push_va| ScrubRequest {
            destination: 0x400000,
            bytes: 0x200000,
            push_va,
            semaphore_va: 0x4000,
            sequence: 1,
        };
        let gp100 =
            encode_pascal_submission(ChipId::Gp100, &heap, &pin, request(0x12_0000_1000)).unwrap();
        let gp104 =
            encode_pascal_submission(ChipId::Gp104, &heap, &pin, request(0x12_0000_1000)).unwrap();
        assert_eq!((gp100.push[1], gp104.push[1]), (0xc0b5, 0xc1b5));
        assert_eq!(&gp100.push[2..], &gp104.push[2..]);
        assert_eq!(gp100.gpfifo, [0x1000, 0x7112]);
        assert_eq!(gp104.gpfifo, gp100.gpfifo);
        assert!(
            encode_pascal_submission(ChipId::Gp104, &heap, &pin, request((1 << 40) - 4)).is_none()
        );
        assert!(encode_pascal_submission(ChipId::Gp104, &heap, &pin, request(0x1001)).is_none());
        assert_eq!(heap.free(&second), Err(Error::Busy));
        heap.free(&first).unwrap();
        assert!(matches!(
            heap.allocate(0x200008, 0x200000),
            Err(Error::Capacity)
        ));
        assert!(heap.unpin(pin).is_ok());
    }

    #[test]
    fn pascal_framebuffer_reports_match_both_measured_cards() {
        use crate::gpu::legacy_hal::chip::ChipId;

        let gp100 = |report, disabled_fbp, disabled_fbpa| {
            pascal_framebuffer_bytes(ChipId::Gp100, |offset| match offset {
                0x100ce0 => Some(report),
                0x22438 => Some(8),
                0x22458 => Some(2),
                0x21d38 => Some(disabled_fbp),
                0x21c14 => Some(disabled_fbpa),
                offset if (0x90020c..=0x93c20c).contains(&offset) => Some(1024),
                _ => None,
            })
        };
        assert_eq!(gp100(0x209, 0, 0), Some(16 << 30));
        assert_eq!(gp100(0x4000_0209, 0, 0), Some(15 << 30));
        assert_eq!(gp100(0x209, 1, 0), None);
        assert_eq!(gp100(0x209, 0, 1), None);
        assert_eq!(
            pascal_framebuffer_bytes(ChipId::Gp104, |offset| (offset == 0x100ce0)
                .then_some(0x208)),
            Some(8 << 30)
        );
        assert_eq!(
            pascal_framebuffer_bytes(ChipId::Gp104, |_| Some(0xbad0_0208)),
            None
        );
    }

    #[test]
    fn pascal_window_requires_interpretable_and_disjoint_protection() {
        let capacity = 16 << 30;
        let window = Range {
            start: 0x400000,
            end: 0x600000,
        };
        let disjoint = [0x0000_2002, 0x0000_2203];
        let overlapping = [0x0000_4002, 0x0000_4203];
        let measured = [0x00ff_fe02, 0x0000_0003];
        assert!(pascal_wpr1_reset_signature([
            0x0800_0000,
            0x0800_0001,
            measured[0],
            measured[1]
        ]));
        assert!(!pascal_wpr1_reset_signature([
            0x0800_0010,
            0x0800_0001,
            measured[0],
            measured[1]
        ]));

        assert_eq!(
            pascal_wpr1_range(capacity, overlapping),
            Ok(Range {
                start: 0x400000,
                end: 0x440000
            })
        );
        assert_eq!(
            check_pascal_vram_window(capacity, 0x2a, disjoint, window),
            Ok(())
        );
        assert_eq!(
            check_pascal_vram_window(capacity, 0x2a, overlapping, window),
            Err(Error::Geometry)
        );
        for capacity in [8 << 30, 16 << 30] {
            assert_eq!(
                check_pascal_vram_window(capacity, 0x22, measured, window),
                Err(Error::Geometry)
            );
        }
        assert_eq!(
            check_pascal_vram_window(capacity, 0x12, disjoint, window),
            Err(Error::VprScrubRequired)
        );
        assert_eq!(
            pascal_wpr1_range(capacity, [0xffff_ffff, 3]),
            Err(Error::Invalid)
        );
        assert_eq!(
            pascal_wpr1_range(0x430000, overlapping),
            Err(Error::Geometry)
        );
    }

    mod original {
        include!("vram_size_vectors.rs");
    }
    #[test]
    fn complete_register_size_fields_match_original_instructions() {
        for &(raw, expected) in original::VECTORS {
            assert_eq!(usable_bytes(raw), expected);
        }
    }
    #[test]
    fn discovered_protection_ranges_and_owned_allocator_never_overlap() {
        let mut io = io();
        let facts = Probe::new().discover(&mut io).unwrap();
        assert_eq!((io.wpr, io.vpr), (5, 7));
        assert_eq!(facts.bytes(), 8 << 20);
        assert_eq!(facts.partitions(), 2);
        assert_eq!(
            facts.protected(),
            [
                Some(Range {
                    start: 0x100000,
                    end: 0x140000
                }),
                None
            ]
        );
        let mut storage = [const { Slot::empty() }; 2];
        let mut heap = Heap::new(facts, &mut storage).unwrap();
        let a = heap.allocate(0x100000, 0x40000).unwrap();
        assert_eq!(heap.range(&a).unwrap().start, 0x140000);
        let b = heap.allocate(256, 256).unwrap();
        assert_eq!(heap.range(&b).unwrap().start, 0x40000);
        assert!(matches!(heap.allocate(256, 256), Err(Error::Capacity)));
        let p = heap.pin(&a).unwrap();
        assert_eq!(heap.free(&a), Err(Error::Busy));
        let mut other_storage = [const { Slot::empty() }; 2];
        let mut foreign = Heap::new(facts, &mut other_storage).unwrap();
        let c = foreign.allocate(256, 256).unwrap();
        assert_eq!(foreign.range(&a), Err(Error::Foreign));
        let (e, p) = foreign.unpin(p).err().unwrap();
        assert_eq!(e, Error::Foreign);
        assert!(heap.unpin(p).is_ok());
        heap.free(&a).unwrap();
        assert_eq!(heap.range(&a), Err(Error::Foreign));
        heap.free(&b).unwrap();
        foreign.free(&c).unwrap();
        assert!(heap.empty());
    }
    #[test]
    fn all_selector_failures_retain_restoration_and_active_vpr_is_refused() {
        let mut baseline = io();
        Probe::new().discover(&mut baseline).unwrap();
        for fail in 1..=baseline.calls {
            let mut io = io();
            io.fail = fail;
            let mut probe = Probe::new();
            assert!(probe.discover(&mut io).is_err());
            io.fail = 0;
            probe.recover(&mut io).unwrap();
            assert_eq!((io.wpr, io.vpr), (5, 7));
        }
        let mut io = io();
        io.scrub = true;
        let mut probe = Probe::new();
        assert_eq!(probe.discover(&mut io), Err(Error::VprScrubRequired));
        assert!(!probe.recovery_required());
        assert_eq!((io.wpr, io.vpr), (5, 7));
    }
}
