//! Replays `tools/oracle_gmcapi_615.py` on the GMCAPI functions of `gsp_gmc.rs` and compares the log with NVIDIA's
//! compiled 615.71.09 `gmcapiDispatch`, `gpuSendGmcRpc_KERNEL` and `_kgspRpcDrainOneEvent`
//! (`gsp_615_gmc_vectors.rs`).
extern crate std;

use super::*;
use crate::gpu::gsp_rpc::{
    GmcApiHeader, GMCAPI_HEADER_BYTES, GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE,
};
use crate::profile::gmc_keys::gmcapi::FLAGS_FIRE_AND_FORGET;
use std::format;
use std::string::String;
use std::vec::Vec;

#[allow(dead_code)]
pub(super) enum GmcStep {
    Event {
        command: u32,
        size: usize,
    },
    Request {
        command: u32,
        sequence: u32,
        size: u32,
        max_response: u32,
        status: u32,
        answer_size: u32,
    },
    Drain {
        nvdm_type: u8,
        word: u32,
        sequence: u32,
        expected_func: u32,
        expected_sequence: u32,
    },
}

mod vectors {
    use super::GmcStep;
    include!("../profile/v615_71_09/vectors/gmcapi.rs");
}

const NV_WARN_MORE_PROCESSING_REQUIRED: u32 = 0x10005;

fn fnv(b: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &x in b {
        h ^= u64::from(x);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// `gmcapiCommand(pGpu, command, data, size, NULL, NULL)` as the reference harness logs it.
fn event(log: &mut Vec<String>, command: u32, data: &[u8]) -> u32 {
    match check_gmc_event(command, data) {
        Ok(GmcEvent::ExecHsBinary(_)) | Ok(GmcEvent::Kernel(_)) => {
            log.push(format!("H {command} {}", data.len()));
            0
        }
        Ok(GmcEvent::Physical(e)) => {
            let sync = u32::from(e.flags & FLAGS_FIRE_AND_FORGET == 0);
            log.push(format!("RPC {command} {} {sync}", data.len()));
            0
        }
        Err(s) => {
            if s == gmc::err_internal_rm_error() {
                log.push(String::from("ASSERT"));
            }
            s
        }
    }
}

#[test]
fn gmcapi_matches_reference_trace() {
    let mut data = std::vec![0u8; 0x10000];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i as u32).wrapping_mul(13).wrapping_add(5) as u8;
    }
    let mut buf = std::vec![0u8; 0x10000];
    let mut log: Vec<String> = Vec::new();
    for step in vectors::SCRIPT {
        match *step {
            GmcStep::Event { command, size } => {
                log.push(format!("event {command:#x} {size}"));
                let r = event(&mut log, command, &data[..size]);
                log.push(format!("-> {r}"));
            }
            GmcStep::Request {
                command,
                sequence,
                size,
                max_response,
                status,
                answer_size,
            } => {
                log.push(format!("request {command:#x} {sequence} {size}"));
                // the caller places the request data behind the header (`portMemCopy(pRpcHdr->data, ...)`)
                let n = (size as usize).min(buf.len() - GMCAPI_HEADER_BYTES);
                buf[GMCAPI_HEADER_BYTES..GMCAPI_HEADER_BYTES + n].copy_from_slice(&data[..n]);
                match stage_gmc_request(&mut buf, command, sequence, size, max_response) {
                    Err(s) => {
                        log.push(String::from("ASSERT"));
                        log.push(format!("-> {s} {max_response} {size} 0"));
                    }
                    Ok(len) => {
                        log.push(format!("SEND 38 {len} 1 {}", fnv(&buf[..len as usize])));
                        // GSP-RM's answer, as the fake kgspSendRpc writes it
                        GmcApiHeader::response(command, answer_size, u64::from(sequence), status)
                            .encode(&mut buf)
                            .unwrap();
                        match finish_gmc_response(&buf, max_response) {
                            Err(s) => {
                                log.push(String::from("ASSERT"));
                                log.push(format!("-> {s} {max_response} {size} {sequence}"));
                            }
                            Ok((st, sz)) => {
                                assert_eq!(st, status);
                                assert_eq!(sz, if status == 0 { answer_size } else { 0 });
                                log.push(format!("-> 0 {st} {answer_size} {sequence}"));
                            }
                        }
                    }
                }
            }
            GmcStep::Drain {
                nvdm_type,
                word,
                sequence,
                expected_func,
                expected_sequence,
            } => {
                log.push(format!(
                    "drain {nvdm_type:#x} {word:#x} {sequence} {expected_func:#x} {expected_sequence}"
                ));
                buf[..64].fill(0);
                if nvdm_type == crate::gpu::gsp_rpc::NVDM_TYPE_RM_RPC {
                    buf[12..16].copy_from_slice(&word.to_le_bytes());
                    buf[24..28].copy_from_slice(&sequence.to_le_bytes());
                } else {
                    buf[0..4].copy_from_slice(&word.to_le_bytes());
                    buf[4..8].copy_from_slice(&24u32.to_le_bytes());
                    buf[8..16].copy_from_slice(&u64::from(sequence).to_le_bytes());
                }
                let r =
                    match classify_status_record(nvdm_type, &buf, expected_func, expected_sequence)
                    {
                        StatusRecord::Awaited => {
                            if nvdm_type == crate::gpu::gsp_rpc::NVDM_TYPE_GMCAPI
                                && word & GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE == 0
                            {
                                log.push(String::from("ASSERT")); // NV_ASSERT(command & ..._RESPONSE)
                            }
                            NV_WARN_MORE_PROCESSING_REQUIRED
                        }
                        StatusRecord::RpcEvent { function, sequence } => {
                            log.push(format!("EV {function} {sequence}"));
                            0
                        }
                        StatusRecord::GmcEvent { command, size } => {
                            let payload = buf
                                [GMCAPI_HEADER_BYTES..GMCAPI_HEADER_BYTES + size as usize]
                                .to_vec();
                            event(&mut log, command, &payload);
                            0 // a failed event is only logged
                        }
                        StatusRecord::Ignored => 0,
                    };
                log.push(format!("-> {r}"));
            }
        }
    }
    assert_eq!(log.len(), vectors::TRACE.len(), "trace length");
    for (i, (got, want)) in log.iter().zip(vectors::TRACE.iter()).enumerate() {
        assert_eq!(got, want, "trace line {i}");
    }
}

