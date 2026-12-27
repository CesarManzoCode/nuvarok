//! Las atenciones: el enlace, los módulos, los avisos del firmware de gestión
//! y los fallos del chip, que llegan por el bloque de estado de los sucesos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, espera};

use crate::chip::Chip;
use crate::enlace::Enlace;
use crate::hsi as h;
use crate::microcodigo::Microcodigo;
use crate::regs as r;

const GRUPOS: usize = r::MAX_DYNAMIC_ATTN_GRPS as usize;
/// La del cable, entre las que llegan fijas.
const DEL_NIG: u32 = 1 << 8;
/// Las que pasan por la máscara del AEU.
const DEL_AEU: u32 = 0x3ff;

/// Una avería que obliga a reiniciar el chip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Averia {
    /// También el firmware de gestión y el otro camino.
    pub entera: bool,
}

/// Lo que dejó una vuelta de atenciones.
#[derive(Default)]
pub struct Vistas {
    pub notas: Vec<String>,
    pub averia: Option<Averia>,
    /// La tarjeta se quedó sin ventilador y hay que dejarla apagada.
    pub ventilador: bool,
}

#[derive(Default)]
pub struct Atenciones {
    puestas: u32,
    /// Qué señales forman cada grupo.
    grupos: [[u32; 5]; GRUPOS],
}

/// El bit de una atención general en su palabra.
const fn general(numero: u32) -> u32 {
    1 << ((94 + numero) % 32)
}

const ENTRAMPADOS: u32 = general(r::TSTORM_FATAL_ASSERT_ATTENTION_BIT)
    | general(r::USTORM_FATAL_ASSERT_ATTENTION_BIT)
    | general(r::CSTORM_FATAL_ASSERT_ATTENTION_BIT)
    | general(r::XSTORM_FATAL_ASSERT_ATTENTION_BIT);

/// Los bloques de cada palabra que avisan de un error de paridad.
const PARIDAD: [&[(u32, &str)]; 5] = [
    &[
        (r::AEU_INPUTS_ATTN_BITS_BRB_PARITY_ERROR, "BRB"),
        (r::AEU_INPUTS_ATTN_BITS_PARSER_PARITY_ERROR, "PARSER"),
        (r::AEU_INPUTS_ATTN_BITS_TSDM_PARITY_ERROR, "TSDM"),
        (r::AEU_INPUTS_ATTN_BITS_SEARCHER_PARITY_ERROR, "SEARCHER"),
        (r::AEU_INPUTS_ATTN_BITS_TCM_PARITY_ERROR, "TCM"),
        (r::AEU_INPUTS_ATTN_BITS_TSEMI_PARITY_ERROR, "TSEMI"),
        (r::AEU_INPUTS_ATTN_BITS_PBCLIENT_PARITY_ERROR, "XPB"),
    ],
    &[
        (r::AEU_INPUTS_ATTN_BITS_PBF_PARITY_ERROR, "PBF"),
        (r::AEU_INPUTS_ATTN_BITS_QM_PARITY_ERROR, "QM"),
        (r::AEU_INPUTS_ATTN_BITS_TIMERS_PARITY_ERROR, "TM"),
        (r::AEU_INPUTS_ATTN_BITS_XSDM_PARITY_ERROR, "XSDM"),
        (r::AEU_INPUTS_ATTN_BITS_XCM_PARITY_ERROR, "XCM"),
        (r::AEU_INPUTS_ATTN_BITS_XSEMI_PARITY_ERROR, "XSEMI"),
        (r::AEU_INPUTS_ATTN_BITS_DOORBELLQ_PARITY_ERROR, "DORQ"),
        (r::AEU_INPUTS_ATTN_BITS_NIG_PARITY_ERROR, "NIG"),
        (r::AEU_INPUTS_ATTN_BITS_VAUX_PCI_CORE_PARITY_ERROR, "núcleo PCI"),
        (r::AEU_INPUTS_ATTN_BITS_DEBUG_PARITY_ERROR, "DBG"),
        (r::AEU_INPUTS_ATTN_BITS_USDM_PARITY_ERROR, "USDM"),
        (r::AEU_INPUTS_ATTN_BITS_UCM_PARITY_ERROR, "UCM"),
        (r::AEU_INPUTS_ATTN_BITS_USEMI_PARITY_ERROR, "USEMI"),
        (r::AEU_INPUTS_ATTN_BITS_UPB_PARITY_ERROR, "UPB"),
        (r::AEU_INPUTS_ATTN_BITS_CSDM_PARITY_ERROR, "CSDM"),
        (r::AEU_INPUTS_ATTN_BITS_CCM_PARITY_ERROR, "CCM"),
    ],
    &[
        (r::AEU_INPUTS_ATTN_BITS_CSEMI_PARITY_ERROR, "CSEMI"),
        (r::AEU_INPUTS_ATTN_BITS_PXP_PARITY_ERROR, "PXP"),
        (r::AEU_INPUTS_ATTN_BITS_PXPPCICLOCKCLIENT_PARITY_ERROR, "PXP2"),
        (r::AEU_INPUTS_ATTN_BITS_CFC_PARITY_ERROR, "CFC"),
        (r::AEU_INPUTS_ATTN_BITS_CDU_PARITY_ERROR, "CDU"),
        (r::AEU_INPUTS_ATTN_BITS_DMAE_PARITY_ERROR, "DMAE"),
        (r::AEU_INPUTS_ATTN_BITS_IGU_PARITY_ERROR, "IGU"),
        (r::AEU_INPUTS_ATTN_BITS_MISC_PARITY_ERROR, "MISC"),
    ],
    &[
        (r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_ROM_PARITY, "ROM de gestión"),
        (r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_UMP_RX_PARITY, "UMP RX de gestión"),
        (r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_UMP_TX_PARITY, "UMP TX de gestión"),
    ],
    &[(r::AEU_INPUTS_ATTN_BITS_PGLUE_PARITY_ERROR, "PGLUE"), (r::AEU_INPUTS_ATTN_BITS_ATC_PARITY_ERROR, "ATC")],
];

