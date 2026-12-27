//! Las tramas de acción: acuse por bloques, consulta de asociación (802.11w),
//! medidas y vecinos (k), transición (v), cambio de punto a través del actual (r),
//! cambio de canal, modo de operación y TWT.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Canal, Mac, Twt, mhz_de};

use crate::elementos::{Elementos, elemento, id, poner_elemento};
use crate::red::Red;
use crate::trama::{cabecera_gestion, gestion};
use crate::{canales, mac_en, u16le};

pub mod categoria {
    pub const ESPECTRO: u8 = 0;
    pub const BLOQUES: u8 = 3;
    pub const PUBLICA: u8 = 4;
    pub const MEDIDAS: u8 = 5;
    pub const TRANSICION: u8 = 6;
    pub const HT: u8 = 7;
    pub const CONSULTA: u8 = 8;
    pub const WNM: u8 = 10;
    pub const VHT: u8 = 21;
    pub const TWT: u8 = 22;
}

/// Las categorías que nunca van protegidas; las demás se protegen con 802.11w.
pub fn sin_proteccion(categoria: u8) -> bool {
    // Pública, HT, WNM sin proteger, autoprotegida, DMG sin proteger, VHT, S1G y
    // del fabricante.
    matches!(categoria, 4 | 7 | 11 | 15 | 20 | 21 | 22 | 127)
}

/// Una de acción: el cuerpo empieza en la categoría.
pub fn trama(a: &Mac, propia: &Mac, bssid: &Mac, cuerpo: &[u8]) -> Vec<u8> {
    let mut t = cabecera_gestion(gestion::ACCION, a, propia, bssid);
    t.extend_from_slice(cuerpo);
    t
}

/// Una recibida, ya entendida.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accion {
    PideBloque { dialogo: u8, tid: u8, ventana: u16, amsdu: bool, inmediato: bool, secuencia: u16, plazo: u16 },
    ContestaBloque { dialogo: u8, estado: u16, tid: u8, ventana: u16, amsdu: bool },
    /// `iniciador`: lo termina quien enviaba.
    TerminaBloque { tid: u8, iniciador: bool, motivo: u16 },
    PideConsulta { id: [u8; 2] },
    ContestaConsulta { id: [u8; 2] },
    PideMedidas { dialogo: u8, peticiones: Vec<PeticionMedida> },
    PideEnlace { dialogo: u8, potencia: i8 },
    Vecinos { dialogo: u8, lista: Vec<Vecino> },
    /// El punto pide que se vaya a otro.
    PideTransicion { dialogo: u8, modo: u8, plazo: u16, lista: Vec<Vecino> },
    /// La respuesta de FT a través del punto actual.
    Transicion { accion: u8, estacion: Mac, destino: Mac, estado: u16, elementos: Vec<u8> },
    CambiaCanal(CambioCanal),
    /// Solo admite 20 MHz (HT) o el modo de VHT.
    ModoOperacion(u8),
    AnchoHt(bool),
    AhorroAntenas(u8),
    PoneTwt { dialogo: u8, orden: u8, acuerdo: Twt },
    QuitaTwt { flujo: u8, todos: bool },
    Otra { categoria: u8, accion: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeticionMedida {
    pub ficha: u8,
    pub tipo: u8,
    pub cuerpo: Vec<u8>,
}

/// Otro punto de la misma red, según el actual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vecino {
    pub bssid: Mac,
    pub informacion: u32,
    pub mhz: u16,
    /// 255 el mejor; 0: que no se use. `None` si no lo dice.
    pub preferencia: Option<u8>,
}

impl Vecino {
    fn leer(c: &[u8]) -> Option<Vecino> {
        Some(Vecino {
            bssid: mac_en(c, 0)?,
            informacion: crate::u32le(c, 6)?,
            mhz: canales::mhz_de_clase(*c.get(10)?, *c.get(11)?)?,
            preferencia: c.get(13..).and_then(|s| elemento(s, 3)).and_then(|p| p.first().copied()),
        })
    }