#[test]
fn hs_binary_params_decode() {
    let mut b = std::vec![0u8; hs_params::bytes()];
    for (i, x) in b.iter_mut().enumerate() {
        *x = i as u8;
    }
    let p = HsBinaryParams::decode(&b).unwrap();
    assert_eq!(p.imem_phys_addr, 0x0706_0504_0302_0100);
    assert_eq!(p.dmem_phys_addr, 0x0f0e_0d0c_0b0a_0908);
    assert_eq!(p.ucode_imem_va, 0x2322_2120);
    assert_eq!(p.ucode_id, 0x4342_4140);
    assert_eq!(HsBinaryParams::decode(&b[..79]), None);
}

mod hs_vectors {
    include!("../profile/v615_71_09/vectors/hs_binary.rs");
}

/// The reference harness's register file, DMA queue pattern and composite steps.
struct HsLog {
    regs: Vec<u32>,
    mode: &'static str,
    dma_reads: u32,
    fail: &'static str,
    log: Vec<String>,
}

impl HsLog {
    fn op(&mut self, name: &str) -> core::result::Result<(), u32> {
        self.log.push(String::from(name));
        if self.fail == name {
            Err(0x65) // NV_ERR_TIMEOUT
        } else {
            Ok(())
        }
    }
}

impl HsFalconIo for HsLog {
    fn rd(&mut self, a: u32) -> u32 {
        let mut v = self.regs[((a - 0x110000) / 4) as usize];
        if a == hs_regs::DMATRFCMD {
            self.dma_reads += 1;
            v = match self.mode {
                "idle" => 2,
                "busy2" if self.dma_reads.is_multiple_of(3) => 2,
                "busy2" => 1,
                _ => 1,
            };
        }
        self.log.push(format!("R {a} {v}"));
        v
    }
    fn wr(&mut self, a: u32, v: u32) {
        self.log.push(format!("W {a} {v}"));
        self.regs[((a - 0x110000) / 4) as usize] = v;
    }
    fn poll(&mut self, addr: u32, mask: u32, value: u32) -> core::result::Result<(), u32> {
        for _ in 0..3 {
            if self.rd(addr) & mask == value {
                return Ok(());
            }
        }
        Err(0x65)
    }
    fn wait_processor_suspend(&mut self) -> core::result::Result<(), u32> {
        self.op("SUSPEND")
    }
    fn falcon_reset(&mut self) -> core::result::Result<(), u32> {
        self.op("RESET")
    }
    fn start_cpu(&mut self) {
        let _ = self.op("START");
    }
    fn wait_for_halt(&mut self) -> core::result::Result<(), u32> {
        self.op("HALT")
    }
    fn core_resume(&mut self) -> core::result::Result<(), u32> {
        self.op("RESUME")
    }
}