/// Las señales de ahora, tal como llegan al AEU.
fn senales(c: &Chip) -> [u32; 5] {
    let p = c.puerto() * 4;
    [
        c.leer(r::MISC_REG_AEU_AFTER_INVERT_1_FUNC_0 + p),
        c.leer(r::MISC_REG_AEU_AFTER_INVERT_2_FUNC_0 + p),
        c.leer(r::MISC_REG_AEU_AFTER_INVERT_3_FUNC_0 + p),
        c.leer(r::MISC_REG_AEU_AFTER_INVERT_4_FUNC_0 + p),
        if c.e1x() { 0 } else { c.leer(r::MISC_REG_AEU_AFTER_INVERT_5_FUNC_0 + p) },
    ]
}

/// Mira si algún bloque tiene un error de paridad que haya que curar.
pub fn paridad(c: &Chip, notas: &mut Vec<String>) -> Option<Averia> {
    let mut s = senales(c);
    let de_gestion = r::HW_PRTY_ASSERT_SET_3;
    let permisos = if c.puerto() != 0 { r::MISC_REG_AEU_ENABLE4_FUNC_1_OUT_0 } else { r::MISC_REG_AEU_ENABLE4_FUNC_0_OUT_0 };
    s[3] &= c.leer(permisos) & de_gestion | !de_gestion;
    if s[3] & r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_SCPAD_PARITY != 0 {
        // La memoria de trabajo de gestión se corrige sola: solo se borra.
        c.escribir(r::MISC_REG_AEU_CLR_LATCH_SIGNAL, 1 << 10);
    }
    let mut malos = Vec::new();
    let mut entera = false;
    for (palabra, (bloques, v)) in PARIDAD.iter().zip(s).enumerate() {
        for (bit, nombre) in bloques.iter().filter(|(bit, _)| v & bit != 0) {
            entera |= palabra == 3 || palabra == 1 && *bit == r::AEU_INPUTS_ATTN_BITS_VAUX_PCI_CORE_PARITY_ERROR;
            malos.push(*nombre);
        }
    }
    if malos.is_empty() {
        return None;
    }
    notas.push(format!("error de paridad en {}", malos.join(", ")));
    Some(Averia { entera })
}

/// Hace algo con el bus MDIO tomado.
pub fn con_mdio<T>(c: &mut Chip, f: impl FnOnce(&mut Chip) -> Result<T, Fallo>) -> Result<T, Fallo> {
    c.tomar(r::HW_LOCK_RESOURCE_MDIO)?;
    let listo = f(c);
    c.soltar(r::HW_LOCK_RESOURCE_MDIO);
    listo
}

