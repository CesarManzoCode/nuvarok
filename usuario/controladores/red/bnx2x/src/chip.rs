//! La base del NetXtreme II de 10 Gbit/s: acceso a registros, qué chip y qué
//! función son, la memoria compartida con el firmware de gestión (MCP), sus
//! mensajes, los cerrojos de hardware y el motor de copia DMAE.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::pci::dma::{self, Coherente};
use controlador::pci::{Dma, Registros};
use controlador::{Con, Fallo, espera};

use crate::hsi as h;
use crate::microcodigo::Destino;
use crate::regs as r;

/// Palabras que se copian de una vez por el motor DMAE.
const PALABRAS: usize = 0x2000;
/// Dónde, en la memoria del motor, avisa que terminó.
const FINAL: usize = PALABRAS * 4;

/// La generación, que decide la puesta a punto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Generacion {
    /// 57710.
    E1,
    /// 57711.
    E1h,
    /// 57712.
    E2,
    /// 57800, 57810, 57811 y 57840.
    E3,
}

/// Lo que dice la memoria compartida de este puerto.
#[derive(Clone, Copy, Default)]
pub struct Puerto {
    pub mac: [u8; 6],
    pub version_arranque: u32,
    pub carriles: u32,
    pub phy_externo: u32,
    pub capacidades: u32,
    pub enlace: u32,
    pub rasgos: u32,
}

pub struct Chip {
    pub aparato: Aparato,
    regs: Registros,
    /// Número de chip << 16 | revisión << 12 | metal << 4 | unión.
    pub id: u32,
    pub generacion: Generacion,
    /// Función absoluta dentro del chip.
    pub pf: u32,
    /// Función dentro de su camino.
    pub pfid: u32,
    pub cuatro_puertos: bool,
    pub shmem: u32,
    pub shmem2: u32,
    secuencia: u32,
    copia: Coherente,
    /// El motor DMAE ya está iniciado y se puede usar.
    pub dmae_lista: bool,
}

