//! Puertos de E/S para programas.
//!
//! Cada proceso tiene su mapa de puertos (lo aplica `tareas` en el TSS al
//! volver a usuario). Esta pieza decide qué se puede habilitar:
//! - nunca los puertos que usa el núcleo (bloques de ACPI de la FADT, puerto
//!   de SMI, registro de reinicio, RTC, PIC, PIT, COM1, configuración PCI por
//!   puertos y el controlador embebido), salvo al proceso que tenga levantada la protección `PUERTOS`
//!   (`AnclaLevantar`);
//! - un rango a un solo proceso a la vez (uno que ya no existe no cuenta);
//! - los que declara el `_CRS` de un aparato ACPI, al dueño de ese aparato;
//! - los puertos de un BAR de E/S solo con `AparatoBar`, al dueño del aparato.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use comun::llamadas::{Error, proteccion_base};

use super::funciones;
use super::pci::TipoBar;
use crate::sinc::{Candado, Una};
use crate::tareas::Proceso;

/// Un rango `[inicio, fin)` habilitado a un proceso.
struct Rango {
    inicio: u32,
    fin: u32,
    proceso: u64,
    vivo: Weak<Proceso>,
}

struct Registro {
    rangos: Vec<Rango>,
}

/// Puertos del núcleo (bit por puerto).
static DEL_NUCLEO: Una<[u64; 1024]> = Una::new();
static REGISTRO: Candado<Registro> = Candado::new(Registro { rangos: Vec::new() });

/// Puertos fijos que usa el núcleo: PIC, PIT, puerta del PIT, RTC, PIC
/// esclavo, COM1 y configuración PCI por puertos.
const FIJOS: [(u32, u32); 7] = [
    (0x20, 2),
    (0x40, 4),
    (0x61, 1),
    (0x70, 2),
    (0xA0, 2),
    (0x3F8, 8),
    (0xCF8, 8),
];

/// Arma la lista de puertos del núcleo.
pub(super) fn iniciar() {
    let mut mapa = [0u64; 1024];
    let mut marcar = |inicio: u64, cantidad: u64| {
        let fin = inicio.saturating_add(cantidad).min(65_536);
        for p in inicio.min(65_536)..fin {
            mapa[(p / 64) as usize] |= 1 << (p % 64);
        }
    };
    for (inicio, cantidad) in FIJOS {
        marcar(u64::from(inicio), u64::from(cantidad));
    }
    if let Some(f) = crate::acpi::fadt::fadt() {
        let bloques = [
            (&f.pm1a_evt_blk, f.pm1_evt_len),
            (&f.pm1b_evt_blk, f.pm1_evt_len),
            (&f.pm1a_cnt_blk, f.pm1_cnt_len),
            (&f.pm1b_cnt_blk, f.pm1_cnt_len),
            (&f.pm2_cnt_blk, f.pm2_cnt_len),
            (&f.pm_tmr_blk, f.pm_tmr_len),
            (&f.gpe0_blk, f.gpe0_blk_len),
            (&f.gpe1_blk, f.gpe1_blk_len),
            (&f.reset_reg, 1),
        ];
        for (bloque, largo) in bloques {
            if let Some(d) = bloque
                && d.espacio == 1
                && d.direccion != 0
            {
                let bytes = if largo == 0 { u64::from(d.ancho_bits.max(8)) / 8 } else { u64::from(largo) };
                marcar(d.direccion, bytes);
            }
        }
        if f.smi_cmd != 0 {
            marcar(u64::from(f.smi_cmd), 1);
        }
    }
    if DEL_NUCLEO.iniciar(mapa).is_err() {
        crate::aviso!("aparatos: los puertos del núcleo ya estaban marcados");
    }
}

fn es_del_nucleo(inicio: u32, fin: u32) -> bool {
    let Some(mapa) = DEL_NUCLEO.intentar_obtener() else {
        return false;
    };
    (inicio..fin).any(|p| mapa[(p / 64) as usize] & (1 << (p % 64)) != 0 || crate::acpi::embebido::usa_puerto(p))
}

/// Anota puertos que el `_CRS` de un aparato ACPI declara, para su dueño.
/// Los del núcleo y los de un BAR no se entregan por ahí.
pub(super) fn tomar_de_acpi(proceso: &Arc<Proceso>, inicio: u16, cantidad: u32) -> Result<(), Error> {
    let (inicio, fin) = rango(u64::from(inicio), u64::from(cantidad))?;
    if es_del_nucleo(inicio, fin) || es_de_aparato(inicio, fin) {
        return Err(Error::Ocupado);
    }
    tomar(proceso, inicio, fin)
}

