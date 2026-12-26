//! Cambio de modo: aparatos (módems, adaptadores) que arrancan haciéndose pasar
//! por un disco de instalación. Se les manda lo que los hace volver como lo que
//! son; se desenchufan solos y el bus los publica de nuevo (I-104).

use alloc::format;

use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto, tipo};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, espera};
use scsi::datos::Inquiry;

use crate::modo_tabla::TABLA;

const PLAZO_MS: u32 = 3000;

/// Qué texto tiene que llevar el aparato para que la fila sea la suya: varios
/// comparten identificador.
#[derive(Clone, Copy, Debug)]
pub enum Filtro {
    Ninguno,
    UsbFabricante(&'static str),
    UsbProducto(&'static str),
    ScsiFabricante(&'static str),
    ScsiModelo(&'static str),
    ScsiRevision(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub enum Cambio {
    /// La expulsión de la norma a las unidades 0 y 1, y lo que se agregue.
    Expulsar(&'static [&'static [u8; 31]]),
    /// CBW propios, en orden.
    Mensajes(&'static [&'static [u8; 31]]),
    Huawei,
    HuaweiAlterno,
    HuaweiAntiguo,
    Option,
    Sierra,
}

const fn cifra(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("cifra que no es hexadecimal"),
    }
}

/// Los 31 bytes de un CBW escrito en 62 cifras (se evalúa al compilar).
pub const fn hex(texto: &[u8]) -> [u8; 31] {
    assert!(texto.len() == 62, "un CBW son 31 bytes");
    let mut b = [0u8; 31];
    let mut i = 0;
    while i < 31 {
        b[i] = cifra(texto[2 * i]) << 4 | cifra(texto[2 * i + 1]);
        i += 1;
    }
    b
}

const fn cbw(texto: &str) -> [u8; 31] {
    hex(texto.as_bytes())
}

/// Permitir sacar el medio y expulsarlo, en las unidades 0 y 1.
const EXPULSION: [[u8; 31]; 4] = [
    cbw("5553424387654321000000000000061e000000000000000000000000000000"),
    cbw("5553424397654321000000000000061b000000020000000000000000000000"),
    cbw("5553424387654321000000000001061e000000000000000000000000000000"),
    cbw("5553424397654321000000000001061b000000020000000000000000000000"),
];
const HUAWEI: [u8; 31] = cbw("55534243123456780000000000000011062000000101000100000000000000");
const HUAWEI_ALTERNO: [u8; 31] = cbw("55534243123456780000000000000011063000000000010000000000000000");
const OPTION: [u8; 31] = cbw("55534243123456780000000000000601000000000000000000000000000000");

/// Manda un CBW y lee su respuesta. Que el aparato se vaya a media orden es lo
/// esperado.
fn mandar(usb: &dyn AparatoUsb, entrada: u8, salida: u8, mensaje: &[u8]) -> Result<(), Fallo> {
    if let Err(f) = usb.escribir(salida, mensaje, PLAZO_MS) {
        if f.causa == Causa::Rechazado {
            usb.despejar(salida)?;
            return usb.escribir(salida, mensaje, PLAZO_MS);
        }
        return Err(f);
    }
    let mut csw = [0u8; 13];
    match usb.leer(entrada, &mut csw, PLAZO_MS) {
        Ok(_) => Ok(()),
        Err(f) if f.causa == Causa::Rechazado => usb.despejar(entrada),
        Err(f) if f.causa == Causa::PlazoVencido => Ok(()),
        Err(f) => Err(f),
    }
}

/// Lo que dice el aparato de sí mismo por SCSI, para las filas que lo piden.
fn preguntar(usb: &dyn AparatoUsb, entrada: u8, salida: u8) -> Option<Inquiry> {
    let orden = hex(b"55534243000000002400000080000612000000240000000000000000000000");
    usb.escribir(salida, &orden, PLAZO_MS).ok()?;
    let mut datos = [0u8; 36];
    let n = usb.leer(entrada, &mut datos, PLAZO_MS).ok()?;
    let mut csw = [0u8; 13];
    usb.leer(entrada, &mut csw, PLAZO_MS).ok()?;
    Inquiry::leer(datos.get(..n)?)
}

/// Si el aparato está en la tabla, le cambia el modo y devuelve `true`.
pub fn cambiar(usb: &dyn AparatoUsb, interfaz: &Interfaz, diario: &mut Diario) -> Result<bool, Fallo> {
    let (vid, pid) = (usb.fabricante(), usb.producto());
    if !TABLA.iter().any(|f| f.0 == vid && f.1 == pid) {
        return Ok(false);
    }
    let punto = |entrada| interfaz.punto(TipoPunto::Bulk, entrada).map(|p| p.direccion);
    let (Some(entrada), Some(salida)) = (punto(true), punto(false)) else {
        return Ok(false);
    };
    let (fabricante, producto, _) = usb.textos();
    let mut inquiry = None;
    let mut elegido = None;
    for fila in TABLA.iter().filter(|f| f.0 == vid && f.1 == pid) {
        let mut scsi = |dato: fn(&Inquiry) -> &str, buscado: &str| {
            let i = inquiry.get_or_insert_with(|| preguntar(usb, entrada, salida));
            i.as_ref().is_some_and(|i| dato(i).contains(buscado))
        };
        let es = match fila.2 {
            Filtro::Ninguno => true,
            Filtro::UsbFabricante(t) => fabricante.contains(t),
            Filtro::UsbProducto(t) => producto.contains(t),
            Filtro::ScsiFabricante(t) => scsi(|i| &i.fabricante, t),
            Filtro::ScsiModelo(t) => scsi(|i| &i.modelo, t),
            Filtro::ScsiRevision(t) => scsi(|i| &i.revision, t),
        };
        if es {
            elegido = Some(fila.3);
            break;
        }
    }
    // Ninguna fila es la suya: es un aparato de almacenamiento corriente.
    let Some(cambio) = elegido else { return Ok(false) };
    diario.avisar(format!("{:04x}:{:04x} está como disco de instalación: se le cambia el modo ({:?})", vid, pid, cambio));
    let control = |clase: u8, pedido: u8| {
        let p = Pedido { tipo: clase | tipo::APARATO, pedido, valor: 1, indice: 0 };
        match usb.control_salida(p, &[], PLAZO_MS) {
            // Al irse puede dejar sin contestar el pedido.
            Err(f) if !matches!(f.causa, Causa::Rechazado | Causa::Ausente) => Err(f),
            _ => Ok(()),
        }
    };
    let mandar_todos = |mensajes: &[&[u8; 31]]| {
        for m in mensajes {
            match mandar(usb, entrada, salida, *m) {
                Ok(()) => {}
                Err(f) if f.causa == Causa::Ausente => break,
                Err(f) => return Err(f.en("cambiando el modo")),
            }
        }
        Ok(())
    };
    match cambio {
        Cambio::Expulsar(extra) => {
            let [a, b, c, d] = &EXPULSION;
            mandar_todos(&[a, b, c, d])?;
            espera::pausa_ms(100);
            mandar_todos(extra)?;
        }
        Cambio::Mensajes(m) => mandar_todos(m)?,
        Cambio::Huawei => mandar_todos(&[&HUAWEI])?,
        Cambio::HuaweiAlterno => mandar_todos(&[&HUAWEI_ALTERNO])?,
        Cambio::Option => mandar_todos(&[&OPTION])?,
        // SET_FEATURE (3) estándar, valor 1.
        Cambio::HuaweiAntiguo => control(tipo::ESTANDAR, 3)?,
        // Pedido 0x0b del fabricante, valor 1.
        Cambio::Sierra => control(tipo::FABRICANTE, 0x0b)?,
    }
    Ok(true)
}
