//! Leer y escribir el mensaje NDEF de una etiqueta de cualquiera de los cinco
//! tipos, con la que el lector tiene activada.

use alloc::vec::Vec;

use controlador::familias::periferico::{Etiqueta, LectorNfc, TipoEtiqueta};
use controlador::{Causa, Fallo};

use crate::{emulacion, ndef::tlv};

const PLAZO_MS: u32 = 1_000;
/// Lo más que se lee de una etiqueta.
const MAX_MEMORIA: usize = 65_536;

/// Lo que guarda una etiqueta.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contenido {
    /// `None` si la etiqueta no está preparada para NDEF.
    pub mensaje: Option<Vec<u8>>,
    pub escribible: bool,
    /// Cuántos bytes de mensaje caben.
    pub capacidad: usize,
}

fn corto(que: &str) -> Fallo {
    Fallo::protocolo(alloc::format!("la etiqueta contestó de menos al {}", que))
}

fn no_cabe() -> Fallo {
    Fallo::nuevo(Causa::Lleno, "el mensaje no cabe en la etiqueta")
}

fn protegida() -> Fallo {
    Fallo::nuevo(Causa::Rechazado, "la etiqueta está protegida contra escritura")
}

pub fn leer(lector: &dyn LectorNfc, etiqueta: &Etiqueta) -> Result<Contenido, Fallo> {
    match etiqueta.tipo {
        TipoEtiqueta::Tipo1 | TipoEtiqueta::Tipo2 | TipoEtiqueta::Tipo5 => {
            let Some(area) = Area::leer(lector, etiqueta)? else { return Ok(Contenido::default()) };
            Ok(area.contenido())
        }
        TipoEtiqueta::Tipo3 => tipo3_leer(lector, etiqueta),
        TipoEtiqueta::Tipo4A | TipoEtiqueta::Tipo4B => tipo4_leer(lector),
        TipoEtiqueta::Otra => Err(Fallo::no_soportado("leer NDEF de una etiqueta que no es del NFC Forum")),
    }
}

/// Reemplaza el mensaje de una etiqueta ya preparada para NDEF.
pub fn escribir(lector: &dyn LectorNfc, etiqueta: &Etiqueta, mensaje: &[u8]) -> Result<(), Fallo> {
    match etiqueta.tipo {
        TipoEtiqueta::Tipo1 | TipoEtiqueta::Tipo2 | TipoEtiqueta::Tipo5 => {
            let area = Area::leer(lector, etiqueta)?.ok_or_else(|| Fallo::no_soportado("preparar una etiqueta sin formato NDEF"))?;
            area.escribir(lector, etiqueta, mensaje)
        }
        TipoEtiqueta::Tipo3 => tipo3_escribir(lector, etiqueta, mensaje),
        TipoEtiqueta::Tipo4A | TipoEtiqueta::Tipo4B => tipo4_escribir(lector, mensaje),
        TipoEtiqueta::Otra => Err(Fallo::no_soportado("escribir NDEF en una etiqueta que no es del NFC Forum")),
    }
}

// --- Tipos 1, 2 y 5: memoria con TLV ------------------------------------------------------

/// La zona de datos de una etiqueta, sin los bytes reservados.
struct Area {
    /// Dónde está en la memoria de la etiqueta cada byte de `datos`.
    direcciones: Vec<usize>,
    datos: Vec<u8>,
    /// La memoria entera leída, para reescribir unidades completas.
    memoria: Vec<u8>,
    /// Bytes que se escriben de una vez.
    unidad: usize,
    escribible: bool,
}

/// Los bytes que un TLV de bloqueo o de reserva saca de la zona.
fn reservados(tipo: u8, v: &[u8]) -> Option<core::ops::Range<usize>> {
    let [posicion, tamano, paginas] = *v else { return None };
    let desde = usize::from(posicion >> 4) * (1usize << (paginas & 0x0f)) + usize::from(posicion & 0x0f);
    let tamano = if tamano == 0 { 256 } else { usize::from(tamano) };
    let bytes = match tipo {
        // En el de bloqueo el tamaño va en bits.
        tlv::BLOQUEO => tamano.div_ceil(8),
        tlv::RESERVADA => tamano,
        _ => return None,
    };
    Some(desde..desde + bytes)
}

