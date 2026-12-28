//! IOMMU de AMD (AMD-Vi): aislamiento del DMA y remapeo de interrupciones.
//!
//! Al arrancar, toda la tabla de aparatos (65 536 entradas por segmento) se
//! llena con «bloqueado»: el aparato no puede leer ni escribir memoria y sus
//! interrupciones fijas se descartan. Las excepciones, todas de la IVRS:
//! - los aparatos con memoria del firmware (IVMD) quedan en un dominio que
//!   solo mapea esa memoria, uno a uno;
//! - la propia IOMMU no se traduce (sus escrituras de eventos y esperas);
//! - los IOAPIC y HPET pasan sus interrupciones sin remapear.
//!
//! El remapeo de interrupciones se usa solo si cada IOAPIC de la MADT figura
//! en la IVRS: si no, el IOAPIC que falta no tendría entrada y sus
//! interrupciones se perderían. Sin remapeo, todas las interrupciones pasan
//! tal cual y los mensajes MSI se programan con el vector directo.
//!
//! Cuando un aparato se entrega y su dueño pide un dominio, la entrada pasa a
//! traducir por ese dominio; cuando se suelta, vuelve a lo de arranque.
//! Cada cambio de una entrada se invalida en su unidad y se espera.

mod eventos;
pub mod ivrs;
pub mod remapeo;
pub mod tablas;
pub mod unidad;

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};

use comun::aparatos_acpi::InfoAparatoAcpi;
use comun::llamadas::Error;

use self::ivrs::{ESPECIAL_IOAPIC, Ivrs, RangoAparatos, ajuste, bandera_ivhd, bandera_ivmd};
pub use self::remapeo::TablaInterrupciones;
pub use self::tablas::Dominio;
use self::unidad::Unidad;
use super::super::msi::{self, Mensaje};
use super::super::pci::{Direccion, Funcion, comando, reg};
use super::{RangoFirmware, alias_por_topologia, ancestros, anotar_compartidos, ids, pagina_en_cero, vaciar_cache};
use crate::memoria::{DirFisica, PAGINA, fisica_a_virtual};
use crate::sinc::{Candado, Una};

// Bits de la entrada de la tabla de aparatos (DTE).
const DTE_VALIDA: u64 = 1 << 0;
const DTE_TRADUCCION_VALIDA: u64 = 1 << 1;
const DTE_MODO_4: u64 = 4 << 9;
const DTE_RAIZ: u64 = 0x000F_FFFF_FFFF_F000;
const DTE_LEER: u64 = 1 << 61;
const DTE_ESCRIBIR: u64 = 1 << 62;
const DTE_SYSMGT_DESPLAZAMIENTO: u64 = 40;
const DTE_INTERRUPCIONES_VALIDAS: u64 = 1 << 0;
const DTE_TABLA_INTERRUPCIONES: u64 = 0x000F_FFFF_FFFF_FFC0;
const DTE_INIT_PASA: u64 = 1 << 56;
const DTE_EXTINT_PASA: u64 = 1 << 57;
const DTE_NMI_PASA: u64 = 1 << 58;
const DTE_REMAPEAR: u64 = 0b10 << 60;
const DTE_LINT0_PASA: u64 = 1 << 62;
const DTE_LINT1_PASA: u64 = 1 << 63;

/// Orden de la tabla de aparatos: 2 MiB = 2^9 páginas.
const ORDEN_TABLA: u32 = 9;
const APARATOS_POR_SEGMENTO: usize = 65_536;

/// Hay que vaciar la caché después de escribir tablas que lee la IOMMU.
static NO_COHERENTE: AtomicBool = AtomicBool::new(false);

/// Tabla de aparatos de un segmento y lo que la IVRS dice de cada DeviceID.
struct Segmento {
    numero: u16,
    tabla: DirFisica,
    /// Unidad de cada DeviceID: índice + 1 (0 = ninguna).
    unidad_de: Vec<u8>,
    /// Ajustes de interrupciones de cada DeviceID.
    ajustes: Vec<u8>,
    /// DeviceID de IOAPIC y HPET (bit por DeviceID).
    especiales: Vec<u64>,
    /// DeviceID de las propias unidades.
    propias: Vec<u16>,
    /// Dominio de firmware de cada DeviceID: índice + 1 en `firmware` (0 = ninguno).
    firmware_de: Vec<u16>,
    firmware: Vec<(Vec<RangoFirmware>, Arc<Dominio>)>,
    /// Serializa los cambios de entradas.
    cambio: Candado<()>,
}

