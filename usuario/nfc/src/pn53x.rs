//! Los chips PN53x de NXP (PN532, PN533, el de PaSoRi y el del ACR122): sus
//! tramas y sus órdenes. El transporte (USB, CCID o puerto serie) lo pone quien
//! los usa, por `Enlace53x`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::periferico::{Etiqueta, InfoNfc, LectorNfc, TipoEtiqueta};
use controlador::{Causa, Fallo};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

use crate::emulacion::Tipo4;

/// El primer byte de lo que va al chip y de lo que contesta.
const HACIA_EL_CHIP: u8 = 0xd4;
const DEL_CHIP: u8 = 0xd5;

const PROBAR_VERSION: u8 = 0x02;
const PONER_PARAMETROS: u8 = 0x12;
const SAM: u8 = 0x14;
/// Orden propia de Sony, para PaSoRi.
const PASORI_REINICIAR: u8 = 0x18;
const RF: u8 = 0x32;
const INTERCAMBIAR: u8 = 0x40;
const ATRAVESAR: u8 = 0x42;
const LISTAR: u8 = 0x4a;
const SOLTAR: u8 = 0x52;
const DESTINO_INICIAR: u8 = 0x8c;
const DESTINO_RECIBIR: u8 = 0x86;
const DESTINO_MANDAR: u8 = 0x8e;

/// Más datos por venir, en el número de destino y en el estado.
const MAS: u8 = 0x40;
const TROZO: usize = 240;
const MAX_RESPUESTA: usize = 65_538;
const PLAZO_MS: u32 = 1_000;

pub const ACK: [u8; 6] = [0x00, 0x00, 0xff, 0x00, 0xff, 0x00];

/// La trama normal (o extendida) de una orden.
pub fn trama(codigo: u8, datos: &[u8]) -> Vec<u8> {
    let largo = datos.len() + 2;
    let mut t = alloc::vec![0x00, 0x00, 0xff];
    if largo <= 0xff {
        t.extend_from_slice(&[largo as u8, (largo as u8).wrapping_neg()]);
    } else {
        let [a, b] = (largo as u16).to_be_bytes();
        t.extend_from_slice(&[0xff, 0xff, a, b, a.wrapping_add(b).wrapping_neg()]);
    }
    t.extend_from_slice(&[HACIA_EL_CHIP, codigo]);
    t.extend_from_slice(datos);
    let suma = datos.iter().fold(HACIA_EL_CHIP.wrapping_add(codigo), |s, &b| s.wrapping_add(b));
    t.extend_from_slice(&[suma.wrapping_neg(), 0x00]);
    t
}

#[derive(Debug, PartialEq, Eq)]
pub enum Trama {
    Ack,
    /// El chip no entendió la orden.
    Error,
    /// Los datos, desde el TFI.
    Datos(Vec<u8>),
}

/// Saca la primera trama de `b` y cuántos bytes ocupó; `None` si todavía no
/// está entera. Lo que no es una trama se descarta.
pub fn leer_trama(b: &[u8]) -> (Option<Result<Trama, ()>>, usize) {
    let Some(inicio) = b.windows(2).position(|p| p == [0x00, 0xff]) else {
        // Puede ser la primera mitad del comienzo.
        return (None, b.len().saturating_sub(1));
    };
    let r = &b[inicio + 2..];
    let [l, lcs, ref resto @ ..] = *r else { return (None, inicio) };
    let consumido = |n: usize| (inicio + 2 + n).min(b.len());
    if (l, lcs) == (0x00, 0xff) {
        return (Some(Ok(Trama::Ack)), consumido(2));
    }
    let (largo, cabecera) = if (l, lcs) == (0xff, 0xff) {
        let [a, c, s, ..] = *resto else { return (None, inicio) };
        if a.wrapping_add(c).wrapping_add(s) != 0 {
            return (Some(Err(())), consumido(2));
        }
        (usize::from(u16::from_be_bytes([a, c])), 5)
    } else {
        if l.wrapping_add(lcs) != 0 {
            return (Some(Err(())), consumido(2));
        }
        (usize::from(l), 2)
    };
    // Datos y su comprobación.
    let Some(cuerpo) = r.get(cabecera..cabecera + largo + 1) else { return (None, inicio) };
    let fin = consumido(cabecera + largo + 1);
    if cuerpo.iter().fold(0u8, |s, &x| s.wrapping_add(x)) != 0 {
        return (Some(Err(())), fin);
    }
    let datos = &cuerpo[..largo];
    if datos == [0x7f] {
        return (Some(Ok(Trama::Error)), fin);
    }
    (Some(Ok(Trama::Datos(datos.to_vec()))), fin)
}

