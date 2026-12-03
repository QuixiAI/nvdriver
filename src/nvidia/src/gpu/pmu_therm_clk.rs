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
}