/// El fallo de un ventilador que ya estaba cuando se cargó.
pub fn sin_ventilador(c: &Chip) -> bool {
    c.leer(r::MISC_REG_AEU_AFTER_INVERT_1_FUNC_0 + c.puerto() * 4) & r::AEU_INPUTS_ATTN_BITS_SPIO5 != 0
}

fn mascara_aeu(c: &Chip, cambio: impl Fn(u32) -> u32) -> Result<(), Fallo> {
    let en = r::MISC_REG_AEU_MASK_ATTN_FUNC_0 + c.puerto() * 4;
    let cerrojo = r::HW_LOCK_RESOURCE_PORT0_ATT_MASK + c.puerto();
    c.tomar(cerrojo)?;
    c.escribir(en, cambio(c.leer(en)));
    c.soltar(cerrojo);
    Ok(())
}

impl Vistas {
    fn ver(&mut self, listo: Result<(), Fallo>, que: &str) {
        if let Err(f) = listo {
            self.notas.push(format!("al {}: {}", que, f));
        }
    }
}

impl Atenciones {
    /// Empieza de cero y lee cómo quedaron repartidas las señales.
    pub fn preparar(&mut self, c: &Chip) {
        self.puestas = 0;
        let (cuatro, quinta) = if c.puerto() != 0 {
            (r::MISC_REG_AEU_ENABLE1_FUNC_1_OUT_0, r::MISC_REG_AEU_ENABLE5_FUNC_1_OUT_0)
        } else {
            (r::MISC_REG_AEU_ENABLE1_FUNC_0_OUT_0, r::MISC_REG_AEU_ENABLE5_FUNC_0_OUT_0)
        };
        for (g, grupo) in self.grupos.iter_mut().enumerate() {
            let g = g as u32;
            for (i, v) in grupo.iter_mut().enumerate().take(4) {
                *v = c.leer(cuatro + 0x10 * g + 4 * i as u32);
            }
            grupo[4] = if c.e1x() { 0 } else { c.leer(quinta + 4 * g) };
        }
    }

    /// Atiende las que cambiaron. `bits` y `acusadas` son las del bloque de
    /// estado.
    pub fn atender(
        &mut self,
        c: &mut Chip,
        mc: &Microcodigo,
        enlace: &mut Enlace,
        duena: &mut bool,
        bits: u32,
        acusadas: u32,
    ) -> Vistas {
        let mut v = Vistas::default();
        let nuevas = bits & !acusadas & !self.puestas;
        let quitadas = !bits & acusadas & self.puestas;
        if nuevas != 0 {
            self.poner(c, enlace, nuevas, &mut v);
        }
        if quitadas != 0 {
            self.quitar(c, mc, enlace, duena, quitadas, &mut v);
        }
        v
    }

    fn poner(&mut self, c: &mut Chip, enlace: &mut Enlace, nuevas: u32, v: &mut Vistas) {
        let p = c.puerto();
        v.ver(mascara_aeu(c, |m| m & !(nuevas & DEL_AEU)), "callar una atención");
        self.puestas |= nuevas;
        let del_nig = r::NIG_REG_MASK_INTERRUPT_PORT0 + p * 4;
        let mut mascara = None;
        let con_cable = nuevas & DEL_NIG != 0;
        if con_cable {
            let tomado = c.tomar(r::HW_LOCK_RESOURCE_MDIO);
            if tomado.is_ok() {
                let antes = c.leer(del_nig);
                mascara = Some(antes);
                if antes != 0 {
                    c.escribir(del_nig, 0);
                    let listo = enlace.actualizar(c);
                    v.ver(listo, "atender un cambio del enlace");
                }
            }
            v.ver(tomado, "tomar el bus MDIO por un cambio del enlace");
        }
        // Las generales se borran donde se pusieron.
        let primera = if p != 0 { r::MISC_REG_AEU_GENERAL_ATTN_4 } else { r::MISC_REG_AEU_GENERAL_ATTN_1 };
        for i in 0..3 {
            if nuevas & 1 << (13 + i) != 0 {
                c.escribir(primera + 4 * i, 0);
            }
        }
        if c.e1x() {
            c.escribir(r::HC_REG_COMMAND_REG + p * 32 + r::COMMAND_REG_ATTN_BITS_SET, nuevas);
        } else {
            c.escribir(r::BAR_IGU_INTMEM + r::IGU_CMD_ATTN_BIT_SET_UPPER * 8, nuevas);
            if con_cable {
                espera::hasta(1000, || c.leer(r::IGU_REG_ATTENTION_ACK_BITS) & DEL_NIG != 0);
            }
        }
        if let Some(antes) = mascara {
            c.escribir(del_nig, antes);
            c.soltar(r::HW_LOCK_RESOURCE_MDIO);
        }
    }

