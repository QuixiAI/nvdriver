//! GV100 PMU `THERM` (`0x14`) and `CLK` (`0x0d`) INIT function RPCs.
//!
//! Recovered from the proprietary 580.178.04 `nv-kernel.o_binary` builders
//! that post through `_nv052461rm` (`0xa06450`). The VFIO trace in issue
//! #136 places these in the stock INIT order after the VOLT groups:
//!
//! - THERM: func 6 (#22), func 3 (#23), group SETs 24-27, func 0x0a (#28),
//!   func 4 (#29).
//! - CLK: group SETs 30-34, func 0x0a x2 (#35/#36), class 6 (#37).
//!
//! The builders are simple parameterized RPCs, not board-object groups:
//!
//! | builder | unit | func | length | payload |
//! |---|---|---|---|---|
//! | `_nv059144rm` | 0x14 | 6 | `0x1c` | u32 at `+0x14` and `+0x18` |
//! | `_nv016253rm` | 0x14 | 0x0a | `0x14` | byte at `+0x10` |
//! | `_nv016256rm` | 0x14 | 4 | `0x14` | byte at `+0x10` |
//! | `_nv016252rm` | 0x14 | 0x0b | `0x14` | byte at `+0x10` |
//! | `_nv059147rm` | 0x14 | 2 | `0x14` | byte at `+0x10` |
//! | `_nv059365rm` / `_nv059364rm` | 0x14 | 5 | `0x14` | byte at `+0x10` |
//! | `_nv012583rm` / `_nv020698rm` | 0x0d | 0x0a | `0x20` | byte at `+0x10` |
//!
//! The CLK func 0xa builders hard-code the byte (`5` in `_nv012583rm`,
//! `6` in `_nv020698rm`), which matches the trace's two #35/#36 commands.
//! The THERM byte/word values come from the client object and are not
//! recovered yet; the builders here take them as parameters.

/// `RM_PMU_UNIT_THERM` (`0x14`).
pub const UNIT_THERM: u8 = 0x14;
/// `RM_PMU_UNIT_CLK` (`0x0d`).
pub const UNIT_CLK: u8 = 0x0d;

/// THERM func 6 (`_nv059144rm`).
pub const FUNC_THERM_6: u8 = 0x06;
/// THERM func 0x0a (`_nv016253rm`).
pub const FUNC_THERM_0A: u8 = 0x0a;
/// THERM func 4 (`_nv016256rm`).
pub const FUNC_THERM_4: u8 = 0x04;
/// THERM func 0x0b (`_nv016252rm`).
pub const FUNC_THERM_0B: u8 = 0x0b;
/// THERM func 2 (`_nv059147rm`).
pub const FUNC_THERM_2: u8 = 0x02;
/// THERM func 5 (`_nv059365rm` / `_nv059364rm`).
pub const FUNC_THERM_5: u8 = 0x05;
/// CLK func 0x0a (`_nv012583rm` / `_nv020698rm`).
pub const FUNC_CLK_0A: u8 = 0x0a;

/// The one-byte-parameter THERM funcs (0xa, 4, 0xb, 2, 5).
pub const RPC_SIZE_THERM_BYTE: usize = 0x14;
/// THERM func 6 carries two copies of a u32 at `+0x14`/`+0x18`.
pub const RPC_SIZE_THERM_6: usize = 0x1c;
/// CLK func 0xa.
pub const RPC_SIZE_CLK_0A: usize = 0x20;

/// The two CLK func-0xa domain bytes the stock builders hard-code.
pub const CLK_DOMAIN_A: u8 = 5;
pub const CLK_DOMAIN_B: u8 = 6;

/// A THERM one-byte-parameter RPC (funcs 0xa, 4, 0xb, 2, 5).
///
/// The stock builders zero a 0x10-byte header area, set the unit/func,
/// store the one-byte parameter at `+0x10`, and post `0x14` bytes.
pub fn init_therm_byte_rpc(rpc: &mut [u8; RPC_SIZE_THERM_BYTE], func: u8, param: u8) {
    let zero = core::hint::black_box(0u8);
    for byte in rpc.iter_mut() {
        *byte = core::hint::black_box(zero);
    }
    rpc[1] = UNIT_THERM;
    rpc[2] = func;
    rpc[0x10] = param;
}