impl Area {
    fn nueva(memoria: Vec<u8>, desde: usize, hasta: usize, mut fuera: Vec<core::ops::Range<usize>>, unidad: usize, escribible: bool) -> Area {
        let hasta = hasta.min(memoria.len());
        let zona = |fuera: &[core::ops::Range<usize>]| -> (Vec<usize>, Vec<u8>) {
            (desde..hasta).filter(|a| !fuera.iter().any(|r| r.contains(a))).map(|a| (a, memoria[a])).unzip()
        };
        // Los TLV de reserva están al principio y cambian la propia zona.
        let (_, datos) = zona(&fuera);
        let mut pos = 0;
        while let Some(((tipo, valor, _), sigue)) = tlv::siguiente(&datos, pos) {
            if tipo == tlv::NDEF {
                break;
            }
            fuera.extend(reservados(tipo, valor));
            pos = sigue;
        }
        let (direcciones, datos) = zona(&fuera);
        Area { direcciones, datos, memoria, unidad, escribible }
    }

    fn leer(lector: &dyn LectorNfc, e: &Etiqueta) -> Result<Option<Area>, Fallo> {
        match e.tipo {
            TipoEtiqueta::Tipo1 => tipo1_area(lector, e),
            TipoEtiqueta::Tipo2 => tipo2_area(lector),
            _ => tipo5_area(lector, e),
        }
    }

    /// Dónde empieza el TLV del mensaje, o dónde iría.
    fn buscar(&self) -> (usize, Option<&[u8]>) {
        let mut pos = 0;
        while let Some(((tipo, valor, donde), sigue)) = tlv::siguiente(&self.datos, pos) {
            if tipo == tlv::NDEF {
                return (donde, Some(valor));
            }
            pos = sigue;
        }
        (pos, None)
    }

    fn contenido(&self) -> Contenido {
        let (inicio, valor) = self.buscar();
        let libre = self.datos.len().saturating_sub(inicio);
        let capacidad = if libre >= 0x103 { libre - 4 } else { libre.saturating_sub(2).min(0xfe) };
        Contenido { mensaje: valor.map(<[u8]>::to_vec), escribible: self.escribible, capacidad }
    }

    fn escribir(mut self, lector: &dyn LectorNfc, e: &Etiqueta, mensaje: &[u8]) -> Result<(), Fallo> {
        if !self.escribible {
            return Err(protegida());
        }
        let inicio = self.buscar().0;
        if mensaje.len() > self.contenido().capacidad {
            return Err(no_cabe());
        }
        let nuevo = tlv::envolver(mensaje);
        // El terminador sobra si el mensaje llena la zona.
        let largo = nuevo.len().min(self.datos.len().saturating_sub(inicio));
        let cabecera = if mensaje.len() < 0xff { 2 } else { 4 };
        // Primero con el largo en cero, para que un corte no deje medio mensaje.
        let mut sin_largo = nuevo.clone();
        sin_largo[1..cabecera.min(largo)].fill(0);
        self.volcar(lector, e, inicio, &sin_largo[..largo])?;
        self.volcar(lector, e, inicio, &nuevo[..cabecera.min(largo)])
    }

    /// Escribe `bytes` en la zona desde `inicio`, solo las unidades que cambian.
    fn volcar(&mut self, lector: &dyn LectorNfc, e: &Etiqueta, inicio: usize, bytes: &[u8]) -> Result<(), Fallo> {
        let mut unidades: Vec<usize> = Vec::new();
        for (i, &b) in bytes.iter().enumerate() {
            let Some(&dir) = self.direcciones.get(inicio + i) else { return Err(no_cabe()) };
            let Some(sitio) = self.memoria.get_mut(dir) else { return Err(no_cabe()) };
            if *sitio != b {
                *sitio = b;
                let u = dir / self.unidad;
                if unidades.last() != Some(&u) {
                    unidades.push(u);
                }
            }
        }
        for u in unidades {
            let desde = u * self.unidad;
            let datos = self.memoria.get(desde..desde + self.unidad).ok_or_else(no_cabe)?;
            match e.tipo {
                TipoEtiqueta::Tipo1 => {
                    // WRITE-E: un byte, con el UID.
                    let mut o = alloc::vec![0x53, desde as u8, datos[0]];
                    o.extend_from_slice(e.uid.get(..4).ok_or_else(|| corto("identificarse"))?);
                    lector.intercambiar(&o, PLAZO_MS)?;
                }
                TipoEtiqueta::Tipo2 => {
                    let mut o = alloc::vec![0xa2, u as u8];
                    o.extend_from_slice(datos);
                    lector.intercambiar(&o, PLAZO_MS)?;
                }
                _ => {
                    let mut o = tipo5_orden(e, 0x21, u)?;
                    o.extend_from_slice(datos);
                    tipo5_respuesta(lector.intercambiar(&o, PLAZO_MS)?)?;
                }
            }
        }
        Ok(())
    }
}

