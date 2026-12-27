//! IOMMU de Intel (VT-d): aislamiento del DMA y remapeo de interrupciones.
//!
//! Hay varias unidades por máquina; la tabla DMAR dice cuál traduce cada
//! aparato. Al arrancar se le quita cada unidad al firmware, se le dan tablas
//! vacías (todo aparato bloqueado) y se enciende. Las excepciones:
//! - los aparatos con memoria del firmware (RMRR) quedan en un dominio que
//!   solo mapea esa memoria, uno a uno;
//! - las gráficas integradas que no funcionan traducidas pasan sin traducir,
//!   o su unidad queda sin traducir si es solo para ellas.
//!
//! El remapeo de interrupciones es de toda la máquina o de ninguna unidad:
//! hace falta que todas lo tengan y que cada IOAPIC figure en la DMAR. Con él
//! encendido se rechaza todo mensaje de formato directo, y los IOAPIC se
//! programan con entradas remapeadas (`cpu::ioapic::fijar_remapeo`).
//!
//! Una unidad que no responde o no obedece se dice y se deja fuera: sus
//! aparatos hacen DMA sin aislamiento y las demás siguen.

mod cola;
mod contexto;
mod dmar;
mod fallos;
mod rarezas;
mod registros;
mod remapeo;
mod tablas;
mod unidad;

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::Error;

use self::contexto::{Destino, Reposo, destino_de};
use self::dmar::{Alcance, Dmar, Drhd, TipoAlcance};
use self::registros::{ecap, mando};
use self::remapeo::{DESTINOS_32, TablaRemapeo};
pub use self::remapeo::TramoInterrupciones;
pub use self::tablas::Dominio;
use self::tablas::ConAts;
pub use self::unidad::Unidad;
use super::super::pci::{Direccion, Funcion, comando, reg};
use super::{ESCRIBIR, LEER, RangoFirmware, alias_por_topologia, ancestros, anotar_compartidos, ids};
use crate::aparatos::ecam;
use crate::cpu::{apic, ioapic};
use crate::memoria::{PAGINA, fisica};
use crate::sinc::Una;

/// Clase y subclase de los controladores USB.
const USB: (u8, u8) = (0x0C, 0x03);
/// Control de ATS: habilitar (con páginas de 4 KiB como mínimo).
const ATS_HABILITAR: u16 = 1 << 15;

struct Estado {
    unidades: Vec<Unidad>,
    dmar: Dmar,
    /// Unidad de cada DRHD (`None`: no se pudo usar).
    de_drhd: Vec<Option<usize>>,
    /// Gráficas que pasan sin traducir: (unidad, identificador).
    de_paso: Vec<(usize, u16)>,
    /// Entradas de las líneas de cada IOAPIC, por ID.
    ioapics: Una<Vec<(u8, TramoInterrupciones)>>,
}

static ESTADO: Una<Estado> = Una::new();
/// Las interrupciones de los aparatos se remapean.
static REMAPEO: AtomicBool = AtomicBool::new(false);

/// Lo que `preparar` deja listo para `iniciar`.
pub(in crate::aparatos) struct Preparacion(Estado);

fn unidades() -> &'static [Unidad] {
    match ESTADO.intentar_obtener() {
        Some(e) => &e.unidades,
        None => &[],
    }
}

/// La IOMMU de la máquina es de Intel y hay al menos una unidad en uso.
pub fn activa() -> bool {
    !unidades().is_empty()
}

/// Registros de cada unidad (inicio, último byte).
pub(super) fn registros_fisicos() -> Vec<(u64, u64)> {
    unidades().iter().map(|u| (u.base_fisica, u.base_fisica.saturating_add(u.largo - 1))).collect()
}

/// `true` si `[base, fin)` toca los registros de alguna unidad.
pub fn toca_registros(base: u64, fin: u64) -> bool {
    unidades().iter().any(|u| u.base_fisica < fin && base < u.base_fisica.saturating_add(u.largo))
}

pub fn unidad(indice: usize) -> Option<&'static Unidad> {
    unidades().get(indice)
}

