//! Funciones virtuales (SR-IOV, capacidad extendida 0x0010).
//!
//! `cambiar` crea o quita las funciones virtuales de una función física. Cada
//! una entra al registro como cualquier otra: con su DeviceID ante la IOMMU, su
//! grupo, sus BAR y sus interrupciones, y se entrega con `AparatoObtener`.
//!
//! Los BAR de las virtuales se programan en la capacidad de la física: un BAR
//! por índice, con todas las copias seguidas, y se decodifican con el bit MSE.
//! Una virtual no tiene BAR propios en su cabecera, ni INTx, y su fabricante
//! lee todo unos (PCIe Base 9.3.4.1): de la física sale el fabricante y de la
//! capacidad, el aparato.
//!
//! La cantidad solo se puede cambiar con todas apagadas: pasar de una a otra
//! distinta de cero es quitarlas y crearlas de nuevo.

use alloc::vec::Vec;

use comun::llamadas::{Error, InfoFuncionesVirtuales};

use super::aparato::responde;
use super::pci::{self, Bar, Direccion, Funcion, Identidad, TipoBar, comando, reg};
use super::registro::{self, Vista};
use super::reparto::{Clase, Reparto};
use super::{caliente, ecam, funcion, funciones};
use crate::memoria::PAGINA;
use crate::tareas::espera::dormir_ns;

/// Registros de la capacidad.
mod sriov {
    pub const CONTROL: u16 = 0x08;
    pub const HABILITAR: u16 = 1 << 0;
    pub const MEMORIA: u16 = 1 << 3;
    pub const JERARQUIA_ARI: u16 = 1 << 4;
    pub const TOTAL: u16 = 0x0E;
    pub const CANTIDAD: u16 = 0x10;
    pub const DESPLAZAMIENTO: u16 = 0x14;
    pub const PASO: u16 = 0x16;
    pub const APARATO: u16 = 0x1A;
    pub const PAGINAS_ADMITIDAS: u16 = 0x1C;
    pub const PAGINA_SISTEMA: u16 = 0x20;
    pub const BAR: u16 = 0x24;
}

/// Lo que tardan en responder después de encenderlas, y la espera después de
/// apagarlas (PCIe Base 9.3.3.3.1).
const ESPERA_ENCENDER_NS: u64 = 100_000_000;
const ESPERA_APAGAR_NS: u64 = 1_000_000_000;

fn fisica(d: Direccion) -> Result<(&'static Funcion, u16), Error> {
    let f = registro::en(d).ok_or(Error::NoEncontrado)?;
    if f.virtual_de.is_some() {
        return Err(Error::NoSoportado);
    }
    if f.ausente() || !responde(f) {
        return Err(Error::NoEncontrado);
    }
    Ok((f, f.caps.sriov.ok_or(Error::NoSoportado)?))
}

fn de(f: &Funcion) -> Vec<&'static Funcion> {
    funciones().filter(|v| v.virtual_de == Some(f.indice)).collect()
}

/// `AparatoVirtuales` sin cambiar nada.
pub fn consultar(d: Direccion) -> Result<InfoFuncionesVirtuales, Error> {
    let (f, o) = fisica(d)?;
    Ok(InfoFuncionesVirtuales {
        direccion: d.empacada(),
        total: f.leer16(o + sriov::TOTAL),
        activas: de(f).len() as u16,
        aparato: f.leer16(o + sriov::APARATO),
        desplazamiento: f.leer16(o + sriov::DESPLAZAMIENTO),
        paso: f.leer16(o + sriov::PASO),
        _relleno: 0,
    })
}

/// Deja `cantidad` funciones virtuales en la física `d`. Duerme.
pub fn cambiar(d: Direccion, cantidad: u64) -> Result<(), Error> {
    let mut t = caliente::tomar();
    let (f, o) = fisica(d)?;
    let total = f.leer16(o + sriov::TOTAL);
    let n = u16::try_from(cantidad).ok().filter(|&n| n <= total).ok_or(Error::FueraDeRango)?;
    let hay = de(f);
    if hay.len() == usize::from(n) {
        return Ok(());
    }
    if !hay.is_empty() {
        quitar(f, o, &hay)?;
    }
    if n == 0 {
        return Ok(());
    }
    if f.leer16(o + sriov::CONTROL) & sriov::HABILITAR != 0 {
        // Las encendió el firmware y el núcleo no las conoce.
        crate::aviso!("aparatos: {} ya tenía funciones virtuales encendidas; se apagan primero", d);
        apagar(f, o);
    }
    let nuevas = crear(f, o, n).inspect_err(|_| apagar(f, o))?;
    let hechas = caliente::publicar(&mut t, nuevas).len();
    crate::info!("aparatos: {} tiene {} funciones virtuales", d, hechas);
    if hechas != usize::from(n) {
        return Err(Error::SinRecursos);
    }
    Ok(())
}

fn apagar(f: &Funcion, o: u16) {
    f.modificar16(o + sriov::CONTROL, sriov::HABILITAR | sriov::MEMORIA, 0);
    dormir_ns(ESPERA_APAGAR_NS);
    f.escribir16(o + sriov::CANTIDAD, 0);
}