/// RALL y, en las dinámicas, RSEG por segmento.
fn tipo1_area(lector: &dyn LectorNfc, e: &Etiqueta) -> Result<Option<Area>, Fallo> {
    let uid = e.uid.get(..4).ok_or_else(|| corto("identificarse"))?;
    let mut o = alloc::vec![0x00, 0, 0];
    o.extend_from_slice(uid);
    let r = lector.intercambiar(&o, PLAZO_MS)?;
    // HR0, HR1 y los bloques 0 a E.
    let (hr, bloques) = r.split_at_checked(2).ok_or_else(|| corto("leer todo"))?;
    let mut memoria = bloques.get(..120).ok_or_else(|| corto("leer todo"))?.to_vec();
    if memoria[8] != 0xe1 {
        return Ok(None);
    }
    let total = (usize::from(memoria[10]) + 1) * 8;
    let dinamica = hr[0] != 0x11;
    if dinamica {
        // El bloque F, que RALL no trae.
        memoria.resize(128, 0);
        for segmento in 1..total.div_ceil(128).min(16) {
            let mut o = alloc::vec![0x10, (segmento << 4) as u8];
            o.extend_from_slice(&[0; 8]);
            o.extend_from_slice(uid);
            let r = lector.intercambiar(&o, PLAZO_MS)?;
            memoria.extend_from_slice(r.get(1..129).ok_or_else(|| corto("leer un segmento"))?);
        }
    }
    // Los bloques D, E y F del primer segmento son de reserva y bloqueo. Las
    // dinámicas se leen nada más: WRITE-E no llega pasado el bloque E.
    let escribible = !dinamica && memoria[11] & 0x0f == 0;
    Ok(Some(Area::nueva(memoria, 12, total, alloc::vec![0x68..0x80], 1, escribible)))
}

fn tipo2_bloques(lector: &dyn LectorNfc, bloque: usize) -> Result<Vec<u8>, Fallo> {
    let mut r = lector.intercambiar(&[0x30, bloque as u8], PLAZO_MS)?;
    if r.len() < 16 {
        return Err(corto("leer un bloque"));
    }
    r.truncate(16);
    Ok(r)
}

fn tipo2_area(lector: &dyn LectorNfc) -> Result<Option<Area>, Fallo> {
    let mut memoria = tipo2_bloques(lector, 0)?;
    let [magia, _, tamano, acceso] = [memoria[12], memoria[13], memoria[14], memoria[15]];
    if magia != 0xe1 {
        return Ok(None);
    }
    // Sin cambiar de sector se llega hasta el bloque 255.
    let total = (16 + usize::from(tamano) * 8).min(1024);
    while memoria.len() < total {
        memoria.extend(tipo2_bloques(lector, memoria.len() / 4)?);
    }
    Ok(Some(Area::nueva(memoria, 16, total, Vec::new(), 4, acceso & 0x0f == 0)))
}

/// La orden de ISO 15693 dirigida a esta etiqueta.
fn tipo5_orden(e: &Etiqueta, orden: u8, bloque: usize) -> Result<Vec<u8>, Fallo> {
    let uid = e.uid.get(..8).ok_or_else(|| corto("identificarse"))?;
    // Dirigida y a alta velocidad; las de Texas Instruments piden además la
    // opción.
    let opcion = if uid[6] == 0x07 { 0x40 } else { 0 };
    let mut o = alloc::vec![0x22 | opcion, orden];
    o.extend_from_slice(uid);
    o.push(u8::try_from(bloque).map_err(|_| Fallo::no_soportado("más de 256 bloques de ISO 15693"))?);
    Ok(o)
}

