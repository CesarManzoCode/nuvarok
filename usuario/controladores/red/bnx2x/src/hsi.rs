//! Desplazamientos y medidas, en bytes, de las estructuras que comparten el
//! controlador, el firmware del chip y el de gestión. Calculados de sus
//! declaraciones por herramienta; `S__a__b` es el campo `a.b` de `S`.

#![allow(non_upper_case_globals, non_snake_case)]

pub const MEDIDA_dmae_command: usize = 56;
pub const MEDIDA_drv_func_mb: usize = 44;
pub const MEDIDA_port_feat_cfg: usize = 116;
pub const MEDIDA_port_hw_cfg: usize = 400;
pub const dmae_command__comp_addr_hi: usize = 28;
pub const dmae_command__comp_addr_lo: usize = 24;
pub const dmae_command__comp_val: usize = 32;
pub const dmae_command__dst_addr_hi: usize = 16;
pub const dmae_command__dst_addr_lo: usize = 12;
pub const dmae_command__len: usize = 20;
pub const dmae_command__opcode: usize = 0;
pub const dmae_command__src_addr_hi: usize = 8;
pub const dmae_command__src_addr_lo: usize = 4;
pub const drv_func_mb__drv_mb_header: usize = 0;
pub const drv_func_mb__drv_mb_param: usize = 4;
pub const drv_func_mb__fw_mb_header: usize = 8;
pub const shmem2_region__size: usize = 0;
pub const shmem_region__dev_info__bc_rev: usize = 8;
pub const shmem_region__dev_info__port_feature_config__config: usize = 856;
pub const shmem_region__dev_info__port_feature_config__link_config: usize = 888;
pub const shmem_region__dev_info__port_hw_config__external_phy_config: usize = 436;
pub const shmem_region__dev_info__port_hw_config__lane_config: usize = 432;
pub const shmem_region__dev_info__port_hw_config__mac_lower: usize = 72;
pub const shmem_region__dev_info__port_hw_config__mac_upper: usize = 68;
pub const shmem_region__dev_info__port_hw_config__speed_capability_mask: usize = 440;
pub const shmem_region__func_mb: usize = 1668;
pub const shmem_region__validity_map: usize = 0;
