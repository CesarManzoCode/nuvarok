//! El trato con el firmware de gestión para tomar y soltar el chip: descargar
//! lo que dejó otro controlador (el del arranque por red, sobre todo), pedir la
//! carga y saber qué parte del chip toca preparar.

use alloc::format;

use controlador::pci::Capacidades;
use controlador::{Fallo, espera};

use crate::chip::{Chip, Generacion};
use crate::hsi as h;
use crate::inicio;
use crate::regs as r;

/// Hasta dónde hay que preparar o recoger, según lo que otros usen.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Alcance {
    Funcion,
    Puerto,
    Comun,
    /// Además, lo que comparten los dos caminos.
    Chip,
}

/// Registro que sobrevive al reinicio del chip: quién lo está usando y si hay
/// uno en marcha.
const CARGADOS: u32 = r::MISC_REG_GENERIC_POR_1;

fn cambiar_cargados(c: &Chip, cambio: impl Fn(u32) -> u32) -> Result<u32, Fallo> {
    c.tomar(r::HW_LOCK_RESOURCE_RECOVERY_REG)?;
    let v = cambio(c.leer(CARGADOS));
    c.escribir(CARGADOS, v);
    c.soltar(r::HW_LOCK_RESOURCE_RECOVERY_REG);
    Ok(v)
}

fn mi_bit(c: &Chip) -> u32 {
    1 << (c.pf + 8 * c.camino())
}

/// Las funciones cargadas de un camino.
fn del_camino(camino: u32) -> u32 {
    0xff << (8 * camino)
}

fn reinicio_en_marcha(camino: u32) -> u32 {
    0x1_0000 << camino
}

const REINICIO_ENTERO: u32 = 0x4_0000;

pub fn anotarse(c: &Chip) -> Result<(), Fallo> {
    cambiar_cargados(c, |v| v | mi_bit(c)).map(drop)
}

/// `true` si queda otra función cargada en este camino.
pub fn borrarse(c: &Chip) -> Result<bool, Fallo> {
    cambiar_cargados(c, |v| v & !mi_bit(c)).map(|v| v & del_camino(c.camino()) != 0)
}

pub fn hay_otras(c: &Chip) -> bool {
    c.leer(CARGADOS) & del_camino(c.camino()) & !mi_bit(c) != 0
}

/// Hay alguna función cargada en el otro camino.
pub fn hay_en_el_otro(c: &Chip) -> bool {
    !c.e1x() && c.leer(CARGADOS) & del_camino(c.camino() ^ 1) != 0
}

pub fn marcar_reinicio(c: &Chip, entero: bool) -> Result<(), Fallo> {
    let bits = reinicio_en_marcha(c.camino()) | if entero { REINICIO_ENTERO } else { 0 };
    cambiar_cargados(c, |v| v | bits).map(drop)
}

pub fn reinicio_hecho(c: &Chip) -> Result<(), Fallo> {
    cambiar_cargados(c, |v| v & !(reinicio_en_marcha(c.camino()) | REINICIO_ENTERO)).map(drop)
}

pub fn reinicio_pendiente(c: &Chip) -> bool {
    c.leer(CARGADOS) & (reinicio_en_marcha(c.camino()) | REINICIO_ENTERO) != 0
}

/// El reinicio pendiente alcanza a los dos caminos y al firmware de gestión.
pub fn reinicio_entero(c: &Chip) -> bool {
    c.leer(CARGADOS) & REINICIO_ENTERO != 0
}

/// Dónde guarda el firmware de gestión cómo está partido el puerto.
pub fn base_particion(c: &Chip) -> Option<u32> {
    if c.e1() {
        return None;
    }
    let base = match c.compartida2(h::shmem2_region__mf_cfg_addr) {
        Some(en) => c.leer(en),
        None => c.shmem.wrapping_add((h::shmem_region__func_mb + r::E1H_FUNC_MAX as usize * h::MEDIDA_drv_func_mb) as u32),
    };
    (base != r::SHMEM_MF_CFG_ADDR_NONE).then_some(base)
}

