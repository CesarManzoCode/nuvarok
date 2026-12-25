//! BAR redimensionables (capacidad extendida 0x0015).
//!
//! Por cada BAR: un registro de tamaños admitidos (bit n + 4 = 2^(20 + n)
//! bytes) y uno de control (bits 2:0 = índice del BAR, 7:5 = cuántos hay, en
//! el primero, y 12:8 = tamaño actual como n).
//!
//! El tamaño se cambia con la función sin entregar y su decodificación
//! apagada. Si el BAR no cabe donde está, se le busca lugar; si tampoco, se
//! suelta y se reparte de nuevo la rama entera de puentes que no usa nadie. Si
//! no alcanza, todo vuelve a como estaba.

use alloc::vec::Vec;

use comun::llamadas::{Error, InfoBarRedimensionable};

use super::pci::{Bar, Direccion, Funcion, Tamano, comando, reg};
use super::registro::{self, Vista};
use super::reparto::{self, Clase, Reparto, Ventanas};
use super::{caliente, funciones};

const CONTROL_INDICE: u32 = 0b111;
const CONTROL_TAMANO: u32 = 0x1F << 8;

fn cantidad(f: &Funcion) -> usize {
    let Some(o) = f.caps.bar_redimensionable else { return 0 };
    match f.leer32(o + 8) {
        u32::MAX => 0,
        c => (((c >> 5) & 0b111) as usize).min(6),
    }
}

/// Registro de control de cada BAR redimensionable (0 los que no hay).
pub(super) fn leer_tamanos(f: &Funcion) -> [u32; 6] {
    let mut t = [0; 6];
    if let Some(o) = f.caps.bar_redimensionable {
        for (k, v) in t.iter_mut().enumerate().take(cantidad(f)) {
            *v = f.leer32(o + 8 + 8 * k as u16);
        }
    }
    t
}

/// Repone los tamaños que un reinicio devolvió a los de fábrica. La
/// decodificación tiene que estar apagada; no escribe si ya están.
pub(super) fn reponer_tamanos(f: &Funcion, guardados: &[u32; 6]) {
    let Some(o) = f.caps.bar_redimensionable else { return };
    for (k, &g) in guardados.iter().enumerate().take(cantidad(f)) {
        let registro = o + 8 + 8 * k as u16;
        let actual = f.leer32(registro);
        if g != 0 && g != u32::MAX && (actual ^ g) & CONTROL_TAMANO != 0 {
            f.modificar16(reg::COMANDO, comando::MEMORIA, 0);
            f.escribir32(registro, (actual & !CONTROL_TAMANO) | (g & CONTROL_TAMANO));
        }
    }
}

/// Registro de tamaños admitidos del BAR `bar` (el de control es el siguiente).
fn registro_de(f: &Funcion, bar: usize) -> Option<u16> {
    let o = f.caps.bar_redimensionable?;
    (0..cantidad(f)).map(|k| o + 4 + 8 * k as u16).find(|&r| (f.leer32(r + 4) & CONTROL_INDICE) as usize == bar)
}

/// Lo que admite y tiene el BAR `bar` de la función.
pub fn consultar(d: Direccion, bar: usize) -> Result<InfoBarRedimensionable, Error> {
    let f = registro::en(d).ok_or(Error::NoEncontrado)?;
    if f.ausente() {
        return Err(Error::NoEncontrado);
    }
    let registro = registro_de(f, bar).ok_or(Error::NoSoportado)?;
    let b = *f.bars().get(bar).ok_or(Error::FueraDeRango)?;
    Ok(InfoBarRedimensionable {
        direccion: d.empacada(),
        bar: bar as u32,
        tamano: b.tamano,
        fisica: b.direccion,
        admitidos: u64::from(f.leer32(registro) >> 4),
    })
}

/// Una función apartada mientras se le mueven los BAR.
struct Apartada {
    f: &'static Funcion,
    bars: [Bar; 6],
    ventanas: Ventanas,
    comando: u16,
}

/// Marca la función en reinicio (nadie la recibe) y le apaga la decodificación.
/// `Ocupado` si alguien la usa o si tiene la pantalla del firmware.
fn apartar(f: &'static Funcion, apartadas: &mut Vec<Apartada>) -> Result<(), Error> {
    if apartadas.iter().any(|a| core::ptr::eq(a.f, f)) {
        return Ok(());
    }
    if let Some(p) = crate::consola::pantalla_firmware()
        && f.bars().iter().any(|b| b.es_memoria() && b.asignado() && b.direccion <= p.fisica && p.fisica - b.direccion < b.tamano)
    {
        crate::aviso!("aparatos: {} tiene la pantalla del firmware: sus BAR no se mueven", f.direccion);
        return Err(Error::Ocupado);
    }
    apartadas.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    {
        let mut est = f.estado.lock();
        if est.retirado {
            return Err(Error::NoEncontrado);
        }
        if est.entregado || est.reiniciando || est.saliendo || est.bar_viva() {
            return Err(Error::Ocupado);
        }
        est.reiniciando = true;
    }
    let a = Apartada { f, bars: f.bars(), ventanas: Ventanas::de(f), comando: f.leer16(reg::COMANDO) };
    if !f.es_puente() {
        f.modificar16(reg::COMANDO, comando::MEMORIA | comando::BUS_MAESTRO, 0);
    }
    apartadas.push(a);
    Ok(())
}

