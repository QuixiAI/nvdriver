// SPDX-License-Identifier: MIT
//! GP100 SM numbering: which TPC gets which SM id, and how a TPC is named in each table.
//!
//! A GP100 GPC has five TPCs in two PES units. The PES masks the GPC reports
//! (GPC 0x0c30 + 4 * pes, `gr_gpc0_gpm_pd_pes_tpc_id_mask`) name a GPC's TPCs 0..n-1 in a
//! *PES-aware* numbering that interleaves the two PES (a full GPC reads 0x15 and 0x0a). The
//! per-TPC register space (TPC unit 0x504000 + 0x800 * tpc, and GPC 0x0c10 + 4 * tpc) is
//! numbered *non-PES-aware*: the TPCs of PES 0 first, then those of PES 1 (nouveau
//! `gv100_gr_nonpes_aware_tpc`, nvgpu `gr_gv11b_get_nonpes_aware_tpc`). That register index
//! is what NV2080_CTRL_CMD_GR_GET_GLOBAL_SM_ORDER calls `localTpcId`; the PES-aware number is
//! its `virtualTpcId` and the TPC number of the work distributor tables (0x405b60 and
//! 0x405ba0, as nvgpu `gr_gv11b_load_smid_config` and nouveau `tu102_gr_init_fs` write them).
//!
//! The SM order is nouveau's `gv100_gr_oneinit_sm_id` with its `gv100_gr_scg_estimate_perf`
//! (from nvgpu's `gr_gv100_init_sm_id_table`, ties to the first candidate as nouveau does):
//! each SM id goes to the TPC whose removal from the remaining set costs the least estimated
//! performance. On both Tesla P100s this reproduces NVIDIA's 580.178.04 answer to 0x2080121b
//! entry for entry, and the SM ids, distributor tables and per-TPC SM ids NVIDIA's driver
//! writes (tests below).

/// GP100 GPCs (nouveau `gp100_gr.gpc_nr`).
pub const MAX_GPCS: usize = 6;
/// PES units per GP100 GPC (nouveau `gp100_gr.ppc_nr`).
pub const PES_PER_GPC: usize = 2;
/// TPCs per GP100 GPC (nouveau `gp100_gr.tpc_nr`).
pub const MAX_TPCS_PER_GPC: u32 = 5;
const MAX_TPCS: usize = MAX_GPCS * MAX_TPCS_PER_GPC as usize;

/// The PES TPC masks of every GPC, as the GPCs report them (PES-aware numbering).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PesMasks {
    pub gpcs: u8,
    pub masks: [[u8; PES_PER_GPC]; MAX_GPCS],
}

/// One SM of the order: its GPC and the PES-aware number of its TPC (one SM per TPC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmSlot {
    pub gpc: u8,
    pub pes_tpc: u8,
}

/// SM ids 0..len() in order, packed `gpc << 4 | pes_tpc` (small enough to move in registers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmOrder {
    count: u8,
    slots: [u8; 32],
}

impl SmOrder {
    pub fn len(&self) -> usize {
        usize::from(self.count)
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn get(&self, sm: usize) -> Option<SmSlot> {
        (sm < self.len()).then(|| SmSlot {
            gpc: self.slots[sm] >> 4,
            pes_tpc: self.slots[sm] & 0xf,
        })
    }
}

impl PesMasks {
    /// All TPCs of `gpc`, PES-aware.
    pub fn tpc_mask(&self, gpc: usize) -> u32 {
        self.masks[gpc].iter().fold(0, |a, &m| a | u32::from(m))
    }

    pub fn tpc_count(&self, gpc: usize) -> u32 {
        self.tpc_mask(gpc).count_ones()
    }

    /// Whether the masks describe a GP100: 1..=6 GPCs, 1..=5 TPCs each, below bit 5, and no
    /// TPC in two PES.
    pub fn valid(&self) -> bool {
        let gpcs = usize::from(self.gpcs);
        (1..=MAX_GPCS).contains(&gpcs)
            && (0..gpcs).all(|gpc| {
                let [a, b] = self.masks[gpc];
                let all = self.tpc_mask(gpc);
                a & b == 0 && all >> MAX_TPCS_PER_GPC == 0 && all != 0
            })
    }