struct Estado {
    segmentos: Vec<Segmento>,
    unidades: Vec<Unidad>,
    remapeo: bool,
    /// Alias de la IVRS (segmento y rango), para lo que aparezca en marcha.
    alias: Vec<(u16, RangoAparatos)>,
    /// Aparatos que solo existen en ACPI, con su segmento.
    nombres: Vec<(u16, ivrs::NombreAcpi)>,
}

static ESTADO: Una<Estado> = Una::new();

/// Lo que `preparar` deja listo para `iniciar`.
pub(in crate::aparatos) struct Preparacion {
    ivrs: Ivrs,
    unidades: Vec<Unidad>,
    /// IVHD de cada unidad.
    origen: Vec<usize>,
    segmentos: Vec<Segmento>,
}

/// Lleva a memoria lo escrito en `[virtual_, virtual_ + largo)` si alguna
/// unidad no lee con coherencia de caché.
pub(super) fn sincronizar(virtual_: u64, largo: u64) {
    if NO_COHERENTE.load(Ordering::Relaxed) {
        vaciar_cache(virtual_, largo);
    }
}

/// Unidades encendidas.
pub fn unidades() -> &'static [Unidad] {
    match ESTADO.intentar_obtener() {
        Some(e) => &e.unidades,
        None => &[],
    }
}

/// Hay al menos una IOMMU encendida.
pub fn activa() -> bool {
    !unidades().is_empty()
}

/// Registros de cada unidad (inicio, último byte), con lo más que ocupan (con
/// contadores, 512 KiB).
pub(super) fn registros_fisicos() -> Vec<(u64, u64)> {
    unidades().iter().map(|u| (u.fisica_registros, u.fisica_registros.saturating_add(512 * 1024 - 1))).collect()
}

/// `true` si `[base, fin)` toca los registros de alguna unidad.
pub fn toca_registros(base: u64, fin: u64) -> bool {
    unidades()
        .iter()
        .any(|u| u.fisica_registros < fin && base < u.fisica_registros.saturating_add(unidad::VENTANA))
}

/// Las interrupciones de los aparatos se remapean.
pub fn remapeo() -> bool {
    ESTADO.intentar_obtener().is_some_and(|e| e.remapeo)
}

fn segmento(numero: u16) -> Option<&'static Segmento> {
    ESTADO.intentar_obtener()?.segmentos.iter().find(|s| s.numero == numero)
}

fn es_especial(s: &Segmento, id: u16) -> bool {
    s.especiales[usize::from(id) / 64] & (1 << (id % 64)) != 0
}

/// Unidad que traduce un DeviceID: la de la IVRS o, si no figura, la primera
/// del segmento (toda la tabla del segmento está bloqueada igual).
fn unidad_de(s: &Segmento, id: u16) -> Option<&'static Unidad> {
    let todas = unidades();
    match s.unidad_de[usize::from(id)] {
        0 => todas.iter().find(|u| u.segmento == s.numero),
        n => todas.get(usize::from(n) - 1),
    }
}

/// La IOMMU traduce a la función.
pub fn cubre(f: &Funcion) -> bool {
    f.unidad_iommu.is_some() && segmento(f.direccion.segmento).is_some()
}

/// Los mensajes de la función pasan por su tabla de remapeo.
pub fn remapea(f: &Funcion) -> bool {
    remapeo()
        && cubre(f)
        && segmento(f.direccion.segmento).is_some_and(|s| ids(f).iter().all(|&id| !es_especial(s, id)))
}

/// Memoria del firmware que la función debe seguir alcanzando.
pub fn rangos_firmware(f: &Funcion) -> Vec<RangoFirmware> {
    let mut v = Vec::new();
    if let Some(s) = segmento(f.direccion.segmento) {
        for id in ids(f) {
            let i = s.firmware_de[usize::from(id)];
            if i != 0 {
                for r in &s.firmware[usize::from(i) - 1].0 {
                    if !v.contains(r) {
                        v.push(*r);
                    }
                }
            }
        }
    }
    v
}

// --- Entradas de la tabla de aparatos ------------------------------------------------------

fn dte(s: &Segmento, id: u16, palabra: usize) -> *mut u64 {
    (fisica_a_virtual(s.tabla) as u64 + 32 * u64::from(id) + 8 * palabra as u64) as *mut u64
}

fn leer_dte(s: &Segmento, id: u16, palabra: usize) -> u64 {
    // SEGURIDAD: la entrada está dentro de la tabla de 2 MiB del segmento (id
    // de 16 bits, 32 bytes cada una), en el mapa directo y alineada a 8.
    unsafe { read_volatile(dte(s, id, palabra)) }
}

