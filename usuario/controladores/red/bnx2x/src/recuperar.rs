//! El reinicio del chip en marcha tras una avería: lo hace una sola función,
//! cuando ya lo soltaron las demás.

use controlador::{Fallo, espera};

use crate::carga;
use crate::chip::{Chip, Generacion};
use crate::hsi as h;
use crate::regs as r;

/// Lo que se le da al chip para terminar lo que tiene en curso.
const PLAZO: u64 = 1_500_000;

/// El cerrojo del que reinicia, uno por camino.
pub fn cerrojo(c: &Chip) -> u32 {
    if c.camino() != 0 { r::HW_LOCK_RESOURCE_RECOVERY_LEADER_1 } else { r::HW_LOCK_RESOURCE_RECOVERY_LEADER_0 }
}

/// Reinicia el chip y da por terminada la avería. Con `entera` caen también el
/// firmware de gestión y lo que comparten los dos caminos.
pub fn reiniciar_chip(c: &mut Chip, entera: bool) -> Result<(), Fallo> {
    if entera {
        matar(c, true)?;
        return carga::reinicio_hecho(c);
    }
    // El firmware de gestión tiene que confirmar que no queda nadie.
    c.releer_secuencia();
    let codigo = c.gestion(r::DRV_MSG_CODE_LOAD_REQ, r::DRV_MSG_CODE_LOAD_REQ_WITH_LFA)?;
    let solo = matches!(codigo, r::FW_MSG_CODE_DRV_LOAD_COMMON_CHIP | r::FW_MSG_CODE_DRV_LOAD_COMMON);
    let listo = (|| -> Result<(), Fallo> {
        if !solo {
            return Err(Fallo::protocolo("otra función sigue usando el chip y no se puede reiniciar"));
        }
        c.gestion(r::DRV_MSG_CODE_LOAD_DONE, 0)?;
        matar(c, false)?;
        carga::reinicio_hecho(c)
    })();
    let cerrada = carga::descargado(c, false);
    listo.and(cerrada)
}

fn matar(c: &mut Chip, entera: bool) -> Result<(), Fallo> {
    let quieto = espera::hasta(PLAZO, || {
        c.leer(r::PXP2_REG_RD_SR_CNT) == 0x7e
            && c.leer(r::PXP2_REG_RD_BLK_CNT) == 0xa0
            && c.leer(r::PXP2_REG_RD_PORT_IS_IDLE_0) & 1 != 0
            && c.leer(r::PXP2_REG_RD_PORT_IS_IDLE_1) & 1 != 0
            && c.leer(r::PXP2_REG_PGL_EXP_ROM2) == u32::MAX
            && (!c.e3() || c.leer(r::PGLUE_B_REG_TAGS_63_32) == u32::MAX)
    });
    if !quieto {
        return Err(Fallo::plazo("que el chip termine sus lecturas de memoria antes de reiniciarlo"));
    }
    compuertas(c, true);
    if !c.e1x() {
        c.esperar(r::IGU_REG_PENDING_BITS_STATUS, u32::MAX, 0, PLAZO)?;
    }
    c.escribir(r::MISC_REG_UNPREPARED, 0);
    espera::pausa_ms(1);

    let particion = if entera { carga::base_particion(c).map(|b| b + h::mf_cfg__shared_mf_config__clp_mb as u32) } else { None };
    let mut marca = 0;
    if entera {
        // Con esta marca el firmware de gestión conserva su configuración.
        if let Some(en) = particion {
            let v = c.leer(en);
            marca = v & r::SHARED_MF_CLP_MAGIC;
            c.escribir(en, v | r::SHARED_MF_CLP_MAGIC);
        }
        let validez = h::shmem_region__validity_map + 4 * c.puerto() as usize;
        c.escribir_compartida(validez, 0);
    }
    if !c.e1() {
        c.escribir(r::PXP2_REG_RD_START_INIT, 0);
        c.escribir(r::PXP2_REG_RQ_RBC_DONE, 0);
    }
    reiniciar_bloques(c, entera);
    if !c.e1x() {
        c.escribir(r::PGLUE_B_REG_LATCHED_ERRORS_CLR, 0x7f);
    }
    if entera {
        c.iniciar_memoria_compartida()?;
        if let Some(en) = particion {
            c.escribir(en, c.leer(en) & !r::SHARED_MF_CLP_MAGIC | marca);
        }
    }
    compuertas(c, false);
    Ok(())
}

