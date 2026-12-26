//! Bulk-Only Transport 1.0 (USB-IF), una orden a la vez.
//!
//! CBW por el bulk de salida, datos, y CSW de 13 bytes por el de entrada. Un
//! STALL en los datos o en el CSW se despeja y se lee el CSW; un CSW que no
//! vale, un error de fase o un plazo hacen la recuperación por reinicio del
//! protocolo y, si tampoco, reinician el puerto (BOT 1.0, 5.3.4 y 6.7).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto, tipo};
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use controlador::{Causa, Fallo};
use scsi::{Resultado, Traslado, estado};

use crate::Rarezas;
use crate::transporte::{Transporte, fallo_usb};

const FIRMA_CBW: u32 = 0x4342_5355;
const FIRMA_CSW: u32 = 0x5342_5355;
const LARGO_CBW: usize = 31;
const LARGO_CSW: usize = 13;
const PEDIDO_REINICIO: u8 = 0xff;
const PEDIDO_MAX_LUN: u8 = 0xfe;
const PLAZO_CONTROL_MS: u32 = 5000;

pub struct Bot {
    usb: Box<dyn AparatoUsb>,
    interfaz: u8,
    entrada: u8,
    salida: u8,
    etiqueta: u32,
    rarezas: Rarezas,
    notas: Vec<String>,
    recuperaciones: u32,
}

/// Cómo terminó el intercambio, antes de pedir el sentido.
struct Fin {
    estado: u8,
    resto: u32,
}

impl Bot {
    /// Sobre la interfaz `i` (subclase cualquiera, protocolo 0x50), ya alternada.
    /// Si no tiene los dos puntos bulk devuelve el aparato con el fallo.
    pub fn nuevo(usb: Box<dyn AparatoUsb>, i: &Interfaz, rarezas: Rarezas) -> Result<Bot, Fallo> {
        let punto = |entrada| i.punto(TipoPunto::Bulk, entrada).map(|p| p.direccion);
        let (Some(entrada), Some(salida)) = (punto(true), punto(false)) else {
            return Err(Fallo::protocolo(format!("la interfaz {} de almacenamiento no tiene sus dos puntos bulk", i.numero)));
        };
        Ok(Bot { usb, interfaz: i.numero, entrada, salida, etiqueta: 0, rarezas, notas: Vec::new(), recuperaciones: 0 })
    }

    fn recuperar(&mut self, por: &str) -> Result<(), Fallo> {
        self.recuperaciones = self.recuperaciones.saturating_add(1);
        self.notas.push(format!("recuperación por reinicio de Bulk-Only: {}", por));
        let p = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido: PEDIDO_REINICIO, valor: 0, indice: u16::from(self.interfaz) };
        let suave = self
            .usb
            .control_salida(p, &[], PLAZO_CONTROL_MS)
            .and_then(|()| self.usb.despejar(self.entrada))
            .and_then(|()| self.usb.despejar(self.salida));
        match suave {
            Ok(()) => Ok(()),
            Err(f) if f.causa == Causa::Ausente => Err(f),
            Err(f) => {
                self.notas.push(format!("el reinicio del protocolo falló ({}): se reinicia el puerto", f.texto));
                self.usb.reiniciar()
            }
        }
    }

    /// Falló el transporte: recupera y entrega el fallo con lo que pasó.
    fn abortar(&mut self, paso: &str, f: Fallo) -> FalloOrden {
        let mut o = fallo_usb(paso, f);
        if o.clase != ClaseFallo::Ausente {
            if let Err(r) = self.recuperar(&o.texto) {
                o.texto = format!("{}; la recuperación también falló: {}", o.texto, r.texto);
            }
        }
        o
    }

    fn leer_csw(&mut self, plazo_ms: u32) -> Result<[u8; LARGO_CSW], Fallo> {
        let mut csw = [0u8; LARGO_CSW];
        let mut leer = |u: &dyn AparatoUsb, punto| u.leer(punto, &mut csw, plazo_ms);
        let mut n = leer(&*self.usb, self.entrada);
        // Un paquete vacío de más, o un STALL: se lee otra vez.
        match &n {
            Ok(0) => n = leer(&*self.usb, self.entrada),
            Err(f) if f.causa == Causa::Rechazado => {
                self.usb.despejar(self.entrada)?;
                n = leer(&*self.usb, self.entrada);
            }
            _ => {}
        }
        match n? {
            LARGO_CSW => Ok(csw),
            n => Err(Fallo::protocolo(format!("un CSW de {} bytes", n))),
        }
    }

    fn intercambiar(&mut self, lun: u8, cdb: &[u8], mut datos: Traslado<'_>, plazo_ms: u32) -> Result<Fin, FalloOrden> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("Bulk-Only no lleva un CDB de {} bytes", cdb.len())));
        }
        let (largo, hacia_equipo) = match &datos {
            Traslado::Ninguno => (0, false),
            Traslado::Leer(b) => (b.len(), true),
            Traslado::Escribir(b) => (b.len(), false),
        };
        let pedido = u32::try_from(largo).map_err(|_| FalloOrden::nuevo(ClaseFallo::Argumento, "más de 4 GiB en una orden"))?;
        self.etiqueta = self.etiqueta.wrapping_add(1);
        let mut cbw = [0u8; LARGO_CBW];
        cbw[0..4].copy_from_slice(&FIRMA_CBW.to_le_bytes());
        cbw[4..8].copy_from_slice(&self.etiqueta.to_le_bytes());
        cbw[8..12].copy_from_slice(&pedido.to_le_bytes());
        cbw[12] = if hacia_equipo { 0x80 } else { 0 };
        cbw[13] = lun & 0xf;
        cbw[14] = cdb.len() as u8;
        cbw[15..15 + cdb.len()].copy_from_slice(cdb);
        if let Err(f) = self.usb.escribir(self.salida, &cbw, plazo_ms) {
            return Err(self.abortar("enviando el CBW", f));
        }
        let mut movidos = 0;
        let mut adelantado = None;
        match &mut datos {
            Traslado::Leer(b) if !b.is_empty() => match self.usb.leer(self.entrada, b, plazo_ms) {
                Ok(n) => {
                    movidos = n;
                    // Algún aparato se salta los datos y manda ya el CSW.
                    if n == LARGO_CSW && largo > LARGO_CSW && b.starts_with(&FIRMA_CSW.to_le_bytes()) {
                        let mut csw = [0u8; LARGO_CSW];
                        csw.copy_from_slice(&b[..LARGO_CSW]);
                        b[..LARGO_CSW].fill(0);
                        adelantado = Some(csw);
                        movidos = 0;
                    }
                }
                Err(f) if f.causa == Causa::Rechazado => {
                    if let Err(f) = self.usb.despejar(self.entrada) {
                        return Err(self.abortar("despejando tras los datos", f));
                    }
                }
                Err(f) => return Err(self.abortar("leyendo los datos", f)),
            },
            Traslado::Escribir(b) if !b.is_empty() => match self.usb.escribir(self.salida, b, plazo_ms) {
                Ok(()) => movidos = largo,
                Err(f) if f.causa == Causa::Rechazado => {
                    if let Err(f) = self.usb.despejar(self.salida) {
                        return Err(self.abortar("despejando tras los datos", f));
                    }
                }
                Err(f) => return Err(self.abortar("escribiendo los datos", f)),
            },
            _ => {}
        }
        let csw = match adelantado {
            Some(c) => c,
            None => match self.leer_csw(plazo_ms) {
                Ok(c) => c,
                Err(f) => return Err(self.abortar("leyendo el CSW", f)),
            },
        };
        let palabra = |d: usize| u32::from_le_bytes([csw[d], csw[d + 1], csw[d + 2], csw[d + 3]]);
        let (firma, etiqueta, residuo, fin) = (palabra(0), palabra(4), palabra(8), csw[12]);
        // La firma no se exige: hay aparatos que ponen otra, pero la etiqueta sí.
        if etiqueta != self.etiqueta || fin > 2 {
            let texto = format!("CSW no válido: firma {:#010x}, etiqueta {:#x} (se mandó {:#x}), estado {}", firma, etiqueta, self.etiqueta, fin);
            return Err(self.abortar("leyendo el CSW", Fallo::protocolo(texto)));
        }
        if fin == 2 {
            return Err(self.abortar("Bulk-Only", Fallo::protocolo("el aparato contestó error de fase")));
        }
        let no_movidos = u32::try_from(largo.saturating_sub(movidos)).unwrap_or(u32::MAX);
        let resto = if self.rarezas.ignorar_residuo { no_movidos } else { no_movidos.max(residuo.min(pedido)) };
        Ok(Fin { estado: fin, resto })
    }
}