    fn lista(elementos: &[u8]) -> Vec<Vecino> {
        Elementos(elementos).filter(|e| e.0 == id::VECINO).filter_map(|e| Vecino::leer(e.1)).collect()
    }
}

/// Un cambio de canal anunciado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CambioCanal {
    pub canal: Canal,
    /// Balizas que faltan.
    pub cuenta: u8,
    /// No se transmite hasta entonces.
    pub callar: bool,
}

impl CambioCanal {
    /// El que anuncien unos elementos, para una red que hoy está en `actual`.
    pub fn leer(elementos: &[u8], actual: &Canal) -> Option<CambioCanal> {
        let (modo, mhz, cuenta) = match (elemento(elementos, id::CAMBIO_CANAL_EXTENDIDO), elemento(elementos, id::CAMBIO_CANAL)) {
            (Some(&[modo, clase, numero, cuenta, ..]), _) => {
                (modo, canales::mhz_de_clase(clase, numero).or_else(|| mhz_de(actual.banda, numero))?, cuenta)
            }
            (_, Some(&[modo, numero, cuenta, ..])) => (modo, mhz_de(actual.banda, numero)?, cuenta),
            _ => return None,
        };
        Some(CambioCanal { canal: Self::ancho(elementos, mhz, actual)?, cuenta, callar: modo == 1 })
    }

    fn ancho(elementos: &[u8], mhz: u16, actual: &Canal) -> Option<Canal> {
        let base = Canal::de_20(mhz)?;
        if actual.ancho == Ancho::M20SinHt {
            return Some(canales::reducir(&base, Ancho::M20SinHt));
        }
        // El ancho puede ir suelto o dentro del elemento que envuelve.
        let dentro = elemento(elementos, id::CAMBIO_ENVUELTO).unwrap_or(&[]);
        let nuevo = elemento(elementos, id::CAMBIO_ANCHO).or_else(|| elemento(dentro, id::CAMBIO_ANCHO));
        // Se arma como una red de ese canal y se lee igual.
        let mut e = Vec::new();
        let secundario = elemento(elementos, id::SECUNDARIO).and_then(|s| s.first().copied()).unwrap_or(0) & 3;
        if base.banda == Banda::G6 {
            // En 6 GHz no hay elementos de HT ni de VHT: del bloque del mismo ancho.
            return [actual.ancho, Ancho::M80, Ancho::M40].into_iter().find_map(|a| canales::propio(mhz, a)).or(Some(base));
        }
        let mut ht = [0u8; 22];
        ht[0] = base.numero();
        ht[1] = secundario | if secundario != 0 { 4 } else { 0 };
        poner_elemento(&mut e, id::OPERACION_HT, &ht);
        if let Some(&[a, b, c, ..]) = nuevo {
            poner_elemento(&mut e, id::OPERACION_VHT, &[a, b, c, 0, 0]);
        }
        canales::de_red(&e, mhz)
    }
}