#[test]
fn exec_hs_binary_matches_reference_trace() {
    let mut io = HsLog {
        regs: std::vec![0; 0x4000],
        mode: "idle",
        dma_reads: 0,
        fail: "",
        log: Vec::new(),
    };
    for &(name, p, fail, mode) in hs_vectors::CASES {
        io.regs.fill(0);
        io.regs[0x600 / 4] = 0xffff_ffff;
        io.regs[0x624 / 4] = 0x5a5a_5a5a;
        io.mode = mode;
        io.dma_reads = 0;
        io.fail = fail;
        io.log.push(format!("case {name}"));
        let params = HsBinaryParams {
            imem_phys_addr: p[0],
            dmem_phys_addr: p[1],
            ucode_imem_va: p[2] as u32,
            ucode_imem_pa: p[3] as u32,
            ucode_imem_size: p[4] as u32,
            ucode_dmem_va: p[5] as u32,
            ucode_dmem_pa: p[6] as u32,
            ucode_dmem_size: p[7] as u32,
            hs_sig_dmem_addr: p[8] as u32,
            engine_id_mask: p[9] as u32,
            ucode_id: p[10] as u32,
        };
        let r = exec_hs_binary(&mut io, &params);
        io.log.push(format!("-> {}", r.err().unwrap_or(0)));
    }
    assert_eq!(io.log.len(), hs_vectors::TRACE.len(), "trace length");
    for (i, (got, want)) in io.log.iter().zip(hs_vectors::TRACE.iter()).enumerate() {
        assert_eq!(got, want, "trace line {i}");
    }
}

#[test]
fn static_info_clear_is_zero() {
    // every field set to a non-zero value, then cleared: must equal the all-zero value field for field
    let mut s = StaticInfo::ZERO;
    s.gpu_name.fill(1);
    s.gpu_short_name.fill(1);
    s.gid.fill(1);
    s.sku_board_id = 1;
    s.sku_config_version = 1;
    s.sku_business_cycle = 1;
    s.chip_sku.fill(1);
    s.chip_sku_mod.fill(1);
    s.project.fill(1);
    s.project_sku.fill(1);
    s.project_sku_mod.fill(1);
    s.cdp.fill(1);
    s.chip_sub_rev = 1;
    s.emulation_rev1 = 1;
    s.internal_client = 1;
    s.internal_device = 1;
    s.internal_subdevice = 1;
    s.num_fb_regions = 1;
    for r in s.fb_regions.iter_mut() {
        *r = FbRegion {
            base: 1,
            limit: 1,
            reserved: 1,
            performance: 1,
            tag: 1,
            support_compressed: true,
            support_iso: true,
            protected: true,
        };
    }
    s.rtd3_gc6_total_board_power = 1;
    s.rtd3_gc6_perst_delay = 1;
    s.fb_length = 1;
    s.sriov_max_gfid = 1;
    s.sriov_bar_size = [1; 3];
    s.bar1_pde_base = 1;
    s.bar2_pde_base = 1;
    s.ecid = [1; 2];
    s.vmmu_segment_size = 1;
    s.pdi = 1;
    s.pdi_valid = true;
    s.vbios_sub_vendor = 1;
    s.vbios_sub_device = 1;
    s.vbios_revision = 1;
    s.vbios_oem_revision = 1;
    s.vbios_valid = true;
    s.non_wpr_heap_offset = 1;
    s.frts_offset = 1;
    s.branding = [true; 9];
    s.power = [true; 4];
    s.misc = [true; 11];
    s.engine_caps = [1; 3];
    s.vgx_version = Some(1);
    // a struct literal without `..`: adding a field to StaticInfo breaks this test until it is listed above
    let StaticInfo {
        gpu_name: _,
        gpu_short_name: _,
        gid: _,
        sku_board_id: _,
        sku_config_version: _,
        sku_business_cycle: _,
        chip_sku: _,
        chip_sku_mod: _,
        project: _,
        project_sku: _,
        project_sku_mod: _,
        cdp: _,
        chip_sub_rev: _,
        emulation_rev1: _,
        internal_client: _,
        internal_device: _,
        internal_subdevice: _,
        num_fb_regions: _,
        fb_regions: _,
        rtd3_gc6_total_board_power: _,
        rtd3_gc6_perst_delay: _,
        fb_length: _,
        sriov_max_gfid: _,
        sriov_bar_size: _,
        bar1_pde_base: _,
        bar2_pde_base: _,
        ecid: _,
        vmmu_segment_size: _,
        pdi: _,
        pdi_valid: _,
        vbios_sub_vendor: _,
        vbios_sub_device: _,
        vbios_revision: _,
        vbios_oem_revision: _,
        vbios_valid: _,
        non_wpr_heap_offset: _,
        frts_offset: _,
        branding: _,
        power: _,
        misc: _,
        engine_caps: _,
        vgx_version: _,
    } = &s;
    s.clear();
    assert_eq!(s, StaticInfo::ZERO);
}

