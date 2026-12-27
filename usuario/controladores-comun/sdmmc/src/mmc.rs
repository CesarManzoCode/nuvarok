//! eMMC 4.x y 5.x: identificación, EXT_CSD, HS200/HS400 (con y sin estrobo
//! mejorado), particiones, caché, descarte, saneado, BKOPS y apagado.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use controlador::{Causa, Fallo};

use crate::anfitrion::{Ancho, Anfitrion, Capacidades, Formato, Modo, Senal};
use crate::protocolo::{self as p, fallo, r1};
use crate::registros::{Cid, CsdMmc, entero, ext, tipo_mmc};
use crate::tarjeta::{Familia, Tarjeta};

const OCR_SECTORES: u32 = 1 << 30;
const OCR_LISTA: u32 = 1 << 31;

/// Argumentos de CMD38.
pub const BORRAR: u32 = 0;
pub const RECORTAR: u32 = 1;
pub const DESCARTAR: u32 = 3;

/// Valores de POWER_OFF_NOTIFICATION.
pub const APAGADO_ENCENDIDO: u8 = 1;
pub const APAGADO_CORTO: u8 = 2;

/// Sectores de RPMB y arranque: unidades de 128 KiB.
const SECTORES_POR_128K: u64 = 256;

/// Partes de una eMMC; el número es el valor de PARTITION_ACCESS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Particion {
    Usuario,
    Arranque1,
    Arranque2,
    Rpmb,
    /// Propósito general 1 a 4.
    General(u8),
}

impl Particion {
    pub fn acceso(self) -> u8 {
        match self {
            Particion::Usuario => 0,
            Particion::Arranque1 => 1,
            Particion::Arranque2 => 2,
            Particion::Rpmb => 3,
            Particion::General(n) => 3 + n.clamp(1, 4),
        }
    }

    pub fn nombre(self) -> String {
        match self {
            Particion::Usuario => String::from("zona de usuario"),
            Particion::Arranque1 => String::from("arranque 1"),
            Particion::Arranque2 => String::from("arranque 2"),
            Particion::Rpmb => String::from("RPMB"),
            Particion::General(n) => format!("propósito general {}", n),
        }
    }
}

/// CMD0 y CMD1: `Some(ventanas)` si hay una eMMC que contesta.
pub fn sondear(a: &mut dyn Anfitrion) -> Option<u32> {
    p::orden(a, p::IR_A_REPOSO, 0, Formato::Nada).ok()?;
    espera::pausa_ms(1);
    p::orden(a, p::MMC_OCR, 0, Formato::R3).ok().map(|r| r[0])
}

/// El plazo de CMD6 que declara la tarjeta, con margen para las que declaran
/// poco.
fn plazo_conmutar(t: &Tarjeta) -> u32 {
    t.ext_csd.as_ref().map_or(1000, |e| u32::from(e[ext::GENERIC_CMD6_TIME]).saturating_mul(10).max(1000))
}

/// CMD6: escribe el byte `indice` de EXT_CSD y comprueba que la tarjeta lo tomó.
pub fn conmutar(a: &mut dyn Anfitrion, t: &mut Tarjeta, indice: usize, valor: u8, plazo_ms: u32) -> Result<(), Fallo> {
    let argumento = (3u32 << 24) | ((indice as u32 & 0xFF) << 16) | (u32::from(valor) << 8) | 1;
    enviar_conmutar(a, argumento, plazo_ms)?;
    let limite_us = u64::from(plazo_ms).saturating_mul(1000);
    let mut estado = 0;
    let mut error = None;
    let listo = espera::hasta(limite_us, || match p::estado(a, t.rca) {
        Ok(r) => {
            estado = r;
            // 7: programando.
            r1::estado(r) != 7
        }
        Err(e) => {
            error = Some(e);
            true
        }
    });
    if let Some(e) = error {
        return Err(fallo(e).en(&format!("SWITCH del byte {}", indice)));
    }
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("SWITCH del byte {}: la tarjeta siguió programando {} ms", indice, plazo_ms)));
    }
    if estado & r1::ERROR_CONMUTAR != 0 {
        return Err(Fallo::nuevo(Causa::Rechazado, format!("la eMMC rechazó SWITCH del byte {} a {:#04x} (estado {:#010x})", indice, valor, estado)));
    }
    if let Some(e) = t.ext_csd.as_mut()
        && let Some(byte) = e.get_mut(indice)
    {
        *byte = valor;
    }
    Ok(())
}