fn tipo5_respuesta(mut r: Vec<u8>) -> Result<Vec<u8>, Fallo> {
    match r.first() {
        Some(&banderas) if banderas & 1 == 0 => {
            r.remove(0);
            Ok(r)
        }
        Some(_) => Err(Fallo::nuevo(Causa::Rechazado, alloc::format!("la etiqueta contestó el error {:?}", r.get(1)))),
        None => Err(corto("contestar")),
    }
}

fn tipo5_area(lector: &dyn LectorNfc, e: &Etiqueta) -> Result<Option<Area>, Fallo> {
    let bloque = |n: usize| tipo5_respuesta(lector.intercambiar(&tipo5_orden(e, 0x20, n)?, PLAZO_MS)?);
    let mut memoria = bloque(0)?;
    let unidad = memoria.len();
    if unidad < 4 {
        return Err(corto("leer un bloque"));
    }
    // E1 o E2: el byte de magia; el tamaño va en unidades de 8 bytes, o en el
    // CC de 8 bytes si es cero.
    if memoria[0] != 0xe1 && memoria[0] != 0xe2 {
        return Ok(None);
    }
    let (desde, tamano) = if memoria[2] != 0 {
        (4, usize::from(memoria[2]) * 8)
    } else {
        while memoria.len() < 8 {
            memoria.extend(bloque(memoria.len() / unidad)?);
        }
        (8, usize::from(u16::from_be_bytes([memoria[6], memoria[7]])) * 8)
    };
    let total = (desde + tamano).min(unidad * 256).min(MAX_MEMORIA);
    while memoria.len() < total {
        // La memoria puede acabar antes de lo que dice el CC.
        match bloque(memoria.len() / unidad) {
            Ok(mas) if mas.len() == unidad => memoria.extend(mas),
            _ => break,
        }
    }
    let escribible = memoria[1] & 0x03 == 0;
    Ok(Some(Area::nueva(memoria, desde, total, Vec::new(), unidad, escribible)))
}

// --- Tipo 3: FeliCa -----------------------------------------------------------------------

/// Una trama de FeliCa con el byte de largo, y la respuesta comprobada desde
/// el estado.
fn felica(lector: &dyn LectorNfc, e: &Etiqueta, orden: u8, resto: &[u8]) -> Result<Vec<u8>, Fallo> {
    let idm = e.uid.get(..8).ok_or_else(|| corto("identificarse"))?;
    let mut t = alloc::vec![0, orden];
    t.extend_from_slice(idm);
    t.extend_from_slice(resto);
    t[0] = u8::try_from(t.len()).map_err(|_| Fallo::no_soportado("una trama de FeliCa tan larga"))?;
    let r = lector.intercambiar(&t, PLAZO_MS)?;
    // Largo, código (orden + 1), IDm y las dos banderas de estado.
    if r.len() < 12 || r[1] != orden + 1 || r[2..10] != *idm {
        return Err(corto("contestar a FeliCa"));
    }
    if r[10] != 0 {
        return Err(Fallo::nuevo(Causa::Rechazado, alloc::format!("la etiqueta contestó el estado {:#04x} {:#04x}", r[10], r[11])));
    }
    Ok(r[12..].to_vec())
}

/// Los servicios del NDEF: lectura 0x000B y escritura 0x0009.
fn felica_leer(lector: &dyn LectorNfc, e: &Etiqueta, primero: usize, cuantos: usize) -> Result<Vec<u8>, Fallo> {
    let mut o = alloc::vec![1, 0x0b, 0x00, cuantos as u8];
    for b in primero..primero + cuantos {
        o.extend_from_slice(&[0x80, b as u8]);
    }
    let r = felica(lector, e, 0x06, &o)?;
    r.get(1..1 + cuantos * 16).map(<[u8]>::to_vec).ok_or_else(|| corto("leer bloques"))
}