/// Quita todas; `Ocupado`, sin tocar ninguna, si alguien usa alguna.
fn quitar(f: &Funcion, o: u16, hay: &[&'static Funcion]) -> Result<(), Error> {
    for (k, v) in hay.iter().enumerate() {
        let mut est = v.estado.lock();
        if est.entregado || est.reiniciando || est.bar_viva() {
            drop(est);
            for w in &hay[..k] {
                w.estado.lock().saliendo = false;
            }
            return Err(Error::Ocupado);
        }
        est.saliendo = true;
    }
    for v in hay {
        v.apagar_bus_maestro();
    }
    apagar(f, o);
    for &v in hay {
        caliente::sacar(v);
    }
    Ok(())
}

/// Mide el BAR `k` de las virtuales (con MSE apagado): lo que ocupa una.
fn medir(f: &Funcion, registro: u16, queda_otro: bool) -> Bar {
    let original = f.leer32(registro);
    f.escribir32(registro, u32::MAX);
    let mascara = f.leer32(registro);
    f.escribir32(registro, original);
    // Bit 0: E/S, que una función virtual no puede tener.
    if mascara == 0 || mascara == u32::MAX || original & 1 != 0 {
        return Bar::default();
    }
    let precargable = original & (1 << 3) != 0;
    if (original >> 1) & 0b11 == 0b10 {
        if !queda_otro {
            return Bar::default();
        }
        let original_alto = f.leer32(registro + 4);
        f.escribir32(registro + 4, u32::MAX);
        let mascara_alta = f.leer32(registro + 4);
        f.escribir32(registro + 4, original_alto);
        let m = (u64::from(mascara_alta) << 32) | u64::from(mascara & !0xF);
        return Bar {
            tipo: TipoBar::Memoria64,
            direccion: (u64::from(original_alto) << 32) | u64::from(original & !0xF),
            tamano: (!m).wrapping_add(1),
            precargable,
        };
    }
    let m = 0xFFFF_FFFF_0000_0000 | u64::from(mascara & !0xF);
    Bar { tipo: TipoBar::Memoria32, direccion: u64::from(original & !0xF), tamano: (!m).wrapping_add(1), precargable }
}

/// Programa y enciende `n` virtuales; las devuelve sin publicar.
fn crear(f: &'static Funcion, o: u16, n: u16) -> Result<Vec<Funcion>, Error> {
    let d = f.direccion;
    // Con reenvío ARI arriba, las virtuales pueden usar los 256 números del
    // bus. Cambia el desplazamiento y el paso: va antes de leerlos. El bit
    // solo existe en la primera función física.
    if d.funcion == 0 && f.padre.and_then(funcion).is_some_and(super::enumeracion::reenvia_ari) {
        f.modificar16(o + sriov::CONTROL, 0, sriov::JERARQUIA_ARI);
    }
    if f.leer32(o + sriov::PAGINAS_ADMITIDAS) & 1 == 0 {
        crate::error!("aparatos: las funciones virtuales de {} no admiten páginas de 4 KiB", d);
        return Err(Error::NoSoportado);
    }
    f.escribir32(o + sriov::PAGINA_SISTEMA, 1);
    f.escribir16(o + sriov::CANTIDAD, n);
    let desplazamiento = f.leer16(o + sriov::DESPLAZAMIENTO);
    let paso = f.leer16(o + sriov::PASO);
    if desplazamiento == 0 || (n > 1 && paso == 0) {
        crate::error!("aparatos: {} dice desplazamiento {} y paso {} para {} virtuales", d, desplazamiento, paso, n);
        return Err(Error::Hardware);
    }
    let mut direcciones = Vec::new();
    direcciones.try_reserve_exact(usize::from(n)).map_err(|_| Error::SinMemoria)?;
    for k in 0..u32::from(n) {
        let id = u32::from(d.id_aparato()) + u32::from(desplazamiento) + k * u32::from(paso);
        direcciones.push(Direccion::desde_id(d.segmento, u16::try_from(id).map_err(|_| Error::SinRecursos)?));
    }
    reservar_buses(f, &direcciones)?;

    let base = registro::publicadas();
    let vista = Vista { base, nuevas: &[] };
    let mut reparto = Reparto::nuevo(vista, f.padre, false).en_raiz(d.segmento, d.bus);
    let mut bars = [Bar::default(); 6];
    let mut k = 0;
    while k < 6 {
        let registro = o + sriov::BAR + 4 * k as u16;
        let mut b = medir(f, registro, k < 5);
        if b.tamano == 0 {
            k += 1;
            continue;
        }
        if !b.tamano.is_power_of_two() {
            crate::error!("aparatos: el BAR{} de las virtuales de {} mide {:#x}, que no es potencia de 2", k, d, b.tamano);
            return Err(Error::Hardware);
        }
        b.tamano = b.tamano.max(PAGINA);
        let todas = b.tamano.checked_mul(u64::from(n)).ok_or(Error::SinRecursos)?;
        let clase = Clase::de(&b);
        let alta = b.tipo == TipoBar::Memoria64;
        let como_esta = (b.direccion, b.direccion.saturating_add(todas - 1));
        let sirve = b.direccion != 0
            && b.direccion % b.tamano == 0
            && !reparto.reservado.iter().any(|x| x.0 <= como_esta.1 && como_esta.0 <= x.1)
            && reparto.disponible(f.padre, clase, como_esta);
        if !sirve {
            let Some(lugar) = reparto.conseguir(f.padre, clase, todas, b.tamano, alta) else {
                crate::aviso!("aparatos: no hay lugar para el BAR{} de {} virtuales de {} ({})", k, n, d, pci::Tamano(todas));
                caliente::anotar_puentes(&reparto.tocados);
                return Err(Error::SinRecursos);
            };
            b.direccion = lugar;
            f.escribir32(registro, lugar as u32);
            if alta {
                f.escribir32(registro + 4, (lugar >> 32) as u32);
            }
        }
        reparto.reservado.push((b.direccion, b.direccion + (todas - 1)));
        bars[k] = b;
        if alta {
            bars[k + 1].tipo = TipoBar::Superior;
            k += 1;
        }
        k += 1;
    }
    caliente::anotar_puentes(&reparto.tocados);

    f.modificar16(o + sriov::CONTROL, 0, sriov::HABILITAR | sriov::MEMORIA);
    dormir_ns(ESPERA_ENCENDER_NS);
    let aparato = f.leer16(o + sriov::APARATO);
    let mut nuevas = Vec::new();
    nuevas.try_reserve_exact(usize::from(n)).map_err(|_| Error::SinMemoria)?;
    for (k, &v) in direcciones.iter().enumerate() {
        ecam::mapear_bus(v.segmento, v.bus)?;
        let mut esperado = 0;
        while ecam::leer32(v, reg::REVISION) == u32::MAX {
            if esperado >= ESPERA_APAGAR_NS {
                crate::error!("aparatos: la función virtual {} de {} no responde", v, d);
                return Err(Error::Hardware);
            }
            dormir_ns(10_000_000);
            esperado += 10_000_000;
        }
        nuevas.push(leer(f, v, aparato, base + k, &bars, k as u64));
    }
    Ok(nuevas)
}

/// La función virtual número `k`, que está en `d`.
fn leer(f: &Funcion, d: Direccion, aparato: u16, indice: usize, bars: &[Bar; 6], k: u64) -> Funcion {
    let mut v = Funcion::nueva(d);
    v.indice = indice;
    v.fabricante = f.fabricante;
    v.aparato = aparato;
    v.revision = ecam::leer8(d, reg::REVISION);
    v.clase = f.clase;
    v.subclase = f.subclase;
    v.interfaz = f.interfaz;
    v.subsistema_fabricante = f.subsistema_fabricante;
    v.subsistema = ecam::leer16(d, reg::SUBSISTEMA);
    v.multifuncion = f.multifuncion;
    v.padre = f.padre;
    v.virtual_de = Some(f.indice);
    v.caps = pci::leer_capacidades(d);
    v.identidad = Identidad {
        ids: u32::from(v.fabricante) | (u32::from(aparato) << 16),
        clase: ecam::leer32(d, reg::REVISION),
        subsistema: u32::from(v.subsistema_fabricante) | (u32::from(v.subsistema) << 16),
        serie: None,
    };
    v.fijar_bars(bars.map(|b| if b.asignado() { Bar { direccion: b.direccion + k * b.tamano, ..b } } else { b }));
    v.modificar16(reg::COMANDO, comando::BUS_MAESTRO, 0);
    v
}

/// Comprueba que cada virtual cae en un número de función libre y que el
/// puente de arriba deja pasar sus buses, ensanchándolo si hace falta.
fn reservar_buses(f: &'static Funcion, direcciones: &[Direccion]) -> Result<(), Error> {
    let d = f.direccion;
    for v in direcciones {
        if registro::en(*v).is_some() {
            crate::error!("aparatos: la función virtual {} de {} caería sobre una que ya existe", v, d);
            return Err(Error::Hardware);
        }
    }
    let ultimo = direcciones.iter().map(|v| v.bus).max().unwrap_or(d.bus);
    if ultimo == d.bus {
        return Ok(());
    }
    let puente = f.padre.and_then(funcion);
    if let Some(p) = puente
        && let Some((_, u)) = p.buses_puente()
        && ultimo > u
    {
        caliente::ensanchar(p, u16::from(ultimo - u));
    }
    let alcanza = match puente {
        Some(p) => p.buses_puente().is_some_and(|(_, u)| ultimo <= u),
        None => ultimo <= super::reparto::ultimo_bus(d.segmento, d.bus),
    };
    let chocan = funciones().any(|g| {
        g.direccion.segmento == d.segmento
            && g.padre == f.padre
            && g.buses_puente().is_some_and(|(s, u)| direcciones.iter().any(|v| s <= v.bus && v.bus <= u))
    });
    if !alcanza || chocan {
        crate::aviso!("aparatos: las funciones virtuales de {} necesitan hasta el bus {:02x} y no está libre", d, ultimo);
        return Err(Error::SinRecursos);
    }
    Ok(())
}