/// Mira si el puerto está partido en varias funciones, que este controlador no
/// maneja. Devuelve si las tramas de este camino llevan etiqueta exterior.
pub fn revisar_particion(c: &Chip) -> Result<bool, Fallo> {
    if c.e1() {
        return Ok(false);
    }
    let mut etiqueta = false;
    if let Some(base) = base_particion(c) {
        let campo = |f: u32, campo: usize| c.leer(base.wrapping_add((campo + f as usize * h::MEDIDA_func_mf_cfg) as u32));
        let exterior = |f: u32| campo(f, h::mf_cfg__func_mf_config__e1hov_tag) & r::FUNC_MF_CFG_E1HOV_TAG_MASK;
        let con_mac = campo(c.pf, h::mf_cfg__func_mf_config__mac_upper) != 0xffff;
        let modo = c.compartida(h::shmem_region__dev_info__shared_feature_config__config);
        let partida = match modo & r::SHARED_FEAT_CFG_FORCE_SF_MODE_MASK {
            r::SHARED_FEAT_CFG_FORCE_SF_MODE_SWITCH_INDEPT if con_mac => Some("SI"),
            r::SHARED_FEAT_CFG_FORCE_SF_MODE_AFEX_MODE
                if !c.e1x() && con_mac && c.compartida2(h::shmem2_region__afex_driver_support).is_some() =>
            {
                Some("AFEX")
            }
            r::SHARED_FEAT_CFG_FORCE_SF_MODE_MF_ALLOWED if exterior(0) != r::FUNC_MF_CFG_E1HOV_TAG_DEFAULT => Some("SD"),
            r::SHARED_FEAT_CFG_FORCE_SF_MODE_BD_MODE => Some("BD"),
            r::SHARED_FEAT_CFG_FORCE_SF_MODE_UFP_MODE => Some("UFP"),
            r::SHARED_FEAT_CFG_FORCE_SF_MODE_EXTENDED_MODE
                if con_mac
                    && c.compartida(h::shmem_region__dev_info__shared_hw_config__config_3)
                        & r::SHARED_HW_CFG_EXTENDED_MF_MODE_MASK
                        == r::SHARED_HW_CFG_EXTENDED_MF_MODE_NPAR1_DOT_5 =>
            {
                Some("NPAR 1.5")
            }
            _ => None,
        };
        if let Some(modo) = partida {
            return Err(Fallo::no_soportado(&format!("el puerto partido en varias funciones (modo {})", modo)));
        }
        if c.cuatro_puertos {
            etiqueta = exterior(c.camino() + 2 * (c.puerto() ^ 1)) != r::FUNC_MF_CFG_E1HOV_TAG_DEFAULT;
        }
    }
    if c.vn() != 0 {
        return Err(Fallo::protocolo(format!("la función {} es una partición y el puerto no está partido", c.pfid)));
    }
    Ok(etiqueta)
}

/// Deja entrar (o no) tramas del cable a este controlador.
pub fn abrir_recepcion(c: &Chip, puerto: u32, abrir: bool) {
    let todos = if c.e1x() { 0x1f } else { 0x3f };
    let abrir = u32::from(abrir);
    c.escribir(r::NIG_REG_LLH0_BRB1_DRV_MASK + puerto * 4, todos * abrir);
    if !c.e1() {
        c.escribir(r::NIG_REG_LLH0_BRB1_DRV_MASK_MF + puerto * 4, 3 * abrir);
    }
    let gestion = if puerto != 0 { r::NIG_REG_LLH1_BRB1_NOT_MCP } else { r::NIG_REG_LLH0_BRB1_NOT_MCP };
    c.escribir(gestion, abrir);
}

/// El arranque por red deja esta marca en los timbres.
fn hubo_arranque_por_red(c: &Chip) -> bool {
    c.leer(r::MISC_REG_RESET_REG_1) & r::MISC_REGISTERS_RESET_REG_1_RST_DORQ != 0 && c.leer(r::DORQ_REG_NORM_CID_OFST) == 7
}