    /// `gv100_gr_nonpes_aware_tpc`: the register index of the TPC with PES-aware number
    /// `pes_tpc` (TPCs of earlier PES first, then its rank inside its PES).
    pub fn logical_tpc(&self, gpc: usize, pes_tpc: u32) -> Option<u32> {
        let mut before = 0;
        for &mask in &self.masks[gpc] {
            let mask = u32::from(mask);
            if pes_tpc < 8 && mask >> pes_tpc & 1 != 0 {
                return Some(before + (mask & ((1 << pes_tpc) - 1)).count_ones());
            }
            before += mask.count_ones();
        }
        None
    }

    /// The SM order (`gv100_gr_oneinit_sm_id`), or `None` when the masks are not a GP100's.
    /// Out of line, so the kernel caller's frame does not grow by it.
    #[inline(never)]
    pub fn sm_order(&self) -> Option<SmOrder> {
        if !self.valid() {
            return None;
        }
        let gpcs = usize::from(self.gpcs);
        let mut left = [0u32; MAX_GPCS];
        let mut total = 0usize;
        for (gpc, mask) in left.iter_mut().enumerate().take(gpcs) {
            *mask = self.tpc_mask(gpc);
            total += mask.count_ones() as usize;
        }
        let mut order = SmOrder {
            count: 0,
            slots: [0; 32],
        };
        if total > MAX_TPCS {
            return None;
        }
        for sm in 0..total {
            let mut best: Option<(u32, usize, u32)> = None;
            for gpc in 0..gpcs {
                for tpc in 0..MAX_TPCS_PER_GPC {
                    if left[gpc] >> tpc & 1 == 0 {
                        continue;
                    }
                    let perf = self.estimate_perf(&left, gpc, tpc)?;
                    // nouveau: "nvgpu does >= here, but this gets us RM's numbers".
                    let better = match best {
                        Some((max, _, _)) => perf > max,
                        None => true,
                    };
                    if better {
                        best = Some((perf, gpc, tpc));
                    }
                }
            }
            let (_, gpc, tpc) = best?;
            left[gpc] &= !(1 << tpc);
            order.slots[sm] = (gpc as u8) << 4 | tpc as u8;
            order.count += 1;
        }
        Some(order)
    }

