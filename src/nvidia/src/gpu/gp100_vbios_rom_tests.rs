//! Checks of the GP100 table parsers against the two real P100 ROMs on the
//! build machine. The ROMs never enter the repository: each test reads
//! `$HOME/nvdriver-test/vbios/gp100-<card>.rom` (a 1 MiB PROM-window dump,
//! image 0 at offset 0) and passes without checking anything when the file
//! is missing. The tests print table shapes and counts only.

extern crate std;

use super::{
    gp100_clock_tables as clock,
    gp100_vbios_tables::{Gp100Rom, Gp100Tables},
    gp100_voltage as volt, gp107_clock_domains, gp107_clock_programs, gp107_clock_pstate,
    gp107_clock_thermal, gp107_clock_vfe,
};
use std::{format, println, string::String, vec::Vec};

fn read_rom(card: &str) -> Option<Vec<u8>> {
    let home = std::env::var("HOME").ok()?;
    let rom = std::fs::read(format!("{home}/nvdriver-test/vbios/gp100-{card}.rom")).ok()?;
    assert!(
        rom.len() >= 0x10000 && rom[..2] == [0x55, 0xaa],
        "{card}: not a ROM image"
    );
    Some(rom)
}

/// Which GP107 parsers accept the ROM as they are (`from_rom` only).
fn gp107_acceptance(rom: &[u8]) -> String {
    format!(
        "domains {} programs {} pstate {} vfe {} thermal {}",
        gp107_clock_domains::ClockDomains::from_rom(rom).is_ok(),
        gp107_clock_programs::ClockPrograms::from_rom(rom).is_ok(),
        gp107_clock_pstate::ClockPstates::from_rom(rom).is_ok(),
        gp107_clock_vfe::ClockVfe::from_rom(rom).is_ok(),
        gp107_clock_thermal::ClockThermal::from_rom(rom).is_ok(),
    )
}