    fn quitar(
        &mut self,
        c: &mut Chip,
        mc: &Microcodigo,
        enlace: &mut Enlace,
        duena: &mut bool,
        quitadas: u32,
        v: &mut Vistas,
    ) {
        // El firmware de gestión también mira estas señales: se piden por turno.
        let turno = espera::hasta(5_000_000, || {
            c.escribir(r::MCP_REG_MCPR_ACCESS_LOCK, r::MCPR_ACCESS_LOCK_LOCK);
            c.leer(r::MCP_REG_MCPR_ACCESS_LOCK) & r::MCPR_ACCESS_LOCK_LOCK != 0
        });
        if !turno {
            v.notas.push(String::from("el firmware de gestión no cedió el turno de las atenciones"));
        }
        v.averia = paridad(c, &mut v.notas);
        if v.averia.is_some() {
            c.escribir(r::MCP_REG_MCPR_ACCESS_LOCK, 0);
            return;
        }
        let s = senales(c);
        for g in (0..GRUPOS).filter(|g| quitadas & 1 << g != 0) {
            let suyas = |i: usize| s[i] & self.grupos[g][i];
            bus_moderno(c, suyas(4), v);
            self.de_gestion(c, mc, enlace, duena, suyas(3), v);
            bloques(c, suyas(1), suyas(2), v);
            de_la_placa(c, enlace, *duena, suyas(0), v);
        }
        c.escribir(r::MCP_REG_MCPR_ACCESS_LOCK, 0);

        if c.e1x() {
            c.escribir(r::HC_REG_COMMAND_REG + c.puerto() * 32 + r::COMMAND_REG_ATTN_BITS_CLR, !quitadas);
        } else {
            c.escribir(r::BAR_IGU_INTMEM + r::IGU_CMD_ATTN_BIT_CLR_UPPER * 8, !quitadas);
        }
        v.ver(mascara_aeu(c, |m| m | quitadas & DEL_AEU), "volver a permitir una atención");
        self.puestas &= !quitadas;
    }

    /// Las que levantan por programa el firmware de gestión, otra función o los
    /// procesadores del chip.
    fn de_gestion(
        &self,
        c: &mut Chip,
        mc: &Microcodigo,
        enlace: &mut Enlace,
        duena: &mut bool,
        s: u32,
        v: &mut Vistas,
    ) {
        if s & r::EVEREST_GEN_ATTN_IN_USE_MASK != 0 {
            if s & general(r::LINK_SYNC_ATTENTION_BIT_FUNC_0 + c.pfid) != 0 {
                c.escribir(r::MISC_REG_AEU_GENERAL_ATTN_12 + c.pfid * 4, 0);
                aviso_de_gestion(c, enlace, duena, v);
            } else if s & ENTRAMPADOS != 0 {
                contar_entrampados(c, mc, &mut v.notas);
                for i in 0..4 {
                    c.escribir(r::MISC_REG_AEU_GENERAL_ATTN_7 + 4 * i, 0);
                }
                v.averia = Some(Averia { entera: false });
            } else if s & general(r::MCP_FATAL_ASSERT_ATTENTION_BIT) != 0 {
                c.escribir(r::MISC_REG_AEU_GENERAL_ATTN_11, 0);
                v.notas.push(String::from("el firmware de gestión se detuvo por un error propio"));
            } else {
                v.notas.push(format!("atención general desconocida: {:#010x}", s));
            }
        }
        if s & r::EVEREST_LATCHED_ATTN_IN_USE_MASK != 0 {
            if s & general(r::LATCHED_ATTN_TIMEOUT_GRC) != 0 {
                let donde = if c.e1() { 0 } else { c.leer(r::MISC_REG_GRC_TIMEOUT_ATTN) };
                v.notas.push(format!("un registro del chip no contestó a tiempo: {:#010x}", donde));
            }
            let reservados = [
                r::LATCHED_ATTN_RBCR,
                r::LATCHED_ATTN_RBCT,
                r::LATCHED_ATTN_RBCN,
                r::LATCHED_ATTN_RBCU,
                r::LATCHED_ATTN_RBCP,
                r::LATCHED_ATTN_RSVD_GRC,
            ];
            if reservados.into_iter().any(|b| s & general(b) != 0) {
                let donde = if c.e1() { 0 } else { c.leer(r::MISC_REG_GRC_RSV_ATTN) };
                v.notas.push(format!("acceso a un registro reservado del chip: {:#010x}", donde));
            }
            c.escribir(r::MISC_REG_AEU_CLR_LATCH_SIGNAL, 0x7ff);
        }
    }
}