    /// `gv100_gr_scg_estimate_perf`: the estimated performance of `left` without `tpc` of
    /// `gpc` (fx23.9: pixel throughput in bits 29:20, surviving PES in 19:10, balance in 9:0).
    #[inline(never)]
    fn estimate_perf(&self, left: &[u32; MAX_GPCS], dis_gpc: usize, dis_tpc: u32) -> Option<u32> {
        const SCALE: u32 = 512;
        let gpcs = usize::from(self.gpcs);
        let mut num = [0u32; MAX_GPCS];
        let mut sum = 0u32;
        let mut max_tpc = 0u32;
        let mut min_pix = SCALE;
        let mut pes_alive = 0u32;
        let mut pes_total = 0u32;
        let mut removed = false;
        for gpc in 0..gpcs {
            let mut mask = left[gpc];
            if gpc == dis_gpc && mask >> dis_tpc & 1 != 0 {
                mask &= !(1 << dis_tpc);
                removed = true;
            }
            num[gpc] = mask.count_ones();
            sum += num[gpc];
            max_tpc = max_tpc.max(num[gpc]);
            min_pix = min_pix.min(SCALE * num[gpc] / self.tpc_count(gpc));
            for &pes in &self.masks[gpc] {
                if pes == 0 {
                    continue;
                }
                pes_total += 1;
                if u32::from(pes) & mask != 0 {
                    pes_alive += 1;
                }
            }
        }
        if !removed {
            return None;
        }
        if max_tpc == 0 {
            return Some(0);
        }
        let world = SCALE * pes_alive / pes_total;
        let average = (SCALE * sum / gpcs as u32) as i32;
        let deviation = num[..gpcs]
            .iter()
            .map(|&n| (average - (SCALE * n) as i32).unsigned_abs())
            .sum::<u32>()
            / gpcs as u32;
        let norm_deviation = deviation / max_tpc;
        if norm_deviation > SCALE || world > SCALE || min_pix > SCALE {
            return None;
        }
        let balance = SCALE - norm_deviation;
        Some((1 << 20) * min_pix + (1 << 10) * world + balance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::string::String;
    use std::vec::Vec;

    /// The PES masks of the two Tesla P100s (our driver's bring-up notes 0x4c470336..3b).
    /// Card 09:00.0: GPC 0 and 1 have four TPCs, GPC 1 with three in PES 0.
    const CARD_09: PesMasks = PesMasks {
        gpcs: 6,
        masks: [
            [0x05, 0x0a],
            [0x0d, 0x02],
            [0x15, 0x0a],
            [0x15, 0x0a],
            [0x15, 0x0a],
            [0x15, 0x0a],
        ],
    };
    /// Card 0a:00.0: GPC 1 and 2 have four TPCs.
    const CARD_0A: PesMasks = PesMasks {
        gpcs: 6,
        masks: [
            [0x15, 0x0a],
            [0x05, 0x0a],
            [0x05, 0x0a],
            [0x15, 0x0a],
            [0x15, 0x0a],
            [0x15, 0x0a],
        ],
    };

    /// NVIDIA 580.178.04, 0x2080121b on each card: gpcId.localTpcId per SM, in order.
    const STOCK_09: &str = "2.0 3.0 4.0 5.0 0.0 1.0 2.3 3.3 4.3 5.3 0.2 1.1 2.1 3.1 4.1 5.1 \
                            0.1 1.3 2.4 3.4 4.4 5.4 0.3 1.2 2.2 3.2 4.2 5.2";
    const STOCK_0A: &str = "0.0 3.0 4.0 5.0 1.0 2.0 0.3 3.3 4.3 5.3 1.2 2.2 0.1 3.1 4.1 5.1 \
                            1.1 2.1 0.4 3.4 4.4 5.4 0.2 1.3 2.3 3.2 4.2 5.2";
    /// The same answers' virtualTpcId per SM.
    const STOCK_09_VIRTUAL: [u8; 28] = [
        0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 1, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4,
    ];
    const STOCK_0A_VIRTUAL: [u8; 28] = [
        0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 4, 3, 3, 4, 4, 4,
    ];

    fn listed(pes: &PesMasks) -> (String, Vec<u8>) {
        let order = pes.sm_order().unwrap();
        let mut text = Vec::new();
        let mut virt = Vec::new();
        for sm in 0..order.len() {
            let slot = order.get(sm).unwrap();
            let tpc = pes
                .logical_tpc(usize::from(slot.gpc), u32::from(slot.pes_tpc))
                .unwrap();
            text.push(std::format!("{}.{}", slot.gpc, tpc));
            virt.push(slot.pes_tpc);
        }
        (text.join(" "), virt)
    }

    #[test]
    fn the_order_is_nvidias_on_both_p100s() {
        for (pes, stock, virt) in [
            (CARD_09, STOCK_09, STOCK_09_VIRTUAL),
            (CARD_0A, STOCK_0A, STOCK_0A_VIRTUAL),
        ] {
            let stock: Vec<&str> = stock.split_whitespace().collect();
            assert_eq!(listed(&pes), (stock.join(" "), virt.to_vec()));
        }
    }

    #[test]
    fn register_index_follows_the_pes() {
        // A full GPC: PES 0 holds PES-aware 0, 2, 4, PES 1 holds 1, 3.
        let full = CARD_0A;
        let map: Vec<u32> = (0..5).map(|t| full.logical_tpc(0, t).unwrap()).collect();
        assert_eq!(map, [0, 3, 1, 4, 2]);
        // Card 09 GPC 1: PES 0 = {0, 2, 3}, PES 1 = {1}.
        let map: Vec<u32> = (0..4).map(|t| CARD_09.logical_tpc(1, t).unwrap()).collect();
        assert_eq!(map, [0, 3, 1, 2]);
        assert_eq!(CARD_09.logical_tpc(1, 4), None);
    }

    /// What `gp100_gr.rs` writes for the order: 0x405b60.. (gpc << 4 | PES-aware TPC per SM),
    /// 0x405ba0.. (SM id per GPC and PES-aware TPC) and, per GPC, the SM id of each register
    /// index (0x500c10 + 4 * tpc, TPC 0x698 and 0x088).
    fn programmed(pes: &PesMasks) -> ([u32; 7], [u32; 12], Vec<Vec<u32>>) {
        let order = pes.sm_order().unwrap();
        let mut dist = [0u32; 7];
        let mut ids = [0u32; 12];
        let mut by_register: Vec<Vec<u32>> = (0..6)
            .map(|gpc| std::vec![u32::MAX; pes.tpc_count(gpc) as usize])
            .collect();
        for sm in 0..order.len() {
            let slot = order.get(sm).unwrap();
            let (gpc, bit) = (usize::from(slot.gpc), u32::from(slot.pes_tpc));
            let sm = sm as u32;
            dist[(sm / 4) as usize] |= ((gpc as u32) << 4 | bit) << (8 * (sm % 4));
            ids[gpc + 6 * (bit / 4) as usize] |= sm << (8 * (bit % 4));
            by_register[gpc][pes.logical_tpc(gpc, bit).unwrap() as usize] = sm;
        }
        (dist, ids, by_register)
    }

    #[test]
    fn the_tables_are_what_nvidias_driver_writes() {
        // NVIDIA 580.178.04's last writes during a CUDA run (mmiotrace of 2026-12-04,
        // stock-final-writes): 0x405b60..0x405b78, 0x405ba0..0x405bcc and GPC 0x0c10.. per GPC
        // (the TPC 0x698 / 0x088 SM ids it writes equal the GPC 0x0c10 ones).
        let card_09 = (
            [
                0x50403020, 0x31211000, 0x12015141, 0x52423222, 0x33231102, 0x13035343, 0x54443424,
            ],
            [
                0x16100a04, 0x170b1105, 0x120c0600, 0x130d0701, 0x140e0802, 0x150f0903, 0, 0, 0x18,
                0x19, 0x1a, 0x1b,
            ],
            std::vec![
                std::vec![4, 0x10, 0xa, 0x16],
                std::vec![5, 0xb, 0x17, 0x11],
                std::vec![0, 0xc, 0x18, 6, 0x12],
                std::vec![1, 0xd, 0x19, 7, 0x13],
                std::vec![2, 0xe, 0x1a, 8, 0x14],
                std::vec![3, 0xf, 0x1b, 9, 0x15],
            ],
        );
        let card_0a = (
            [
                0x50403000, 0x31012010, 0x21115141, 0x52423202, 0x33032212, 0x13045343, 0x54443423,
            ],
            [
                0x120c0600, 0x17100a04, 0x18110b05, 0x130d0701, 0x140e0802, 0x150f0903, 0x16, 0, 0,
                0x19, 0x1a, 0x1b,
            ],
            std::vec![
                std::vec![0, 0xc, 0x16, 6, 0x12],
                std::vec![4, 0x10, 0xa, 0x17],
                std::vec![5, 0x11, 0xb, 0x18],
                std::vec![1, 0xd, 0x19, 7, 0x13],
                std::vec![2, 0xe, 0x1a, 8, 0x14],
                std::vec![3, 0xf, 0x1b, 9, 0x15],
            ],
        );
        assert_eq!(programmed(&CARD_09), card_09);
        assert_eq!(programmed(&CARD_0A), card_0a);
    }

    #[test]
    fn a_full_gp100_and_bad_masks() {
        let full = PesMasks {
            gpcs: 6,
            masks: [[0x15, 0x0a]; MAX_GPCS],
        };
        let order = full.sm_order().unwrap();
        assert_eq!(order.len(), 30);
        // Round by round over the GPCs, PES-aware 0, 1, 2, 3, 4.
        for sm in 0..30 {
            let slot = order.get(sm).unwrap();
            assert_eq!((slot.gpc, slot.pes_tpc), ((sm % 6) as u8, (sm / 6) as u8));
        }
        assert_eq!(order.get(30), None);
        let mut overlap = full;
        overlap.masks[2] = [0x15, 0x0b];
        assert_eq!(overlap.sm_order(), None);
        let mut empty = full;
        empty.masks[5] = [0, 0];
        assert_eq!(empty.sm_order(), None);
        let mut wide = full;
        wide.masks[0] = [0x25, 0x0a];
        assert_eq!(wide.sm_order(), None);
        let none = PesMasks {
            gpcs: 0,
            masks: [[0; 2]; MAX_GPCS],
        };
        assert_eq!(none.sm_order(), None);
    }
}