/// Entiende una trama de acción; `cuerpo` empieza en la categoría y `actual` es el
/// canal de la red.
pub fn leer(cuerpo: &[u8], actual: &Canal) -> Option<Accion> {
    let &[categoria, accion, ref d @ ..] = cuerpo else { return None };
    let par = |en: usize| d.get(en..en + 2).and_then(|p| <[u8; 2]>::try_from(p).ok());
    Some(match (categoria, accion) {
        (categoria::BLOQUES, 0) => {
            let p = u16le(d, 1)?;
            Accion::PideBloque {
                dialogo: *d.first()?,
                tid: (p >> 2 & 0xf) as u8,
                ventana: p >> 6,
                amsdu: p & 1 != 0,
                inmediato: p & 2 != 0,
                plazo: u16le(d, 3)?,
                secuencia: u16le(d, 5)? >> 4,
            }
        }
        (categoria::BLOQUES, 1) => {
            let p = u16le(d, 3)?;
            Accion::ContestaBloque {
                dialogo: *d.first()?,
                estado: u16le(d, 1)?,
                tid: (p >> 2 & 0xf) as u8,
                ventana: p >> 6,
                amsdu: p & 1 != 0,
            }
        }
        (categoria::BLOQUES, 2) => {
            let p = u16le(d, 0)?;
            Accion::TerminaBloque { tid: (p >> 12) as u8, iniciador: p & 0x0800 != 0, motivo: u16le(d, 2)? }
        }
        (categoria::CONSULTA, 0) => Accion::PideConsulta { id: par(0)? },
        (categoria::CONSULTA, 1) => Accion::ContestaConsulta { id: par(0)? },
        (categoria::MEDIDAS, 0) => Accion::PideMedidas {
            dialogo: *d.first()?,
            peticiones: Elementos(d.get(3..)?)
                .filter(|e| e.0 == id::PETICION_MEDIDA && e.1.len() >= 3)
                .map(|e| PeticionMedida { ficha: e.1[0], tipo: e.1[2], cuerpo: e.1[3..].to_vec() })
                .collect(),
        },
        (categoria::MEDIDAS, 2) => Accion::PideEnlace { dialogo: *d.first()?, potencia: *d.get(1)? as i8 },
        (categoria::MEDIDAS, 5) => Accion::Vecinos { dialogo: *d.first()?, lista: Vecino::lista(d.get(1..)?) },
        (categoria::WNM, 7) => {
            let modo = *d.get(1)?;
            let mut en = 5;
            if modo & 0x08 != 0 {
                // Cuándo se apaga el punto: un subelemento de 12 bytes.
                en += 12;
            }
            if modo & 0x10 != 0 {
                en += 1 + usize::from(*d.get(en)?);
            }
            Accion::PideTransicion {
                dialogo: *d.first()?,
                modo,
                plazo: u16le(d, 2)?,
                lista: if modo & 1 != 0 { Vecino::lista(d.get(en..)?) } else { Vec::new() },
            }
        }
        (categoria::TRANSICION, 2) => Accion::Transicion {
            accion,
            estacion: mac_en(d, 0)?,
            destino: mac_en(d, 6)?,
            estado: u16le(d, 12)?,
            elementos: d.get(14..)?.to_vec(),
        },
        (categoria::ESPECTRO, 4) => Accion::CambiaCanal(CambioCanal::leer(d, actual)?),
        (categoria::PUBLICA, 4) => {
            // La misma forma que el elemento extendido, sin su cabecera.
            let mut e = Vec::new();
            poner_elemento(&mut e, id::CAMBIO_CANAL_EXTENDIDO, d.get(..4)?);
            e.extend_from_slice(&d[4..]);
            Accion::CambiaCanal(CambioCanal::leer(&e, actual)?)
        }
        (categoria::VHT, 2) => Accion::ModoOperacion(*d.first()?),
        (categoria::HT, 0) => Accion::AnchoHt(*d.first()? & 1 != 0),
        (categoria::HT, 1) => Accion::AhorroAntenas(*d.first()?),
        (categoria::TWT, 6) => {
            let (orden, acuerdo) = crate::ahorro::leer_twt(elemento(d.get(1..)?, id::TWT)?)?;
            Accion::PoneTwt { dialogo: *d.first()?, orden, acuerdo }
        }
        (categoria::TWT, 7) => {
            let b = *d.first()?;
            Accion::QuitaTwt { flujo: b & 7, todos: b & 0x80 != 0 }
        }
        _ => Accion::Otra { categoria, accion },
    })
}

// --- Lo que se manda (los cuerpos, desde la categoría) ----------------------------------------------

fn parametros(tid: u8, ventana: u16, amsdu: bool) -> [u8; 2] {
    // Inmediato, que es el único que se usa.
    (u16::from(amsdu) | 2 | u16::from(tid & 0xf) << 2 | ventana.min(0x3ff) << 6).to_le_bytes()
}

pub fn pedir_bloque(dialogo: u8, tid: u8, ventana: u16, amsdu: bool, secuencia: u16) -> Vec<u8> {
    let mut c = alloc::vec![categoria::BLOQUES, 0, dialogo];
    c.extend_from_slice(&parametros(tid, ventana, amsdu));
    c.extend_from_slice(&[0, 0]);
    c.extend_from_slice(&(secuencia << 4).to_le_bytes());
    c
}