fn escribir_dte(s: &Segmento, id: u16, palabra: usize, valor: u64) {
    let p = dte(s, id, palabra);
    // SEGURIDAD: como en `leer_dte`; cada palabra se escribe de una vez, así
    // la unidad nunca ve una palabra a medias.
    unsafe { write_volatile(p, valor) };
    sincronizar(p as u64, 8);
}

fn palabra_sysmgt(ajustes: u8) -> u64 {
    u64::from((ajustes >> ajuste::SYSMGT_DESPLAZAMIENTO) & 0b11) << DTE_SYSMGT_DESPLAZAMIENTO
}

fn palabras_dma(s: &Segmento, id: u16, dominio: Option<&Dominio>) -> (u64, u64) {
    let sysmgt = palabra_sysmgt(s.ajustes[usize::from(id)]);
    if s.propias.contains(&id) {
        return (DTE_VALIDA | DTE_TRADUCCION_VALIDA | DTE_LEER | DTE_ESCRIBIR, sysmgt);
    }
    let firmware = match s.firmware_de[usize::from(id)] {
        0 => None,
        i => Some(&*s.firmware[usize::from(i) - 1].1),
    };
    match dominio.or(firmware) {
        Some(d) => (
            DTE_VALIDA | DTE_TRADUCCION_VALIDA | DTE_MODO_4 | (d.raiz().0 & DTE_RAIZ) | DTE_LEER | DTE_ESCRIBIR,
            sysmgt | u64::from(d.numero),
        ),
        None => (DTE_VALIDA | DTE_TRADUCCION_VALIDA, sysmgt),
    }
}

fn palabra_interrupciones(s: &Segmento, id: u16, remapeo: bool, tabla: Option<&TablaInterrupciones>) -> u64 {
    if !remapeo || es_especial(s, id) || s.propias.contains(&id) {
        return 0;
    }
    let a = s.ajustes[usize::from(id)];
    let mut w = DTE_INTERRUPCIONES_VALIDAS;
    for (bit, valor) in [
        (ajuste::INIT_PASA, DTE_INIT_PASA),
        (ajuste::EXTINT_PASA, DTE_EXTINT_PASA),
        (ajuste::NMI_PASA, DTE_NMI_PASA),
        (ajuste::LINT0_PASA, DTE_LINT0_PASA),
        (ajuste::LINT1_PASA, DTE_LINT1_PASA),
    ] {
        if a & bit != 0 {
            w |= valor;
        }
    }
    if let Some(t) = tabla {
        w |= (u64::from(t.codigo()) << 1) | (t.fisica().0 & DTE_TABLA_INTERRUPCIONES) | DTE_REMAPEAR;
    }
    w
}

/// Escribe la parte de DMA de una entrada respetando el orden: si la entrada
/// nueva da acceso, primero el dominio y después el acceso; si lo quita,
/// primero el acceso.
fn escribir_dma(s: &Segmento, id: u16, (w0, w1): (u64, u64)) {
    let da_acceso = w0 & (DTE_LEER | DTE_ESCRIBIR | DTE_MODO_4) != 0;
    if da_acceso {
        escribir_dte(s, id, 1, (leer_dte(s, id, 1) & !0xFFFF & !(0b11 << DTE_SYSMGT_DESPLAZAMIENTO)) | w1);
        escribir_dte(s, id, 0, w0);
    } else {
        escribir_dte(s, id, 0, w0);
        escribir_dte(s, id, 1, (leer_dte(s, id, 1) & !0xFFFF & !(0b11 << DTE_SYSMGT_DESPLAZAMIENTO)) | w1);
    }
}

/// Pone a la función en `dominio`, o la vuelve a lo de arranque (`None`).
/// Invalida la entrada y, si había un dominio, sus páginas en la unidad.
pub fn poner_dominio(f: &Funcion, dominio: Option<&Dominio>) -> Result<(), Error> {
    let s = segmento(f.direccion.segmento).ok_or(Error::NoSoportado)?;
    let mut resultado = Ok(());
    for id in ids(f) {
        let u = unidad_de(s, id).ok_or(Error::NoSoportado)?;
        let anterior = {
            let _cambio = s.cambio.lock();
            let anterior = (leer_dte(s, id, 1) & 0xFFFF) as u16;
            if let Some(d) = dominio {
                d.usado_por(u.indice);
            }
            escribir_dma(s, id, palabras_dma(s, id, dominio));
            anterior
        };
        let comandos = [unidad::invalidar_aparato(id), unidad::invalidar_paginas(anterior, 0, u64::MAX)];
        let cantidad = if anterior != 0 { 2 } else { 1 };
        if let Err(e) = u.ejecutar(&comandos[..cantidad]) {
            resultado = Err(e);
        }
    }
    resultado
}