fn enviar_conmutar(a: &mut dyn Anfitrion, argumento: u32, plazo_ms: u32) -> Result<(), Fallo> {
    let mut c = p::comando(p::CONMUTAR, argumento, Formato::R1b);
    c.plazo_ms = plazo_ms;
    a.ejecutar(&c, crate::anfitrion::Carga::Nada).map_err(fallo)?;
    p::esperar_dat0(a, plazo_ms).map_err(fallo)
}

/// CMD8: el EXT_CSD entero.
pub fn leer_ext_csd(a: &mut dyn Anfitrion) -> Result<Box<[u8; 512]>, Fallo> {
    let mut e = Box::new([0u8; 512]);
    p::leer_bloque(a, p::CONDICION, 0, &mut e[..]).map_err(fallo)?;
    Ok(e)
}

/// De la eMMC en reposo a lista para leer, con la velocidad que `cap` permita.
pub fn iniciar(a: &mut dyn Anfitrion, cap: &Capacidades) -> Result<Tarjeta, Fallo> {
    let ventanas = sondear(a).ok_or_else(|| Fallo::protocolo("CMD1 sin respuesta: no es una eMMC"))?;
    let comunes = ventanas & cap.ocr;
    if comunes == 0 {
        return Err(Fallo::no_soportado(&format!("un voltaje común: la eMMC pide {:#010x} y la ranura da {:#010x}", ventanas, cap.ocr)));
    }
    let pedido = comunes | OCR_SECTORES;
    let mut respuesta = 0;
    let lista = espera::hasta(1_000_000, || match p::orden(a, p::MMC_OCR, pedido, Formato::R3) {
        Ok(r) => {
            respuesta = r[0];
            respuesta & OCR_LISTA != 0
        }
        Err(_) => false,
    });
    if !lista {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("CMD1: la eMMC no salió de ocupada en 1 s (OCR {:#010x})", respuesta)));
    }

    let mut t = Tarjeta::nueva(Familia::Mmc);
    t.por_sector = respuesta & OCR_SECTORES != 0;
    t.cid_crudo = p::orden(a, p::TODOS_CID, 0, Formato::R2).map_err(fallo)?;
    t.rca = 1;
    p::orden_r1(a, p::DIRECCION, u32::from(t.rca) << 16).map_err(fallo)?;
    t.csd_crudo = p::orden(a, p::LEER_CSD, u32::from(t.rca) << 16, Formato::R2).map_err(fallo)?;
    let csd = CsdMmc::de(&t.csd_crudo);
    t.solo_lectura = csd.solo_lectura;
    t.sectores = csd.sectores;
    t.borrado = csd.borrado.max(1);
    p::orden_r1b(a, p::ELEGIR, u32::from(t.rca) << 16, 1000).map_err(fallo)?;
    t.reloj = a.reloj(25_000_000.min(cap.reloj_max))?;
    t.cmd23 = csd.version >= 3;

    let estado = p::estado(a, t.rca).map_err(fallo)?;
    if estado & r1::BLOQUEADA != 0 {
        t.bloqueada = true;
        t.notas.push("la eMMC tiene clave: no se puede leer ni escribir sin ella".into());
        t.cid = Cid::mmc(&t.cid_crudo, 0);
        return Ok(t);
    }

    if csd.version < 4 {
        t.cid = Cid::mmc(&t.cid_crudo, 0);
        t.notas.push(format!("MMC anterior a la 4.0 (SPEC_VERS {}): sin EXT_CSD, a velocidad y una línea", csd.version));
        return Ok(t);
    }

    let e = leer_ext_csd(a)?;
    let revision = e[ext::REV];
    t.cid = Cid::mmc(&t.cid_crudo, revision);
    if t.por_sector {
        t.sectores = entero(&e, ext::SEC_CNT, 4);
    }
    t.ext_csd = Some(e);

    if revision >= 3 {
        // Grupos de borrado grandes y con plazos declarados.
        let plazo = plazo_conmutar(&t);
        match conmutar(a, &mut t, ext::ERASE_GROUP_DEF, 1, plazo) {
            Ok(()) => {
                let grupo = t.ext_csd.as_ref().map_or(0, |e| u32::from(e[ext::HC_ERASE_GRP_SIZE]) << 10);
                if grupo != 0 {
                    t.borrado = grupo;
                }
            }
            Err(f) => t.notas.push(format!("ERASE_GROUP_DEF: {}", f.texto)),
        }
    }
    // La partición elegida puede venir de quien arrancó.
    let config = t.ext_csd.as_ref().map_or(0, |e| e[ext::PARTITION_CONFIG]);
    if config & 7 != 0 {
        let plazo = plazo_conmutar(&t);
        conmutar(a, &mut t, ext::PARTITION_CONFIG, config & !7, plazo)?;
    }
    if revision >= 6 {
        let plazo = plazo_conmutar(&t);
        if let Err(f) = conmutar(a, &mut t, ext::POWER_OFF_NOTIFICATION, APAGADO_ENCENDIDO, plazo) {
            t.notas.push(format!("aviso de apagado: {}", f.texto));
        }
    }

    elegir_velocidad(a, cap, &mut t)?;
    activar_cache(a, &mut t);
    if cap.cola
        && let Some(e) = t.ext_csd.as_ref()
        && revision >= 8
        && e[ext::CMDQ_SUPPORT] & 1 != 0
    {
        t.cola = u32::from(e[ext::CMDQ_DEPTH] & 0x1F) + 1;
    }
    Ok(t)
}