pub fn contestar_bloque(dialogo: u8, estado: u16, tid: u8, ventana: u16, amsdu: bool, plazo: u16) -> Vec<u8> {
    let mut c = alloc::vec![categoria::BLOQUES, 1, dialogo];
    c.extend_from_slice(&estado.to_le_bytes());
    c.extend_from_slice(&parametros(tid, ventana, amsdu));
    c.extend_from_slice(&plazo.to_le_bytes());
    c
}

pub fn terminar_bloque(tid: u8, iniciador: bool, motivo: u16) -> Vec<u8> {
    let mut c = alloc::vec![categoria::BLOQUES, 2];
    c.extend_from_slice(&(u16::from(tid) << 12 | u16::from(iniciador) << 11).to_le_bytes());
    c.extend_from_slice(&motivo.to_le_bytes());
    c
}

pub fn consulta(pide: bool, id: [u8; 2]) -> Vec<u8> {
    alloc::vec![categoria::CONSULTA, u8::from(!pide), id[0], id[1]]
}

pub fn pedir_vecinos(dialogo: u8, ssid: &[u8]) -> Vec<u8> {
    let mut c = alloc::vec![categoria::MEDIDAS, 4, dialogo];
    poner_elemento(&mut c, id::SSID, ssid);
    c
}

/// Estados de la respuesta a una petición de transición.
pub mod transicion {
    pub const ACEPTA: u8 = 0;
    pub const RECHAZA: u8 = 1;
    pub const SIN_CANDIDATOS: u8 = 7;
    /// Bits del modo de la petición.
    pub const SE_DESCONECTA: u8 = 0x04;
    pub const SE_APAGA: u8 = 0x08;
    pub const DEJA_LA_RED: u8 = 0x10;
}

pub fn contestar_transicion(dialogo: u8, estado: u8, destino: Option<&Mac>) -> Vec<u8> {
    let mut c = alloc::vec![categoria::WNM, 8, dialogo, estado, 0];
    if let (transicion::ACEPTA, Some(d)) = (estado, destino) {
        c.extend_from_slice(d);
    }
    c
}

/// Pide al punto que diga a dónde irse. Motivo 16: señal baja.
pub fn consultar_transicion(dialogo: u8, motivo: u8) -> Vec<u8> {
    alloc::vec![categoria::WNM, 6, dialogo, motivo]
}

/// La petición de FT a través del punto actual.
pub fn pedir_ft(propia: &Mac, destino: &Mac, elementos: &[u8]) -> Vec<u8> {
    let mut c = alloc::vec![categoria::TRANSICION, 1];
    c.extend_from_slice(propia);
    c.extend_from_slice(destino);
    c.extend_from_slice(elementos);
    c
}

/// RCPI: medios dBm desde -110.
fn rcpi(dbm: i8) -> u8 {
    ((i32::from(dbm) + 110) * 2).clamp(0, 220) as u8
}

fn rsni(senal: i8, ruido: i8) -> u8 {
    if ruido == 0 { 255 } else { ((i32::from(senal) - i32::from(ruido) + 10) * 2).clamp(0, 254) as u8 }
}

/// Cómo se oye al punto.
pub fn informar_enlace(dialogo: u8, potencia: i8, senal: i8, ruido: i8) -> Vec<u8> {
    alloc::vec![categoria::MEDIDAS, 3, dialogo, 35, 2, potencia as u8, 0, 0, 0, rcpi(senal), rsni(senal, ruido)]
}

/// Lo que pide una petición de medida de balizas (tipo 5).
pub struct PeticionBalizas {
    pub clase: u8,
    /// 0: todos los de la clase; 255: los del informe de canales.
    pub canal: u8,
    pub duracion: u16,
    /// 0 pasiva, 1 activa, 2 lo ya oído.
    pub modo: u8,
    pub bssid: Mac,
    pub ssid: Option<Vec<u8>>,
    pub detalle: u8,
    pub canales: Vec<(u8, u8)>,
}

pub const MEDIR_BALIZAS: u8 = 5;