/// Pone la tabla de remapeo de la función, o la saca (`None`: sus
/// interrupciones se descartan). Al sacarla, después de volver la tabla vieja
/// ya no se usa y se puede soltar.
pub fn poner_interrupciones(f: &Funcion, tabla: Option<&TablaInterrupciones>) -> Result<(), Error> {
    let s = segmento(f.direccion.segmento).ok_or(Error::NoSoportado)?;
    let remapeo = remapeo();
    let mut resultado = Ok(());
    for id in ids(f) {
        let u = unidad_de(s, id).ok_or(Error::NoSoportado)?;
        {
            let _cambio = s.cambio.lock();
            escribir_dte(s, id, 2, palabra_interrupciones(s, id, remapeo, tabla));
        }
        if let Err(e) = u.ejecutar(&[unidad::invalidar_aparato(id), unidad::invalidar_interrupciones(id)]) {
            resultado = Err(e);
        }
    }
    resultado
}

/// Invalida lo que la unidad guardó de la tabla de remapeo de la función.
pub fn invalidar_interrupciones(f: &Funcion) -> Result<(), Error> {
    let s = segmento(f.direccion.segmento).ok_or(Error::NoSoportado)?;
    let mut resultado = Ok(());
    for id in ids(f) {
        if let Some(u) = unidad_de(s, id)
            && let Err(e) = u.ejecutar(&[unidad::invalidar_interrupciones(id)])
        {
            resultado = Err(e);
        }
    }
    resultado
}

// --- Arranque ---------------------------------------------------------------------------

/// Lee la IVRS, prepara las unidades y anota en cada función su unidad y el
/// DeviceID con que la IOMMU la ve. `None` si no hay IOMMU utilizable.
pub(super) fn preparar(funciones: &mut [Funcion]) -> Option<Preparacion> {
    let Some(tabla) = crate::acpi::otras::ivrs() else {
        crate::aviso!("iommu: no hay tabla IVRS; los aparatos hacen DMA sin traducción y sin aislamiento");
        return None;
    };
    let ivrs = match ivrs::leer(tabla) {
        Ok(i) => i,
        Err(e) => {
            crate::error!("iommu: la IVRS no se pudo leer ({:?}); los aparatos hacen DMA sin aislamiento", e);
            return None;
        }
    };
    let mut unidades = Vec::new();
    let mut origen = Vec::new();
    for (i, ivhd) in ivrs.unidades.iter().enumerate() {
        if unidades.len() >= 255 {
            crate::error!("iommu: más de 255 unidades; las demás no se usan");
            break;
        }
        match Unidad::nueva(unidades.len(), ivhd) {
            Ok(u) => {
                unidades.push(u);
                origen.push(i);
            }
            Err(e) => crate::error!(
                "iommu: la unidad {:04x}:{:#06x} en {:#x} no se pudo preparar ({:?}); lo que traduce queda sin aislamiento",
                ivhd.segmento,
                ivhd.id_aparato,
                ivhd.base,
                e
            ),
        }
    }
    if unidades.is_empty() {
        return None;
    }
    let mut segmentos: Vec<Segmento> = Vec::new();
    for (n, u) in unidades.iter().enumerate() {
        let ivhd = &ivrs.unidades[origen[n]];
        let s = match segmentos.iter().position(|s| s.numero == u.segmento) {
            Some(i) => &mut segmentos[i],
            None => match nuevo_segmento(u.segmento) {
                Ok(s) => {
                    segmentos.push(s);
                    let ultimo = segmentos.len() - 1;
                    &mut segmentos[ultimo]
                }
                Err(e) => {
                    crate::error!("iommu: sin memoria para la tabla de aparatos del segmento {} ({:?})", u.segmento, e);
                    return None;
                }
            },
        };
        s.propias.push(u.id_aparato);
        for r in &ivhd.rangos {
            for id in r.desde..=r.hasta {
                s.unidad_de[usize::from(id)] = (n + 1) as u8;
                s.ajustes[usize::from(id)] = r.ajustes;
            }
        }
        for e in &ivhd.especiales {
            s.especiales[usize::from(e.id_aparato) / 64] |= 1 << (e.id_aparato % 64);
            s.unidad_de[usize::from(e.id_aparato)] = (n + 1) as u8;
            s.ajustes[usize::from(e.id_aparato)] = e.ajustes;
        }
    }
    anotar_funciones(funciones, &ivrs, &unidades, &origen, &segmentos);
    Some(Preparacion { ivrs, unidades, origen, segmentos })
}