#[test]
fn ucodes_615_fit_one_radix3_table() {
    // ucodes_ga10x.bin of 615.71.09 (58,215,936 bytes, from an installed driver): 14,213 pages, 28 level-2 pages,
    // 28 runs of 2 MiB in the kernel (MAX_UCODE_RUNS = 48); the GSP image (27,043,992 bytes) needs 13
    let r = crate::gpu::ga10x_gsp::Radix3::new(58_215_936).unwrap();
    assert_eq!(
        (r.image_pages, r.l2_pages, r.table_bytes()),
        (14_213, 28, 30 * 4096)
    );
    assert_eq!(58_215_936u64.div_ceil(2 << 20), 28);
    assert_eq!(27_043_992u64.div_ceil(2 << 20), 13);
}

#[test]
fn static_info_for_ga10x_matches_the_580_parser() {
    use crate::gpu::ga10x_gsp::{parse_static_info, static_info::*, wr32, wr64, wr8};
    // five regions as on the RTX 4090 (one protected, one reserved part, one empty), handles, caps, binary GID
    let regions: [(u64, u64, u64, bool); 5] = [
        (0, 0x1_ffff_ffff, 0x1000_0000, false),
        (0x2_0000_0000, 0x5_93ff_ffff, 0x2000_0000, false),
        (0x5_9400_0000, 0x5_9f3f_ffff, 0, true),
        (0x5_9f40_0000, 0x5_9f3f_ffff, 0, false),
        (0x10, 0x20, 0, false),
    ];
    let mut s = StaticInfo::ZERO;
    let mut b = std::vec![0u8; BYTES];
    s.num_fb_regions = regions.len() as u32;
    wr32(&mut b, FB_REGIONS, regions.len() as u32).unwrap();
    for (i, &(base, limit, reserved, protected)) in regions.iter().enumerate() {
        s.fb_regions[i] = FbRegion {
            base,
            limit,
            reserved,
            protected,
            ..s.fb_regions[i]
        };
        let e = FB_REGIONS + 8 + i * FB_REGION_BYTES;
        wr64(&mut b, e, base).unwrap();
        wr64(&mut b, e + 8, limit).unwrap();
        wr64(&mut b, e + 16, reserved).unwrap();
        wr8(&mut b, e + 0x1e, u8::from(protected)).unwrap();
    }
    s.fb_length = 0x5_9f40_0000;
    s.bar1_pde_base = 0x5_9376_d000;
    s.bar2_pde_base = 0x5_9549_2000;
    s.internal_client = 0xc200_0007;
    s.internal_device = 0xabcd_0080;
    s.internal_subdevice = 0xabcd_2080;
    s.engine_caps = [0x3008_3e02, 0x80044, 0];
    s.misc[7] = true;
    for (i, v) in s.gid[..16].iter_mut().enumerate() {
        *v = 0xa0 + i as u8;
    }
    wr64(&mut b, FB_LENGTH, s.fb_length).unwrap();
    wr64(&mut b, BAR1_PDE, s.bar1_pde_base).unwrap();
    wr64(&mut b, BAR2_PDE, s.bar2_pde_base).unwrap();
    wr8(&mut b, SPLIT_VAS, 1).unwrap();
    wr32(&mut b, INTERNAL_CLIENT, s.internal_client).unwrap();
    wr32(&mut b, INTERNAL_DEVICE, s.internal_device).unwrap();
    wr32(&mut b, INTERNAL_SUBDEVICE, s.internal_subdevice).unwrap();
    for (i, c) in s.engine_caps.iter().enumerate() {
        wr32(&mut b, ENGINE_CAPS + 4 * i, *c).unwrap();
    }
    wr32(&mut b, GID + 8, 16).unwrap();
    b[GID + 12..GID + 28].copy_from_slice(&s.gid[..16]);
    let mut want = parse_static_info(&b).unwrap();
    // the 615 path adds the stock CPU-RM heap size of the region table, which the 580 parser does not know
    want.pma_total =
        crate::gpu::fb_heap_gmc::pma_total(&s.fb_regions[..s.num_fb_regions as usize]).unwrap();
    assert_ne!(want.pma_total, 0);
    assert_eq!(static_info_for_ga10x(&s), Some(want));
    assert_eq!(want.heap_base, 0x2_0000_0000);
    // the Tesla branding (BRANDING bit 4) sets the RUSD default poll interval
    s.branding[4] = true;
    assert!(static_info_for_ga10x(&s).unwrap().is_tesla);
    s.branding = [true; 9];
    s.branding[4] = false;
    assert!(!static_info_for_ga10x(&s).unwrap().is_tesla);
    // all-zero GID: no UUID; no usable region: refused, as the 580 parser does
    s.gid.fill(0);
    assert_eq!(static_info_for_ga10x(&s).unwrap().uuid, None);
    s.num_fb_regions = 0;
    assert!(static_info_for_ga10x(&s).is_none());
}

