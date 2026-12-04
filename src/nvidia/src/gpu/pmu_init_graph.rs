//! INIT client-loop dependency graph (580.178.04).
//!
//! The loop is an event-driven sequencer, not a flat command list:
//!
//! - `_nv052999rm(container, callback, mask, out)` registers a node. `mask`
//!   is a 64-bit set of command indices; the helper stores `popcount(mask)`
//!   at `+0x08`, the callback at `+0x18`, and the node waits on the
//!   container list at `+0x58`.
//! - `_nv053004rm(container, N)` sets bit `N` in the completed mask and fires
//!   every node whose mask is a subset; the callback runs as
//!   `fn(container+0x80, 1)`.
//! - `_nv017901rm` tests a bit, `_nv017889rm` popcounts, `_nv017897rm` sets,
//!   `_nv017882rm` ANDs, `_nv017883rm` clears.
//!
//! The known stock nodes (`analysis/closed-driver-580/init-client-loop.md`):
//!
//! | node | deps | marks |
//! |---|---|---|
//! | THERM `0x25` primary `_nv016254rm` | `{3, 34}` | `35` |
//! | THERM `0x25` copy `_nv016255rm` | `{35}` (+`17` when gated) | — |
//! | THERM `0x24` post `_nv059214rm` | `{21, 35}` | — |
//!
//! The primary's callback runs the clock apply (`[clock+0x2f8]`) and then
//! `_nv053004rm(container, 0x23)`, which is what releases the copy-out. This
//! is why a flat "post groups in order" sequence cannot reproduce the stock
//! release points.

use crate::gpu::pmu_therm_clk;

/// `_nv053004rm` accepts command indices `<= 0x3f`.
pub const MAX_COMMAND: u8 = 0x3f;

/// A side effect a fired node performs on the completed mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// The callback calls `_nv053004rm(container, N)`.
    Mark(u8),
    /// The callback has no further command side effect.
    None,
}

/// One node in the INIT graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub deps: u64,
    pub action: Action,
}

/// Fixed-capacity graph; `N <= 64` so the fired set fits a `u64`.
pub struct InitGraph<const N: usize> {
    completed: u64,
    nodes: [Node; N],
    fired: u64,
}

impl<const N: usize> InitGraph<N> {
    pub const fn new(nodes: [Node; N]) -> Self {
        Self {
            completed: 0,
            nodes,
            fired: 0,
        }
    }

    pub const fn completed(&self) -> u64 {
        self.completed
    }

    pub const fn fired(&self) -> u64 {
        self.fired
    }

    fn set(&mut self, cmd: u8) {
        self.completed |= 1u64 << (cmd & 63);
    }

    /// Mark `cmd` complete and fire every newly satisfied node, including
    /// nodes released by a fired node's `Mark` action. Returns the fired
    /// mask, or `None` if `cmd` is outside the 0..=0x3f range.
    pub fn complete(&mut self, cmd: u8) -> Option<u64> {
        if cmd > MAX_COMMAND {
            return None;
        }
        self.set(cmd);
        loop {
            let mut changed = false;
            for index in 0..N {
                let bit = 1u64 << index;
                if self.fired & bit != 0 {
                    continue;
                }
                if self.nodes[index].deps & !self.completed != 0 {
                    continue;
                }
                self.fired |= bit;
                if let Action::Mark(next) = self.nodes[index].action {
                    self.set(next);
                }
                changed = true;
            }
            if !changed {
                break;
            }
        }
        Some(self.fired)
    }
}

/// The three THERM client nodes, in registration order.
pub const STOCK_THERM_NODES: [Node; 3] = [
    Node {
        deps: pmu_therm_clk::class25_primary_deps(),
        action: Action::Mark(pmu_therm_clk::CMD_THERM_CLASS25_COPY),
    },
    Node {
        deps: pmu_therm_clk::class25_copy_deps(false, 0),
        action: Action::None,
    },
    Node {
        deps: pmu_therm_clk::class24_post_deps(),
        action: Action::None,
    },
];

/// `STOCK_THERM_NODES` indices.
pub const CLASS25_PRIMARY: u32 = 0;
pub const CLASS25_COPY: u32 = 1;
pub const CLASS24_POST: u32 = 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class25_primary_releases_the_copy_out_inside_its_own_fire() {
        let mut graph = InitGraph::new(STOCK_THERM_NODES);
        assert_eq!(graph.complete(pmu_therm_clk::CMD_PERF_3), Some(0));
        assert_eq!(graph.fired(), 0);

        let fired = graph
            .complete(pmu_therm_clk::CMD_THERM_CLASS25_PRIMARY)
            .unwrap();
        assert_eq!(fired, (1 << CLASS25_PRIMARY) | (1 << CLASS25_COPY));
        assert_eq!(
            graph.completed() & (1 << pmu_therm_clk::CMD_THERM_CLASS25_COPY),
            1 << pmu_therm_clk::CMD_THERM_CLASS25_COPY,
            "primary marks command 35"
        );
        assert_eq!(graph.fired() & (1 << CLASS24_POST), 0);

        let fired = graph
            .complete(pmu_therm_clk::CMD_THERM_CLASS24_POST)
            .unwrap();
        assert_eq!(fired, 0b111);
    }

    #[test]
    fn command_35_alone_releases_only_the_copy_out() {
        let mut graph = InitGraph::new(STOCK_THERM_NODES);
        let fired = graph
            .complete(pmu_therm_clk::CMD_THERM_CLASS25_COPY)
            .unwrap();
        assert_eq!(fired, 1 << CLASS25_COPY);
    }

    #[test]
    fn out_of_range_commands_are_rejected() {
        let mut graph = InitGraph::new(STOCK_THERM_NODES);
        assert_eq!(graph.complete(MAX_COMMAND + 1), None);
        assert_eq!(graph.completed(), 0);
    }
}