/// El firmware de gestión dejó un mensaje para esta función.
fn aviso_de_gestion(c: &mut Chip, enlace: &mut Enlace, duena: &mut bool, v: &mut Vistas) {
    let que = c.leer(c.buzon() + h::drv_func_mb__drv_status as u32);
    // Lo que solo existe con el puerto partido, o no se lleva, se rechaza.
    let mut respuestas = Vec::new();
    if que & r::DRV_STATUS_DCC_EVENT_MASK != 0 {
        respuestas.push(r::DRV_MSG_CODE_DCC_FAILURE);
    }
    if que & r::DRV_STATUS_OEM_EVENT_MASK != 0 {
        respuestas.push(r::DRV_MSG_CODE_OEM_FAILURE);
    }
    if que & r::DRV_STATUS_OEM_UPDATE_SVID != 0 {
        respuestas.push(r::DRV_MSG_CODE_OEM_UPDATE_SVID_FAILURE);
    }
    if que & r::DRV_STATUS_DRV_INFO_REQ != 0 {
        respuestas.push(r::DRV_MSG_CODE_DRV_INFO_NACK);
    }
    if que & r::DRV_STATUS_EEE_NEGOTIATION_RESULTS != 0 {
        respuestas.push(r::DRV_MSG_CODE_EEE_RESULTS_ACK);
    }
    for respuesta in respuestas {
        let listo = c.gestion(respuesta, 0).map(drop);
        v.ver(listo, "contestar al firmware de gestión");
    }
    if !*duena && que & r::DRV_STATUS_PMF != 0 {
        *duena = true;
        let bordes = 0xff0f | 1 << (c.vn() + 4);
        if c.e1x() {
            c.escribir(r::HC_REG_TRAILING_EDGE_0 + c.puerto() * 8, bordes);
            c.escribir(r::HC_REG_LEADING_EDGE_0 + c.puerto() * 8, bordes);
        } else {
            c.escribir(r::IGU_REG_TRAILING_EDGE_LATCH, bordes);
            c.escribir(r::IGU_REG_LEADING_EDGE_LATCH, bordes);
        }
        v.notas.push(String::from("esta función lleva ahora el puerto"));
    }
    enlace.releer(c);
}

/// Cuenta por qué se detuvo cada procesador del chip.
fn contar_entrampados(c: &Chip, mc: &Microcodigo, notas: &mut Vec<String>) {
    // Dónde está su lista y cuál fue la última entrada.
    for (nombre, memoria, lista, ultima) in [
        ("X", r::BAR_XSTRORM_INTMEM, 50, 51),
        ("T", r::BAR_TSTRORM_INTMEM, 101, 102),
        ("C", r::BAR_CSTRORM_INTMEM, 151, 152),
        ("U", r::BAR_USTRORM_INTMEM, 180, 181),
    ] {
        let ultima = c.leer8(memoria + mc.iro(ultima).base);
        for i in 0..r::STROM_ASSERT_ARRAY_SIZE {
            let en = memoria + mc.iro(lista).en(i);
            let [a, b, d, e] = [0, 4, 8, 12].map(|k| c.leer(en + k));
            if a == r::COMMON_ASM_INVALID_ASSERT_OPCODE {
                break;
            }
            notas.push(format!(
                "el procesador {} se detuvo (entrada {} de {}): {:#010x} {:#010x} {:#010x} {:#010x}",
                nombre, i, ultima, e, d, b, a
            ));
        }
    }
}

