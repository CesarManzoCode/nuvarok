//! Los bloques de estado: por ellos el chip dice hasta dónde llegó cada cola y
//! pide atención. Los maneja el HC en los 57710 y 57711 y el IGU en los demás.

use controlador::{Fallo, espera};

use crate::chip::Chip;
use crate::hsi as h;
use crate::microcodigo::Microcodigo;
use crate::regs as r;

/// Potencia de dos a la que se alinea lo recibido: 64 bytes, una línea de caché.
pub const ALINEADO: u32 = 6;
pub const ALINEADO_PXP: u32 = ALINEADO - 5;

/// Qué hace un acuse con la interrupción del bloque.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Permiso {
    Habilitar,
    Callar,
    Igual,
}

/// Los bloques de estado que le tocan a esta función.
#[derive(Clone, Copy, Default)]
pub struct Bloques {
    /// El de los sucesos y atenciones.
    pub defecto: u32,
    /// El primero de los de cola, en el chip y para el microcódigo.
    pub base: u32,
    pub base_mc: u32,
    /// Cuántos de cola hay.
    pub cuantos: u32,
}

impl Bloques {
    pub fn leer(c: &Chip) -> Result<Bloques, Fallo> {
        if c.e1x() {
            // Cuatro por función virtualizada del puerto.
            let base_mc = c.puerto() * r::FP_SB_MAX_E1x + c.vn() * 4;
            return Ok(Bloques { defecto: r::DEF_SB_IGU_ID, base: 0, base_mc, cuantos: r::FP_SB_MAX_E1x });
        }
        c.tomar(r::HW_LOCK_RESOURCE_RESET)?;
        let b = Bloques::leer_igu(c);
        c.soltar(r::HW_LOCK_RESOURCE_RESET);
        b
    }

    fn leer_igu(c: &Chip) -> Result<Bloques, Fallo> {
        let compatible = r::IGU_BLOCK_CONFIGURATION_REG_BACKWARD_COMP_EN;
        if c.leer(r::IGU_REG_BLOCK_CONFIGURATION) & compatible != 0 {
            // Otro controlador lo dejó imitando al HC.
            c.quitar(r::IGU_REG_BLOCK_CONFIGURATION, compatible);
            c.escribir(r::IGU_REG_RESET_MEMORIES, 0x7f);
            c.esperar(r::IGU_REG_RESET_MEMORIES, u32::MAX, 0, 5_000_000)?;
        }
        let mut b = Bloques::default();
        let (mut primero, mut defecto) = (None, None);
        for i in 0..r::IGU_REG_MAPPING_MEMORY_SIZE {
            let v = c.leer(r::IGU_REG_MAPPING_MEMORY + i * 4);
            let duena = (v & r::IGU_REG_MAPPING_MEMORY_FID_MASK) >> r::IGU_REG_MAPPING_MEMORY_FID_SHIFT;
            if v & r::IGU_REG_MAPPING_MEMORY_VALID == 0
                || duena & r::IGU_FID_ENCODE_IS_PF == 0
                || duena & r::IGU_FID_PF_NUM_MASK != c.pfid
            {
                continue;
            }
            if v & r::IGU_REG_MAPPING_MEMORY_VECTOR_MASK == 0 {
                defecto = Some(i);
            } else {
                primero.get_or_insert(i);
                b.cuantos += 1;
            }
        }
        let (Some(primero), Some(defecto)) = (primero, defecto) else {
            return Err(Fallo::protocolo("la memoria del IGU no le da bloques de estado a esta función"));
        };
        b.base = primero;
        b.base_mc = primero;
        b.defecto = defecto;
        Ok(b)
    }