/// Cierra o abre el paso de los timbres, las escrituras y las interrupciones.
fn compuertas(c: &Chip, cerrar: bool) {
    if !c.e1() {
        c.escribir(r::PXP_REG_HST_DISCARD_DOORBELLS, u32::from(cerrar));
        c.escribir(r::PXP_REG_HST_DISCARD_INTERNAL_WRITES, u32::from(cerrar));
    }
    let poner = |registro: u32, bit: u32| if cerrar { c.quitar(registro, bit) } else { c.poner(registro, bit) };
    if c.e1x() {
        poner(r::HC_REG_CONFIG_1, r::HC_CONFIG_1_REG_BLOCK_DISABLE_1);
        poner(r::HC_REG_CONFIG_0, r::HC_CONFIG_0_REG_BLOCK_DISABLE_0);
    } else {
        poner(r::IGU_REG_BLOCK_CONFIGURATION, r::IGU_BLOCK_CONFIGURATION_REG_BLOCK_ENABLE);
    }
}

fn reiniciar_bloques(c: &Chip, entera: bool) {
    let de_todos = r::MISC_REGISTERS_RESET_REG_2_RST_MCP_N_RESET_CMN_CPU
        | r::MISC_REGISTERS_RESET_REG_2_RST_MCP_N_RESET_CMN_CORE;
    // Lo que da acceso al chip y los MAC que usa el firmware de gestión.
    let quedan_1 = r::MISC_REGISTERS_RESET_REG_1_RST_HC
        | r::MISC_REGISTERS_RESET_REG_1_RST_PXPV
        | r::MISC_REGISTERS_RESET_REG_1_RST_PXP;
    let quedan_2 = r::MISC_REGISTERS_RESET_REG_2_RST_PCI_MDIO
        | r::MISC_REGISTERS_RESET_REG_2_RST_EMAC0_HARD_CORE
        | r::MISC_REGISTERS_RESET_REG_2_RST_EMAC1_HARD_CORE
        | r::MISC_REGISTERS_RESET_REG_2_RST_MISC_CORE
        | r::MISC_REGISTERS_RESET_REG_2_RST_RBCN
        | r::MISC_REGISTERS_RESET_REG_2_RST_GRC
        | r::MISC_REGISTERS_RESET_REG_2_RST_MCP_N_RESET_REG_HARD_CORE
        | r::MISC_REGISTERS_RESET_REG_2_RST_MCP_N_HARD_CORE_RST_B
        | r::MISC_REGISTERS_RESET_REG_2_RST_ATC
        | r::MISC_REGISTERS_RESET_REG_2_PGLC
        | r::MISC_REGISTERS_RESET_REG_2_RST_BMAC0
        | r::MISC_REGISTERS_RESET_REG_2_RST_BMAC1
        | r::MISC_REGISTERS_RESET_REG_2_RST_EMAC0
        | r::MISC_REGISTERS_RESET_REG_2_RST_EMAC1
        | r::MISC_REGISTERS_RESET_REG_2_UMAC0
        | r::MISC_REGISTERS_RESET_REG_2_UMAC1;
    // Los enciende el enlace cuando hacen falta.
    let apagados = r::MISC_REGISTERS_RESET_REG_2_XMAC | r::MISC_REGISTERS_RESET_REG_2_XMAC_SOFT;
    let mut hay = match c.generacion {
        Generacion::E1 => 0xffff,
        Generacion::E1h => 0x1_ffff,
        Generacion::E2 => 0xf_ffff,
        Generacion::E3 => 0x3ff_ffff,
    };
    if !entera {
        hay &= !de_todos;
    }
    c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_2_CLEAR, hay & !quedan_2);
    c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_1_CLEAR, !quedan_1);
    c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_2_SET, hay & !apagados);
    c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_1_SET, u32::MAX);
}

/// Sin nadie cargado, las averías dejan de cerrar el paso al firmware de
/// gestión.
pub fn no_cerrar(c: &Chip) {
    if c.e1() {
        c.quitar(r::MISC_REG_AEU_MASK_ATTN_FUNC_0 + c.puerto() * 4, 0x300);
    } else {
        c.quitar(
            r::MISC_REG_AEU_GENERAL_MASK,
            r::MISC_AEU_GENERAL_MASK_REG_AEU_PXP_CLOSE_MASK | r::MISC_AEU_GENERAL_MASK_REG_AEU_NIG_CLOSE_MASK,
        );
    }
}
