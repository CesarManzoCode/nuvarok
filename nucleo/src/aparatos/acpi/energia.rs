//! Energía de un aparato ACPI: estados D0 a D3 con sus recursos de energía
//! (ACPI 6.5, 7.2 y 7.3) y el despertar por `_PRW`.
//!
//! Un recurso de energía lo comparten varios aparatos: se enciende con el
//! primero que lo necesita y se apaga con el último. Los aparatos que nadie
//! maneja no cuentan solos, pero si uno de ellos lo nombra en `_PR0` el
//! recurso no se apaga: podría estar trabajando.
//!
//! Los métodos se evalúan sin candados. Mientras un aparato o un recurso
//! está cambiando, quien quiera cambiarlo también espera con plazo.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use comun::aparatos_acpi::{PLAZO_EVALUAR_NS, energia as estados};
use comun::llamadas::Error;

use crate::acpi::aml::{self, Valor};
use crate::sinc::Candado;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Cuánto se espera un cambio en curso.
const PLAZO_CAMBIO_NS: i64 = 10_000_000_000;

#[derive(Default)]
struct Dispositivo {
    /// Último estado puesto (`estados::*`).
    estado: u32,
    cambiando: bool,
    /// Recursos que tiene tomados, en orden de encendido.
    recursos: Vec<String>,
}

#[derive(Default)]
struct Recurso {
    usos: u32,
    cambiando: bool,
}

struct Energia {
    dispositivos: BTreeMap<String, Dispositivo>,
    recursos: BTreeMap<String, Recurso>,
}

static ENERGIA: Candado<Energia> = Candado::new(Energia { dispositivos: BTreeMap::new(), recursos: BTreeMap::new() });
static CAMBIO: ColaEspera = ColaEspera::nueva();

/// Espera hasta que `ocupado` sea falso y corre `f` con el candado tomado.
fn cuando_libre<R>(ocupado: impl Fn(&Energia) -> bool, f: impl FnOnce(&mut Energia) -> R) -> Result<R, Error> {
    let plazo = crate::reloj::monotonico().saturating_add(PLAZO_CAMBIO_NS);
    let mut f = Some(f);
    loop {
        {
            let mut e = ENERGIA.lock();
            if !ocupado(&e)
                && let Some(f) = f.take()
            {
                return Ok(f(&mut e));
            }
        }
        CAMBIO.esperar_mientras(|| ocupado(&ENERGIA.lock()), plazo, Interrumpible::No)?;
    }
}

fn evaluar(ruta: &str, metodo: &str) -> Result<(), Error> {
    aml::evaluar_valor_en(ruta, metodo, &[], PLAZO_EVALUAR_NS)?;
    Ok(())
}

// --- Recursos de energía --------------------------------------------------------------------

fn recurso_cambiando(ruta: &str) -> impl Fn(&Energia) -> bool + '_ {
    move |e| e.recursos.get(ruta).is_some_and(|r| r.cambiando)
}

/// Suma un uso; el primero lo enciende.
fn tomar_recurso(ruta: &str) -> Result<(), Error> {
    let encender = cuando_libre(recurso_cambiando(ruta), |e| {
        let r = e.recursos.entry(String::from(ruta)).or_default();
        r.usos = r.usos.saturating_add(1);
        r.cambiando = r.usos == 1;
        r.cambiando
    })?;
    if !encender {
        return Ok(());
    }
    let encendido = matches!(aml::evaluar_valor_en(ruta, "_STA", &[], PLAZO_EVALUAR_NS), Ok(Valor::Entero(v)) if v & 1 != 0);
    let resultado = if encendido { Ok(()) } else { evaluar(ruta, "_ON") };
    {
        let mut e = ENERGIA.lock();
        if let Some(r) = e.recursos.get_mut(ruta) {
            r.cambiando = false;
            if resultado.is_err() {
                r.usos = r.usos.saturating_sub(1);
            }
        }
    }
    CAMBIO.despertar_todos();
    resultado
}

/// Resta un uso; el último lo apaga, salvo que lo use un aparato que nadie maneja.
fn soltar_recurso(ruta: &str) {
    let apagar = cuando_libre(recurso_cambiando(ruta), |e| match e.recursos.get_mut(ruta) {
        Some(r) if r.usos > 0 => {
            r.usos -= 1;
            r.cambiando = r.usos == 0;
            r.cambiando
        }
        _ => false,
    });
    match apagar {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            crate::error!("aparatos: el recurso de energía {} sigue cambiando ({:?}); queda encendido", ruta, e);
            return;
        }
    }
    let usuarios = aml::usuarios_de_recurso(ruta);
    let ajeno = {
        let e = ENERGIA.lock();
        usuarios.iter().any(|u| !e.dispositivos.contains_key(u))
    };
    if !ajeno && let Err(e) = evaluar(ruta, "_OFF") {
        crate::error!("aparatos: no se pudo apagar el recurso de energía {}: {:?}", ruta, e);
    }
    if let Some(r) = ENERGIA.lock().recursos.get_mut(ruta) {
        r.cambiando = false;
    }
    CAMBIO.despertar_todos();
}