/// El puente más alto del que no cuelga nada que esté en uso, y aparta todo lo
/// que tiene debajo.
fn apartar_rama(f: &'static Funcion, apartadas: &mut Vec<Apartada>) -> Option<usize> {
    let vista = Vista { base: registro::publicadas(), nuevas: &[] };
    let mut tope = None;
    let mut actual = f.padre;
    while let Some(p) = actual {
        let puente = registro::funcion(p)?;
        let mut todas = true;
        for g in funciones() {
            if vista.desciende(g.indice, p) && apartar(g, apartadas).is_err() {
                todas = false;
                break;
            }
        }
        if !todas {
            break;
        }
        tope = Some(p);
        actual = puente.padre;
    }
    tope
}

/// Cambia el tamaño del BAR `bar`. Duerme.
pub fn cambiar(d: Direccion, bar: usize, tamano: u64) -> Result<(), Error> {
    if !tamano.is_power_of_two() || tamano < 1 << 20 {
        return Err(Error::ArgumentoInvalido);
    }
    let _topologia = caliente::tomar();
    let f = registro::en(d).ok_or(Error::NoEncontrado)?;
    let registro = registro_de(f, bar).ok_or(Error::NoSoportado)?;
    let n = tamano.trailing_zeros() - 20;
    if n > 27 || f.leer32(registro) & (1 << (n + 4)) == 0 {
        return Err(Error::NoSoportado);
    }
    let viejo = *f.bars().get(bar).ok_or(Error::FueraDeRango)?;
    if viejo.tamano == tamano {
        return Ok(());
    }
    // Los puentes de arriba, del más cercano a la raíz para abajo.
    let mut arriba: Vec<(&'static Funcion, Ventanas)> = Vec::new();
    let mut actual = f.padre.and_then(registro::funcion);
    while let Some(p) = actual {
        arriba.insert(0, (p, Ventanas::de(p)));
        actual = p.padre.and_then(registro::funcion);
    }
    let mut apartadas = Vec::new();
    let resultado = apartar(f, &mut apartadas).and_then(|()| {
        let control = f.leer32(registro + 4);
        f.escribir32(registro + 4, (control & !CONTROL_TAMANO) | (n << 8));
        if (f.leer32(registro + 4) & CONTROL_TAMANO) >> 8 != n {
            crate::error!("aparatos: {} BAR{}: no aceptó el tamaño {}", d, bar, Tamano(tamano));
            f.escribir32(registro + 4, control);
            return Err(Error::Hardware);
        }
        let hecho = acomodar(f, bar, viejo, tamano, &mut apartadas);
        if hecho.is_err() {
            f.escribir32(registro + 4, control);
            for (p, ventanas) in &arriba {
                ventanas.reponer_movidas(p);
            }
            for a in &apartadas {
                a.f.fijar_bars(a.bars);
                a.ventanas.reponer(a.f);
                for (k, b) in a.bars.iter().enumerate().take(a.f.cantidad_bars()) {
                    if b.asignado() {
                        super::pci::escribir_bar(a.f.direccion, k, b);
                    }
                }
            }
        }
        hecho
    });
    for a in &apartadas {
        if resultado.is_ok() {
            a.f.olvidar_tabla_msix();
        }
        a.f.modificar16(reg::COMANDO, !0, a.comando);
        if resultado.is_ok() {
            a.f.guardar_config();
            a.f.tardia.store(true, core::sync::atomic::Ordering::Relaxed);
        }
        a.f.estado.lock().reiniciando = false;
    }
    if resultado.is_ok() {
        let b = f.bars()[bar];
        crate::info!("aparatos: {} BAR{} pasó de {} a {}, en {:#x}", d, bar, Tamano(viejo.tamano), Tamano(tamano), b.direccion);
    }
    resultado
}

/// Busca lugar para el BAR con su tamaño nuevo.
fn acomodar(f: &'static Funcion, bar: usize, viejo: Bar, tamano: u64, apartadas: &mut Vec<Apartada>) -> Result<(), Error> {
    let mut bars = f.bars();
    bars[bar] = Bar { tamano, direccion: 0, ..viejo };
    f.fijar_bars(bars);
    let vista = Vista { base: registro::publicadas(), nuevas: &[] };
    let clase = Clase::de(&viejo);
    let alta = viejo.tipo == super::pci::TipoBar::Memoria64;
    let mut r = Reparto::nuevo(vista, f.padre, true).en_raiz(f.direccion.segmento, f.direccion.bus);
    let mismo = viejo.asignado()
        && viejo.direccion % tamano == 0
        && r.disponible(f.padre, clase, (viejo.direccion, viejo.direccion.saturating_add(tamano - 1)));
    let lugar = if mismo { Some(viejo.direccion) } else { r.conseguir(f.padre, clase, tamano, tamano, alta) };
    if let Some(d) = lugar
        && reparto::fijar_bar(f, bar, d)
    {
        caliente::anotar_puentes(&r.tocados);
        return Ok(());
    }
    // No cabe sin mover: se reparte de nuevo la rama que nadie usa.
    let tope = apartar_rama(f, apartadas).ok_or(Error::SinRecursos)?;
    let mut r = Reparto::nuevo(vista, Some(tope), true);
    let antes: usize = apartadas.iter().map(|a| a.bars.iter().filter(|b| b.asignado()).count()).sum();
    r.soltar_rama(tope, clase);
    r.repartir(Some(tope));
    let ahora: usize = apartadas.iter().map(|a| a.f.bars().iter().filter(|b| b.asignado()).count()).sum();
    if !f.bars()[bar].asignado() || ahora < antes {
        crate::aviso!("aparatos: {} BAR{}: no hay lugar para {}; queda como estaba", f.direccion, bar, Tamano(tamano));
        return Err(Error::SinRecursos);
    }
    caliente::anotar_puentes(&r.tocados);
    Ok(())
}