    /// Le dice al chip hasta dónde se leyó un bloque. `origen` es el procesador
    /// (o las atenciones) a quien se contesta.
    pub fn acusar(&self, c: &Chip, bloque: u32, origen: u32, indice: u16, permiso: Permiso, actualizar: bool) {
        let op = match permiso {
            Permiso::Habilitar => r::IGU_INT_ENABLE,
            Permiso::Callar => r::IGU_INT_DISABLE,
            Permiso::Igual => r::IGU_INT_NOP,
        };
        let actualizar = u32::from(actualizar);
        if c.e1x() {
            let banderas = bloque << r::IGU_ACK_REGISTER_STATUS_BLOCK_ID_SHIFT
                | origen << r::IGU_ACK_REGISTER_STORM_ID_SHIFT
                | actualizar << r::IGU_ACK_REGISTER_UPDATE_INDEX_SHIFT
                | op << r::IGU_ACK_REGISTER_INTERRUPT_MODE_SHIFT;
            let registro = r::HC_REG_COMMAND_REG + c.puerto() * 32 + r::COMMAND_REG_INT_ACK;
            c.escribir(registro, banderas << 16 | u32::from(indice));
        } else {
            let segmento = if bloque == self.defecto && origen == r::ATTENTION_ID {
                r::IGU_SEG_ACCESS_ATTN
            } else {
                r::IGU_SEG_ACCESS_DEF
            };
            let orden = u32::from(indice) << r::IGU_REGULAR_SB_INDEX_SHIFT
                | segmento << r::IGU_REGULAR_SEGMENT_ACCESS_SHIFT
                | actualizar << r::IGU_REGULAR_BUPDATE_SHIFT
                | op << r::IGU_REGULAR_ENABLE_INT_SHIFT;
            c.escribir(r::BAR_IGU_INTMEM + (r::IGU_CMD_INT_ACK_BASE + bloque) * 8, orden);
        }
    }

    /// Deja a cero lo que el IGU recuerda de los bloques de esta función.
    pub fn vaciar(&self, c: &Chip) {
        let segmentos = r::IGU_NORM_NDSB_NUM_SEGS;
        for b in self.base..self.base + self.cuantos {
            for s in 0..segmentos {
                c.escribir(r::IGU_REG_PROD_CONS_MEMORY + (b * segmentos + s) * 4, 0);
            }
            self.acusar(c, b, r::USTORM_ID, 0, Permiso::Igual, true);
            self.limpiar(c, b);
        }
        let n = if c.cuatro_puertos { c.pfid } else { c.vn() };
        for s in 0..r::IGU_NORM_DSB_NUM_SEGS {
            c.escribir(r::IGU_REG_PROD_CONS_MEMORY + (r::IGU_NORM_BASE_DSB_PROD + n + s * r::E1HVN_MAX) * 4, 0);
        }
        self.acusar(c, self.defecto, r::USTORM_ID, 0, Permiso::Igual, true);
        self.acusar(c, self.defecto, r::ATTENTION_ID, 0, Permiso::Igual, true);
        self.limpiar(c, self.defecto);
        for registro in [
            r::IGU_REG_SB_INT_BEFORE_MASK_LSB,
            r::IGU_REG_SB_INT_BEFORE_MASK_MSB,
            r::IGU_REG_SB_MASK_LSB,
            r::IGU_REG_SB_MASK_MSB,
            r::IGU_REG_PBA_STATUS_LSB,
            r::IGU_REG_PBA_STATUS_MSB,
        ] {
            c.escribir(registro, 0);
        }
    }

    fn limpiar(&self, c: &Chip, bloque: u32) {
        let dato = r::IGU_USE_REGISTER_cstorm_type_0_sb_cleanup << r::IGU_REGULAR_CLEANUP_TYPE_SHIFT
            | r::IGU_REGULAR_CLEANUP_SET
            | r::IGU_REGULAR_BCLEANUP;
        let funcion = c.pfid | 1 << r::IGU_FID_ENCODE_IS_PF_SHIFT;
        let orden = (r::IGU_CMD_E2_PROD_UPD_BASE + bloque) << r::IGU_CTRL_REG_ADDRESS_SHIFT
            | funcion << r::IGU_CTRL_REG_FID_SHIFT
            | r::IGU_CTRL_CMD_TYPE_WR << r::IGU_CTRL_REG_TYPE_SHIFT;
        c.escribir(r::IGU_REG_COMMAND_REG_32LSB_DATA, dato);
        c.escribir(r::IGU_REG_COMMAND_REG_CTRL, orden);
        let hecho = r::IGU_REG_CSTORM_TYPE_0_SB_CLEANUP + bloque / 32 * 4;
        let bit = 1 << (bloque % 32);
        // Lo que no se limpie se vuelve a limpiar solo con el primer acuse.
        espera::hasta(20_000, || c.leer(hecho) & bit != 0);
    }