/// Los datos de la respuesta a `codigo`, sin `D5 codigo+1`.
pub fn respuesta(codigo: u8, mut datos: Vec<u8>) -> Result<Vec<u8>, Fallo> {
    if datos.len() < 2 || datos[0] != DEL_CHIP || datos[1] != codigo.wrapping_add(1) {
        return Err(Fallo::protocolo(format!("el chip NFC contestó otra cosa a la orden {:#04x}", codigo)));
    }
    datos.drain(..2);
    Ok(datos)
}

pub trait Enlace53x: Send + Sync {
    /// Manda la orden y espera su respuesta (sin `D5 codigo+1`). Con el plazo
    /// vencido la abandona y falla con `PlazoVencido`.
    fn orden(&self, codigo: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Pn532,
    Pn533,
    /// El PaSoRi de Sony con un PN533 dentro.
    PaSoRi,
    Acr122,
}

struct Estado {
    /// El tipo de la etiqueta activada.
    activa: Option<TipoEtiqueta>,
    /// El byte IC de la versión: 0x32 es un PN532.
    ic: u8,
    version: String,
}

pub struct Pn53x<E: Enlace53x> {
    enlace: E,
    chip: Chip,
    estado: Mutex<Estado>,
}

fn estado_bien(r: &[u8]) -> Result<u8, Fallo> {
    let &s = r.first().ok_or_else(|| Fallo::protocolo("el chip NFC contestó sin estado"))?;
    match s & 0x3f {
        0 => Ok(s),
        0x01 => Err(Fallo::plazo("que la etiqueta conteste")),
        e => Err(Fallo::nuevo(Causa::Rechazado, format!("el chip NFC dice error {:#04x}", e))),
    }
}

impl<E: Enlace53x> Pn53x<E> {
    pub fn nuevo(enlace: E, chip: Chip) -> Result<Pn53x<E>, Fallo> {
        let v = enlace.orden(PROBAR_VERSION, &[], PLAZO_MS)?;
        let [ic, ver, rev, ..] = v[..] else { return Err(Fallo::protocolo("el chip NFC no dice su versión")) };
        let estado = Estado { activa: None, ic, version: format!("PN5{:02X} {}.{}", ic, ver, rev) };
        let p = Pn53x { enlace, chip, estado: Mutex::new(estado) };
        p.configurar()?;
        Ok(p)
    }

    /// Lo que hay que ponerle al arrancar y al reanudar.
    pub fn configurar(&self) -> Result<(), Fallo> {
        if self.chip == Chip::Pn532 {
            // Sin SAM; hace falta para que salga del reposo.
            self.enlace.orden(SAM, &[0x01], PLAZO_MS)?;
        }
        // Un intento por activación: esperar es cosa de `buscar`.
        self.enlace.orden(RF, &[0x05, 0x02, 0x01, 0x00], PLAZO_MS)?;
        // Plazos de 102,4 ms y 204,8 ms.
        self.enlace.orden(RF, &[0x02, 0x0b, 0x0b, 0x0c], PLAZO_MS)?;
        if self.chip == Chip::PaSoRi {
            let _ = self.enlace.orden(PASORI_REINICIAR, &[0x01], PLAZO_MS);
            self.enlace.orden(RF, &[0x82, 0x08, 0x01, 0x08], PLAZO_MS)?;
            let _ = self.enlace.orden(PASORI_REINICIAR, &[0x01], PLAZO_MS);
        }
        // ATR_RES y RATS automáticos.
        self.enlace.orden(PONER_PARAMETROS, &[0x14], PLAZO_MS)?;
        self.campo(false)
    }

    fn campo(&self, encendido: bool) -> Result<(), Fallo> {
        // Con RFCA automático.
        self.enlace.orden(RF, &[0x01, 0x02 | u8::from(encendido)], PLAZO_MS)?;
        Ok(())
    }

    pub fn enlace(&self) -> &E {
        &self.enlace
    }

    fn es_pn532(&self) -> bool {
        self.estado.tomar().ic == 0x32
    }