/// El programa ya cargado sirve para este controlador.
pub fn programa_sirve(c: &Chip) -> bool {
    let (hay, propio) = (inicio::version_cargada(c), inicio::VERSION_PROPIA);
    hay & 0xff00_ffff == propio & 0xff00_ffff && (hay >> 16) & 0xff >= r::BCM_5710_FW_REVISION_VERSION_V15
}

/// Cierra lo que hubiera dejado abierto un controlador anterior.
pub fn descargar_anterior(c: &mut Chip) -> Result<(), Fallo> {
    inicio::limpiar_errores_pglue(c);
    c.soltar_todo();
    if c.leer(r::MCP_REG_MCPR_ACCESS_LOCK) & r::MCPR_ACCESS_LOCK_LOCK != 0 {
        c.escribir(r::MCP_REG_MCPR_ACCESS_LOCK, 0);
    }
    c.escribir(r::MCP_REG_MCPR_NVM_SW_ARB, r::MCPR_NVM_SW_ARB_ARB_REQ_CLR1 << c.puerto());
    for _ in 0..10 {
        let quien = c.gestion(r::DRV_MSG_CODE_UNLOAD_REQ_WOL_DIS, 0)?;
        if quien == r::FW_MSG_CODE_DRV_UNLOAD_COMMON {
            descargar_comun(c);
            return terminar(c);
        }
        // Otra función de este camino ya la preparó un controlador nuestro.
        if hay_otras(c) && programa_sirve(c) {
            return terminar(c);
        }
        if !hubo_arranque_por_red(c) && programa_sirve(c) && reiniciar_funcion(c)? {
            return Ok(());
        }
        terminar(c)?;
        espera::pausa_ms(20);
    }
    Err(Fallo::plazo("que otro controlador suelte la tarjeta"))
}

fn terminar(c: &mut Chip) -> Result<(), Fallo> {
    c.gestion(r::DRV_MSG_CODE_UNLOAD_DONE, r::DRV_MSG_CODE_UNLOAD_SKIP_LINK_RESET).map(drop)
}

/// Pide el reinicio de esta función; el firmware de gestión ya da por hecha la
/// descarga. `false` si este chip no sabe.
fn reiniciar_funcion(c: &mut Chip) -> Result<bool, Fallo> {
    let version = c.compartida(h::shmem_region__dev_info__bc_rev) >> 8;
    if c.e1x() || version < r::REQ_BC_VER_4_INITIATE_FLR {
        return Ok(false);
    }
    // Aunque algo siga en curso, el reinicio lo corta.
    let _ = Capacidades::de(&c.aparato).esperar_quieto(1_000_000);
    c.gestion(r::DRV_MSG_CODE_INITIATE_FLR, 0)?;
    Ok(true)
}

/// Corta la entrada, vacía la memoria de paso y reinicia los bloques comunes.
fn descargar_comun(c: &Chip) {
    let mut reponer = [(0u32, 0u32); 4];
    if c.leer(r::MISC_REG_RESET_REG_1) & r::MISC_REGISTERS_RESET_REG_1_RST_BRB1 != 0 {
        cerrar_mac(c, &mut reponer);
        abrir_recepcion(c, 0, false);
        abrir_recepcion(c, 1, false);
        let por_red = hubo_arranque_por_red(c);
        if por_red {
            c.escribir(r::DORQ_REG_NORM_CID_OFST, 0);
            c.leer(r::NIG_REG_NIG_INT_STS_CLR_0);
        }
        if !c.e1x() {
            c.escribir(r::PGLUE_B_REG_INTERNAL_PFID_ENABLE_MASTER, 0);
        }
        // Hasta que deje de bajar durante 10 ms.
        let mut antes = c.leer(r::BRB1_REG_NUM_OF_FULL_BLOCKS);
        let mut quieta = 0;
        for _ in 0..100_000 {
            let ahora = c.leer(r::BRB1_REG_NUM_OF_FULL_BLOCKS);
            quieta = if ahora < antes { 0 } else { quieta + 1 };
            antes = ahora;
            if ahora == 0 || quieta >= 1000 {
                break;
            }
            if por_red {
                gastar_recepcion(c);
            }
            espera::pausa_us(10);
        }
    }
    inicio::reponer_comun(c);
    for (registro, valor) in reponer {
        if registro != 0 {
            c.escribir(registro, valor);
        }
    }
}