#[test]
fn channel_alloc_layouts() {
    use crate::gpu::gsp_gmc::rm_layout::{channel_alloc, sub_device_id_valid, CHANNEL_ALLOC_580};
    // 615 inserts hHandleVASpace at +0x20: +4 up to hUserdMemory[], +8 from the 8-aligned userdOffset on (the
    // 615.71.09 profile, the oldest one, which `channel_alloc` falls back to without an active profile)
    let (a, b) = (CHANNEL_ALLOC_580, channel_alloc());
    assert_eq!((a.bytes, b.bytes), (368, 376));
    assert_eq!(b.h_userd_memory, a.h_userd_memory + 4);
    for (x, y) in [
        (a.userd_offset, b.userd_offset),
        (a.engine_type, b.engine_type),
        (a.cid, b.cid),
        (a.sub_device_id, b.sub_device_id),
        (a.instance_mem, b.instance_mem),
        (a.userd_mem, b.userd_mem),
        (a.ramfc_mem, b.ramfc_mem),
        (a.mthdbuf_mem, b.mthdbuf_mem),
        (a.h_phys_channel_group, b.h_phys_channel_group),
        (a.internal_flags, b.internal_flags),
        (a.error_notifier_mem, b.error_notifier_mem),
        (a.process_id, b.process_id),
        (a.user_end, b.user_end),
    ] {
        assert_eq!(y, x + 8);
    }
    // NVA06F_DMA_SUBDEVICE_MASK 15:4, one-hot
    assert!(sub_device_id_valid(0));
    assert!(sub_device_id_valid(0x10));
    assert!(sub_device_id_valid(0x8000));
    assert!(!sub_device_id_valid(0x1));
    assert!(!sub_device_id_valid(0x30));
    assert!(!sub_device_id_valid(0x1_0000));
}