fn activar_cache(a: &mut dyn Anfitrion, t: &mut Tarjeta) {
    let Some(e) = t.ext_csd.as_ref() else {
        return;
    };
    if e[ext::REV] < 6 || entero(e, ext::CACHE_SIZE, 4) == 0 {
        return;
    }
    let plazo = plazo_conmutar(t);
    match conmutar(a, t, ext::CACHE_CTRL, 1, plazo) {
        Ok(()) => t.cache = true,
        Err(f) => t.notas.push(format!("no se pudo activar la caché: {}", f.texto)),
    }
}

/// Vacía la caché. Puede tardar: tiene que guardar todo lo pendiente.
pub fn vaciar(a: &mut dyn Anfitrion, t: &mut Tarjeta) -> Result<(), Fallo> {
    if !t.cache {
        return Ok(());
    }
    conmutar(a, t, ext::FLUSH_CACHE, 1, 30_000)
}

/// Anchos a probar, del mayor al menor.
fn anchos(cap: &Capacidades) -> Vec<(Ancho, u8, u8)> {
    let mut v = Vec::new();
    // (ancho, BUS_WIDTH de un flanco, BUS_WIDTH de dos)
    if cap.ocho {
        v.push((Ancho::Ocho, 2, 6));
    }
    if cap.cuatro {
        v.push((Ancho::Cuatro, 1, 5));
    }
    v.push((Ancho::Uno, 0, 0));
    v
}