/// THERM func 6 (`_nv059144rm`).
///
/// Stock writes `(*(obj+0x7738) - 1) << 8` into both `+0x14` and `+0x18`
/// when `obj+0x61` is set and `obj+0x34f` is clear; otherwise both stay
/// zero. The raw value is a parameter here because the client object is
/// not ported yet.
pub fn init_therm_6_rpc(rpc: &mut [u8; RPC_SIZE_THERM_6], value: u32) {
    let zero = core::hint::black_box(0u8);
    for byte in rpc.iter_mut() {
        *byte = core::hint::black_box(zero);
    }
    rpc[1] = UNIT_THERM;
    rpc[2] = FUNC_THERM_6;
    let bytes = value.to_le_bytes();
    rpc[0x14..0x18].copy_from_slice(&bytes);
    rpc[0x18..0x1c].copy_from_slice(&bytes);
}

/// CLK func 0xa (`_nv012583rm` / `_nv020698rm`).
///
/// Both builders zero a 0x10-byte header area, store the domain byte at
/// `+0x10` (`5` or `6`), and post `0x20` bytes.
pub fn init_clk_0a_rpc(rpc: &mut [u8; RPC_SIZE_CLK_0A], domain: u8) {
    let zero = core::hint::black_box(0u8);
    for byte in rpc.iter_mut() {
        *byte = core::hint::black_box(zero);
    }
    rpc[1] = UNIT_CLK;
    rpc[2] = FUNC_CLK_0A;
    rpc[0x10] = domain;
}

/// One THERM (`unit 0x14`) class registration: the primary SET surface and
/// its copy-out, from the 580.178.04 constructors.
///
/// `slots` is the count the constructor passes to `_nv017931rm`; that helper
/// stores `max(arg, 0x20)` for the class-0x25 primary, so the stored count is
/// `0x20` there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThermGroup {
    pub class: u8,
    pub surface: u32,
    pub region: u32,
    pub slots: u16,
    pub copy_surface: u32,
    pub copy_region: u32,
    pub copy_slots: u16,
}

/// The four stock THERM classes in INIT order (0x25, 0x22, 0x23, 0x24).
///
/// The primary surfaces are the `0x39-0x3c` cluster; the copy-outs are the
/// `0x3d-0x43` cluster listed in `therm-clock-init.md`.
pub const THERM_CLASSES: [ThermGroup; 4] = [
    ThermGroup {
        class: 0x25,
        surface: 0x3c8c0,
        region: 0x220,
        slots: 0x20,
        copy_surface: 0x41d20,
        copy_region: 0x410,
        copy_slots: 0x20,
    },
    ThermGroup {
        class: 0x22,
        surface: 0x3c4b0,
        region: 0x410,
        slots: 0x20,
        copy_surface: 0x43850,
        copy_region: 0x210,
        copy_slots: 0x10,
    },
    ThermGroup {
        class: 0x23,
        surface: 0x394b0,
        region: 0x3000,
        slots: 0x30,
        copy_surface: 0x3dd30,
        copy_region: 0x3ff0,
        copy_slots: 0x40,
    },
    ThermGroup {
        class: 0x24,
        surface: 0x3cae0,
        region: 0x1250,
        slots: 0x90,
        copy_surface: 0x42130,
        copy_region: 0x1720,
        copy_slots: 0xb0,
    },
];

/// INIT command index `3` (Perf class `0x19`), a class-0x25 dependency.
pub const CMD_PERF_3: u8 = 3;
/// INIT command index `17` (`VOLT` DEVICE group), the copy-out's optional
/// dependency when the client requests it.
pub const CMD_VOLT_DEVICE: u8 = 17;
/// INIT command index `21` (`VOLT` GET), a class-0x24 node dependency.
pub const CMD_THERM_CLASS24_POST: u8 = 21;
/// INIT command index `34` (`CLK` class 5): when it completes the class-0x25
/// primary node fires.
pub const CMD_THERM_CLASS25_PRIMARY: u8 = 34;
/// INIT command index `35` (`CLK` func `0x0a`): the class-0x25 copy-out and
/// the class-0x24 post wait for it.
pub const CMD_THERM_CLASS25_COPY: u8 = 35;