fn nuevo_segmento(numero: u16) -> Result<Segmento, Error> {
    fn vector<T: Clone>(valor: T, largo: usize) -> Result<Vec<T>, Error> {
        let mut v = Vec::new();
        v.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
        v.resize(largo, valor);
        Ok(v)
    }
    let unidad_de = vector(0u8, APARATOS_POR_SEGMENTO)?;
    let ajustes = vector(0u8, APARATOS_POR_SEGMENTO)?;
    let especiales = vector(0u64, APARATOS_POR_SEGMENTO / 64)?;
    let firmware_de = vector(0u16, APARATOS_POR_SEGMENTO)?;
    let tabla = pagina_en_cero(ORDEN_TABLA)?;
    Ok(Segmento {
        numero,
        tabla,
        unidad_de,
        ajustes,
        especiales,
        propias: Vec::new(),
        firmware_de,
        firmware: Vec::new(),
        cambio: Candado::new(()),
    })
}

/// Anota en cada función su unidad y su DeviceID ante la IOMMU (alias de la
/// IVRS, o el que impone un puente a PCI convencional).
fn anotar_funciones(funciones: &mut [Funcion], ivrs: &Ivrs, unidades: &[Unidad], origen: &[usize], segmentos: &[Segmento]) {
    for i in 0..funciones.len() {
        let d = funciones[i].direccion;
        let id = d.id_aparato();
        let Some(s) = segmentos.iter().find(|s| s.numero == d.segmento) else {
            continue;
        };
        let alias_ivrs = match s.unidad_de[usize::from(id)] {
            0 => None,
            n => ivrs.unidades[origen[usize::from(n) - 1]]
                .rangos
                .iter()
                .filter(|r| r.desde <= id && id <= r.hasta)
                .find_map(|r| r.alias),
        };
        let solicitante = alias_ivrs.or_else(|| alias_por_topologia(ancestros(funciones, i))).unwrap_or(id);
        funciones[i].id_solicitante = solicitante;
        let unidad = match s.unidad_de[usize::from(solicitante)] {
            0 => unidades.iter().position(|u| u.segmento == d.segmento),
            n => Some(usize::from(n) - 1),
        };
        funciones[i].unidad_iommu = unidad;
    }
    anotar_compartidos(funciones);
}

/// Arma los dominios del firmware, llena las tablas de aparatos, enciende
/// las unidades y su interrupción de eventos.
pub(super) fn iniciar(p: Preparacion) {
    let Preparacion { ivrs, unidades, origen, mut segmentos } = p;

    let no_coherente = unidades.iter().any(|u| u.banderas & bandera_ivhd::COHERENTE == 0);
    NO_COHERENTE.store(no_coherente, Ordering::Relaxed);
    if no_coherente {
        crate::aviso!("iommu: alguna unidad no lee con coherencia de caché; las tablas se vacían de la caché al escribirlas");
    }

    // Remapeo: cada IOAPIC de la MADT tiene que figurar en la IVRS.
    let mut remapeo = true;
    for io in crate::acpi::madt::ioapics() {
        let figura = origen.iter().any(|&o| {
            ivrs.unidades[o].especiales.iter().any(|e| e.variedad == ESPECIAL_IOAPIC && e.manija == io.id)
        });
        if !figura {
            crate::aviso!(
                "iommu: el IOAPIC {} no figura en la IVRS; no se remapean interrupciones (un aparato entregado puede disparar cualquier vector)",
                io.id
            );
            remapeo = false;
        }
    }

    for s in &mut segmentos {
        armar_firmware(s, &ivrs);
        for id in 0..=u16::MAX {
            let (w0, w1) = palabras_dma(s, id, None);
            escribir_dte(s, id, 3, 0);
            escribir_dte(s, id, 2, palabra_interrupciones(s, id, remapeo, None));
            escribir_dte(s, id, 1, w1);
            escribir_dte(s, id, 0, w0);
        }
        for (_, dominio) in &s.firmware {
            for (n, u) in unidades.iter().enumerate() {
                if u.segmento == s.numero {
                    dominio.usado_por(n);
                }
            }
        }
    }

    let tablas: Vec<(u16, DirFisica)> = segmentos.iter().map(|s| (s.numero, s.tabla)).collect();
    let mut alias: Vec<(u16, RangoAparatos)> = Vec::new();
    let mut nombres = Vec::new();
    for &o in &origen {
        let ivhd = &ivrs.unidades[o];
        alias.extend(ivhd.rangos.iter().filter(|r| r.alias.is_some()).map(|r| (ivhd.segmento, *r)));
        nombres.extend(ivhd.nombres.iter().map(|n| (ivhd.segmento, n.clone())));
    }
    if ESTADO.iniciar(Estado { segmentos, unidades, remapeo, alias, nombres }).is_err() {
        crate::error!("iommu: se inició dos veces; la segunda se ignora");
        return;
    }
    let Some(estado) = ESTADO.intentar_obtener() else {
        return;
    };
    for u in &estado.unidades {
        let Some(&(_, tabla)) = tablas.iter().find(|(n, _)| *n == u.segmento) else {
            continue;
        };
        u.encender(tabla, !no_coherente);
        if let Err(e) = invalidar_todo(u, estado) {
            crate::error!(
                "iommu: la unidad {:04x}:{:#06x} no confirmó la invalidación inicial ({:?})",
                u.segmento,
                u.id_aparato,
                e
            );
        }
        configurar_eventos(u);
        crate::info!(
            "iommu: unidad {} en {:#x} encendida (EFR {:#x}){}",
            Direccion::desde_id(u.segmento, u.id_aparato),
            u.leer(unidad::registro::TABLA_APARATOS) & DTE_RAIZ,
            u.efr,
            if u.admite_invalidar_todo() { "" } else { "; sin invalidación global" }
        );
    }
    crate::info!(
        "iommu: {} unidad(es); todo bloqueado salvo la memoria del firmware; remapeo de interrupciones: {}",
        estado.unidades.len(),
        if remapeo { "sí" } else { "no" }
    );
}