/// Pasa al bus más ancho que funcione: se escribe BUS_WIDTH, se cambia la
/// ranura y se vuelve a leer EXT_CSD comparando campos que no cambian.
fn elegir_ancho(a: &mut dyn Anfitrion, cap: &Capacidades, t: &mut Tarjeta) -> Result<(), Fallo> {
    let fijos = [ext::REV, ext::CARD_TYPE, ext::SEC_CNT, ext::SEC_CNT + 1, ext::SEC_CNT + 2, ext::SEC_CNT + 3, ext::HC_ERASE_GRP_SIZE];
    for (ancho, valor, _) in anchos(cap) {
        let plazo = plazo_conmutar(t);
        if let Err(f) = conmutar(a, t, ext::BUS_WIDTH, valor, plazo) {
            t.notas.push(format!("{} líneas: {}", ancho.lineas(), f.texto));
            continue;
        }
        a.ancho(ancho)?;
        t.ancho = ancho;
        if ancho == Ancho::Uno {
            return Ok(());
        }
        let bien = match (leer_ext_csd(a), t.ext_csd.as_ref()) {
            (Ok(nuevo), Some(antes)) => fijos.iter().all(|&i| nuevo[i] == antes[i]),
            _ => false,
        };
        if bien {
            return Ok(());
        }
        a.recuperar()?;
        a.ancho(Ancho::Uno)?;
        t.ancho = Ancho::Uno;
        t.notas.push(format!("el bus de {} líneas no se lee bien", ancho.lineas()));
    }
    Ok(())
}

/// Señales para un modo que admite 1,8 o 1,2 V.
fn senal_baja(a: &mut dyn Anfitrion, cap: &Capacidades, t: &mut Tarjeta, a18: bool, a12: bool) -> bool {
    for (admite, senal) in [(a18 && cap.senal_180, Senal::V180), (a12 && cap.senal_120, Senal::V120)] {
        if admite && a.senal(senal).is_ok() {
            t.senal = senal;
            return true;
        }
    }
    false
}

fn comprobar(a: &mut dyn Anfitrion, t: &Tarjeta, donde: &str) -> Result<(), Fallo> {
    let r = p::estado(a, t.rca).map_err(fallo)?;
    if r & r1::ERRORES != 0 {
        return Err(Fallo::protocolo(format!("tras pasar a {}: {}", donde, p::nombres_r1(r))));
    }
    Ok(())
}

fn elegir_velocidad(a: &mut dyn Anfitrion, cap: &Capacidades, t: &mut Tarjeta) -> Result<(), Fallo> {
    let Some(e) = t.ext_csd.as_ref() else {
        return Ok(());
    };
    let tipo = e[ext::CARD_TYPE];
    let estrobo = e[ext::STROBE_SUPPORT] == 1;
    let hs400 = tipo & (tipo_mmc::HS400_18 | tipo_mmc::HS400_12) != 0 && cap.hs400 && cap.ocho;
    let hs200 = tipo & (tipo_mmc::HS200_18 | tipo_mmc::HS200_12) != 0 && cap.hs200 && (cap.cuatro || cap.ocho);

    if hs400 && estrobo && cap.hs400es && senal_baja(a, cap, t, tipo & tipo_mmc::HS400_18 != 0, tipo & tipo_mmc::HS400_12 != 0) {
        return hs400_estrobo(a, cap, t);
    }
    if hs200 && senal_baja(a, cap, t, tipo & tipo_mmc::HS200_18 != 0, tipo & tipo_mmc::HS200_12 != 0) {
        return hs200_y_400(a, cap, t, hs400);
    }
    if cap.alta && tipo & (tipo_mmc::HS26 | tipo_mmc::HS52) != 0 {
        let plazo = plazo_conmutar(t);
        conmutar(a, t, ext::HS_TIMING, 1, plazo)?;
        a.modo(Modo::MmcAlta)?;
        t.modo = Modo::MmcAlta;
        let tope = if tipo & tipo_mmc::HS52 != 0 { 52_000_000 } else { 26_000_000 };
        t.reloj = a.reloj(tope.min(cap.reloj_max))?;
        comprobar(a, t, "alta velocidad")?;
        elegir_ancho(a, cap, t)?;
        let ddr = tipo & (tipo_mmc::DDR52_18 | tipo_mmc::DDR52_12) != 0;
        if ddr && cap.ddr52 && t.ancho != Ancho::Uno {
            if tipo & tipo_mmc::DDR52_18 != 0 {
                senal_baja(a, cap, t, true, false);
            } else {
                senal_baja(a, cap, t, false, true);
            }
            let valor = if t.ancho == Ancho::Ocho { 6 } else { 5 };
            conmutar(a, t, ext::BUS_WIDTH, valor, plazo)?;
            a.modo(Modo::Ddr52)?;
            t.modo = Modo::Ddr52;
            comprobar(a, t, "DDR52")?;
        }
        return Ok(());
    }
    t.reloj = a.reloj(26_000_000.min(cap.reloj_max))?;
    elegir_ancho(a, cap, t)
}

