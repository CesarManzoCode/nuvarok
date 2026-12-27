//! Módulo de los módems USB que hablan MBIM (USB-IF, MBIM 1.0): órdenes
//! encapsuladas en la interfaz de control y datos en bloques NTB por bulk.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;

use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto};
use controlador::familias::modem::{ControladorModem, Habla, Modem};
use controlador::{Contexto, Fallo, Regla};
use modem_usb::modem_usb::{Armado, bulk, preparar_ntb};
use modem_usb::{Encapsulado, Marco, ModemUsb};

controlador::modulo! {
    nombre: "ctl-modem-usb-mbim",
    familia: Modem,
    reglas: &[
        Regla::usb_interfaz(0x02, 0x0e, 0x00),
        // Los que ofrecen MBIM en una alternativa de una interfaz NCM.
        Regla::usb_interfaz(0x02, 0x0d, 0x00).preferencia(-10),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// Interfaz de comunicaciones, subclase MBIM.
fn es_mbim(i: &Interfaz) -> bool {
    i.clase == 0x02 && i.subclase == 0x0e
}

/// Del descriptor funcional MBIM (tipo 0x24, subtipo 0x1b): el mensaje de
/// control más largo.
fn maximo_control(i: &Interfaz) -> Option<u16> {
    let d = i.descriptores().find(|d| d.get(1) == Some(&0x24) && d.get(2) == Some(&0x1b))?;
    Some(u16::from_le_bytes([*d.get(5)?, *d.get(6)?]))
}

/// Del descriptor de unión (subtipo 0x06): la interfaz de datos.
fn interfaz_de_datos(i: &Interfaz) -> Option<u8> {
    i.descriptores().find(|d| d.get(1) == Some(&0x24) && d.get(2) == Some(&0x06)).and_then(|d| d.get(4).copied())
}

/// Busca MBIM en las otras configuraciones del aparato y la pone. Solo se puede
/// cuando el aparato entero es de este controlador.
fn cambiar_de_configuracion(ap: &mut dyn AparatoUsb) -> Result<bool, Fallo> {
    let (aparato, actual) = ap.descriptores();
    let cuantas = aparato.get(17).copied().unwrap_or(1).min(8);
    for indice in 0..cuantas {
        // GET_DESCRIPTOR de configuración (USB 2.0, 9.4.3).
        let pedido = Pedido { tipo: 0, pedido: 6, valor: 0x0200 | u16::from(indice), indice: 0 };
        let mut d = [0u8; 4096];
        let n = ap.control_entrada(pedido, &mut d, 2000)?.min(d.len());
        let Some(&valor) = d.get(5) else { continue };
        if actual.get(5) == Some(&valor) {
            continue;
        }
        let mut resto = &d[..n];
        while let Some(&largo) = resto.first() {
            let Some((uno, sigue)) = resto.split_at_checked(usize::from(largo).max(2)) else { break };
            // Descriptor de interfaz (4) de comunicaciones, subclase MBIM.
            if uno.get(1) == Some(&4) && uno.get(5) == Some(&0x02) && uno.get(6) == Some(&0x0e) {
                ap.configurar(valor)?;
                return Ok(true);
            }
            resto = sigue;
        }
    }
    Ok(false)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorModem>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut ap = aparato.usb()?;
    let mut todas = ap.interfaces();
    let mut primera = todas.first().map(|i| i.numero);
    if !todas.iter().any(|i| Some(i.numero) == primera && es_mbim(i)) && cambiar_de_configuracion(ap.as_mut())? {
        diario.anotar(alloc::string::String::from("MBIM estaba en otra configuración USB"));
        todas = ap.interfaces();
        primera = todas.iter().find(|i| es_mbim(i)).map(|i| i.numero);
    }
    let control = todas
        .iter()
        .find(|i| Some(i.numero) == primera && es_mbim(i))
        .ok_or_else(|| Fallo::no_soportado("una interfaz NCM sin MBIM"))?
        .clone();
    if control.alternativa != 0 {
        ap.alternar(control.numero, control.alternativa)?;
    }
    let datos = interfaz_de_datos(&control).unwrap_or_else(|| control.numero.saturating_add(1));
    if !ap.interfaces().iter().any(|i| i.numero == datos) {
        ap.tomar_interfaz(datos)?;
    }
    let todas = ap.interfaces();
    // La alternativa de MBIM es la del protocolo 2; la 1 suele ser NCM.
    let con_bulk = |i: &&Interfaz| i.numero == datos && i.punto(TipoPunto::Bulk, true).is_some();
    let alternativa = todas
        .iter()
        .filter(con_bulk)
        .find(|i| i.protocolo == 0x02)
        .or_else(|| todas.iter().find(con_bulk))
        .ok_or_else(|| Fallo::protocolo("la interfaz de datos no tiene dos puntos bulk"))?;
    let puntos = bulk(alternativa).ok_or_else(|| Fallo::protocolo("falta un punto bulk de datos"))?;
    let alternativa = alternativa.alternativa;
    // Los ajustes NTB van con la interfaz de datos sin puntos.
    ap.alternar(datos, 0)?;
    let (parametros, corto) = preparar_ntb(ap.as_ref(), control.numero, &mut diario)?;
    let maximo = maximo_control(&control).unwrap_or(512);
    diario.anotar(format!(
        "MBIM: control de {} bytes, NTB de hasta {} de entrada y {} de salida",
        maximo, parametros.max_entrada, parametros.max_salida
    ));
    let control = Encapsulado::nuevo(&control, usize::from(maximo))?;
    Ok(Box::new(ModemUsb::nuevo(Armado {
        aparato: ap,
        avisos,
        diario,
        control,
        habla: Habla::Mbim,
        puntos,
        datos_en: (datos, alternativa),
        marco: Marco::Ntb { parametros, corto, secuencia: 0 },
        con_dtr: false,
    })?))
}