/// Unidad que atiende un aparato: la que lo nombra, a él o a un puente del que
/// cuelga, y si ninguna lo nombra la general de su segmento.
fn elegir<'a>(
    dmar: &Dmar,
    de_drhd: &[Option<usize>],
    d: Direccion,
    mut ancestros: impl Iterator<Item = &'a Funcion>,
) -> Option<usize> {
    let nombra = |u: &Drhd, d: Direccion, rama: bool| {
        u.alcances.iter().any(|a| match a.tipo {
            TipoAlcance::Rama => a.direccion == d,
            TipoAlcance::Funcion | TipoAlcance::Acpi => !rama && a.direccion == d,
            _ => false,
        })
    };
    let en = |d: Direccion, rama: bool| dmar.unidades.iter().position(|u| nombra(u, d, rama));
    let general = || dmar.unidades.iter().position(|u| u.todo && u.segmento == d.segmento);
    let i = en(d, false).or_else(|| ancestros.find_map(|p| en(p.direccion, true))).or_else(general)?;
    de_drhd.get(i).copied().flatten()
}

/// La unidad traduce el DMA de la función.
pub fn cubre(f: &Funcion) -> bool {
    let (Some(e), Some(i)) = (ESTADO.intentar_obtener(), f.unidad_iommu) else {
        return false;
    };
    e.unidades.get(i).is_some_and(Unidad::traduce) && ids(f).iter().all(|&id| !e.de_paso.contains(&(i, id)))
}

/// Los mensajes de la función pasan por el remapeo.
pub fn remapea(f: &Funcion) -> bool {
    REMAPEO.load(Ordering::Acquire) && f.unidad_iommu.and_then(unidad).is_some()
}

/// Memoria del firmware que la función debe seguir alcanzando cuando se
/// entrega. Los controladores USB ya no la usan: el núcleo se los quitó al
/// firmware antes.
pub fn rangos_firmware(f: &Funcion) -> Vec<RangoFirmware> {
    if (f.clase, f.subclase) == USB {
        return Vec::new();
    }
    let mut v = Vec::new();
    if let (Some(e), Some(u)) = (ESTADO.intentar_obtener(), f.unidad_iommu) {
        for id in ids(f) {
            agregar_rangos(e, u, id, &mut v);
        }
    }
    v
}

/// Suma a `v` los rangos RMRR de `id` en la unidad `u`, sin traslapes: dos
/// aparatos con el mismo identificador pueden repetir memoria.
fn agregar_rangos(e: &Estado, u: usize, id: u16, v: &mut Vec<RangoFirmware>) {
    for m in &e.dmar.memorias {
        if !m.alcances.iter().any(|a| solicitantes(e, a).any(|s| s == (u, id))) {
            continue;
        }
        let mut inicio = m.inicio & !(PAGINA - 1);
        let mut fin = (m.limite | (PAGINA - 1)).saturating_add(1);
        // Lo que ya toca a este se funde con él.
        while let Some(i) = v.iter().position(|r| r.inicio <= fin && inicio <= r.inicio.saturating_add(r.largo)) {
            let r = v.swap_remove(i);
            inicio = inicio.min(r.inicio);
            fin = fin.max(r.inicio.saturating_add(r.largo));
        }
        v.push(RangoFirmware { inicio, largo: fin - inicio, permisos: LEER | ESCRIBIR });
    }
}

/// Unidad e identificadores con los que llega lo que pide un alcance. El
/// aparato puede no ser una función PCI (los que solo están en ACPI).
fn solicitantes<'a>(e: &'a Estado, a: &Alcance) -> impl Iterator<Item = (usize, u16)> + use<'a> {
    let d = a.direccion;
    let (u, v) = match super::super::funcion_por_id(d.segmento, d.id_aparato()) {
        Some(f) => (f.unidad_iommu, ids(f)),
        None => (elegir(&e.dmar, &e.de_drhd, d, core::iter::empty()), alloc::vec![d.id_aparato()]),
    };
    v.into_iter().filter_map(move |id| u.map(|u| (u, id)))
}

// --- Dominios -----------------------------------------------------------------------------

/// Dominio vacío en la unidad de la función `f`.
pub fn dominio_para(f: &Funcion) -> Result<Arc<Dominio>, Error> {
    let u = f.unidad_iommu.and_then(unidad).ok_or(Error::NoSoportado)?;
    Dominio::nuevo(u).map(Arc::new)
}