fn hs200_y_400(a: &mut dyn Anfitrion, cap: &Capacidades, t: &mut Tarjeta, hs400: bool) -> Result<(), Fallo> {
    elegir_ancho(a, cap, t)?;
    if t.ancho == Ancho::Uno {
        return Err(Fallo::protocolo("HS200 necesita 4 u 8 líneas y solo funcionó una"));
    }
    let plazo = plazo_conmutar(t);
    conmutar_sin_estado(a, t, ext::HS_TIMING, 2, plazo)?;
    a.modo(Modo::Hs200)?;
    t.modo = Modo::Hs200;
    t.reloj = a.reloj(200_000_000.min(cap.reloj_max))?;
    comprobar(a, t, "HS200")?;
    a.afinar(p::AFINAR_MMC, Modo::Hs200, t.ancho).map_err(|e| Fallo::protocolo(format!("afinación HS200: {}", e.texto)))?;
    if !hs400 || t.ancho != Ancho::Ocho {
        return Ok(());
    }
    // A HS400 se llega desde alta velocidad con los dos flancos.
    conmutar_sin_estado(a, t, ext::HS_TIMING, 1, plazo)?;
    a.modo(Modo::MmcAlta)?;
    t.modo = Modo::MmcAlta;
    t.reloj = a.reloj(52_000_000.min(cap.reloj_max))?;
    comprobar(a, t, "alta velocidad antes de HS400")?;
    conmutar(a, t, ext::BUS_WIDTH, 6, plazo)?;
    conmutar_sin_estado(a, t, ext::HS_TIMING, 3, plazo)?;
    a.modo(Modo::Hs400)?;
    t.modo = Modo::Hs400;
    t.reloj = a.reloj(200_000_000.min(cap.reloj_max))?;
    comprobar(a, t, "HS400")
}

fn hs400_estrobo(a: &mut dyn Anfitrion, cap: &Capacidades, t: &mut Tarjeta) -> Result<(), Fallo> {
    elegir_ancho(a, cap, t)?;
    if t.ancho != Ancho::Ocho {
        return Err(Fallo::protocolo("HS400 necesita 8 líneas"));
    }
    let plazo = plazo_conmutar(t);
    conmutar_sin_estado(a, t, ext::HS_TIMING, 1, plazo)?;
    a.modo(Modo::MmcAlta)?;
    t.reloj = a.reloj(52_000_000.min(cap.reloj_max))?;
    comprobar(a, t, "alta velocidad")?;
    conmutar(a, t, ext::BUS_WIDTH, 6 | 0x80, plazo)?;
    conmutar_sin_estado(a, t, ext::HS_TIMING, 3, plazo)?;
    a.modo(Modo::Hs400Es)?;
    t.modo = Modo::Hs400Es;
    t.reloj = a.reloj(200_000_000.min(cap.reloj_max))?;
    comprobar(a, t, "HS400 con estrobo")
}