/// Every parser succeeds and the facts known for both cards hold. Returns
/// the controller stride and base-clock header size, which differ.
fn check(card: &str, rom: &[u8]) -> (u8, u8) {
    let image = Gp100Rom::new(rom).unwrap_or_else(|e| panic!("{card}: BIT: {e:?}"));
    let tables = Gp100Tables::from_rom(&image).unwrap_or_else(|e| panic!("{card}: {e:?}"));

    // Voltage: seven GPIO VID lines, no VID PWM entry, split rail.
    assert_eq!(tables.gpio.vid_mask, 0x7f, "{card}");
    let voltage = &tables.voltage;
    assert_eq!(voltage.domain_hal, volt::DOMAIN_HAL_SPLIT_RAIL, "{card}");
    assert_eq!(voltage.device_count(), 2, "{card}");
    let pwm = voltage
        .device_for_domain(volt::DOMAIN_SRAM)
        .expect("PWM device");
    assert_eq!(
        (pwm.index, pwm.kind, pwm.volt_domain),
        (1, volt::DEVICE_PSV, 1)
    );
    assert_eq!((pwm.frequency_hz, pwm.pwm_period()), (675_000, Some(160)));
    assert_eq!((pwm.min_uv, pwm.max_uv), (300_000, 1_300_000));
    assert_eq!((pwm.base_uv, pwm.scale_uv), (300_000, 1_000_000));
    assert_eq!(pwm.pwm_registers(), Some((0x20348, 0x2034c)));
    let logic = voltage
        .device_for_domain(volt::DOMAIN_LOGIC)
        .expect("logic device");
    assert_eq!((logic.index, logic.kind), (0, volt::DEVICE_TYPE_1));
    assert_eq!(voltage.policy.kind, volt::POLICY_SPLIT_RAIL_MULTI_STEP);

    // Clocks: ten domains, the GPC master (domain 0) on FLL programs,
    // nine FLLs of which six on domain 0, eight VINs, nine controllers.
    let clocks = &tables.clocks;
    let domains = &clocks.domains;
    assert_eq!(domains.domains().len(), clock::DOMAIN_COUNT);
    assert_eq!(
        (
            domains.count(clock::MASTER),
            domains.count(clock::SLAVE),
            domains.count(clock::FIXED)
        ),
        (2, 4, 4),
        "{card}"
    );
    let gpc = domains.get(0).expect("domain 0");
    assert_eq!(gpc.usage, clock::MASTER);
    assert_eq!(clocks.programs.domain_source(gpc), Some(clock::SOURCE_FLL));
    assert_eq!(
        (clocks.flls.count(), clocks.flls.count_on(0)),
        (9, 6),
        "{card}"
    );
    assert_eq!(clocks.vins.count(), 8, "{card}");
    assert_eq!(clocks.controllers.count(), 9, "{card}");
    let gpc_ids: Vec<u8> = clocks
        .controllers
        .controllers()
        .filter(|c| c.domain == 0)
        .map(|c| c.id)
        .collect();
    assert_eq!(gpc_ids, [3, 4, 5, 6, 7, 8], "{card}: GPC0..5 controllers");

    // Performance: one P-state (level 15), the VFE and fuse tables, one GPU
    // thermal device.
    assert_eq!(tables.pstates.enabled().count(), 1, "{card}");
    assert_eq!(tables.pstates.initial_level, 15, "{card}");
    assert_eq!(
        (tables.vfe.variable_count(), tables.vfe.equation_count()),
        (8, 100)
    );
    assert_eq!(tables.vfe.variable_types(), [0, 0, 1, 1, 3, 3, 0], "{card}");
    assert_eq!(tables.vfe.equation_types(), [22, 60, 4, 12, 2, 0], "{card}");
    assert_eq!(
        (tables.vfe.field_count(), tables.vfe.field_register_count()),
        (8, 7)
    );
    assert_eq!(tables.thermal.gpu_devices(), 1, "{card}");
    // Thermal channel header: GPU average channel 0, GPU max channel 1, and no board, memory
    // or power-supply channel (0xff). The board has no memory temperature sensor in its VBIOS,
    // which is why the GP100 thermal channel answer lists no memory channel.
    assert_eq!(
        tables.thermal.channel_header,
        [0, 1, 0xff, 0xff, 0xff],
        "{card}"
    );
    assert_eq!(tables.thermal.enabled_channels(), 2, "{card}");

    println!(
        "{card}: domains M{} S{} F{} hal {} | programs {} (gpc source {:?}) | flls {} ({} on 0) \
         | vins {} | controllers {} stride {} | pstates {}/{} | base clocks {}/{} header {:#x} \
         | vfe {} vars {} eqs | fields {}/{} | therm devices {} channels {}/{} | volt devices {} rails 2",
        domains.count(clock::MASTER),
        domains.count(clock::SLAVE),
        domains.count(clock::FIXED),
        domains.hal,
        clocks.programs.programs().len(),
        clocks.programs.domain_source(gpc),
        clocks.flls.count(),
        clocks.flls.count_on(0),
        clocks.vins.count(),
        clocks.controllers.count(),
        clocks.controllers.stride,
        tables.pstates.enabled().count(),
        tables.pstates.rows(),
        tables.base_clocks.enabled_rows(),
        tables.base_clocks.row_count(),
        tables.base_clocks.header_size,
        tables.vfe.variable_count(),
        tables.vfe.equation_count(),
        tables.vfe.field_count(),
        tables.vfe.field_register_count(),
        tables.thermal.device_rows(),
        tables.thermal.enabled_channels(),
        tables.thermal.channel_rows(),
        voltage.device_count(),
    );
    println!("{card}: GP107 parsers accept: {}", gp107_acceptance(rom));
    (clocks.controllers.stride, tables.base_clocks.header_size)
}

#[test]
fn gp100_rom_card_0a_parses() {
    let Some(rom) = read_rom("0a") else {
        return;
    };
    // BIOS 86.00.41.00.06: 34-byte controllers, 0x10-byte base-clock header.
    assert_eq!(check("0a", &rom), (34, 0x10));
}

#[test]
fn gp100_rom_card_09_parses() {
    let Some(rom) = read_rom("09") else {
        return;
    };
    // BIOS 86.00.4d.00.01: 42-byte controllers, 0x12-byte base-clock header.
    assert_eq!(check("09", &rom), (42, 0x12));
}

/// The chip SKU NVIDIA's driver prints in "GPU Part Number" (15F8-892-A1 on both cards) is the
/// one the BIT `i` string gives, read the way the driver reads it (through the PROM window).
#[test]
fn gp100_rom_chip_sku_is_892() {
    for card in ["0a", "09"] {
        let Some(rom) = read_rom(card) else {
            continue;
        };
        let prom = |addr: u64| {
            let at = (addr - 0x30_0000) as usize;
            u32::from_le_bytes(rom[at..at + 4].try_into().unwrap())
        };
        assert_eq!(
            crate::rmapi::nvml_ctrl::read_prom_chip_sku(prom),
            Some(*b"892\0"),
            "{card}"
        );
    }
}