/// Le da un hueco más a la recepción del arranque por red, para que lo que
/// quedó en la memoria de paso salga.
fn gastar_recepcion(c: &Chip) {
    let en = r::BAR_TSTRORM_INTMEM + if c.pfid < 2 { 0x1508 + (c.puerto() << 4) } else { 0x1848 + ((c.pfid - 2) << 4) };
    let v = c.leer(en);
    let respuestas = (v & 0xffff).wrapping_add(1) & 0xffff;
    let huecos = (v >> 16).wrapping_add(1) & 0xffff;
    c.escribir(en, huecos << 16 | respuestas);
}

/// Para el MAC en marcha y anota con qué valores se lo devuelve a su estado.
fn cerrar_mac(c: &Chip, reponer: &mut [(u32, u32); 4]) {
    let p = c.puerto();
    let vivos = c.leer(r::MISC_REG_RESET_REG_2);
    if c.e3() {
        if vivos & r::MISC_REGISTERS_RESET_REG_2_XMAC != 0 {
            let base = if p != 0 { r::GRCBASE_XMAC1 } else { r::GRCBASE_XMAC0 };
            // Un flanco para que suelte las pausas que haya pedido.
            let pausas = c.leer(base + r::XMAC_REG_PFC_CTRL_HI);
            c.escribir(base + r::XMAC_REG_PFC_CTRL_HI, pausas & !2);
            c.escribir(base + r::XMAC_REG_PFC_CTRL_HI, pausas | 2);
            reponer[0] = (base + r::XMAC_REG_CTRL, c.leer(base + r::XMAC_REG_CTRL));
            c.escribir(base + r::XMAC_REG_CTRL, 0);
        }
        for (n, base) in [r::GRCBASE_UMAC0, r::GRCBASE_UMAC1].into_iter().enumerate() {
            if vivos & r::MISC_REGISTERS_RESET_REG_2_UMAC0 << n != 0 {
                let en = base + r::UMAC_REG_COMMAND_CONFIG;
                reponer[1 + n] = (en, c.leer(en));
                c.escribir(en, 0);
            }
        }
    } else {
        let bmac = r::MISC_REGISTERS_RESET_REG_2_RST_BMAC0 << p;
        if vivos & bmac != 0 && c.leer(r::NIG_REG_BMAC0_REGS_OUT_EN + p * 4) != 0 {
            let memoria = if p != 0 { r::NIG_REG_INGRESS_BMAC1_MEM } else { r::NIG_REG_INGRESS_BMAC0_MEM };
            let en = memoria
                + if c.generacion == Generacion::E2 {
                    r::BIGMAC2_REGISTER_BMAC_CONTROL
                } else {
                    r::BIGMAC_REGISTER_BMAC_CONTROL
                };
            let (bajo, alto) = (c.leer(en), c.leer(en + 4));
            reponer[0] = (en, bajo);
            reponer[1] = (en + 4, alto);
            c.escribir(en, bajo & !r::BMAC_CONTROL_RX_ENABLE);
            c.escribir(en + 4, alto);
        }
        let emac = r::NIG_REG_NIG_EMAC0_EN + p * 4;
        reponer[2] = (emac, c.leer(emac));
        c.escribir(emac, 0);
    }
    espera::pausa_ms(20);
}