/// SWITCH que cambia la temporización: el estado se comprueba después de que la
/// ranura cambie la suya, porque antes puede no leerse.
fn conmutar_sin_estado(a: &mut dyn Anfitrion, t: &mut Tarjeta, indice: usize, valor: u8, plazo_ms: u32) -> Result<(), Fallo> {
    let argumento = (3u32 << 24) | ((indice as u32 & 0xFF) << 16) | (u32::from(valor) << 8) | 1;
    enviar_conmutar(a, argumento, plazo_ms)?;
    if a.ocupada().is_none() {
        espera::pausa_ms(u64::from(plazo_ms.min(20)));
    }
    if let Some(e) = t.ext_csd.as_mut()
        && let Some(byte) = e.get_mut(indice)
    {
        *byte = valor;
    }
    Ok(())
}

/// Las partes que tiene, con sus sectores.
pub fn particiones(t: &Tarjeta) -> Vec<(Particion, u64)> {
    let mut v = Vec::new();
    v.push((Particion::Usuario, t.sectores));
    let Some(e) = t.ext_csd.as_ref() else {
        return v;
    };
    let arranque = u64::from(e[ext::BOOT_SIZE_MULT]) * SECTORES_POR_128K;
    if arranque != 0 && e[ext::REV] >= 3 {
        v.push((Particion::Arranque1, arranque));
        v.push((Particion::Arranque2, arranque));
    }
    let rpmb = u64::from(e[ext::RPMB_SIZE_MULT]) * SECTORES_POR_128K;
    if rpmb != 0 && e[ext::REV] >= 5 && t.cmd23 {
        v.push((Particion::Rpmb, rpmb));
    }
    // Las generales solo valen con el particionado cerrado.
    if e[ext::PARTITIONING_SUPPORT] & 1 != 0 && e[155] & 1 != 0 {
        let grupo = u64::from(e[ext::HC_ERASE_GRP_SIZE]) * u64::from(e[ext::HC_WP_GRP_SIZE]) * 1024;
        for i in 0..4u8 {
            let sectores = entero(e, ext::GP_SIZE_MULT + 3 * usize::from(i), 3).saturating_mul(grupo);
            if sectores != 0 {
                v.push((Particion::General(i + 1), sectores));
            }
        }
    }
    v
}

/// Las particiones de arranque están protegidas en la propia eMMC.
pub fn arranque_protegido(t: &Tarjeta) -> bool {
    t.ext_csd.as_ref().is_some_and(|e| e[ext::BOOT_WP] & 0x05 != 0)
}

/// Cambia la partición a la que van las órdenes siguientes.
pub fn elegir_particion(a: &mut dyn Anfitrion, t: &mut Tarjeta, parte: Particion) -> Result<(), Fallo> {
    let Some(config) = t.ext_csd.as_ref().map(|e| e[ext::PARTITION_CONFIG]) else {
        return Ok(());
    };
    if config & 7 == parte.acceso() {
        return Ok(());
    }
    let plazo = t.ext_csd.as_ref().map_or(1000, |e| u32::from(e[ext::PARTITION_SWITCH_TIME]).saturating_mul(10).max(plazo_conmutar(t)));
    conmutar(a, t, ext::PARTITION_CONFIG, (config & !7) | parte.acceso(), plazo)
}

/// El argumento de CMD38 para descartar, según lo que la eMMC sepa: DISCARD,
/// TRIM o borrado de grupos enteros.
pub fn argumento_descarte(t: &Tarjeta) -> Option<u32> {
    let e = t.ext_csd.as_ref()?;
    if e[ext::REV] >= 6 {
        Some(DESCARTAR)
    } else if e[ext::SEC_FEATURE_SUPPORT] & (1 << 4) != 0 {
        Some(RECORTAR)
    } else {
        Some(BORRAR)
    }
}

