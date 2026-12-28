//! Despertar al equipo desde una función PCI cuyo `_PRW` no está en ella.
//!
//! La línea de una tarjeta en su ranura suele describirla el firmware en el
//! puente del que cuelga, o en el puente raíz. El dueño de la función pide
//! despertar pasando PME_En de 0 a 1 (Conventional PCI Power Management 1.2,
//! 3.2.4); al dormir, el núcleo sube por los puentes hasta el primero con
//! `_PRW`, lo arma para ese sueño y lo desarma al volver. Una función cuyo
//! propio aparato de ACPI tiene `_PRW` no pasa por aquí: lo arma su dueño.

use alloc::string::String;
use alloc::vec::Vec;

use comun::aparatos_acpi::{InfoAparatoAcpi, tiene};

use super::acpi::energia;
use super::funciones;
use super::pci::{Funcion, pm};
use super::registro;
use crate::acpi::aml;
use crate::sinc::Candado;

/// Los puentes armados para el sueño en curso.
static ARMADOS: Candado<Vec<String>> = Candado::new(Vec::new());

/// Dónde está el `_PRW` que sirve a una función.
enum Linea<'a> {
    /// En su propio aparato.
    Propia,
    Puente(&'a str),
    Ninguna,
}

/// Su dueño pidió despertar y PME_En sigue puesto.
fn pide(f: &Funcion) -> bool {
    let pidio = {
        let e = f.estado.lock();
        e.entregado && !e.retirado && e.pide_despertar
    };
    pidio && f.caps.pm.is_some_and(|o| matches!(f.leer16(o + pm::CONTROL), v if v != u16::MAX && v & pm::PME_HABILITADA != 0))
}

fn buscar<'a>(f: &Funcion, lista: &'a [InfoAparatoAcpi]) -> Linea<'a> {
    let de = |f: &Funcion| {
        let direccion = u64::from(f.direccion.empacada());
        lista.iter().find(|a| a.tiene & tiene::PCI != 0 && a.funcion_pci == direccion)
    };
    let con_prw = |a: &InfoAparatoAcpi| a.tiene & tiene::PRW != 0;
    let mut arriba = de(f);
    if arriba.is_some_and(con_prw) {
        return Linea::Propia;
    }
    // Por el árbol PCI: un puente intermedio puede no estar en ACPI.
    let mut padre = f.padre;
    while let Some(p) = padre.and_then(registro::funcion) {
        if let Some(a) = de(p) {
            if con_prw(a) {
                return Linea::Puente(a.ruta());
            }
            arriba = Some(a);
        }
        padre = p.padre;
    }
    // El puente del anfitrión no es una función: es el padre en ACPI.
    while let Some(a) = arriba.and_then(|a| lista.get(a.padre as usize)) {
        if con_prw(a) {
            return Linea::Puente(a.ruta());
        }
        arriba = Some(a);
    }
    Linea::Ninguna
}

/// Arma lo que hace falta para dormir en `estado` (0 = reposo activo). Con los
/// programas ya conformes; contexto de hilo. Si ninguna función lo pide, no
/// evalúa nada.
pub fn armar(estado: u8) {
    let piden: Vec<&'static Funcion> = funciones().filter(|f| pide(f)).collect();
    if piden.is_empty() {
        return;
    }
    let lista = match aml::aparatos() {
        Ok(l) => l,
        Err(e) => {
            crate::error!("aparatos: no se pudo buscar qué puentes despiertan al equipo: {}", e);
            return;
        }
    };
    for f in piden {
        let ruta = match buscar(f, &lista) {
            Linea::Propia => continue,
            Linea::Puente(r) => r,
            Linea::Ninguna => {
                crate::aviso!("aparatos: {} pide despertar al equipo y ni ella ni sus puentes tienen _PRW", f.direccion);
                continue;
            }
        };
        // Otra función del mismo puente, o el dueño del puente, ya lo armó.
        let ya = ARMADOS.lock().iter().any(|r| r == ruta) || crate::energia::alcance_despertador(ruta).is_some();
        if !ya {
            if let Err(e) = energia::despertar(ruta, true) {
                crate::aviso!("aparatos: no se pudo armar {} para que {} despierte al equipo: {:?}", ruta, f.direccion, e);
                continue;
            }
            ARMADOS.lock().push(String::from(ruta));
        }
        match crate::energia::alcance_despertador(ruta) {
            Some(hondo) if hondo < estado => crate::aviso!(
                "aparatos: {} no despertará al equipo desde S{}: {} solo llega a S{}",
                f.direccion,
                estado,
                ruta,
                hondo
            ),
            _ => crate::info!("aparatos: {} puede despertar al equipo por {}", f.direccion, ruta),
        }
    }
}

/// Deshace `armar` al volver, o si no se durmió.
pub fn desarmar() {
    let armados = core::mem::take(&mut *ARMADOS.lock());
    for ruta in &armados {
        if let Err(e) = energia::despertar(ruta, false) {
            crate::aviso!("aparatos: no se pudo desarmar el despertar de {}: {:?}", ruta, e);
        }
    }
}