/// Dominios del firmware (IVMD): uno por cada conjunto distinto de rangos.
fn armar_firmware(s: &mut Segmento, ivrs: &Ivrs) {
    // Las IVMD no llevan segmento: las de un aparato son del segmento 0; las
    // de todos los aparatos, de cada segmento.
    let aplicables: Vec<_> = ivrs
        .memorias
        .iter()
        .filter(|m| m.banderas & (bandera_ivmd::UNIDAD | bandera_ivmd::EXCLUSION) != 0 && m.largo != 0)
        .filter(|m| m.aparatos.is_none() || s.numero == 0)
        .copied()
        .collect();
    if aplicables.is_empty() {
        return;
    }
    let mut rangos: Vec<RangoFirmware> = Vec::new();
    for id in 0..=u16::MAX {
        rangos.clear();
        for m in &aplicables {
            if m.aparatos.is_some_and(|(a, b)| id < a || id > b) {
                continue;
            }
            let permisos = if m.banderas & bandera_ivmd::EXCLUSION != 0 {
                tablas::LEER | tablas::ESCRIBIR
            } else {
                (if m.banderas & bandera_ivmd::LEER != 0 { tablas::LEER } else { 0 })
                    | (if m.banderas & bandera_ivmd::ESCRIBIR != 0 { tablas::ESCRIBIR } else { 0 })
            };
            rangos.push(RangoFirmware { inicio: m.inicio, largo: m.largo, permisos });
        }
        if rangos.is_empty() {
            continue;
        }
        let indice = match s.firmware.iter().position(|(r, _)| *r == rangos) {
            Some(i) => i,
            None => match dominio_identidad(&rangos) {
                Ok(d) => {
                    crate::info!(
                        "iommu: dominio {} del firmware con {} rango(s) de memoria (desde {:04x}:{:#06x})",
                        d.numero,
                        rangos.len(),
                        s.numero,
                        id
                    );
                    s.firmware.push((rangos.clone(), d));
                    s.firmware.len() - 1
                }
                Err(e) => {
                    crate::error!(
                        "iommu: no se pudo armar el dominio del firmware de {:04x}:{:#06x} ({:?}); queda bloqueado",
                        s.numero,
                        id,
                        e
                    );
                    continue;
                }
            },
        };
        s.firmware_de[usize::from(id)] = (indice + 1) as u16;
    }
}

/// Dominio que mapea cada rango uno a uno.
fn dominio_identidad(rangos: &[RangoFirmware]) -> Result<Arc<Dominio>, Error> {
    let d = Dominio::nuevo()?;
    for r in rangos {
        mapear_identidad(&d, r)?;
    }
    Ok(d)
}

/// Mapea un rango del firmware uno a uno en `d`, de a tramos de 512 páginas.
pub fn mapear_identidad(d: &Dominio, r: &RangoFirmware) -> Result<(), Error> {
    let inicio = r.inicio & !(PAGINA - 1);
    let fin = r.inicio.checked_add(r.largo).and_then(|f| crate::memoria::alinear_arriba(f, PAGINA)).ok_or(Error::FueraDeRango)?;
    let mut paginas: Vec<DirFisica> = Vec::new();
    paginas.try_reserve_exact(512).map_err(|_| Error::SinMemoria)?;
    let mut direccion = inicio;
    while direccion < fin {
        paginas.clear();
        let tramo_inicio = direccion;
        while direccion < fin && paginas.len() < 512 {
            paginas.push(DirFisica(direccion));
            direccion += PAGINA;
        }
        d.mapear(tramo_inicio, &paginas, r.permisos)?;
    }
    Ok(())
}