/// Errores que cuentan los bloques del bus desde el 57712.
fn bus_moderno(c: &Chip, s: u32, v: &mut Vistas) {
    if s & r::AEU_INPUTS_ATTN_BITS_PGLUE_HW_INTERRUPT != 0 {
        let que = c.leer(r::PGLUE_B_REG_PGLUE_B_INT_STS_CLR);
        v.notas.push(format!("error en el puente del bus PCI: {:#010x}", que));
    }
    if s & r::AEU_INPUTS_ATTN_BITS_ATC_HW_INTERRUPT != 0 {
        let que = c.leer(r::ATC_REG_ATC_INT_STS_CLR);
        v.notas.push(format!("error en la caché de direcciones: {:#010x}", que));
    }
}

fn bloques(c: &Chip, segunda: u32, tercera: u32, v: &mut Vistas) {
    if segunda & r::AEU_INPUTS_ATTN_BITS_DOORBELLQ_HW_INTERRUPT != 0 {
        v.notas.push(format!("error en los timbres: {:#010x}", c.leer(r::DORQ_REG_DORQ_INT_STS_CLR)));
    }
    if tercera & r::AEU_INPUTS_ATTN_BITS_CFC_HW_INTERRUPT != 0 {
        v.notas.push(format!("error en la caché de conexiones: {:#010x}", c.leer(r::CFC_REG_CFC_INT_STS_CLR)));
    }
    if tercera & r::AEU_INPUTS_ATTN_BITS_PXP_HW_INTERRUPT != 0 {
        let una = c.leer(r::PXP_REG_PXP_INT_STS_CLR_0);
        let otra = if c.e1x() { 0 } else { c.leer(r::PXP_REG_PXP_INT_STS_CLR_1) };
        v.notas.push(format!("error en el acceso al bus: {:#010x} {:#010x}", una, otra));
    }
    let graves = (segunda & r::HW_INTERRUPT_ASSERT_SET_1, tercera & r::HW_INTERRUPT_ASSERT_SET_2);
    if graves != (0, 0) {
        v.notas.push(format!("un bloque del chip pide socorro: {:#010x} {:#010x}", graves.0, graves.1));
        v.averia = Some(Averia { entera: false });
    }
}

/// Señales de la placa: ventilador y módulos; y las de los primeros bloques.
fn de_la_placa(c: &mut Chip, enlace: &mut Enlace, duena: bool, s: u32, v: &mut Vistas) {
    if s & r::AEU_INPUTS_ATTN_BITS_SPIO5 != 0 {
        let en = if c.puerto() != 0 { r::MISC_REG_AEU_ENABLE1_FUNC_1_OUT_0 } else { r::MISC_REG_AEU_ENABLE1_FUNC_0_OUT_0 };
        c.quitar(en, r::AEU_INPUTS_ATTN_BITS_SPIO5);
        parar_por_ventilador(c, enlace, v);
    }
    if s & enlace.aviso_modulo != 0 && duena {
        let listo = con_mdio(c, |c| enlace.cambio_de_modulo(c));
        v.ver(listo, "atender el cambio de un módulo");
    }
    let graves = s & r::HW_INTERRUPT_ASSERT_SET_0;
    if graves != 0 {
        v.notas.push(format!("un bloque del chip pide socorro: {:#010x}", graves));
        v.averia = Some(Averia { entera: false });
    }
}

/// Corta el PHY y deja dicho en la memoria compartida que falló.
pub fn parar_por_ventilador(c: &Chip, enlace: &mut Enlace, v: &mut Vistas) {
    let listo = enlace.cortar(c);
    v.ver(listo, "cortar el PHY");
    let en = h::shmem_region__dev_info__port_hw_config__external_phy_config + c.puerto() as usize * h::MEDIDA_port_hw_cfg;
    let antes = c.compartida(en) & !r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_MASK;
    c.escribir_compartida(en, antes | r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_FAILURE);
    v.notas.push(String::from("falló el ventilador de la tarjeta: se apaga para que no se queme"));
    v.ventilador = true;
}