/// Toma todos o ninguno, en su orden.
fn tomar_todos(lista: &[String]) -> Result<(), Error> {
    for (i, r) in lista.iter().enumerate() {
        if let Err(e) = tomar_recurso(r) {
            for ya in lista[..i].iter().rev() {
                soltar_recurso(ya);
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Las referencias a recursos de energía de `valores`, en orden de encendido.
fn ordenar(valores: &[Valor]) -> Vec<String> {
    let mut lista: Vec<(u16, String)> = valores
        .iter()
        .filter_map(|v| match v {
            Valor::Referencia(r) => aml::recurso_energia(r).map(|(_, orden)| (orden, r.clone())),
            _ => None,
        })
        .collect();
    lista.sort();
    lista.into_iter().map(|(_, r)| r).collect()
}

/// Los recursos que el aparato necesita en `estado`.
fn necesarios(ruta: &str, estado: u32) -> Result<Vec<String>, Error> {
    let nombre = match estado {
        estados::D0 => "_PR0",
        estados::D1 => "_PR1",
        estados::D2 => "_PR2",
        // Sin `_PR3` no se sabe qué lo mantiene en D3 caliente: se queda con
        // lo de D0. En D3 frío no se le deja nada.
        estados::D3_CALIENTE if aml::existe_en(ruta, "_PR3") => "_PR3",
        estados::D3_CALIENTE => "_PR0",
        _ => return Ok(Vec::new()),
    };
    if !aml::existe_en(ruta, nombre) {
        return Ok(Vec::new());
    }
    match aml::evaluar_valor_en(ruta, nombre, &[], PLAZO_EVALUAR_NS)? {
        Valor::Paquete(p) => Ok(ordenar(&p)),
        _ => Err(Error::FormatoInvalido),
    }
}

// --- Aparatos -----------------------------------------------------------------------------

/// `true` si se le puede cambiar la energía.
fn gobernable(ruta: &str) -> bool {
    ["_PS0", "_PS3", "_PR0", "_PR3"].iter().any(|n| aml::existe_en(ruta, n))
}

fn estado_del_aparato(ruta: &str) -> Option<u32> {
    if !aml::existe_en(ruta, "_PSC") {
        return None;
    }
    match aml::evaluar_valor_en(ruta, "_PSC", &[], PLAZO_EVALUAR_NS) {
        Ok(Valor::Entero(v)) => u32::try_from(v).ok().filter(|&v| v <= estados::D3_FRIO),
        _ => None,
    }
}

/// `orden::ENERGIA_LEER`.
pub fn leer(ruta: &str) -> u32 {
    estado_del_aparato(ruta)
        .or_else(|| ENERGIA.lock().dispositivos.get(ruta).map(|d| d.estado))
        .unwrap_or(estados::D0)
}

/// `orden::ENERGIA`: lleva el aparato a `nuevo`. Entre dos estados de ahorro
/// pasa por D0, que es la única salida que define la especificación.
pub fn cambiar(ruta: &str, nuevo: u32) -> Result<(), Error> {
    if nuevo > estados::D3_FRIO {
        return Err(Error::ArgumentoInvalido);
    }
    if !gobernable(ruta) {
        return if nuevo == estados::D0 { Ok(()) } else { Err(Error::NoSoportado) };
    }
    let conocido = ENERGIA.lock().dispositivos.contains_key(ruta);
    let inicial = if conocido { estados::D0 } else { estado_del_aparato(ruta).unwrap_or(estados::D0) };
    let ocupado = |e: &Energia| e.dispositivos.get(ruta).is_some_and(|d| d.cambiando);
    let (nuevo_en_lista, actual, tiene) = cuando_libre(ocupado, |e| {
        // Un aparato no puede estar más despierto que el que lo contiene.
        let padre_dormido = e
            .dispositivos
            .iter()
            .any(|(r, d)| d.estado > estados::D0 && ruta.strip_prefix(r.as_str()).is_some_and(|x| x.starts_with('.')));
        if padre_dormido && nuevo == estados::D0 {
            return Err(Error::EstadoIncorrecto);
        }
        let primera = !e.dispositivos.contains_key(ruta);
        let d = e.dispositivos.entry(String::from(ruta)).or_default();
        if primera {
            d.estado = inicial;
        }
        d.cambiando = true;
        Ok((primera, d.estado, d.recursos.clone()))
    })??;
    let mut paso = (actual, tiene);
    let resultado = (|| -> Result<(), Error> {
        if nuevo_en_lista {
            // Lo que ya usaba pasa a estar contado.
            let lista = necesarios(ruta, paso.0)?;
            tomar_todos(&lista)?;
            paso.1 = lista;
        }
        if paso.0 != estados::D0 && nuevo != estados::D0 && paso.0 != nuevo {
            transicion(ruta, &mut paso, estados::D0)?;
        }
        if paso.0 != nuevo || nuevo_en_lista {
            transicion(ruta, &mut paso, nuevo)?;
        }
        Ok(())
    })();
    {
        let mut e = ENERGIA.lock();
        if resultado.is_err() && nuevo_en_lista && paso.1.is_empty() {
            // No quedó nada contado: la próxima vez se empieza de nuevo.
            e.dispositivos.remove(ruta);
        } else if let Some(d) = e.dispositivos.get_mut(ruta) {
            d.estado = paso.0;
            d.recursos = paso.1;
            d.cambiando = false;
        }
    }
    CAMBIO.despertar_todos();
    resultado
}

/// Un cambio directo: enciende lo que falta, corre `_PSx` y apaga lo que sobra.
fn transicion(ruta: &str, paso: &mut (u32, Vec<String>), nuevo: u32) -> Result<(), Error> {
    let lista = necesarios(ruta, nuevo)?;
    let metodo = match nuevo {
        estados::D0 => "_PS0",
        estados::D1 => "_PS1",
        estados::D2 => "_PS2",
        _ => "_PS3",
    };
    let con_metodo = aml::existe_en(ruta, metodo);
    if !con_metodo && matches!(nuevo, estados::D1 | estados::D2) {
        return Err(Error::NoSoportado);
    }
    tomar_todos(&lista)?;
    if con_metodo && let Err(e) = evaluar(ruta, metodo) {
        for r in lista.iter().rev() {
            soltar_recurso(r);
        }
        return Err(e);
    }
    let viejos = core::mem::replace(&mut paso.1, lista);
    paso.0 = nuevo;
    for r in viejos.iter().rev() {
        soltar_recurso(r);
    }
    Ok(())
}

// --- Despertar ----------------------------------------------------------------------------

/// Arma (`activo`) o desarma el despertar del sistema por el `_PRW` del
/// aparato: sus recursos de energía, `_DSW` o `_PSW`, y su GPE.
pub fn despertar(ruta: &str, activo: bool) -> Result<(), Error> {
    if !aml::existe_en(ruta, "_PRW") {
        return Err(Error::NoSoportado);
    }
    let prw = aml::evaluar_valor_en(ruta, "_PRW", &[], PLAZO_EVALUAR_NS)?;
    let paquete = prw.como_paquete().ok_or(Error::FormatoInvalido)?;
    // Con hardware reducido, o si despierta un pin, no hay GPE.
    let gpe = match paquete.first() {
        Some(Valor::Entero(n)) => u32::try_from(*n).ok(),
        Some(Valor::Paquete(_)) => {
            crate::aviso!("aparatos: el _PRW de {} usa un bloque GPE propio, que no se atiende", ruta);
            return Err(Error::NoSoportado);
        }
        _ => None,
    };
    let mas_hondo = paquete.get(1).and_then(Valor::como_entero).ok_or(Error::FormatoInvalido)?.min(5) as u8;
    let recursos = ordenar(paquete.get(2..).unwrap_or(&[]));
    if activo {
        tomar_todos(&recursos)?;
        if let Err(e) = avisar_al_aparato(ruta, true, mas_hondo).and_then(|()| match gpe {
            Some(n) => crate::energia::armar_despertador(ruta, n, mas_hondo),
            None => Ok(()),
        }) {
            let _ = avisar_al_aparato(ruta, false, 0);
            for r in recursos.iter().rev() {
                soltar_recurso(r);
            }
            return Err(e);
        }
        return Ok(());
    }
    crate::energia::desarmar_despertador(ruta);
    let resultado = avisar_al_aparato(ruta, false, 0);
    for r in recursos.iter().rev() {
        soltar_recurso(r);
    }
    resultado
}

/// `_DSW(activo, estado S, estado D)`, o `_PSW(activo)` en firmware viejo.
fn avisar_al_aparato(ruta: &str, activo: bool, mas_hondo: u8) -> Result<(), Error> {
    let activo_v = Valor::Entero(u64::from(activo));
    if aml::existe_en(ruta, "_DSW") {
        let estado_d = if activo { leer(ruta).min(estados::D3_CALIENTE) } else { 0 };
        let argumentos = [activo_v, Valor::Entero(u64::from(mas_hondo)), Valor::Entero(u64::from(estado_d))];
        aml::evaluar_valor_en(ruta, "_DSW", &argumentos, PLAZO_EVALUAR_NS)?;
    } else if aml::existe_en(ruta, "_PSW") {
        aml::evaluar_valor_en(ruta, "_PSW", &[activo_v], PLAZO_EVALUAR_NS)?;
    }
    Ok(())
}