/// Invalida todo lo que la unidad pudo guardar del firmware.
fn invalidar_todo(u: &Unidad, estado: &Estado) -> Result<(), Error> {
    if u.admite_invalidar_todo() {
        return u.ejecutar(&[unidad::invalidar_todo()]);
    }
    let Some(s) = estado.segmentos.iter().find(|s| s.numero == u.segmento) else {
        return Ok(());
    };
    let mut lote: Vec<[u32; 4]> = Vec::new();
    lote.try_reserve_exact(128).map_err(|_| Error::SinMemoria)?;
    let mut resultado = Ok(());
    for id in 0..=u16::MAX {
        if unidad_de(s, id).is_none_or(|v| v.indice != u.indice) {
            continue;
        }
        lote.push(unidad::invalidar_aparato(id));
        lote.push(unidad::invalidar_interrupciones(id));
        if lote.len() >= 128 {
            resultado = resultado.and(u.ejecutar(&lote));
            lote.clear();
        }
    }
    lote.push(unidad::invalidar_paginas(0, 0, u64::MAX));
    for (_, d) in &s.firmware {
        lote.push(unidad::invalidar_paginas(d.numero, 0, u64::MAX));
        if lote.len() >= 128 {
            resultado = resultado.and(u.ejecutar(&lote));
            lote.clear();
        }
    }
    resultado.and(u.ejecutar(&lote))
}

/// Prepara la interrupción del registro de eventos con el MSI de la función
/// de la unidad; si no tiene, la revisa cada `PERIODO_SONDEO_NS`.
fn configurar_eventos(u: &'static Unidad) {
    let d = Direccion::desde_id(u.segmento, u.id_aparato);
    let funcion = crate::aparatos::funcion_por_id(u.segmento, u.id_aparato);
    if let Some(f) = funcion {
        f.modificar16(reg::COMANDO, 0, comando::MEMORIA | comando::BUS_MAESTRO);
    }
    let msi_cap = funcion.and_then(|f| f.caps.msi.map(|o| (f, o)));
    if let Some((f, o)) = msi_cap {
        match crate::cpu::idt::reservar_vector() {
            Ok(vector) => match crate::cpu::idt::registrar(vector, atender_eventos, u.indice) {
                Ok(()) => {
                    u.vector_eventos.store(vector, Ordering::Relaxed);
                    programar_msi_eventos(u, f, o, vector);
                    return;
                }
                Err(e) => {
                    crate::error!("iommu: no se pudo registrar el vector {:#04x} de eventos ({:?})", vector, e);
                    crate::cpu::idt::liberar_vector(vector);
                }
            },
            Err(e) => crate::error!("iommu: sin vector para la interrupción de eventos ({:?})", e),
        }
    } else {
        crate::aviso!("iommu: la unidad {} no tiene MSI", d);
    }
    crate::aviso!(
        "iommu: los eventos de la unidad {} se revisan cada {} ms",
        d,
        eventos::PERIODO_SONDEO_NS / 1_000_000
    );
    sondear(u.indice);
}

fn programar_msi_eventos(u: &Unidad, f: &Funcion, o: u16, vector: u8) {
    let destino = crate::cpu::percpu::de(0).map_or_else(crate::cpu::apic::id_local, |c| c.id_apic());
    msi::msi_escribir(f.direccion, o, f.caps.msi_64, Mensaje::directo(destino, vector));
    msi::msi_habilitar(f, true, 0);
    u.interrupcion_eventos(true);
}