fn felica_escribir(lector: &dyn LectorNfc, e: &Etiqueta, bloque: usize, datos: &[u8; 16]) -> Result<(), Fallo> {
    let mut o = alloc::vec![1, 0x09, 0x00, 1, 0x80, bloque as u8];
    o.extend_from_slice(datos);
    felica(lector, e, 0x08, &o).map(|_| ())
}

/// El bloque de atributos, comprobado.
fn atributos(lector: &dyn LectorNfc, e: &Etiqueta) -> Result<Option<[u8; 16]>, Fallo> {
    let r = felica_leer(lector, e, 0, 1)?;
    let mut a = [0; 16];
    a.copy_from_slice(&r[..16]);
    let suma: u16 = a[..14].iter().map(|&b| u16::from(b)).sum();
    Ok((suma == u16::from_be_bytes([a[14], a[15]]) && a[0] >> 4 == 1).then_some(a))
}

fn sumar(a: &mut [u8; 16]) {
    let suma: u16 = a[..14].iter().map(|&b| u16::from(b)).sum();
    [a[14], a[15]] = suma.to_be_bytes();
}

fn tipo3_leer(lector: &dyn LectorNfc, e: &Etiqueta) -> Result<Contenido, Fallo> {
    let Some(a) = atributos(lector, e)? else { return Ok(Contenido::default()) };
    let por_vez = usize::from(a[1]).clamp(1, 12);
    let bloques = usize::from(u16::from_be_bytes([a[3], a[4]])).min(255);
    let largo = u32::from_be_bytes([0, a[11], a[12], a[13]]) as usize;
    if largo > bloques * 16 {
        return Err(Fallo::protocolo("la etiqueta anuncia un mensaje mayor que su memoria"));
    }
    let mut m = Vec::with_capacity(largo);
    while m.len() < largo {
        let primero = 1 + m.len() / 16;
        let cuantos = (largo - m.len()).div_ceil(16).min(por_vez);
        m.extend(felica_leer(lector, e, primero, cuantos)?);
    }
    m.truncate(largo);
    Ok(Contenido { mensaje: Some(m), escribible: a[10] == 1, capacidad: bloques * 16 })
}

fn tipo3_escribir(lector: &dyn LectorNfc, e: &Etiqueta, mensaje: &[u8]) -> Result<(), Fallo> {
    let mut a = atributos(lector, e)?.ok_or_else(|| Fallo::no_soportado("preparar una etiqueta sin formato NDEF"))?;
    if a[10] != 1 {
        return Err(protegida());
    }
    let bloques = usize::from(u16::from_be_bytes([a[3], a[4]])).min(255);
    if mensaje.len() > bloques * 16 {
        return Err(no_cabe());
    }
    // WriteF encendido mientras se escribe.
    a[9] = 0x0f;
    sumar(&mut a);
    felica_escribir(lector, e, 0, &a)?;
    for (i, trozo) in mensaje.chunks(16).enumerate() {
        let mut b = [0; 16];
        b[..trozo.len()].copy_from_slice(trozo);
        felica_escribir(lector, e, 1 + i, &b)?;
    }
    a[9] = 0;
    [_, a[11], a[12], a[13]] = (mensaje.len() as u32).to_be_bytes();
    sumar(&mut a);
    felica_escribir(lector, e, 0, &a)
}

// --- Tipo 4: APDU sobre ISO-DEP -----------------------------------------------------------

/// Una APDU que debe acabar en 9000; devuelve sus datos.
fn apdu(lector: &dyn LectorNfc, orden: &[u8]) -> Result<Vec<u8>, Fallo> {
    let mut r = lector.intercambiar(orden, PLAZO_MS)?;
    match (r.pop(), r.pop()) {
        (Some(0x00), Some(0x90)) => Ok(r),
        (Some(sw2), Some(sw1)) => Err(Fallo::nuevo(Causa::Rechazado, alloc::format!("la etiqueta contestó {:02x}{:02x}", sw1, sw2))),
        _ => Err(corto("contestar la APDU")),
    }
}

struct Cc {
    le: usize,
    lc: usize,
    tamano: usize,
    escribible: bool,
}