impl Chip {
    pub fn identificar(aparato: Aparato, regs: Registros, dma: &Dma) -> Result<Chip, Fallo> {
        let pci = aparato.config_leer(0, 4).con("leer la configuración PCI")? as u32;
        let modelo = pci >> 16;
        let generacion = match modelo {
            0x164e => Generacion::E1,
            0x164f | 0x1650 => Generacion::E1h,
            0x1662 | 0x1663 => Generacion::E2,
            _ => Generacion::E3,
        };
        let copia = dma.coherente(PALABRAS * 4 + 16)?;
        let mut c = Chip {
            aparato,
            regs,
            id: 0,
            generacion,
            pf: 0,
            pfid: 0,
            cuatro_puertos: false,
            shmem: 0,
            shmem2: 0,
            secuencia: 0,
            copia,
            dmae_lista: false,
        };
        // La ventana indirecta queda apuntando a un sitio inofensivo.
        c.configurar(r::PCICFG_GRC_ADDRESS, r::PCICFG_VENDOR_ID_OFFSET)?;
        if !c.e1x() {
            // Puede venir de un reinicio de la función, que cierra las lecturas.
            c.escribir(r::PGLUE_B_REG_INTERNAL_PFID_ENABLE_TARGET_READ, 1);
        }
        let numero = c.leer(r::MISC_REG_CHIP_NUM);
        if numero == u32::MAX {
            return Err(Fallo::ausente("leer el número de chip"));
        }
        let mut id = (numero & 0xffff) << 16;
        id |= (c.leer(r::MISC_REG_CHIP_REV) & 0xf) << 12;
        id |= ((c.leer(r::PCICFG_OFFSET + r::PCI_ID_VAL3) >> 24) & 0xf) << 4;
        id |= c.leer(r::MISC_REG_BOND_ID) & 0xf;
        // El 57811 se presenta como 57810 y lo delata el tipo.
        if c.leer(r::MISC_REG_CHIP_TYPE) & r::MISC_REG_CHIP_TYPE_57811_MASK != 0 {
            if id >> 16 == r::CHIP_NUM_57810 {
                id = r::CHIP_NUM_57811 << 16 | id & 0xffff;
            } else if id >> 16 == r::CHIP_NUM_57810_MF {
                id = r::CHIP_NUM_57811_MF << 16 | id & 0xffff;
            }
            id |= 1;
        }
        c.id = id;

        // La función, según el propio chip. La absoluta solo existe desde E2.
        let yo = c.leer(r::BAR_ME_REGISTER);
        let relativa = (yo & r::ME_REG_PF_NUM) >> r::ME_REG_PF_NUM_SHIFT;
        if c.e1x() {
            c.pf = relativa;
            c.pfid = relativa;
        } else {
            let mut cuatro = c.leer(r::MISC_REG_PORT4MODE_EN_OVWR);
            cuatro = if cuatro & 1 == 0 { c.leer(r::MISC_REG_PORT4MODE_EN) } else { (cuatro >> 1) & 1 };
            c.cuatro_puertos = cuatro != 0;
            let yo = c.aparato.config_leer(r::PCICFG_ME_REGISTER, 4).con("leer la función")? as u32;
            c.pf = (yo & r::ME_REG_ABS_PF_NUM) >> r::ME_REG_ABS_PF_NUM_SHIFT;
            c.pfid = if c.cuatro_puertos { c.pf >> 1 } else { c.pf & 0x6 };
        }

        for registro in [
            r::PXP2_REG_PGL_ADDR_88_F0,
            r::PXP2_REG_PGL_ADDR_8C_F0,
            r::PXP2_REG_PGL_ADDR_90_F0,
            r::PXP2_REG_PGL_ADDR_94_F0,
        ] {
            c.escribir(registro, 0);
        }
        if c.e1x() {
            for registro in [
                r::PXP2_REG_PGL_ADDR_88_F1,
                r::PXP2_REG_PGL_ADDR_8C_F1,
                r::PXP2_REG_PGL_ADDR_90_F1,
                r::PXP2_REG_PGL_ADDR_94_F1,
            ] {
                c.escribir(registro, 0);
            }
        }
        c.iniciar_memoria_compartida()?;
        Ok(c)
    }

    /// Los mensajes al firmware de gestión siguen la cuenta que él conoce.
    pub fn releer_secuencia(&mut self) {
        self.secuencia = self.leer(self.buzon() + h::drv_func_mb__drv_mb_header as u32) & r::DRV_MSG_SEQ_NUMBER_MASK;
    }

    pub fn e1x(&self) -> bool {
        matches!(self.generacion, Generacion::E1 | Generacion::E1h)
    }

    pub fn e1(&self) -> bool {
        self.generacion == Generacion::E1
    }

    pub fn e3(&self) -> bool {
        self.generacion == Generacion::E3
    }

    /// La segunda revisión de los 578xx, con colas y créditos propios.
    pub fn e3b0(&self) -> bool {
        self.e3() && (self.id >> 12) & 0xf == 1
    }

    pub fn e3a0(&self) -> bool {
        self.e3() && (self.id >> 12) & 0xf == 0
    }

    /// La tarjeta sacó un solo puerto al exterior.
    pub fn un_puerto(&self) -> bool {
        let modo = self.leer(0x2874) & 0x55;
        self.id & 1 != 0 || (self.e1() && modo != 0) || (self.generacion == Generacion::E1h && modo == 0x55)
    }

    pub fn camino(&self) -> u32 {
        if self.e1x() { 0 } else { self.pf & 1 }
    }

    pub fn puerto(&self) -> u32 {
        self.pfid & 1
    }

    pub fn vn(&self) -> u32 {
        self.pfid >> 1
    }