pub fn leer_peticion_balizas(c: &[u8]) -> Option<PeticionBalizas> {
    let sub = c.get(13..)?;
    let canales = Elementos(sub)
        .filter(|e| e.0 == 51)
        .filter_map(|e| e.1.split_first())
        .flat_map(|(clase, l)| l.iter().map(|n| (*clase, *n)))
        .collect();
    Some(PeticionBalizas {
        clase: c[0],
        canal: c[1],
        duracion: u16le(c, 4)?,
        modo: c[6],
        bssid: mac_en(c, 7)?,
        ssid: elemento(sub, 0).filter(|s| !s.is_empty()).map(<[u8]>::to_vec),
        detalle: elemento(sub, 2).and_then(|d| d.first().copied()).unwrap_or(2),
        canales,
    })
}

/// El informe de una petición: las redes que se oyeron, una por elemento.
pub fn informar_balizas(dialogo: u8, ficha: u8, detalle: u8, duracion: u16, redes: &[&Red]) -> Vec<u8> {
    let mut c = alloc::vec![categoria::MEDIDAS, 1, dialogo];
    for r in redes {
        let mut m = alloc::vec![ficha, 0, MEDIR_BALIZAS];
        let veinte = canales::reducir(&r.canal, Ancho::M20);
        m.extend_from_slice(&[canales::clase(&veinte).unwrap_or(0), veinte.numero()]);
        m.extend_from_slice(&[0; 8]);
        m.extend_from_slice(&duracion.to_le_bytes());
        // Tipo de PHY 7 (HT) y una baliza o respuesta a sonda.
        m.extend_from_slice(&[7, rcpi(r.senal), rsni(r.senal, r.ruido)]);
        m.extend_from_slice(&r.bssid);
        m.push(0);
        m.extend_from_slice(&(r.tsf as u32).to_le_bytes());
        if detalle != 0 {
            // Los campos fijos y los elementos que quepan enteros.
            let mut b = Vec::from(r.tsf.to_le_bytes());
            b.extend_from_slice(&r.intervalo.to_le_bytes());
            b.extend_from_slice(&r.capacidad.to_le_bytes());
            for (_, _, e) in Elementos(&r.elementos) {
                if b.len() + e.len() > 224 {
                    break;
                }
                b.extend_from_slice(e);
            }
            poner_elemento(&mut m, 1, &b);
        }
        poner_elemento(&mut c, id::INFORME_MEDIDA, &m);
    }
    c
}

/// Negarse a una medida que no se sabe hacer.
pub fn negar_medida(dialogo: u8, ficha: u8, tipo: u8) -> Vec<u8> {
    let mut c = alloc::vec![categoria::MEDIDAS, 1, dialogo];
    poner_elemento(&mut c, id::INFORME_MEDIDA, &[ficha, 0x02, tipo]);
    c
}

/// El anuncio de un cambio de canal para la baliza de un punto propio, y dónde queda
/// la cuenta dentro de lo que devuelve. Uno solo: el chip descuenta en un lugar.
pub fn anunciar_cambio(c: &Canal, cuenta: u8, callar: bool) -> (Vec<u8>, usize) {
    let mut e = Vec::new();
    let callar = u8::from(callar);
    match canales::clase(c) {
        // Entre bandas o en 6 GHz el número solo no alcanza.
        Some(clase) if c.banda == Banda::G6 => {
            poner_elemento(&mut e, id::CAMBIO_CANAL_EXTENDIDO, &[callar, clase, c.numero(), cuenta]);
            (e, 5)
        }
        _ => {
            poner_elemento(&mut e, id::CAMBIO_CANAL, &[callar, c.numero(), cuenta]);
            if c.ancho.mhz() >= 40 {
                poner_elemento(&mut e, id::SECUNDARIO, &[if c.secundario_arriba() { 1 } else { 3 }]);
            }
            if c.ancho.mhz() >= 80 {
                let [a, b, d] = crate::punto::anchos_vht(c);
                poner_elemento(&mut e, id::CAMBIO_ANCHO, &[a, b, d]);
            }
            (e, 4)
        }
    }
}