/// Pone a la función en `dominio`, o la vuelve a lo de arranque (`None`), e
/// invalida lo que la unidad tenía guardado de ella.
pub fn poner_dominio(f: &Funcion, dominio: Option<&Arc<Dominio>>) -> Result<(), Error> {
    if !cubre(f) {
        return Err(Error::NoSoportado);
    }
    let u = f.unidad_iommu.and_then(unidad).ok_or(Error::NoSoportado)?;
    let ats = dominio.and_then(|_| ats_exigido(f, u));
    let mut resultado = Ok(());
    for id in ids(f) {
        let mut c = u.contextos.lock();
        // El que tenía ATS lo apaga antes de cambiar de tablas.
        let anterior = c.ats.iter().position(|(a, _)| a.id == id).map(|p| c.ats.swap_remove(p));
        if anterior.is_some()
            && let Some(o) = f.caps.ats
        {
            f.modificar16(o + 6, ATS_HABILITAR, 0);
        }
        let reposo = u.reposo_de(&c, id);
        let destino = dominio.map_or_else(|| destino_de(reposo.as_ref()), |d| Destino::Dominio(d));
        // El ATS es de la función, no de su alias.
        let ats = ats.filter(|(_, a)| a.id == id);
        let mut r = u.dirigir(&mut c, id, destino, ats.is_some(), anterior.as_ref().map(|(a, _)| *a));
        if let Some((a, d)) = anterior {
            // Hasta aquí las invalidaciones del dominio viejo lo incluyeron.
            d.con_ats.lock().retain(|x| *x != a);
        }
        if let (Ok(()), Some((o, a)), Some(d)) = (r, ats, dominio) {
            r = encender_ats(&mut c, f, o, a, d);
        }
        if r.is_err() {
            resultado = r;
        }
    }
    resultado
}

/// Capacidad ATS de la función si solo funciona con ella y la unidad la
/// atiende. Los demás aparatos no la usan: sin ella todo su DMA se comprueba.
fn ats_exigido(f: &Funcion, u: &Unidad) -> Option<(u16, ConAts)> {
    let e = ESTADO.intentar_obtener()?;
    let o = f.caps.ats?;
    if !e.dmar.exigen_ats.contains(&f.direccion) {
        return None;
    }
    if !u.tiene(ecap::TLB_APARATO) || !u.tiene(ecap::COLA) {
        crate::error!("iommu: {} exige ATS y la unidad {} no lo tiene; puede no funcionar", f.direccion, u.indice + 1);
        return None;
    }
    Some((o, ConAts { id: f.direccion.id_aparato(), pendientes: (f.leer16(o + 4) & 0x1F) as u8 }))
}

/// Anota al aparato en su dominio y después le enciende ATS: desde que puede
/// guardar traducciones, toda invalidación lo incluye.
fn encender_ats(c: &mut contexto::Contextos, f: &Funcion, o: u16, a: ConAts, d: &Arc<Dominio>) -> Result<(), Error> {
    c.ats.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    {
        let mut con_ats = d.con_ats.lock();
        con_ats.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        con_ats.push(a);
    }
    c.ats.push((a, d.clone()));
    f.modificar16(o + 6, 0x1F, ATS_HABILITAR);
    Ok(())
}

// --- Arranque -------------------------------------------------------------------------------