    /// Una pasada con una modulación.
    fn listar(&self, datos: &[u8], tipo: u8) -> Result<Option<Etiqueta>, Fallo> {
        let r = match self.enlace.orden(LISTAR, datos, PLAZO_MS) {
            Ok(r) => r,
            Err(f) if f.causa == Causa::PlazoVencido => return Ok(None),
            Err(f) => return Err(f),
        };
        match r.split_first() {
            Some((&n, resto)) if n >= 1 => Ok(interpretar(tipo, resto)),
            _ => Ok(None),
        }
    }

    fn pasada(&self) -> Result<Option<Etiqueta>, Fallo> {
        // Máximo un destino; la modulación y, según ella, datos de arranque.
        if let Some(e) = self.listar(&[1, 0x00], 0)? {
            return Ok(Some(e));
        }
        for velocidad in [0x01, 0x02] {
            // SENSF_REQ para cualquier sistema, pidiendo su código.
            if let Some(e) = self.listar(&[1, velocidad, 0x00, 0xff, 0xff, 0x01, 0x00], 1)? {
                return Ok(Some(e));
            }
        }
        if matches!(self.chip, Chip::Pn532 | Chip::Pn533) {
            // AFI 0: cualquiera. Algún PN532 no sabe el tipo B.
            match self.listar(&[1, 0x03, 0x00], 3) {
                Ok(Some(e)) => return Ok(Some(e)),
                Ok(None) => {}
                Err(f) if f.causa == Causa::Rechazado => {}
                Err(f) => return Err(f),
            }
        }
        self.listar(&[1, 0x04], 4)
    }

    fn emular_en(&self, tipo4: &mut Tipo4, limite: Instante) -> Result<(), Fallo> {
        let falta = |limite: Instante| limite.duracion_desde(Instante::ahora()).como_ms().min(600_000) as u32;
        // Pasivo y solo PICC de 14443-4.
        let mut d = alloc::vec![0x05, 0x04, 0x00];
        // Tres bytes del NFCID1: el chip les antepone 0x08.
        let t = nv::tiempo::monotonico() as u64;
        d.extend_from_slice(&t.to_le_bytes()[..3]);
        // SAK: cumple 14443-4.
        d.push(0x20);
        // FeliCa (18) y NFCID3 (10) sin usar; sin bytes generales ni históricos.
        d.extend_from_slice(&[0; 28]);
        d.extend_from_slice(&[0, 0]);
        while !limite.vencido() {
            match self.enlace.orden(DESTINO_INICIAR, &d, falta(limite).max(1)) {
                Ok(_) => {}
                Err(f) if f.causa == Causa::PlazoVencido => return Ok(()),
                Err(f) => return Err(f),
            }
            // Hasta que el lector se aleje.
            loop {
                let Ok(r) = self.enlace.orden(DESTINO_RECIBIR, &[], falta(limite).clamp(1, 2_000)) else { break };
                if estado_bien(&r).is_err() {
                    break;
                }
                let contesta = tipo4.responder(r.get(1..).unwrap_or_default());
                let Ok(r) = self.enlace.orden(DESTINO_MANDAR, &contesta, PLAZO_MS) else { break };
                if estado_bien(&r).is_err() {
                    break;
                }
            }
            if tipo4.leido() {
                return Ok(());
            }
        }
        Ok(())
    }
}

/// Los datos de un destino encontrado, desde su número.
fn interpretar(modulacion: u8, d: &[u8]) -> Option<Etiqueta> {
    // El primero es el número de destino.
    let d = d.get(1..)?;
    let mut e = Etiqueta::default();
    match modulacion {
        0 => {
            let [a, b, sak, n, ref resto @ ..] = *d else { return None };
            let (uid, resto) = resto.split_at_checked(usize::from(n))?;
            e.tipo = if sak == 0x00 {
                TipoEtiqueta::Tipo2
            } else if sak & 0x20 != 0 {
                TipoEtiqueta::Tipo4A
            } else {
                TipoEtiqueta::Otra
            };
            e.atq = alloc::vec![a, b];
            e.sak = alloc::vec![sak];
            e.uid = uid.to_vec();
            // El ATS cuenta su propio byte de largo.
            if sak & 0x20 != 0 {
                e.ats = resto.first().and_then(|&tl| resto.get(..usize::from(tl))).unwrap_or_default().to_vec();
            }
        }
        1 => {
            // Largo, código 0x01, IDm (8), PMm (8) y el código de sistema.
            if *d.get(1)? != 0x01 {
                return None;
            }
            e.tipo = TipoEtiqueta::Tipo3;
            e.uid = d.get(2..10)?.to_vec();
            e.sak = d.get(18..20).unwrap_or_default().to_vec();
        }
        3 => {
            // ATQB (12) y la respuesta a ATTRIB.
            let atqb = d.get(..12)?;
            if atqb[0] != 0x50 {
                return None;
            }
            e.tipo = if atqb[10] & 1 != 0 { TipoEtiqueta::Tipo4B } else { TipoEtiqueta::Otra };
            e.uid = atqb[1..5].to_vec();
            e.atq = atqb.to_vec();
            e.ats = d.get(12).and_then(|&n| d.get(13..13 + usize::from(n))).unwrap_or_default().to_vec();
        }
        _ => {
            let atqa = d.get(..2)?;
            e.tipo = TipoEtiqueta::Tipo1;
            e.atq = atqa.to_vec();
            e.uid = d.get(2..6)?.to_vec();
        }
    }
    Some(e)
}

impl<E: Enlace53x> LectorNfc for Pn53x<E> {
    fn info(&self) -> InfoNfc {
        let mut tipos = alloc::vec![TipoEtiqueta::Tipo1, TipoEtiqueta::Tipo2, TipoEtiqueta::Tipo3, TipoEtiqueta::Tipo4A];
        if matches!(self.chip, Chip::Pn532 | Chip::Pn533) {
            tipos.push(TipoEtiqueta::Tipo4B);
        }
        InfoNfc { chip: self.estado.tomar().version.clone(), tipos, emula: self.es_pn532() }
    }