    /// Prepara el bloque de la cola `n`, que el chip escribirá en `bus`.
    pub fn preparar(&self, c: &Chip, mc: &Microcodigo, n: u32, bus: u64) {
        const LARGO: usize = h::MEDIDA_hc_status_block_data_e2;
        let bloque = self.base_mc + n;
        self.borrar(c, mc, bloque);
        let mut d = [0u8; LARGO];
        // La recepción la vigila la máquina 0 y el envío, la 1.
        for indice in [
            r::HC_INDEX_OOO_TX_CQ_CONS,
            r::HC_INDEX_ETH_TX_CQ_CONS_COS0,
            r::HC_INDEX_ETH_TX_CQ_CONS_COS1,
            r::HC_INDEX_ETH_TX_CQ_CONS_COS2,
        ] {
            let en = indice as usize * h::MEDIDA_hc_index_data + h::hc_status_block_data_e2__index_data__flags;
            d[en] = (r::SM_TX_ID << r::HC_INDEX_DATA_SM_ID_SHIFT) as u8;
        }
        let largo_direccion = h::hc_status_block_data_e2__common__host_sb_addr;
        d[largo_direccion..largo_direccion + 8].copy_from_slice(&bus.to_le_bytes());
        for m in 0..2 {
            let en = h::hc_status_block_data_e2__common__state_machine + m * h::MEDIDA_hc_status_block_sm;
            d[en + h::hc_status_block_sm__igu_sb_id] = (self.base + n) as u8;
            d[en + h::hc_status_block_sm__igu_seg_id] = r::IGU_SEG_ACCESS_NORM as u8;
            d[en + h::hc_status_block_sm__timer_value] = 0xff;
            let vence = en + h::hc_status_block_sm__time_to_expire;
            d[vence..vence + 4].fill(0xff);
        }
        d[h::hc_status_block_data_e2__common__p_func__pf_id] = c.pfid as u8;
        d[h::hc_status_block_data_e2__common__p_func__vnic_id] = c.vn() as u8;
        d[h::hc_status_block_data_e2__common__p_func__vf_id] = 0xff;
        d[h::hc_status_block_data_e2__common__same_igu_sb_1b] = 1;
        d[h::hc_status_block_data_e2__common__state] = r::SB_ENABLED as u8;
        escribir_bytes(c, r::BAR_CSTRORM_INTMEM + mc.iro(137).en(bloque), &d);
    }

    fn borrar(&self, c: &Chip, mc: &Microcodigo, bloque: u32) {
        // Todo ceros es un bloque apagado.
        llenar(c, r::BAR_CSTRORM_INTMEM + mc.iro(137).en(bloque), h::MEDIDA_hc_status_block_data_e2 as u32);
        llenar(c, r::BAR_CSTRORM_INTMEM + mc.iro(136).en(bloque), mc.iro(136).largo);
        llenar(c, r::BAR_CSTRORM_INTMEM + mc.iro(141).en(bloque), mc.iro(141).largo);
    }

    /// Cada cuántos microsegundos avisa como mucho el índice `indice`.
    pub fn ritmo(&self, c: &Chip, mc: &Microcodigo, n: u32, indice: u32, us: u32) {
        let bloque = self.base_mc + n;
        c.escribir8(r::BAR_CSTRORM_INTMEM + mc.iro(139).en2(bloque, indice), (us / r::BNX2X_BTR).min(255) as u8);
        let en = r::BAR_CSTRORM_INTMEM + mc.iro(140).en2(bloque, indice);
        let activo = r::HC_INDEX_DATA_HC_ENABLED as u8;
        let antes = c.leer8(en) & !activo;
        c.escribir8(en, if us != 0 { antes | activo } else { antes });
    }

