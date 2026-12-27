//! Los paquetes que van en el blanqueo: qué imagen es (AVI), de qué fabricante
//! es la extensión y los metadatos de HDR. En HDMI se escriben en los registros
//! de la cabeza; en DisplayPort los manda el RM hasta Ada.

use controlador::pci::mmio::Registros;
use controlador::{Fallo, espera};

use crate::chip::Generacion;
use crate::datos::Datos;
use crate::imagen::salida::Ordenes;

/// Un paquete armado: cabecera de tres bytes, suma y datos.
type Paquete = [u8; 32];

fn palabra(b: &[u8]) -> u32 {
    b.iter().rev().fold(0, |v, x| v << 8 | u32::from(*x))
}

fn base(cabeza: u32) -> usize {
    0x6f_0000 + cabeza as usize * 0x400
}

/// Escribe de a 7 bytes desde la suma: cuatro en una palabra y tres en otra.
fn partes(r: &Registros, en: usize, datos: &[u8], cuantas: usize) {
    for n in 0..cuantas {
        let trozo = datos.get(n * 7..).unwrap_or(&[]);
        let (bajo, alto) = trozo.split_at(trozo.len().min(4));
        r.escribir32(en + n * 8, palabra(bajo));
        r.escribir32(en + n * 8 + 4, palabra(&alto[..alto.len().min(3)]));
    }
}

/// Qué imagen va por el cable.
pub fn avi(r: &Registros, cabeza: u32, p: Option<&Paquete>) {
    let en = base(cabeza);
    r.cambiar32(en, 1, 0);
    let Some(p) = p else { return };
    r.escribir32(en + 8, palabra(&p[..3]));
    partes(r, en + 0xc, &p[3..17], 2);
    r.cambiar32(en, 0, 1);
}

/// El paquete del fabricante o el de HDR: hasta Ada comparten el lugar.
fn unico(r: &Registros, cabeza: u32, p: Option<&Paquete>) {
    let en = base(cabeza) + 0x100;
    r.cambiar32(en, 1 << 16 | 1, 0);
    let Some(p) = p else { return };
    r.escribir32(en + 8, palabra(&p[..3]));
    partes(r, en + 0xc, &p[3..], 4);
    r.cambiar32(en, 0, 1);
}

/// Uno de los lugares generales de Blackwell: 0 para DisplayPort, 1 el del
/// fabricante y 2 el de HDR.
fn general(r: &Registros, cabeza: u32, lugar: u32, p: Option<(&[u8], &[u8])>) -> Result<(), Fallo> {
    let en = base(cabeza);
    let control = en + 0x130 + lugar as usize * 8;
    r.cambiar32(control, 1, 0);
    espera::bits("que la cabeza suelte un paquete", 2_000_000, 1 << 22, 0, || r.leer32(control))?;
    let Some((cabecera, datos)) = p else { return Ok(()) };
    r.escribir32(control, 1 << 23);
    r.escribir32(en + 0x3f0, lugar);
    r.escribir32(en + 0x3f4, palabra(cabecera));
    for n in 0..8 {
        let trozo = datos.get(n * 4..).unwrap_or(&[]);
        r.escribir32(en + 0x3f4, palabra(&trozo[..trozo.len().min(4)]));
    }
    r.escribir32(control + 4, 0);
    r.escribir32(control, lugar << 6 | 1);
    // Sin adelantar el sonido a estos paquetes.
    r.escribir32(en + 0x3f8, 2);
    Ok(())
}

/// El del fabricante y el de HDR por HDMI. Hasta Ada solo cabe uno, y va el de HDR.
pub fn extras(r: &Registros, g: Generacion, cabeza: u32, fabricante: Option<&Paquete>, hdr: Option<&Paquete>) -> Result<(), Fallo> {
    if g < Generacion::Gb20x {
        unico(r, cabeza, hdr.or(fabricante));
        return Ok(());
    }
    // Aquí la suma es el primer dato, y la cabecera ocupa una palabra.
    general(r, cabeza, 1, fabricante.map(|p| (&p[..3], &p[3..])))?;
    general(r, cabeza, 2, hdr.map(|p| (&p[..3], &p[3..])))
}

/// Los metadatos de HDR por DisplayPort; `sigue` en falso manda uno solo, el
/// que dice que se volvió al rango normal.
pub fn hdr_dp(o: &Ordenes, g: Generacion, cabeza: u32, id: u32, cabecera: &[u8; 4], datos: &[u8; 32], sigue: bool) -> Result<(), Fallo> {
    if g >= Generacion::Gb20x {
        return general(&o.0.rm.b.r, cabeza, 0, Some((cabecera, datos)));
    }
    let control = 1 | u32::from(!sigue) << 2 | 1 << 8;
    let mut p = Datos::nuevos(0x3c).con(&[(4, id), (8, control), (0xc, 32), (0x10, cabeza)]);
    p.poner(0x15, cabecera);
    p.poner(0x19, &datos[..28]);
    o.dar(0x73_0288, &p).map_err(|f| f.en("mandar los metadatos de HDR")).map(|_| ())
}

/// Deja una cabeza sin paquetes.
pub fn quitar(r: &Registros, g: Generacion, cabeza: u32) -> Result<(), Fallo> {
    avi(r, cabeza, None);
    extras(r, g, cabeza, None, None)?;
    if g >= Generacion::Gb20x { general(r, cabeza, 0, None) } else { Ok(()) }
}