/// Lee la DMAR, prepara las unidades y anota en cada función la suya y el
/// identificador con que la ve. `None` si no hay ninguna utilizable.
pub(super) fn preparar(tabla: &'static [u8], funciones: &mut [Funcion]) -> Option<Preparacion> {
    let dmar = match dmar::leer(tabla) {
        Ok(d) => d,
        Err(e) => {
            crate::error!("iommu: la DMAR no se pudo leer ({:?}); los aparatos hacen DMA sin aislamiento", e);
            return None;
        }
    };
    crate::info!(
        "iommu: DMAR con {} unidad(es), {} rango(s) del firmware, {} tabla(s) de puertos con ATS, {} aparato(s) que exigen ATS, {} de ACPI; {} bits físicos, banderas {:#04x}",
        dmar.unidades.len(),
        dmar.memorias.len(),
        dmar.puertos_ats.len(),
        dmar.exigen_ats.len(),
        dmar.nombres.len(),
        dmar.bits_fisicos,
        dmar.banderas
    );
    let mut unidades: Vec<Unidad> = Vec::new();
    let mut de_drhd = Vec::new();
    for d in &dmar.unidades {
        match Unidad::nueva(unidades.len(), d) {
            Ok(u) => {
                de_drhd.push(Some(unidades.len()));
                unidades.push(u);
            }
            Err(e) => {
                crate::error!("iommu: la unidad en {:#x} no se usa ({:?}); lo que traduce queda sin aislamiento", d.base, e);
                de_drhd.push(None);
            }
        }
    }
    if unidades.is_empty() {
        return None;
    }
    for i in 0..funciones.len() {
        let d = funciones[i].direccion;
        let unidad = elegir(&dmar, &de_drhd, d, ancestros(funciones, i));
        let solicitante = alias_por_topologia(ancestros(funciones, i)).unwrap_or(d.id_aparato());
        funciones[i].unidad_iommu = unidad;
        funciones[i].id_solicitante = solicitante;
    }
    anotar_compartidos(funciones);

    let funciones: &[Funcion] = funciones;
    let mut de_paso = Vec::new();
    let oculta_vaciado = rarezas::oculta_vaciado();
    for u in &mut unidades {
        u.vaciar_escrituras |= oculta_vaciado;
        let suya = Some(u.indice);
        let suyas = || funciones.iter().filter(move |f| f.unidad_iommu == suya);
        u.solo_graficas = suyas().next().is_some() && suyas().all(rarezas::es_pantalla);
        for f in suyas() {
            let Some(motivo) = rarezas::grafica_sin_traduccion(f) else {
                continue;
            };
            if u.solo_graficas || !u.tiene(ecap::PASO) {
                crate::aviso!("iommu: {}: {}; la unidad {} queda sin traducir", f.direccion, motivo, u.indice + 1);
                u.modo = None;
            } else {
                crate::aviso!("iommu: {}: {}; su DMA pasa sin traducir", f.direccion, motivo);
                de_paso.push((u.indice, f.direccion.id_aparato()));
            }
        }
    }
    Some(Preparacion(Estado { unidades, dmar, de_drhd, de_paso, ioapics: Una::new() }))
}

/// Toma las unidades, arma las tablas y enciende traducción y remapeo.
pub(super) fn iniciar(p: Preparacion) {
    if ESTADO.iniciar(p.0).is_err() {
        crate::error!("iommu: se inició dos veces; la segunda se ignora");
        return;
    }
    let Some(e) = ESTADO.intentar_obtener() else {
        return;
    };
    for u in &e.unidades {
        if let Err(error) = tomar(u) {
            crate::error!("iommu: la unidad {} no se pudo tomar ({:?}); queda fuera", u.indice + 1, error);
        }
    }
    let remapeo = iniciar_remapeo(e);
    for u in &e.unidades {
        if u.lista() && u.modo.is_some() {
            armar_reposo(e, u);
        }
        if let Err(error) = traducir(u) {
            crate::error!("iommu: la unidad {} no enciende la traducción ({:?}); lo que traduce queda sin aislamiento", u.indice + 1, error);
        }
        crate::info!(
            "iommu: unidad {} en {:#x} (segmento {}, versión {}.{}, capacidades {:#x} y {:#x}{}): {}, {} niveles, {} bits de bus",
            u.indice + 1,
            u.base_fisica,
            u.segmento,
            u.version >> 4,
            u.version & 0xF,
            u.cap,
            u.ecap,
            NodoDe(e.dmar.nodos.iter().find(|n| n.0 == u.base_fisica).map(|n| n.1)),
            match u.modo {
                Some(m) if u.traduce() => m.nombre(),
                _ => "sin traducir",
            },
            u.niveles,
            u.bits_bus
        );
    }
    crate::info!(
        "iommu: todo bloqueado salvo la memoria del firmware; remapeo de interrupciones: {}",
        if remapeo { "sí" } else { "no" }
    );
}

/// Nodo de memoria de una unidad, para el mensaje de arranque.
struct NodoDe(Option<u32>);

impl core::fmt::Display for NodoDe {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.0.map_or(Ok(()), |n| write!(f, ", nodo {n}"))
    }
}

