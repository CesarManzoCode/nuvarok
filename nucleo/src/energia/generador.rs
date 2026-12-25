//! Aparatos generadores de eventos (ACPI0013, ACPI 6.5, 5.6.9): los eventos
//! del firmware por interrupciones comunes, en vez de los GPE. Son los de
//! las plataformas de hardware reducido, aunque cualquiera puede tenerlos.
//!
//! Cada línea del `_CRS` tiene un hilo: espera, evalúa `_EVT(línea)` (o
//! `_Exx`/`_Lxx` si los hay), saca las notificaciones y confirma. Así el AML
//! corre siempre en un hilo y una línea por nivel queda cerrada hasta que su
//! método la atendió.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use comun::aparatos_acpi::PLAZO_EVALUAR_NS;
use comun::llamadas::{Error, PLAZO_INFINITO};
use comun::recursos_acpi::{Polaridad, Recurso, recursos};

use crate::acpi::aml::{self, Valor};
use crate::aparatos::InterrupcionUsuario;
use crate::sinc::Una;

const HID_GENERADOR: &str = "ACPI0013";

/// Rutas de los que se atienden.
static RUTAS: Una<Vec<String>> = Una::new();

struct Linea {
    ruta: String,
    metodo: String,
    /// `_EVT` recibe el número de la línea.
    argumento: Option<u32>,
    interrupcion: Arc<InterrupcionUsuario>,
}

/// `true` si `ruta` es un generador de eventos (lo atiende el núcleo).
pub fn es_generador_de_eventos(ruta: &str) -> bool {
    RUTAS.intentar_obtener().is_some_and(|r| r.iter().any(|x| x == ruta))
}

pub fn iniciar() {
    let rutas = aml::aparatos_con_id(&[HID_GENERADOR]);
    let _ = RUTAS.iniciar(rutas.clone());
    for ruta in &rutas {
        match armar(ruta) {
            Ok(n) => crate::info!("energía: {} atiende {} líneas de eventos", ruta, n),
            Err(e) => crate::error!("energía: no se pudo atender el generador de eventos {}: {:?}", ruta, e),
        }
    }
}

fn armar(ruta: &str) -> Result<usize, Error> {
    let crs = aml::evaluar_valor_en(ruta, "_CRS", &[], PLAZO_EVALUAR_NS)?;
    let plantilla = crs.como_bufer().ok_or(Error::FormatoInvalido)?;
    let mut armadas = 0;
    for r in recursos(plantilla) {
        let r = r.map_err(|_| Error::FormatoInvalido)?;
        let Recurso::Interrupcion { modo, lineas, .. } = r else { continue };
        for gsi in lineas.iterar() {
            let propio = format!("_{}{:02X}", if modo.flanco { 'E' } else { 'L' }, gsi);
            let (metodo, argumento) = if gsi <= 0xFF && aml::existe_en(ruta, &propio) {
                (propio, None)
            } else {
                (String::from("_EVT"), Some(gsi))
            };
            let creada = crate::aparatos::interrupcion::linea_declarada(
                gsi,
                !modo.flanco,
                modo.polaridad == Polaridad::Baja,
                !modo.compartida,
            );
            let interrupcion = match creada {
                Ok(i) => i,
                Err(e) => {
                    crate::error!("energía: la línea {} de {} no se pudo tomar: {:?}", gsi, ruta, e);
                    continue;
                }
            };
            let linea = Box::new(Linea { ruta: String::from(ruta), metodo, argumento, interrupcion });
            // El hilo vive para siempre y es el único dueño de la línea.
            let dato = Box::into_raw(linea) as usize;
            if let Err(e) = crate::tareas::hilo_del_nucleo("generador-acpi", hilo, dato) {
                // SEGURIDAD: el hilo no llegó a existir; nadie más tiene el puntero.
                let linea = unsafe { Box::from_raw(dato as *mut Linea) };
                linea.interrupcion.revocar();
                return Err(e);
            }
            armadas += 1;
        }
    }
    Ok(armadas)
}

fn hilo(dato: usize) {
    // SEGURIDAD: lo dejó `armar` para este hilo, que es su único dueño.
    let linea = unsafe { Box::from_raw(dato as *mut Linea) };
    loop {
        match linea.interrupcion.esperar(PLAZO_INFINITO) {
            Ok(_) => {}
            Err(Error::Interrumpido) => continue,
            Err(e) => {
                crate::error!("energía: {} deja de atender sus eventos: {:?}", linea.ruta, e);
                return;
            }
        }
        let argumento = linea.argumento.map(|n| [Valor::Entero(u64::from(n))]);
        let argumentos = argumento.as_ref().map_or(&[][..], |a| &a[..]);
        if let Err(e) = aml::evaluar_valor_en(&linea.ruta, &linea.metodo, argumentos, PLAZO_EVALUAR_NS) {
            crate::error!("energía: {}.{} falló: {}", linea.ruta, linea.metodo, e);
        }
        super::revisar_notificaciones();
        if let Err(e) = linea.interrupcion.confirmar() {
            crate::error!("energía: no se pudo volver a abrir una línea de {}: {:?}", linea.ruta, e);
        }
    }
}