    pub fn nombre(&self) -> &'static str {
        match self.id >> 16 {
            0x164e => "BCM57710",
            0x164f => "BCM57711",
            0x1650 => "BCM57711E",
            0x1662 | 0x1663 => "BCM57712",
            0x168a | 0x16a5 => "BCM57800",
            0x168e | 0x16ae => "BCM57810",
            0x163d | 0x163e => "BCM57811",
            0x168d | 0x16a1 | 0x16a2 | 0x16a4 | 0x16ab => "BCM57840",
            _ => "BCM577xx/578xx",
        }
    }

    pub fn leer(&self, registro: u32) -> u32 {
        self.regs.leer32(registro as usize)
    }

    pub fn escribir(&self, registro: u32, valor: u32) {
        self.regs.escribir32(registro as usize, valor);
    }

    pub fn leer8(&self, registro: u32) -> u8 {
        self.regs.leer8(registro as usize)
    }

    pub fn escribir8(&self, registro: u32, valor: u8) {
        self.regs.escribir8(registro as usize, valor);
    }

    pub fn escribir16(&self, registro: u32, valor: u16) {
        self.regs.escribir16(registro as usize, valor);
    }

    /// Escribe palabras seguidas una a una, en la memoria de los procesadores.
    pub fn escribir_palabras(&self, registro: u32, datos: &[u32]) {
        for (i, v) in datos.iter().enumerate() {
            self.escribir(registro + 4 * i as u32, *v);
        }
    }

    /// Un registro de 64 bits, que solo se deja escribir entero.
    pub fn escribir64(&mut self, registro: u32, bajo: u32, alto: u32) -> Result<(), Fallo> {
        self.escribir_ancho(registro, &[bajo, alto])
    }

    /// Hace que los registros se vean como los ve otra función.
    pub fn fingir(&self, funcion: u32) {
        let paso = r::PXP2_REG_PGL_PRETEND_FUNC_F1 - r::PXP2_REG_PGL_PRETEND_FUNC_F0;
        let registro = r::PXP2_REG_PGL_PRETEND_FUNC_F0 + self.pf * paso;
        self.escribir(registro, funcion);
        self.leer(registro);
    }

    /// La tarjeta ya no contesta en el bus.
    pub fn ausente(&self) -> bool {
        self.leer(r::MISC_REG_CHIP_NUM) == u32::MAX
    }

    /// Pone los bits de `bits` en el registro.
    pub fn poner(&self, registro: u32, bits: u32) {
        self.escribir(registro, self.leer(registro) | bits);
    }

    pub fn quitar(&self, registro: u32, bits: u32) {
        self.escribir(registro, self.leer(registro) & !bits);
    }

    pub fn configurar(&self, desplazamiento: u32, valor: u32) -> Result<(), Fallo> {
        self.aparato.config_escribir(desplazamiento, 4, u64::from(valor)).con("escribir la configuración PCI")?;
        Ok(())
    }

    /// Escribe un registro por la ventana de la configuración PCI.
    pub fn escribir_indirecto(&self, registro: u32, valor: u32) {
        let _ = self.configurar(r::PCICFG_GRC_ADDRESS, registro);
        let _ = self.configurar(r::PCICFG_GRC_DATA, valor);
        let _ = self.configurar(r::PCICFG_GRC_ADDRESS, r::PCICFG_VENDOR_ID_OFFSET);
    }

    /// Espera a que `(registro & mascara) == valor`.
    pub fn esperar(&self, registro: u32, mascara: u32, valor: u32, plazo_us: u64) -> Result<(), Fallo> {
        if espera::hasta(plazo_us, || self.leer(registro) & mascara == valor) {
            Ok(())
        } else {
            Err(Fallo::plazo(&format!("el registro {:#x} vale {:#x} y se esperaba {:#x}", registro, self.leer(registro), valor)))
        }
    }

    /// Espera al firmware de gestión y busca su memoria y su buzón.
    pub fn iniciar_memoria_compartida(&mut self) -> Result<(), Fallo> {
        let validez = h::shmem_region__validity_map as u32 + 4 * self.puerto();
        let mut base = 0;
        let lista = espera::hasta(5_000_000, || {
            base = self.leer(r::MISC_REG_SHARED_MEM_ADDR);
            base == u32::MAX || (base != 0 && self.leer(base.wrapping_add(validez)) & r::SHR_MEM_VALIDITY_MB != 0)
        });
        if base == u32::MAX || !lista {
            return Err(Fallo::protocolo(format!("no hay firmware de gestión en marcha (memoria compartida en {:#x})", base)));
        }
        self.shmem = base;
        self.shmem2 = self.leer(if self.camino() == 0 { r::MISC_REG_GENERIC_CR_0 } else { r::MISC_REG_GENERIC_CR_1 });
        self.releer_secuencia();
        Ok(())
    }

    /// Lee la palabra de `desplazamiento` de la memoria compartida.
    pub fn compartida(&self, desplazamiento: usize) -> u32 {
        self.leer(self.shmem.wrapping_add(desplazamiento as u32))
    }

    pub fn escribir_compartida(&self, desplazamiento: usize, valor: u32) {
        self.escribir(self.shmem.wrapping_add(desplazamiento as u32), valor);
    }

    /// Dónde está un campo de la segunda memoria compartida, si el firmware de
    /// gestión es lo bastante nuevo para tenerlo.
    pub fn compartida2(&self, desplazamiento: usize) -> Option<u32> {
        if self.shmem2 == 0 || self.shmem2 == u32::MAX {
            return None;
        }
        let largo = self.leer(self.shmem2 + h::shmem2_region__size as u32) as usize;
        (largo > desplazamiento && largo != u32::MAX as usize).then(|| self.shmem2 + desplazamiento as u32)
    }

    pub fn leer_puerto(&self) -> Puerto {
        let p = self.puerto() as usize;
        let hw = |campo: usize| self.compartida(campo + p * h::MEDIDA_port_hw_cfg);
        let rasgo = |campo: usize| self.compartida(campo + p * h::MEDIDA_port_feat_cfg);
        let alta = hw(h::shmem_region__dev_info__port_hw_config__mac_upper).to_be_bytes();
        let baja = hw(h::shmem_region__dev_info__port_hw_config__mac_lower).to_be_bytes();
        Puerto {
            mac: [alta[2], alta[3], baja[0], baja[1], baja[2], baja[3]],
            version_arranque: self.compartida(h::shmem_region__dev_info__bc_rev) >> 8,
            carriles: hw(h::shmem_region__dev_info__port_hw_config__lane_config),
            phy_externo: hw(h::shmem_region__dev_info__port_hw_config__external_phy_config),
            capacidades: hw(h::shmem_region__dev_info__port_hw_config__speed_capability_mask),
            enlace: rasgo(h::shmem_region__dev_info__port_feature_config__link_config),
            rasgos: rasgo(h::shmem_region__dev_info__port_feature_config__config),
        }
    }

    /// El buzón de esta función en la memoria compartida.
    pub fn buzon(&self) -> u32 {
        let por_vn = if self.e1x() || self.cuatro_puertos { 2 } else { 1 };
        let n = self.puerto() + self.vn() * por_vn;
        self.shmem.wrapping_add(h::shmem_region__func_mb as u32 + n * h::MEDIDA_drv_func_mb as u32)
    }

    /// Manda un mensaje al firmware de gestión y devuelve el código con que
    /// contesta.
    pub fn gestion(&mut self, mensaje: u32, parametro: u32) -> Result<u32, Fallo> {
        let buzon = self.buzon();
        self.secuencia = self.secuencia.wrapping_add(1) & r::DRV_MSG_SEQ_NUMBER_MASK;
        let secuencia = self.secuencia;
        self.escribir(buzon + h::drv_func_mb__drv_mb_param as u32, parametro);
        self.escribir(buzon + h::drv_func_mb__drv_mb_header as u32, mensaje | secuencia);
        let mut contesta = 0;
        let listo = espera::hasta(5_000_000, || {
            contesta = self.leer(buzon + h::drv_func_mb__fw_mb_header as u32);
            contesta & r::FW_MSG_SEQ_NUMBER_MASK == secuencia
        });
        if !listo {
            return Err(Fallo::plazo(&format!(
                "el firmware de gestión no contestó al mensaje {:#010x} (quedó {:#010x})",
                mensaje, contesta
            )));
        }
        Ok(contesta & r::FW_MSG_CODE_MASK)
    }

    fn registro_de_cerrojos(&self) -> u32 {
        let f = self.pfid;
        if f <= 5 { r::MISC_REG_DRIVER_CONTROL_1 + f * 8 } else { r::MISC_REG_DRIVER_CONTROL_7 + (f - 6) * 8 }
    }

    /// Toma un recurso que comparten las funciones y el firmware de gestión.
    pub fn tomar(&self, recurso: u32) -> Result<(), Fallo> {
        let registro = self.registro_de_cerrojos();
        let bit = 1u32 << (recurso & 31);
        if self.leer(registro) & bit != 0 {
            return Err(Fallo::protocolo(format!("el cerrojo de hardware {} ya estaba tomado", recurso)));
        }
        let tomado = espera::hasta(5_000_000, || {
            self.escribir(registro + 4, bit);
            self.leer(registro) & bit != 0
        });
        if tomado { Ok(()) } else { Err(Fallo::plazo(&format!("tomar el cerrojo de hardware {}", recurso))) }
    }

    /// Lo toma solo si está libre ahora mismo.
    pub fn probar(&self, recurso: u32) -> bool {
        let registro = self.registro_de_cerrojos();
        let bit = 1u32 << (recurso & 31);
        self.escribir(registro + 4, bit);
        self.leer(registro) & bit != 0
    }

    pub fn soltar(&self, recurso: u32) {
        let registro = self.registro_de_cerrojos();
        let bit = 1u32 << (recurso & 31);
        if self.leer(registro) & bit != 0 {
            self.escribir(registro, bit);
        }
    }

    /// Suelta los cerrojos que un controlador anterior dejó tomados.
    pub fn soltar_todo(&self) {
        let registro = self.registro_de_cerrojos();
        if self.leer(registro) != 0 {
            self.escribir(registro, u32::MAX);
        }
    }

    fn orden_dmae(&self, hacia_el_chip: bool) -> u32 {
        let (origen, destino) =
            if hacia_el_chip { (r::DMAE_SRC_PCI, r::DMAE_DST_GRC) } else { (r::DMAE_SRC_GRC, r::DMAE_DST_PCI) };
        let puerto = if self.puerto() != 0 { r::DMAE_CMD_PORT_1 } else { r::DMAE_CMD_PORT_0 };
        origen << r::DMAE_COMMAND_SRC_SHIFT
            | destino << r::DMAE_COMMAND_DST_SHIFT
            | r::DMAE_CMD_SRC_RESET
            | r::DMAE_CMD_DST_RESET
            | puerto
            | self.vn() << r::DMAE_CMD_E1HVN_SHIFT
            | self.vn() << r::DMAE_COMMAND_DST_VN_SHIFT
            | r::DMAE_COM_SET_ERR << r::DMAE_COMMAND_ERR_POLICY_SHIFT
            | r::DMAE_CMD_ENDIANITY_DW_SWAP
            | r::DMAE_COMP_PCI << r::DMAE_COMMAND_C_DST_SHIFT
            | r::DMAE_CMD_C_ENABLE
    }

    /// Lanza una copia de `palabras` y espera a que termine.
    fn copiar(&mut self, orden: u32, origen: u64, destino: u64, palabras: usize) -> Result<(), Fallo> {
        let final_bus = self.copia.bus_en(FINAL);
        let mut mandato = [0u32; h::MEDIDA_dmae_command / 4];
        let valores = [
            (h::dmae_command__opcode, orden),
            (h::dmae_command__src_addr_lo, origen as u32),
            (h::dmae_command__src_addr_hi, (origen >> 32) as u32),
            (h::dmae_command__dst_addr_lo, destino as u32),
            (h::dmae_command__dst_addr_hi, (destino >> 32) as u32),
            (h::dmae_command__len, palabras as u32),
            (h::dmae_command__comp_addr_lo, final_bus as u32),
            (h::dmae_command__comp_addr_hi, (final_bus >> 32) as u32),
            (h::dmae_command__comp_val, r::DMAE_COMP_VAL),
        ];
        for (en, v) in valores {
            if let Some(p) = mandato.get_mut(en / 4) {
                *p = v;
            }
        }
        self.copia.escribir(FINAL, 0u32);
        // Un canal del motor por función.
        let canal = self.puerto() * r::MAX_DMAE_C_PER_PORT + self.vn();
        let base = r::DMAE_REG_CMD_MEM + canal * h::MEDIDA_dmae_command as u32;
        for (i, p) in mandato.iter().enumerate() {
            self.escribir(base + 4 * i as u32, *p);
        }
        dma::publicar();
        self.escribir(r::DMAE_REG_GO_C0 + 4 * canal, 1);
        let terminado = espera::hasta(200_000, || self.copia.leer32(FINAL) & !r::DMAE_PCI_ERR_FLAG == r::DMAE_COMP_VAL);
        dma::recoger();
        if !terminado {
            return Err(Fallo::plazo("la copia DMAE"));
        }
        if self.copia.leer32(FINAL) & r::DMAE_PCI_ERR_FLAG != 0 {
            return Err(Fallo::protocolo("el motor DMAE tuvo un error en el bus PCI"));
        }
        Ok(())
    }

    fn maximo_por_copia(&self) -> usize {
        if self.generacion == Generacion::E1 { 0x400 } else { PALABRAS }
    }

    /// Escribe palabras seguidas en el chip. Los registros anchos solo se dejan
    /// escribir así.
    pub fn escribir_ancho(&mut self, registro: u32, datos: &[u32]) -> Result<(), Fallo> {
        if !self.dmae_lista {
            for (i, v) in datos.iter().enumerate() {
                let en = registro + 4 * i as u32;
                if self.generacion == Generacion::E1 {
                    self.escribir_indirecto(en, *v);
                } else {
                    self.escribir(en, *v);
                }
            }
            return Ok(());
        }
        let maximo = self.maximo_por_copia();
        for (n, trozo) in datos.chunks(maximo).enumerate() {
            for (i, v) in trozo.iter().enumerate() {
                self.copia.escribir(4 * i, *v);
            }
            let destino = u64::from((registro + (4 * n * maximo) as u32) >> 2);
            let origen = self.copia.bus();
            self.copiar(self.orden_dmae(true), origen, destino, trozo.len())?;
        }
        Ok(())
    }

    /// Lee palabras seguidas del chip.
    pub fn leer_ancho(&mut self, registro: u32, datos: &mut [u32]) -> Result<(), Fallo> {
        if !self.dmae_lista {
            for (i, v) in datos.iter_mut().enumerate() {
                *v = self.leer(registro + 4 * i as u32);
            }
            return Ok(());
        }
        let maximo = self.maximo_por_copia();
        for (n, trozo) in datos.chunks_mut(maximo).enumerate() {
            let origen = u64::from((registro + (4 * n * maximo) as u32) >> 2);
            let destino = self.copia.bus();
            self.copiar(self.orden_dmae(false), origen, destino, trozo.len())?;
            for (i, v) in trozo.iter_mut().enumerate() {
                *v = self.copia.leer32(4 * i);
            }
        }
        Ok(())
    }

    /// El estado del chip en una línea, para los informes.
    pub fn descripcion(&self) -> String {
        format!(
            "{} ({:#010x}), función {} del camino {}, puerto {}, {} puertos",
            self.nombre(),
            self.id,
            self.pfid,
            self.camino(),
            self.puerto(),
            if self.cuatro_puertos { "4" } else { "2 o 1" }
        )
    }
}

impl Destino for Chip {
    fn leer(&mut self, registro: u32) -> u32 {
        Chip::leer(self, registro)
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        Chip::escribir(self, registro, valor);
    }

    fn escribir_bloque(&mut self, registro: u32, datos: &[u32]) -> Result<(), Fallo> {
        self.escribir_ancho(registro, datos)
    }
}