/// Le quita la unidad al firmware y le da la cola y la tabla raíz. Vale para el
/// arranque y para volver de suspender.
fn tomar(u: &Unidad) -> Result<(), Error> {
    u.marcar_lista(false);
    u.quitar_al_firmware()?;
    u.encender_cola()?;
    if u.modo.is_some() {
        u.poner_raiz()?;
    }
    u.marcar_lista(true);
    Ok(())
}

/// Enciende la traducción y quita la memoria protegida del firmware.
fn traducir(u: &Unidad) -> Result<(), Error> {
    if !u.lista() {
        return Err(Error::Hardware);
    }
    if u.modo.is_some() {
        u.mandar(mando::TRADUCIR, true, "encender la traducción")?;
        u.marcar_traduce(true);
    }
    fallos::encender(u);
    // Ya se dijo si no la suelta; la traducción sigue valiendo.
    let _ = u.quitar_memoria_protegida();
    Ok(())
}

/// Deja a cada aparato con RMRR en un dominio con su memoria, y a las gráficas
/// que lo necesitan, de paso.
fn armar_reposo(e: &Estado, u: &'static Unidad) {
    for &(_, id) in e.de_paso.iter().filter(|(i, _)| *i == u.indice) {
        if let Err(error) = u.fijar_reposo(id, Some(Reposo::Paso)) {
            crate::error!("iommu: no se pudo dejar pasar sin traducir a {} ({:?})", Direccion::desde_id(u.segmento, id), error);
        }
    }
    let mut hechos: Vec<u16> = Vec::new();
    let mut dominios: Vec<(Vec<RangoFirmware>, Arc<Dominio>)> = Vec::new();
    for (i, id) in e.dmar.memorias.iter().flat_map(|m| &m.alcances).flat_map(|a| solicitantes(e, a)) {
        if i != u.indice || hechos.contains(&id) || e.de_paso.contains(&(i, id)) {
            continue;
        }
        hechos.push(id);
        let mut rangos = Vec::new();
        agregar_rangos(e, i, id, &mut rangos);
        let dominio = match dominios.iter().find(|(r, _)| *r == rangos) {
            Some((_, d)) => Ok(d.clone()),
            None => dominio_firmware(u, &rangos),
        };
        let puesto = dominio.and_then(|d| {
            u.fijar_reposo(id, Some(Reposo::Firmware(d.clone())))?;
            if !dominios.iter().any(|(_, x)| Arc::ptr_eq(x, &d)) {
                dominios.push((rangos, d));
            }
            Ok(())
        });
        if let Err(error) = puesto {
            crate::error!(
                "iommu: no se pudo armar el dominio del firmware de {} ({:?}); queda bloqueado",
                Direccion::desde_id(u.segmento, id),
                error
            );
        }
    }
}

fn dominio_firmware(u: &'static Unidad, rangos: &[RangoFirmware]) -> Result<Arc<Dominio>, Error> {
    let d = Dominio::nuevo(u)?;
    for r in rangos {
        let fin = r.inicio.saturating_add(r.largo);
        if [r.inicio, fin.saturating_sub(1)].iter().any(|x| fisica::estado_pfn(x / PAGINA).is_some()) {
            crate::aviso!(
                "iommu: la DMAR pide como memoria del firmware {:#x}..{:#x}, que el mapa da por libre: su aparato puede escribir memoria del núcleo",
                r.inicio,
                fin
            );
        }
        d.mapear_identidad(r)?;
    }
    crate::info!("iommu: dominio {} de la unidad {} con {} rango(s) del firmware", d.numero, u.indice + 1, rangos.len());
    Ok(Arc::new(d))
}

// --- Remapeo de interrupciones -----------------------------------------------------------------