/// Vuelve a encender cada unidad que el firmware apagó (después de que la
/// máquina se restauró desde una imagen de hibernación: el firmware del
/// arranque que la restauró reinició las unidades). Las tablas de aparatos,
/// dominios e interrupciones están en memoria y siguen valiendo; se vuelven
/// a dar a la unidad, se invalida todo lo que pudo guardar y se reprograma
/// el MSI de eventos con el mismo vector. Corre en la CPU de arranque en el
/// camino de despertar de la secuencia de suspensión, con las interrupciones
/// apagadas y las demás CPU estacionadas: las esperas de la unidad giran
/// mirando el reloj y no duermen. Devuelve cuántas unidades volvió a encender.
pub fn reencender() -> Result<usize, Error> {
    let Some(estado) = ESTADO.intentar_obtener() else {
        return Ok(0);
    };
    let coherente = !NO_COHERENTE.load(Ordering::Relaxed);
    let mut cuenta = 0;
    let mut resultado = Ok(());
    for u in &estado.unidades {
        if u.encendida() {
            continue;
        }
        let Some(s) = estado.segmentos.iter().find(|s| s.numero == u.segmento) else {
            continue;
        };
        u.volver_a_encender(s.tabla, coherente);
        if let Err(e) = invalidar_todo(u, estado) {
            crate::error!("iommu: la unidad {:04x}:{:#06x} no confirmó la invalidación al volver a encenderla ({:?})", u.segmento, u.id_aparato, e);
            resultado = Err(e);
        }
        let vector = u.vector_eventos.load(Ordering::Relaxed);
        if vector != 0
            && let Some(f) = crate::aparatos::funcion_por_id(u.segmento, u.id_aparato)
            && let Some(o) = f.caps.msi
        {
            f.modificar16(reg::COMANDO, 0, comando::MEMORIA | comando::BUS_MAESTRO);
            programar_msi_eventos(u, f, o, vector);
        }
        crate::info!("iommu: unidad {} encendida otra vez", Direccion::desde_id(u.segmento, u.id_aparato));
        cuenta += 1;
    }
    resultado.map(|()| cuenta)
}

fn atender_eventos(_marco: &mut crate::cpu::MarcoInterrupcion, indice: usize) {
    if let Some(u) = unidades().get(indice) {
        eventos::procesar(u);
    }
}

fn sondear(indice: usize) {
    if let Some(u) = unidades().get(indice) {
        eventos::procesar(u);
        let plazo = crate::reloj::monotonico().saturating_add(eventos::PERIODO_SONDEO_NS);
        u.sondeo.armar(plazo, 50_000_000, sondear, indice);
    }
}

/// Anota la unidad y el DeviceID de una función que apareció en marcha. Su
/// entrada de la tabla ya está como en el arranque: se llenaron todas.
pub(super) fn agregar_funcion(f: &mut Funcion, ancestros: &[&Funcion]) -> Result<(), Error> {
    let id = f.direccion.id_aparato();
    f.id_solicitante = id;
    let (Some(estado), Some(s)) = (ESTADO.intentar_obtener(), segmento(f.direccion.segmento)) else {
        return Ok(());
    };
    let alias_ivrs = estado
        .alias
        .iter()
        .filter(|(n, r)| *n == s.numero && r.desde <= id && id <= r.hasta)
        .find_map(|(_, r)| r.alias);
    f.id_solicitante = alias_ivrs.or_else(|| alias_por_topologia(ancestros.iter().copied())).unwrap_or(id);
    f.unidad_iommu = unidad_de(s, f.id_solicitante).map(|u| u.indice);
    Ok(())
}

/// Con qué identificador ve la IOMMU a un aparato que solo existe en ACPI:
/// el de su `_HID` (o `_CID`) y, si la IVRS lo da, su `_UID`.
pub(super) fn direccion_acpi(info: &InfoAparatoAcpi) -> Option<Direccion> {
    let nombres = &ESTADO.intentar_obtener()?.nombres;
    let exacto = nombres.iter().find(|(_, n)| info.es(&n.hid) && n.uid.as_deref() == Some(info.uid()));
    let (segmento, n) = exacto.or_else(|| nombres.iter().find(|(_, n)| info.es(&n.hid) && n.uid.is_none()))?;
    Some(Direccion::desde_id(*segmento, n.id_aparato))
}

/// Vuelve a lo de arranque las entradas de una función que se fue. El alias
/// no se toca: puede ser de otras que siguen.
pub(super) fn quitar_funcion(f: &Funcion) -> Result<(), Error> {
    if !cubre(f) {
        return Ok(());
    }
    let s = segmento(f.direccion.segmento).ok_or(Error::NoSoportado)?;
    let id = f.direccion.id_aparato();
    let u = unidad_de(s, id).ok_or(Error::NoSoportado)?;
    let anterior = {
        let _cambio = s.cambio.lock();
        let anterior = (leer_dte(s, id, 1) & 0xFFFF) as u16;
        escribir_dma(s, id, palabras_dma(s, id, None));
        escribir_dte(s, id, 2, palabra_interrupciones(s, id, remapeo(), None));
        anterior
    };
    u.ejecutar(&[
        unidad::invalidar_aparato(id),
        unidad::invalidar_interrupciones(id),
        unidad::invalidar_paginas(anterior, 0, u64::MAX),
    ])
}

/// Unidad por índice (`InfoAparato::iommu` - 1).
pub fn unidad(indice: usize) -> Option<&'static Unidad> {
    unidades().get(indice)
}