    fn buscar(&self, plazo_ms: u32) -> Result<Option<Etiqueta>, Fallo> {
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        self.estado.tomar().activa = None;
        self.campo(true)?;
        loop {
            if let Some(e) = self.pasada()? {
                self.estado.tomar().activa = Some(e.tipo);
                return Ok(Some(e));
            }
            if limite.vencido() {
                self.campo(false)?;
                return Ok(None);
            }
            controlador::espera::pausa_ms(50);
        }
    }

    fn intercambiar(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let Some(tipo) = self.estado.tomar().activa else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay una etiqueta activada"));
        };
        let plazo_ms = plazo_ms.max(PLAZO_MS);
        if self.chip == Chip::PaSoRi && tipo == TipoEtiqueta::Tipo3 {
            let mut r = self.enlace.orden(ATRAVESAR, datos, plazo_ms)?;
            estado_bien(&r)?;
            r.remove(0);
            return Ok(r);
        }
        let mut trozos = datos.chunks(TROZO).peekable();
        let mut r = loop {
            let trozo = trozos.next().unwrap_or_default();
            let sigue = trozos.peek().is_some();
            let mut o = alloc::vec![if sigue { 1 | MAS } else { 1 }];
            o.extend_from_slice(trozo);
            let r = self.enlace.orden(INTERCAMBIAR, &o, plazo_ms)?;
            estado_bien(&r)?;
            if !sigue {
                break r;
            }
        };
        let mut estado = estado_bien(&r)?;
        r.remove(0);
        while estado & MAS != 0 {
            let mut mas = self.enlace.orden(INTERCAMBIAR, &[1], plazo_ms)?;
            estado = estado_bien(&mas)?;
            mas.remove(0);
            if r.len() + mas.len() > MAX_RESPUESTA {
                return Err(Fallo::protocolo("la etiqueta no termina de contestar"));
            }
            r.append(&mut mas);
        }
        Ok(r)
    }

    fn soltar(&self) -> Result<(), Fallo> {
        if self.estado.tomar().activa.take().is_some() {
            // Destino 0: todos.
            let _ = self.enlace.orden(SOLTAR, &[0], PLAZO_MS);
        }
        self.campo(false)
    }

    fn emular(&self, ndef: &[u8], plazo_ms: u32) -> Result<bool, Fallo> {
        if !self.es_pn532() {
            return Err(Fallo::no_soportado("emular una etiqueta con este chip"));
        }
        let mut tipo4 = Tipo4::nueva(ndef).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el mensaje no cabe en una etiqueta de tipo 4"))?;
        self.soltar()?;
        // ISO 14443-4 como PICC y sin ATR_RES automático.
        self.enlace.orden(PONER_PARAMETROS, &[0x30], PLAZO_MS)?;
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        let r = self.emular_en(&mut tipo4, limite);
        let vuelta = self.enlace.orden(PONER_PARAMETROS, &[0x14], PLAZO_MS);
        r?;
        vuelta?;
        self.campo(false)?;
        Ok(tipo4.leido())
    }
}