/// Bit `cmd` in an INIT dependency bitmap.
pub const fn cmd_bit(cmd: u8) -> u64 {
    1u64 << (cmd & 63)
}

/// Class-0x25 primary node dependencies: `{3, 34}` (`_nv059142rm` sets bits
/// `0x22` and `0x3`, then registers the node with `_nv016254rm`).
pub const fn class25_primary_deps() -> u64 {
    cmd_bit(CMD_PERF_3) | cmd_bit(CMD_THERM_CLASS25_PRIMARY)
}

/// Class-0x25 copy-out dependencies. The constructor sets bit `0x23`; when
/// `_nv016254rm`'s gate is true it also sets bit `0x11` (VOLT DEVICE), and the
/// caller-supplied mask can add more (`extra`).
pub const fn class25_copy_deps(copy_after_volt: bool, extra: u64) -> u64 {
    let mut deps = cmd_bit(CMD_THERM_CLASS25_COPY) | extra;
    if copy_after_volt {
        deps |= cmd_bit(CMD_VOLT_DEVICE);
    }
    deps
}

/// Class-0x24 node dependencies: `{21, 35}` (`_nv059214rm`).
pub const fn class24_post_deps() -> u64 {
    cmd_bit(CMD_THERM_CLASS24_POST) | cmd_bit(CMD_THERM_CLASS25_COPY)
}

/// `_nv053004rm`'s fire test: every dependency bit has completed.
pub const fn deps_satisfied(deps: u64, completed: u64) -> bool {
    deps & !completed == 0
}