/// `true` si algún BAR de E/S de un aparato toca `[inicio, fin)`.
fn es_de_aparato(inicio: u32, fin: u32) -> bool {
    funciones().iter().any(|f| {
        f.bars[..f.cantidad_bars()].iter().any(|b| {
            b.tipo == TipoBar::Es && b.asignado() && b.direccion < u64::from(fin) && u64::from(inicio) < b.direccion + b.tamano
        })
    })
}

fn rango(inicio: u64, cantidad: u64) -> Result<(u32, u32), Error> {
    let fin = inicio.checked_add(cantidad).ok_or(Error::FueraDeRango)?;
    if cantidad == 0 || fin > 65_536 {
        return Err(Error::FueraDeRango);
    }
    Ok((inicio as u32, fin as u32))
}

/// Anota `[inicio, fin)` a `proceso` si nadie más lo tiene.
fn tomar(proceso: &Arc<Proceso>, inicio: u32, fin: u32) -> Result<(), Error> {
    let mut r = REGISTRO.lock();
    // Lo de un proceso que ya no existe no cuenta. (No se sube la referencia
    // débil aquí: soltar la última referencia de un proceso no se hace con
    // este candado tomado.)
    r.rangos.retain(|x| x.vivo.strong_count() > 0);
    if r.rangos.iter().any(|x| x.proceso != proceso.id() && x.inicio < fin && inicio < x.fin) {
        return Err(Error::Ocupado);
    }
    r.rangos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    r.rangos.push(Rango { inicio, fin, proceso: proceso.id(), vivo: Arc::downgrade(proceso) });
    Ok(())
}

/// Quita a `proceso` lo que tenga anotado en `[inicio, inicio + cantidad)`.
pub fn soltar(proceso: u64, inicio: u16, cantidad: u32) {
    let inicio = u32::from(inicio);
    let fin = inicio.saturating_add(cantidad).min(65_536);
    let mut r = REGISTRO.lock();
    let mut restos: Vec<Rango> = Vec::new();
    r.rangos.retain(|x| {
        if x.proceso != proceso || x.fin <= inicio || fin <= x.inicio {
            return true;
        }
        if x.inicio < inicio && restos.try_reserve(1).is_ok() {
            restos.push(Rango { inicio: x.inicio, fin: inicio, proceso, vivo: x.vivo.clone() });
        }
        if fin < x.fin && restos.try_reserve(1).is_ok() {
            restos.push(Rango { inicio: fin, fin: x.fin, proceso, vivo: x.vivo.clone() });
        }
        false
    });
    r.rangos.append(&mut restos);
}

/// Puertos de un BAR de E/S para el dueño del aparato (`AparatoBar`).
pub(super) fn tomar_de_aparato(proceso: &Arc<Proceso>, inicio: u16, cantidad: u32) -> Result<(), Error> {
    let (inicio, fin) = rango(u64::from(inicio), u64::from(cantidad))?;
    if es_del_nucleo(inicio, fin) {
        crate::error!(
            "aparatos: un BAR de E/S cae sobre puertos del núcleo ({:#x}..{:#x}); no se entrega",
            inicio,
            fin
        );
        return Err(Error::Ocupado);
    }
    tomar(proceso, inicio, fin)
}

/// `PuertosEs`: habilita o quita `[inicio, inicio + cantidad)` al proceso.
pub fn puertos_es(proceso: &Arc<Proceso>, inicio: u64, cantidad: u64, habilitar: bool) -> Result<(), Error> {
    let (desde, hasta) = rango(inicio, cantidad)?;
    let primero = desde as u16;
    let cantidad = hasta - desde;
    if !habilitar {
        proceso.fijar_puertos(primero, cantidad, false)?;
        soltar(proceso.id(), primero, cantidad);
        return Ok(());
    }
    if es_del_nucleo(desde, hasta) && !proceso.levantada(proteccion_base::PUERTOS) {
        return Err(Error::SinDerechos);
    }
    if es_de_aparato(desde, hasta) {
        // Los de un BAR se piden con `AparatoBar`, siendo dueño del aparato.
        return Err(Error::Ocupado);
    }
    tomar(proceso, desde, hasta)?;
    if let Err(e) = proceso.fijar_puertos(primero, cantidad, true) {
        soltar(proceso.id(), primero, cantidad);
        return Err(e);
    }
    Ok(())
}