    pub fn apagar(&self, c: &Chip, mc: &Microcodigo, n: u32) {
        c.escribir8(r::BAR_CSTRORM_INTMEM + mc.iro(138).en(self.base_mc + n), r::SB_DISABLED as u8);
    }

    /// Prepara el bloque de los sucesos; `bus` es el de `host_sp_status_block`.
    pub fn preparar_defecto(&self, c: &Chip, mc: &Microcodigo, bus: u64) {
        let f = c.pfid;
        let registro = if !c.e1x() {
            r::IGU_REG_ATTN_MSG_ADDR_L
        } else if c.puerto() != 0 {
            r::HC_REG_ATTN_MSG1_ADDR_L
        } else {
            r::HC_REG_ATTN_MSG0_ADDR_L
        };
        c.escribir(registro, bus as u32);
        let alto = if c.e1x() { registro + 4 } else { r::IGU_REG_ATTN_MSG_ADDR_H };
        c.escribir(alto, (bus >> 32) as u32);

        llenar(c, r::BAR_CSTRORM_INTMEM + mc.iro(146).en(f), h::MEDIDA_hc_sp_status_block_data as u32);
        llenar(c, r::BAR_CSTRORM_INTMEM + mc.iro(145).en(f), mc.iro(145).largo);
        llenar(c, r::BAR_CSTRORM_INTMEM + mc.iro(148).en(f), mc.iro(148).largo);
        let mut d = [0u8; h::MEDIDA_hc_sp_status_block_data];
        let sucesos = bus + h::host_sp_status_block__sp_sb as u64;
        d[..8].copy_from_slice(&sucesos.to_le_bytes());
        d[h::hc_sp_status_block_data__igu_sb_id] = self.defecto as u8;
        d[h::hc_sp_status_block_data__igu_seg_id] = r::IGU_SEG_ACCESS_DEF as u8;
        d[h::hc_sp_status_block_data__state] = r::SB_ENABLED as u8;
        d[h::hc_sp_status_block_data__p_func__pf_id] = f as u8;
        d[h::hc_sp_status_block_data__p_func__vnic_id] = c.vn() as u8;
        d[h::hc_sp_status_block_data__p_func__vf_id] = 0xff;
        escribir_bytes(c, r::BAR_CSTRORM_INTMEM + mc.iro(146).en(f), &d);
        self.acusar(c, self.defecto, r::USTORM_ID, 0, Permiso::Habilitar, false);
    }

    pub fn apagar_defecto(&self, c: &Chip, mc: &Microcodigo) {
        c.escribir8(r::BAR_CSTRORM_INTMEM + mc.iro(147).en(c.pfid), r::SB_DISABLED as u8);
    }
}

/// Cómo llegan los avisos.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Via {
    /// MSI-X con un vector por bloque.
    Varios,
    /// MSI-X con uno solo.
    UnMsix,
    Msi,
    Linea,
}

/// Lee, y con ello calla, los avisos juntos que van por un solo vector.
pub fn acusar_todo(c: &Chip) -> u32 {
    if c.e1x() {
        c.leer(r::HC_REG_COMMAND_REG + c.puerto() * 32 + r::COMMAND_REG_SIMD_MASK)
    } else {
        c.leer(r::BAR_IGU_INTMEM + r::IGU_REG_SISR_MDPC_WMASK_LSB_UPPER * 8)
    }
}