/// TRIM deja ceros de sector en sector cuando la memoria borrada lee cero.
pub fn recorta_a_ceros(t: &Tarjeta) -> bool {
    t.ext_csd.as_ref().is_some_and(|e| e[ext::SEC_FEATURE_SUPPORT] & (1 << 4) != 0 && e[ext::ERASED_MEM_CONT] == 0)
}

/// Plazo de CMD38 para `sectores`: 300 ms por unidad de TRIM_MULT o
/// ERASE_TIMEOUT_MULT y por grupo de borrado.
pub fn plazo_borrado(t: &Tarjeta, argumento: u32, sectores: u64) -> u32 {
    let Some(e) = t.ext_csd.as_ref() else {
        return 60_000;
    };
    let mult = if argumento == BORRAR { e[ext::ERASE_TIMEOUT_MULT] } else { e[ext::TRIM_MULT] };
    let grupos = sectores.div_ceil(u64::from(t.borrado.max(1))).saturating_add(1);
    let ms = u64::from(mult.max(1)).saturating_mul(300).saturating_mul(grupos);
    u32::try_from(ms.clamp(1000, 600_000)).unwrap_or(600_000)
}

/// Saneado: la eMMC borra de verdad todo lo que ya no está asignado.
pub fn sanear(a: &mut dyn Anfitrion, t: &mut Tarjeta) -> Result<(), Fallo> {
    if !t.ext_csd.as_ref().is_some_and(|e| e[ext::SEC_FEATURE_SUPPORT] & (1 << 6) != 0) {
        return Err(Fallo::no_soportado("el saneado en esta eMMC"));
    }
    conmutar(a, t, ext::SANITIZE_START, 1, 240_000)
}

/// Con BKOPS manual ya habilitado en la tarjeta (se habilita una sola vez en su
/// vida, y no lo hace este controlador), corre el mantenimiento urgente.
pub fn mantenimiento(a: &mut dyn Anfitrion, t: &mut Tarjeta) -> Result<bool, Fallo> {
    let habilitado = t.ext_csd.as_ref().is_some_and(|e| e[ext::BKOPS_SUPPORT] & 1 != 0 && e[ext::BKOPS_EN] & 1 != 0);
    if !habilitado {
        return Ok(false);
    }
    let fresco = leer_ext_csd(a)?;
    let nivel = fresco[ext::BKOPS_STATUS];
    if let Some(e) = t.ext_csd.as_mut() {
        e[ext::BKOPS_STATUS] = nivel;
    }
    if nivel < 2 {
        return Ok(false);
    }
    conmutar(a, t, ext::BKOPS_START, 1, 120_000)?;
    Ok(true)
}

/// Antes de cortar la alimentación: avisa, o la duerme si no sabe avisar.
pub fn apagar(a: &mut dyn Anfitrion, t: &mut Tarjeta) -> Result<(), Fallo> {
    let avisa = t.ext_csd.as_ref().is_some_and(|e| e[ext::REV] >= 6 && e[ext::POWER_OFF_NOTIFICATION] == APAGADO_ENCENDIDO);
    if avisa {
        let plazo = plazo_conmutar(t);
        return conmutar(a, t, ext::POWER_OFF_NOTIFICATION, APAGADO_CORTO, plazo);
    }
    // CMD7 a otra dirección la deselecciona; CMD5 con el bit 15 la duerme.
    p::orden(a, p::ELEGIR, 0, Formato::Nada).map_err(fallo)?;
    let plazo = t.ext_csd.as_ref().map_or(1000, |e| {
        // S_A_TIMEOUT: 100 ns desplazados.
        let ns = 100u64 << e[ext::S_A_TIMEOUT].min(0x17);
        u32::try_from(ns / 1_000_000 + 1).unwrap_or(1000)
    });
    p::orden_r1b(a, p::MMC_DORMIR, (u32::from(t.rca) << 16) | (1 << 15), plazo).map_err(fallo)?;
    Ok(())
}
