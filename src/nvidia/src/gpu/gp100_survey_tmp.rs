//! TEMPORARY shape survey (never committed). Prints only table headers,
//! type codes, cross-reference indices and nonzero-byte masks; no values.
extern crate std;
use super::rom_bit;
use std::{format, string::String, vec::Vec};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join("")
}
fn mask(b: &[u8]) -> u128 {
    b.iter()
        .enumerate()
        .fold(0, |m, (i, x)| if *x != 0 { m | 1 << i } else { m })
}
fn u32p(t: &[u8], p: usize) -> usize {
    u32::from_le_bytes(t[p..p + 4].try_into().unwrap()) as usize
}
fn token(rom: &[u8], id: rom_bit::BitTokenId) -> &[u8] {
    let bit = rom_bit::locate(rom, 0).unwrap();
    let t = rom_bit::find_bit_token(rom, bit.offset, id).unwrap().unwrap();
    &rom[t.data_ptr as usize..t.data_ptr as usize + t.data_size as usize]
}
fn rows(t: &[u8], h: usize, s: usize, n: usize) -> Vec<&[u8]> {
    (0..n).map(|i| &t[h + i * s..h + (i + 1) * s]).collect()
}

fn survey(name: &str) -> String {
    let home = std::env::var("HOME").unwrap();
    let rom = std::fs::read(format!("{home}/nvdriver-test/vbios/{name}")).unwrap();
    let c = token(&rom, rom_bit::BitTokenId::Clock);
    let p = token(&rom, rom_bit::BitTokenId::Perf);
    let v = token(&rom, rom_bit::BitTokenId::Virtual);
    let mut o = String::new();
    // Clock domains: usage, upper bits, range, master, mask of bytes 3..9.
    let t = &rom[u32p(c, 8)..];
    o += "DOM";
    for r in rows(t, 7, 9, t[3] as usize) {
        o += &format!(
            " {}/{}:{}-{}:m{}:{:x}",
            r[0] & 0x1f,
            r[0] >> 5,
            r[1],
            r[2],
            r[3] & 0xf,
            mask(&r[3..])
        );
    }
    o += "\n";
    // Programs: usage, source, bit7, mask; slave domains; vf bytes 25..29 as indices.
    let t = &rom[u32p(c, 12)..];
    o += "PRG";
    let all = rows(t, 8, 29, t[3] as usize);
    for r in &all[..12] {
        o += &format!(
            " {}{}{}:{:x}:s{},{},{},{}:v{}",
            r[0] & 0xf,
            (r[0] >> 4) & 7,
            r[0] >> 7,
            mask(r),
            r[13],
            r[16],
            r[19],
            r[22],
            hex(&r[25..29])
        );
    }
    o += &format!(" zero_tail={}\n", all[12..].iter().all(|r| mask(r) == 0));
    let mut pats: Vec<String> = all[12..].iter().map(|r| hex(r)).collect();
    pats.dedup();
    o += &format!("TAIL {:?}\n", pats);
    let fl = &rom[u32p(c, 0x10)..];
    o += &format!("FLLTAIL {}\n", hex(&fl[6 + 9 * 15..6 + 10 * 15]));
    let th = &rom[u32p(p, 0x48)..];
    o += &format!("THCH {}\n", hex(&th[..9]));
    let vf = &rom[u32p(p, 0x20)..];
    let nv0 = vf[3] as usize;
    let eq0 = &vf[7 + nv0 * 25..];
    let dis: Vec<String> = (0..vf[5] as usize).filter(|i| eq0[i * 24] == 0).map(|i| hex(&eq0[i * 24..i * 24 + 3])).collect();
    o += &format!("EQDIS {:?}\n", dis);
    // FLL: type, domain, ctrl id, vin a, vin b, mask.
    let t = &rom[u32p(c, 0x10)..];
    o += "FLL";
    for r in rows(t, 6, 15, t[3] as usize) {
        o += &format!(" {}:{}:{}:{}:{}:{:x}", r[0], r[1], r[2], r[5], r[6], mask(r));
    }
    o += "\n";
    let t = &rom[u32p(c, 0x14)..];
    o += "VIN";
    for r in rows(t, 9, 3, t[3] as usize) {
        o += &format!(" {}:{}:{}", r[0], r[1], r[2]);
    }
    o += "\n";
    let t = &rom[u32p(c, 0x18)..];
    o += "FC";
    for r in rows(t, 6, t[2] as usize, t[3] as usize) {
        o += &format!(
            " {}:{}:{}:{}:{}:{:x}",
            r[0],
            r[1],
            r[2],
            r[3],
            r[5],
            mask(r)
        );
    }
    o += &format!("\nCMASK {:x}\n", mask(c));
    // P-states.
    let t = &rom[u32p(p, 0)..];
    o += "PST";
    for r in rows(t, 10, 63, t[3] as usize) {
        let ok = (0..10).all(|d| {
            let q = 3 + d * 6;
            let nom = u16::from_le_bytes([r[q], r[q + 1]]) & 0x3fff;
            let l = u32::from_le_bytes(r[q + 2..q + 6].try_into().unwrap());
            let (mn, mx) = ((l & 0x3fff) as u16, ((l >> 14) & 0x3fff) as u16);
            mn <= nom && nom <= mx
        });
        let hi: Vec<String> = (0..10)
            .map(|d| {
                let q = 3 + d * 6;
                format!(
                    "{:x}{:x}",
                    r[q + 1] >> 6,
                    u32::from_le_bytes(r[q + 2..q + 6].try_into().unwrap()) >> 28
                )
            })
            .collect();
        o += &format!(
            " {}:{:x}:{}:{}",
            r[0],
            mask(&r[..3]),
            ok,
            hi.join(",")
        );
    }
    o += "\n";
    let t = &rom[u32p(p, 0x38)..];
    let h = t[1] as usize;
    o += "BCK";
    for r in rows(t, h, 41, t[3] as usize) {
        let slots: Vec<String> = (0..4).map(|s| format!("{:x}", mask(&r[1 + s * 10..11 + s * 10]))).collect();
        o += &format!(" {}:{}", r[0], slots.join(","));
    }
    o += "\n";
    // VFE variables.
    let t = &rom[u32p(p, 0x20)..];
    let (nv, ne) = (t[3] as usize, t[5] as usize);
    o += "VFV";
    for r in rows(t, 7, 25, nv) {
        o += &format!(" {}:{:x}:{},{},{},{}", r[0], mask(r), r[9], r[10], r[11], r[12]);
    }
    o += "\n";
    let eqs = rows(t, 7 + nv * 25, 24, ne);
    let mut m = [0u32; 6];
    let mut bad = 0;
    for e in &eqs {
        m[e[0] as usize] |= mask(e) as u32;
        let refs_ok = (e[2] == 0xff || (e[2] as usize) < ne)
            && (e[0] == 2 || e[0] == 0 || (e[1] as usize) < nv)
            && match e[0] {
                2 => (e[0xb] as usize) < ne && (e[0xc] as usize) < ne,
                3 => (e[0xf] as usize) < ne && (e[0x10] as usize) < ne,
                _ => true,
            };
        if !refs_ok {
            bad += 1;
        }
    }
    o += &format!("VFM {:x?} badrefs={bad}\n", m);
    o += &format!(
        "VF4 {}\n",
        eqs.iter()
            .filter(|e| e[0] == 4)
            .map(|e| format!("{},{},{:x}", e[1], e[2], e[0x17]))
            .collect::<Vec<_>>()
            .join("|")
    );
    o += &format!("VTOK {:x}\n", mask(v));
    let f = u16::from_le_bytes([v[0], v[1]]) as usize;
    let g = u16::from_le_bytes([v[2], v[3]]) as usize;
    o += &format!("VFLD {}", hex(&rom[f..f + 3]));
    for i in 0..rom[f + 2] as usize {
        let r = &rom[f + 3 + i * 3..f + 6 + i * 3];
        let bits = u16::from_le_bytes([r[1], r[2]]);
        o += &format!(
            " {}:r{}:{}-{}:t{:x}",
            r[0],
            (bits >> 10) & 0xf,
            bits & 0x1f,
            (bits >> 5) & 0x1f,
            bits >> 14
        );
    }
    o += &format!("\nVREG {}", hex(&rom[g..g + 3]));
    for i in 0..rom[g + 2] as usize {
        let r = &rom[g + 3 + i * 13..g + 16 + i * 13];
        o += &format!(" {}/{}:{:x}", r[0] >> 3, r[0] & 7, mask(r));
    }
    o += &format!("\nPMASK {:x}\n", mask(&p[..0x80]));
    o
}

#[test]
fn gp100_rom_survey_a() {
    panic!("\n{}", survey("gp100-0a.rom"));
}
#[test]
fn gp100_rom_survey_b() {
    panic!("\n{}", survey("gp100-09.rom"));
}