/// Elige la aplicación, lee el CC y deja elegido el archivo NDEF. `None` si la
/// etiqueta no tiene la aplicación NDEF.
fn tipo4_abrir(lector: &dyn LectorNfc) -> Result<Option<Cc>, Fallo> {
    let elegir = |aid: &[u8]| {
        let mut o = alloc::vec![0x00, 0xa4, 0x04, 0x00, aid.len() as u8];
        o.extend_from_slice(aid);
        o.push(0x00);
        apdu(lector, &o)
    };
    // La del mapeo 2.0; si no, la del 1.0, que elige archivos sin pedir nada.
    let mut p2 = 0x0c;
    if elegir(&emulacion::AID).is_err() {
        let mut v1 = emulacion::AID;
        v1[6] = 0x00;
        if elegir(&v1).is_err() {
            return Ok(None);
        }
        p2 = 0x00;
    }
    apdu(lector, &[0x00, 0xa4, 0x00, p2, 0x02, 0xe1, 0x03])?;
    let cc = apdu(lector, &[0x00, 0xb0, 0x00, 0x00, 0x0f])?;
    // CCLEN, versión, MLe, MLc y el TLV del archivo NDEF (04 06 …).
    if cc.len() < 15 || cc[7] != 0x04 || cc[8] < 6 {
        return Err(Fallo::no_soportado("el CC de esta etiqueta de tipo 4"));
    }
    apdu(lector, &[0x00, 0xa4, 0x00, p2, 0x02, cc[9], cc[10]])?;
    if cc[13] != 0 {
        return Err(Fallo::nuevo(Causa::Rechazado, "la etiqueta pide clave para leerse"));
    }
    Ok(Some(Cc {
        le: usize::from(u16::from_be_bytes([cc[3], cc[4]])).clamp(1, 0xff),
        lc: usize::from(u16::from_be_bytes([cc[5], cc[6]])).clamp(1, 0xff),
        tamano: usize::from(u16::from_be_bytes([cc[11], cc[12]])),
        escribible: cc[14] == 0,
    }))
}

fn tipo4_leer(lector: &dyn LectorNfc) -> Result<Contenido, Fallo> {
    let Some(cc) = tipo4_abrir(lector)? else { return Ok(Contenido::default()) };
    let n = apdu(lector, &[0x00, 0xb0, 0x00, 0x00, 0x02])?;
    let [a, b, ..] = n[..] else { return Err(corto("leer el largo")) };
    let largo = usize::from(u16::from_be_bytes([a, b]));
    if largo + 2 > cc.tamano {
        return Err(Fallo::protocolo("la etiqueta anuncia un mensaje mayor que su archivo"));
    }
    let mut m = Vec::with_capacity(largo);
    while m.len() < largo {
        let [pa, pb] = ((2 + m.len()) as u16).to_be_bytes();
        let le = cc.le.min(largo - m.len());
        let trozo = apdu(lector, &[0x00, 0xb0, pa, pb, le as u8])?;
        if trozo.is_empty() {
            return Err(corto("leer"));
        }
        m.extend(trozo);
    }
    m.truncate(largo);
    Ok(Contenido { mensaje: Some(m), escribible: cc.escribible, capacidad: cc.tamano.saturating_sub(2) })
}

fn tipo4_actualizar(lector: &dyn LectorNfc, desde: usize, datos: &[u8]) -> Result<(), Fallo> {
    let [pa, pb] = (desde as u16).to_be_bytes();
    let mut o = alloc::vec![0x00, 0xd6, pa, pb, datos.len() as u8];
    o.extend_from_slice(datos);
    apdu(lector, &o).map(|_| ())
}

fn tipo4_escribir(lector: &dyn LectorNfc, mensaje: &[u8]) -> Result<(), Fallo> {
    let cc = tipo4_abrir(lector)?.ok_or_else(|| Fallo::no_soportado("crear la aplicación NDEF en la etiqueta"))?;
    if !cc.escribible {
        return Err(protegida());
    }
    if mensaje.len() + 2 > cc.tamano || mensaje.len() > 0x7ff0 {
        return Err(no_cabe());
    }
    tipo4_actualizar(lector, 0, &[0, 0])?;
    for (i, trozo) in mensaje.chunks(cc.lc).enumerate() {
        tipo4_actualizar(lector, 2 + i * cc.lc, trozo)?;
    }
    tipo4_actualizar(lector, 0, &(mensaje.len() as u16).to_be_bytes())
}