/// The stock node's `+0x08` count: the number of dependency bits.
pub const fn dependency_count(deps: u64) -> u32 {
    deps.count_ones()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn therm_byte_rpcs_match_the_builders() {
        for func in [
            FUNC_THERM_0A,
            FUNC_THERM_4,
            FUNC_THERM_0B,
            FUNC_THERM_2,
            FUNC_THERM_5,
        ] {
            let mut rpc = [0xa5u8; RPC_SIZE_THERM_BYTE];
            init_therm_byte_rpc(&mut rpc, func, 0x12);
            assert_eq!(rpc[0], 0);
            assert_eq!(rpc[1], UNIT_THERM);
            assert_eq!(rpc[2], func);
            assert_eq!(rpc[0x10], 0x12);
            for (i, &b) in rpc.iter().enumerate() {
                if !matches!(i, 1 | 2 | 0x10) {
                    assert_eq!(b, 0, "unexpected byte at {i:#x}");
                }
            }
        }
    }

    #[test]
    fn therm_6_rpc_carries_the_u32_twice() {
        let mut rpc = [0xa5u8; RPC_SIZE_THERM_6];
        init_therm_6_rpc(&mut rpc, 0x0000_1200);
        assert_eq!(rpc[0], 0);
        assert_eq!(rpc[1], UNIT_THERM);
        assert_eq!(rpc[2], FUNC_THERM_6);
        assert_eq!(
            u32::from_le_bytes(rpc[0x14..0x18].try_into().unwrap()),
            0x0000_1200
        );
        assert_eq!(
            u32::from_le_bytes(rpc[0x18..0x1c].try_into().unwrap()),
            0x0000_1200
        );
        for (i, &b) in rpc.iter().enumerate() {
            if !matches!(i, 1 | 2 | 0x14..=0x1b) {
                assert_eq!(b, 0, "unexpected byte at {i:#x}");
            }
        }
    }

    #[test]
    fn clk_0a_rpc_matches_the_two_stock_domains() {
        for domain in [CLK_DOMAIN_A, CLK_DOMAIN_B] {
            let mut rpc = [0xa5u8; RPC_SIZE_CLK_0A];
            init_clk_0a_rpc(&mut rpc, domain);
            assert_eq!(rpc[0], 0);
            assert_eq!(rpc[1], UNIT_CLK);
            assert_eq!(rpc[2], FUNC_CLK_0A);
            assert_eq!(rpc[0x10], domain);
            for (i, &b) in rpc.iter().enumerate() {
                if !matches!(i, 1 | 2 | 0x10) {
                    assert_eq!(b, 0, "unexpected byte at {i:#x}");
                }
            }
        }
        assert_eq!(CLK_DOMAIN_A, 5);
        assert_eq!(CLK_DOMAIN_B, 6);
    }

    #[test]
    fn therm_classes_match_the_constructors() {
        assert_eq!(THERM_CLASSES.map(|g| g.class), [0x25, 0x22, 0x23, 0x24]);
        assert_eq!(THERM_CLASSES[0].surface, 0x3c8c0);
        assert_eq!(THERM_CLASSES[0].region, 0x220);
        assert_eq!(THERM_CLASSES[0].slots, 0x20);
        assert_eq!(THERM_CLASSES[0].copy_surface, 0x41d20);
        assert_eq!(THERM_CLASSES[0].copy_region, 0x410);
        assert_eq!(THERM_CLASSES[1].surface, 0x3c4b0);
        assert_eq!(THERM_CLASSES[1].copy_surface, 0x43850);
        assert_eq!(THERM_CLASSES[1].copy_region, 0x210);
        assert_eq!(THERM_CLASSES[2].surface, 0x394b0);
        assert_eq!(THERM_CLASSES[2].region, 0x3000);
        assert_eq!(THERM_CLASSES[2].copy_surface, 0x3dd30);
        assert_eq!(THERM_CLASSES[2].copy_region, 0x3ff0);
        assert_eq!(THERM_CLASSES[3].surface, 0x3cae0);
        assert_eq!(THERM_CLASSES[3].copy_surface, 0x42130);
        assert_eq!(THERM_CLASSES[3].copy_region, 0x1720);
        for group in &THERM_CLASSES {
            assert_eq!(group.surface & 0xf, 0, "surface alignment");
            assert_eq!(group.region & 0xf, 0, "region alignment");
            assert_eq!(group.copy_surface & 0xf, 0, "copy alignment");
            assert!(group.copy_region >= 0x210);
        }
    }

    #[test]
    fn class25_dependencies_match_nv059142rm() {
        assert_eq!(class25_primary_deps(), (1 << 3) | (1 << 34));
        assert_eq!(class25_copy_deps(false, 0), 1 << 35);
        assert_eq!(class25_copy_deps(true, 0), (1 << 35) | (1 << 17));
        assert_eq!(
            class25_copy_deps(true, 1 << 5),
            (1 << 35) | (1 << 17) | (1 << 5)
        );
        assert_eq!(dependency_count(class25_primary_deps()), 2);
        assert_eq!(class24_post_deps(), (1 << 21) | (1 << 35));
    }

    #[test]
    fn nodes_fire_only_when_all_dependencies_complete() {
        let primary = class25_primary_deps();
        assert!(!deps_satisfied(primary, 0));
        assert!(!deps_satisfied(primary, cmd_bit(CMD_PERF_3)));
        assert!(!deps_satisfied(primary, cmd_bit(CMD_THERM_CLASS25_PRIMARY)));
        assert!(deps_satisfied(
            primary,
            cmd_bit(CMD_PERF_3) | cmd_bit(CMD_THERM_CLASS25_PRIMARY)
        ));

        let copy = class25_copy_deps(true, 0);
        assert!(!deps_satisfied(copy, cmd_bit(CMD_THERM_CLASS25_COPY)));
        assert!(!deps_satisfied(copy, cmd_bit(CMD_VOLT_DEVICE)));
        assert!(deps_satisfied(
            copy,
            cmd_bit(CMD_THERM_CLASS25_COPY) | cmd_bit(CMD_VOLT_DEVICE)
        ));

        // The no-VOLT shape is the one the constructor registers by default.
        let copy_plain = class25_copy_deps(false, 0);

        // `_nv016254rm` marks command 35 inside the callback, which is what
        // releases the copy-out node; a copy node must not fire before it.
        let mut completed = cmd_bit(CMD_PERF_3) | cmd_bit(CMD_THERM_CLASS25_PRIMARY);
        assert!(deps_satisfied(primary, completed));
        assert!(!deps_satisfied(copy_plain, completed));
        completed |= cmd_bit(CMD_THERM_CLASS25_COPY);
        assert!(deps_satisfied(copy_plain, completed));
    }
}