impl Transporte for Bot {
    fn nombre(&self) -> &'static str {
        "Bulk-Only"
    }

    fn aparato(&self) -> &dyn AparatoUsb {
        &*self.usb
    }

    fn unidades(&mut self) -> Vec<u8> {
        if self.rarezas.un_lun {
            return vec![0];
        }
        let p = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido: PEDIDO_MAX_LUN, valor: 0, indice: u16::from(self.interfaz) };
        let mut b = [0u8; 1];
        let maximo = match self.usb.control_entrada(p, &mut b, PLAZO_CONTROL_MS) {
            Ok(1) if b[0] <= 0x0f => b[0],
            Ok(_) => 0,
            // Muchos contestan STALL: tienen una sola.
            Err(f) => {
                self.notas.push(format!("Get Max LUN no contestó ({}): se usa la unidad 0", f.texto));
                0
            }
        };
        (0..=maximo).collect()
    }

    fn ejecutar(&mut self, lun: u8, cdb: &[u8], mut datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let represtado = match &mut datos {
            Traslado::Ninguno => Traslado::Ninguno,
            Traslado::Leer(b) => Traslado::Leer(b),
            Traslado::Escribir(b) => Traslado::Escribir(b),
        };
        let fin = self.intercambiar(lun, cdb, represtado, plazo_ms)?;
        if fin.estado == 0 {
            return Ok(Resultado { estado: estado::BIEN, sentido: Vec::new(), resto: fin.resto });
        }
        // Falló: el sentido se pide aparte, y se pierde con la orden siguiente.
        let mut sentido = vec![0u8; 18];
        let pedir = [0x03, 0, 0, 0, 18, 0];
        let r = self.intercambiar(lun, &pedir, Traslado::Leer(&mut sentido), PLAZO_CONTROL_MS)?;
        sentido.truncate(if r.estado == 0 { sentido.len().saturating_sub(r.resto as usize) } else { 0 });
        Ok(Resultado { estado: estado::REVISAR, sentido, resto: fin.resto })
    }

    fn reiniciar(&mut self, _lun: u8) -> Result<(), Fallo> {
        self.recuperar("pedido de reiniciar la unidad")
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        if self.usb.ausente() {
            return Err(Fallo::ausente("el aparato USB"));
        }
        self.usb.reanudar()?;
        Ok(Vec::new())
    }

    fn describir(&self) -> String {
        format!(
            "Bulk-Only en la interfaz {} (entrada {:#04x}, salida {:#04x}), {} recuperaciones",
            self.interfaz, self.entrada, self.salida, self.recuperaciones
        )
    }

    fn notas(&mut self) -> Vec<String> {
        core::mem::take(&mut self.notas)
    }
}