/// Por qué no se puede remapear, o `None`.
fn impide_remapear(e: &'static Estado) -> Option<&'static str> {
    let x2 = apic::es_x2apic();
    if e.dmar.banderas & dmar::REMAPEO == 0 {
        Some("el firmware dice que la máquina no lo admite")
    } else if e.de_drhd.iter().any(Option::is_none) || !e.unidades.iter().all(Unidad::lista) {
        Some("hay una unidad que no se puede usar")
    } else if !e.unidades.iter().all(|u| u.tiene(ecap::REMAPEO) && u.tiene(ecap::COLA)) {
        Some("alguna unidad no lo tiene")
    } else if x2 && !e.unidades.iter().all(|u| u.tiene(ecap::X2APIC)) {
        Some("alguna unidad no admite destinos de 32 bits y las CPU usan x2APIC")
    } else if crate::acpi::madt::ioapics().any(|io| unidad_de_ioapic(e, io.id).is_none()) {
        Some("un IOAPIC no figura en la DMAR")
    } else {
        None
    }
}

/// Unidad por la que pasa un IOAPIC y el identificador con el que llega.
fn unidad_de_ioapic(e: &'static Estado, id: u8) -> Option<(&'static Unidad, u16)> {
    e.dmar.unidades.iter().zip(&e.de_drhd).find_map(|(d, u)| {
        let a = d.alcances.iter().find(|a| a.tipo == TipoAlcance::IoApic && a.numero == id)?;
        Some((e.unidades.get((*u)?)?, a.direccion.id_aparato()))
    })
}

/// Enciende el remapeo en todas las unidades o en ninguna.
fn iniciar_remapeo(e: &'static Estado) -> bool {
    if let Some(motivo) = impide_remapear(e) {
        crate::aviso!("iommu: no se remapean interrupciones: {} (un aparato entregado puede disparar cualquier vector)", motivo);
        return false;
    }
    let obligado = e.unidades.iter().any(|u| u.tiene(ecap::X2APIC_OBLIGADO));
    DESTINOS_32.store(apic::es_x2apic() || obligado, Ordering::Relaxed);
    let preparado = e.unidades.iter().try_for_each(|u| {
        u.remapeo.iniciar(TablaRemapeo::nueva()?).map_err(|_| Error::YaExiste)
    });
    let tramos = preparado.and_then(|()| {
        let mut v = Vec::new();
        for io in crate::acpi::madt::ioapics() {
            // Uno que no respondió al iniciar no tiene líneas que remapear.
            let lineas = ioapic::entradas_de(io.id);
            if lineas != 0
                && let Some((u, id)) = unidad_de_ioapic(e, io.id)
            {
                v.push((io.id, TramoInterrupciones::de_ioapic(u, id, lineas as u16)?));
            }
        }
        Ok::<_, Error>(v)
    });
    let encendido = tramos
        .and_then(|v| e.ioapics.iniciar(v).map_err(|_| Error::YaExiste))
        .and_then(|()| e.unidades.iter().try_for_each(Unidad::encender_remapeo))
        .and_then(|()| ioapic::fijar_remapeo(remapear_linea));
    if let Err(error) = encendido {
        crate::error!("iommu: el remapeo de interrupciones no se pudo encender ({:?}); se apaga en todas las unidades", error);
        for u in &e.unidades {
            // `mandar` ya dice cuál no obedeció.
            let _ = u.mandar(mando::REMAPEAR, false, "apagar el remapeo de interrupciones");
        }
        return false;
    }
    REMAPEO.store(true, Ordering::Release);
    true
}

/// Apunta la entrada de una línea de un IOAPIC (gancho de `cpu::ioapic`).
fn remapear_linea(id: u8, pin: u32, vector: u8, destino: u32, nivel: bool) -> Result<ioapic::LineaRemapeada, Error> {
    let tramos = ESTADO.intentar_obtener().and_then(|e| e.ioapics.intentar_obtener()).ok_or(Error::EstadoIncorrecto)?;
    let (_, t) = tramos.iter().find(|(i, _)| *i == id).ok_or(Error::NoEncontrado)?;
    t.linea(pin as u16, vector, destino, nivel)
}

// --- Suspender, volver y salir --------------------------------------------------------------------

/// Vuelve a encender las unidades al despertar de S3 o al volver de una
/// imagen, con las tablas que siguen en memoria. Corre en la CPU de arranque,
/// con las interrupciones apagadas y antes de reponer los IOAPIC. Con error,
/// alguna unidad no volvió: sus aparatos no están aislados y, con remapeo, sus
/// interrupciones no llegan.
pub fn reencender() -> Result<usize, Error> {
    let remapeo = REMAPEO.load(Ordering::Acquire);
    let mut resultado = Ok(());
    let mut cuenta = 0;
    for u in unidades() {
        // La que quedó fuera al arrancar sigue fuera.
        if !u.lista() {
            continue;
        }
        let r = tomar(u).and_then(|()| if remapeo { u.encender_remapeo() } else { Ok(()) }).and_then(|()| traducir(u));
        match r {
            Ok(()) => cuenta += 1,
            Err(e) => {
                crate::error!("iommu: la unidad {} no volvió a encender ({:?})", u.indice + 1, e);
                resultado = Err(e);
            }
        }
    }
    resultado.map(|()| cuenta)
}

/// Corta el DMA de los aparatos y apaga las unidades antes de reiniciar o
/// apagar: el firmware puede no esperar encontrarlas encendidas. Corre con las
/// demás CPU detenidas, sin candados ni registro.
pub fn apagar() {
    if !activa() {
        return;
    }
    // Sin traducción, un aparato que siguiera escribiría en direcciones de bus
    // como si fueran físicas.
    for f in super::super::funciones().filter(|f| f.tipo_cabecera == 0 && cubre(f)) {
        let c = ecam::leer16(f.direccion, reg::COMANDO);
        if c != 0xFFFF && c & comando::BUS_MAESTRO != 0 {
            ecam::escribir16(f.direccion, reg::COMANDO, c & !comando::BUS_MAESTRO);
        }
    }
    for u in unidades() {
        u.apagar_en_silencio();
    }
}

// --- Aparatos que aparecen y se van ------------------------------------------------------------------

/// Anota la unidad y el identificador de una función que apareció en marcha y
/// la deja como a las del arranque.
pub(super) fn agregar_funcion(f: &mut Funcion, ancestros: &[&Funcion]) -> Result<(), Error> {
    let id = f.direccion.id_aparato();
    f.id_solicitante = alias_por_topologia(ancestros.iter().copied()).unwrap_or(id);
    let Some(e) = ESTADO.intentar_obtener() else {
        return Ok(());
    };
    f.unidad_iommu = elegir(&e.dmar, &e.de_drhd, f.direccion, ancestros.iter().copied());
    if !cubre(f) {
        return Ok(());
    }
    let u = f.unidad_iommu.and_then(unidad).ok_or(Error::NoSoportado)?;
    let mut c = u.contextos.lock();
    // El identificador del puente puede ser de otras que ya están en uso.
    let reposo = u.reposo_de(&c, id);
    u.dirigir(&mut c, id, destino_de(reposo.as_ref()), false, None)
}

/// Anota la unidad de un aparato que solo existe en ACPI. Su contexto ya está
/// como en el arranque.
pub(super) fn anotar_acpi(f: &mut Funcion) {
    if let Some(e) = ESTADO.intentar_obtener() {
        f.unidad_iommu = elegir(&e.dmar, &e.de_drhd, f.direccion, core::iter::empty());
    }
}

/// Con qué identificador ve la IOMMU a un aparato que solo existe en ACPI: el
/// del alcance con el número que la DMAR le da a su ruta. Evalúa AML.
pub(super) fn direccion_acpi(ruta: &str) -> Option<Direccion> {
    let dmar = &ESTADO.intentar_obtener()?.dmar;
    let es = |nombre: &str| nombre == ruta || crate::acpi::aml::ruta_aparato(nombre).is_ok_and(|r| r == ruta);
    let numero = dmar.nombres.iter().find(|(_, n)| es(n))?.0;
    let en_unidades = dmar.unidades.iter().flat_map(|u| &u.alcances);
    let en_memorias = dmar.memorias.iter().flat_map(|m| &m.alcances);
    en_unidades.chain(en_memorias).find(|a| matches!(a.tipo, TipoAlcance::Acpi) && a.numero == numero).map(|a| a.direccion)
}

/// Bloquea el identificador de una función que se fue. El del puente no se
/// toca: puede ser de otras que siguen.
pub(super) fn quitar_funcion(f: &Funcion) -> Result<(), Error> {
    if !cubre(f) {
        return Ok(());
    }
    let u = f.unidad_iommu.and_then(unidad).ok_or(Error::NoSoportado)?;
    let id = f.direccion.id_aparato();
    let mut c = u.contextos.lock();
    // Su TLB se fue con él: no se le pide que lo vacíe.
    if let Some(p) = c.ats.iter().position(|(a, _)| a.id == id) {
        let (a, d) = c.ats.swap_remove(p);
        d.con_ats.lock().retain(|x| *x != a);
    }
    u.dirigir(&mut c, id, Destino::Bloqueado, false, None)
}