/// Deja pasar las interrupciones y las atenciones.
pub fn habilitar(c: &Chip, via: Via) {
    let p = c.puerto();
    if c.e1x() {
        let registro = if p != 0 { r::HC_REG_CONFIG_1 } else { r::HC_REG_CONFIG_0 };
        let (uno, mensaje, linea, atencion) = (
            r::HC_CONFIG_0_REG_SINGLE_ISR_EN_0,
            r::HC_CONFIG_0_REG_MSI_MSIX_INT_EN_0,
            r::HC_CONFIG_0_REG_INT_LINE_EN_0,
            r::HC_CONFIG_0_REG_ATTN_BIT_EN_0,
        );
        let antes = c.leer(registro) & !(uno | linea) | atencion | mensaje;
        let mut v = match via {
            Via::Varios => antes,
            Via::UnMsix | Via::Msi => antes | uno,
            Via::Linea => antes | uno | linea,
        };
        if via == Via::Linea && !c.e1() {
            c.escribir(registro, v);
            v &= !mensaje;
        }
        if c.e1() {
            c.escribir(r::HC_REG_INT_MASK + p * 4, 0x1_ffff);
        }
        c.escribir(registro, v);
        if !c.e1() {
            c.escribir(r::HC_REG_TRAILING_EDGE_0 + p * 8, 0xffff);
            c.escribir(r::HC_REG_LEADING_EDGE_0 + p * 8, 0xffff);
        }
        return;
    }
    let (uno, mensaje, linea) = (r::IGU_PF_CONF_SINGLE_ISR_EN, r::IGU_PF_CONF_MSI_MSIX_EN, r::IGU_PF_CONF_INT_LINE_EN);
    let antes = c.leer(r::IGU_REG_PF_CONFIGURATION) & !(uno | mensaje | linea) | r::IGU_PF_CONF_ATTN_BIT_EN;
    let v = match via {
        Via::Varios => antes | mensaje,
        Via::UnMsix | Via::Msi => antes | mensaje | uno,
        Via::Linea => antes | linea | uno,
    };
    if via != Via::Varios {
        // Lo pendiente de antes se descarta.
        c.escribir(r::IGU_REG_PF_CONFIGURATION, v);
        acusar_todo(c);
    }
    c.escribir(r::IGU_REG_PF_CONFIGURATION, v | r::IGU_PF_CONF_FUNC_EN);
    c.escribir(r::IGU_REG_TRAILING_EDGE_LATCH, 0xffff);
    c.escribir(r::IGU_REG_LEADING_EDGE_LATCH, 0xffff);
}

pub fn callar(c: &Chip) {
    if c.e1x() {
        let registro = if c.puerto() != 0 { r::HC_REG_CONFIG_1 } else { r::HC_REG_CONFIG_0 };
        let mut bits =
            r::HC_CONFIG_0_REG_SINGLE_ISR_EN_0 | r::HC_CONFIG_0_REG_INT_LINE_EN_0 | r::HC_CONFIG_0_REG_ATTN_BIT_EN_0;
        if c.e1() {
            // En el 57710 el permiso de MSI se queda y se calla por máscara.
            c.escribir(r::HC_REG_INT_MASK + c.puerto() * 4, 0);
        } else {
            bits |= r::HC_CONFIG_0_REG_MSI_MSIX_INT_EN_0;
        }
        c.quitar(registro, bits);
        c.leer(registro);
    } else {
        c.quitar(
            r::IGU_REG_PF_CONFIGURATION,
            r::IGU_PF_CONF_MSI_MSIX_EN | r::IGU_PF_CONF_INT_LINE_EN | r::IGU_PF_CONF_ATTN_BIT_EN,
        );
        c.leer(r::IGU_REG_PF_CONFIGURATION);
    }
}

/// Escribe bytes en la memoria del chip, de cuatro en cuatro.
pub fn escribir_bytes(c: &Chip, en: u32, datos: &[u8]) {
    for (i, b) in datos.chunks_exact(4).enumerate() {
        c.escribir(en + 4 * i as u32, u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    }
}

/// Pone a cero `largo` bytes de la memoria del chip.
pub fn llenar(c: &Chip, en: u32, largo: u32) {
    for i in (0..largo & !3).step_by(4) {
        c.escribir(en + i, 0);
    }
    for i in largo & !3..largo {
        c.escribir8(en + i, 0);
    }
}