/// Anuncia el controlador y pregunta qué hay que preparar.
pub fn pedir_carga(c: &mut Chip) -> Result<Alcance, Fallo> {
    c.releer_secuencia();
    let codigo = c.gestion(r::DRV_MSG_CODE_LOAD_REQ, r::DRV_MSG_CODE_LOAD_REQ_WITH_LFA)?;
    let alcance = match codigo {
        r::FW_MSG_CODE_DRV_LOAD_COMMON_CHIP => Alcance::Chip,
        r::FW_MSG_CODE_DRV_LOAD_COMMON => Alcance::Comun,
        r::FW_MSG_CODE_DRV_LOAD_PORT => Alcance::Puerto,
        r::FW_MSG_CODE_DRV_LOAD_FUNCTION => Alcance::Funcion,
        r::FW_MSG_CODE_DRV_LOAD_REFUSED => {
            return Err(Fallo::protocolo("el firmware de gestión no deja cargar: hay un diagnóstico en marcha"));
        }
        otro => return Err(Fallo::protocolo(format!("respuesta desconocida del firmware de gestión: {:#010x}", otro))),
    };
    if alcance < Alcance::Comun && !programa_sirve(c) {
        let hay = inicio::version_cargada(c);
        // La carga queda cerrada para no dejarle el turno tomado.
        c.gestion(r::DRV_MSG_CODE_LOAD_DONE, 0)?;
        descargado(c, false)?;
        return Err(Fallo::protocolo(format!(
            "otra función ya usa el chip con el programa {}.{}.{}, que no es el de este controlador",
            hay & 0xff,
            (hay >> 8) & 0xff,
            (hay >> 16) & 0xff
        )));
    }
    Ok(alcance)
}

pub fn cargado(c: &mut Chip) -> Result<(), Fallo> {
    c.gestion(r::DRV_MSG_CODE_LOAD_DONE, 0).map(drop)
}

/// Avisa que se va y pregunta qué hay que recoger.
pub fn pedir_descarga(c: &mut Chip, despertar: u32) -> Result<Alcance, Fallo> {
    Ok(match c.gestion(despertar, 0)? {
        r::FW_MSG_CODE_DRV_UNLOAD_COMMON => Alcance::Comun,
        r::FW_MSG_CODE_DRV_UNLOAD_PORT => Alcance::Puerto,
        _ => Alcance::Funcion,
    })
}

/// Descarga entera de una sola vez, sin nada que recoger.
pub fn descargado(c: &mut Chip, conservar_enlace: bool) -> Result<(), Fallo> {
    pedir_descarga(c, r::DRV_MSG_CODE_UNLOAD_REQ_WOL_MCP)?;
    descarga_hecha(c, conservar_enlace)
}

pub fn descarga_hecha(c: &mut Chip, conservar_enlace: bool) -> Result<(), Fallo> {
    let parametro = if conservar_enlace { r::DRV_MSG_CODE_UNLOAD_SKIP_LINK_RESET } else { 0 };
    c.gestion(r::DRV_MSG_CODE_UNLOAD_DONE, parametro).map(drop)
}

/// Le dice al firmware de gestión qué carga este controlador y con qué medida.
pub fn anunciar_rasgos(c: &Chip, mtu: Option<u16>) {
    let por_vn = if c.e1x() || c.cuatro_puertos { 2 } else { 1 };
    let n = (c.puerto() + c.vn() * por_vn) as usize;
    let Some(en) = c.compartida2(h::shmem2_region__drv_capabilities_flag + 4 * n) else { return };
    let antes = c.leer(en);
    c.escribir(
        en,
        match mtu {
            Some(mtu) => {
                antes & !r::DRV_FLAGS_MTU_MASK
                    | u32::from(mtu) << r::DRV_FLAGS_MTU_SHIFT
                    | r::DRV_FLAGS_CAPABILITIES_LOADED_SUPPORTED
                    | r::DRV_FLAGS_CAPABILITIES_LOADED_L2
            }
            None => antes & !r::DRV_FLAGS_CAPABILITIES_LOADED_L2,
        },
    );
}
