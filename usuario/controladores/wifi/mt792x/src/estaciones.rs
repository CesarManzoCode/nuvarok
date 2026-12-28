//! El `STA_REC` de cada fila de la tabla del chip: la de la propia interfaz (la
//! de grupo) y la de cada estación, con sus capacidades; claves y agregación.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Cifrado, Clave, EnlaceEstacion};
use mediatek_wifi::bytes::{self, Escritor};

use crate::ordenes::{self, ClaveMcu, Ficha};

/// Lo de la interfaz propia que entra en los registros de sus estaciones.
pub struct Propia {
    pub indice: u8,
    pub punto_de_acceso: bool,
    pub bssid: [u8; 6],
    pub aid: u16,
    pub banda: Banda,
    /// Tasas obligatorias, bits de `TASAS_LEGADAS`.
    pub basicas: u16,
    /// Se pueden usar códigos LDPC.
    pub ldpc: bool,
}

/// La estación de la que se arma el registro.
pub struct Otra<'a> {
    pub fila: u16,
    pub mac: [u8; 6],
    pub aid: u16,
    pub wmm: bool,
    pub enlace: &'a EnlaceEstacion,
    /// En dBm; 0 si no se sabe.
    pub senal: i8,
}

/// El `muar` de la fila de la interfaz.
const MUAR_PROPIA: u8 = 0xe;

/// Los TLV comunes de la tabla: quién es, qué se recibe y sin traducir
/// cabeceras (las tramas van y vienen en 802.11).
fn tabla_comun(t: &mut Ficha, propia: &Propia, otra: Option<&Otra<'_>>) {
    t.tlv(0, |e| {
        match otra {
            Some(o) => {
                let aid = if propia.punto_de_acceso { o.aid } else { propia.aid };
                e.bytes(&o.mac).u8(propia.indice).u8(0).u8(0).u8(u8::from(o.wmm)).u8(0).u8(0).le16(aid);
            }
            None => {
                let mac = if propia.punto_de_acceso { [0xff; 6] } else { propia.bssid };
                e.bytes(&mac).u8(MUAR_PROPIA).u8(0).u8(0).u8(0).u8(0).u8(0).le16(0);
            }
        }
        e.u8(0).u8(0);
    });
    t.tlv(1, |e| {
        let rca1 = otra.is_none() || !propia.punto_de_acceso;
        e.u8(0).u8(u8::from(rca1)).u8(1).u8(1).ceros(4);
    });
    t.tlv(6, |e| {
        e.u8(u8::from(!propia.punto_de_acceso)).u8(u8::from(propia.punto_de_acceso)).u8(1).u8(0);
    });
}

/// La fila de la propia interfaz (tramas de grupo).
pub fn propia(p: &Propia, fila: u16, activa: bool) -> Vec<u8> {
    let mut f = Ficha::nueva(p.indice, fila, MUAR_PROPIA);
    f.tabla(fila, 1, |t| {
        if activa {
            tabla_comun(t, p, None);
        }
    });
    f.fin()
}

fn he_valido(e: &EnlaceEstacion) -> Option<&[u8]> {
    e.he.as_deref().filter(|h| h.len() >= 21)
}

fn mapas_he(f: &mut Escritor, h: &[u8], ancho: Ancho) {
    let de = |o: usize| bytes::le16(h, o).unwrap_or(0xffff);
    let mas_80_80 = h.get(6).is_some_and(|b| b & 0x10 != 0);
    f.le16(de(17));
    let ancho_160 = matches!(ancho, Ancho::M160 | Ancho::M80Mas80);
    f.le16(if ancho_160 { de(21) } else { 0 });
    f.le16(if ancho_160 && mas_80_80 { de(25) } else { 0 });
}

/// Las capacidades HE de la otra, repartidas en los campos del firmware.
fn he(f: &mut Ficha, o: &Otra<'_>, h: &[u8], ldpc: bool) {
    let b = |i: usize| h.get(i).copied().unwrap_or(0);
    let (mac, phy) = (|i: usize| b(i), |i: usize| b(6 + i));
    // Cada bit del firmware y de qué bit de la capacidad sale.
    let tabla: [(bool, u32); 20] = [
        (mac(0) & 0x01 != 0, 0),
        (mac(4) & 0x04 != 0, 1),
        (mac(2) & 0x08 != 0, 2),
        (mac(3) & 0x02 != 0, 3),
        (mac(4) & 0x40 != 0, 4),
        (ldpc && phy(1) & 0x20 != 0, 6),
        (phy(9) & 0x02 != 0, 7),
        (phy(6) & 0x20 != 0, 8),
        (phy(2) & 0x04 != 0, 9),
        (phy(2) & 0x08 != 0, 10),
        (phy(7) & 0x40 != 0, 11),
        (phy(7) & 0x80 != 0, 12),
        (phy(1) & 0x40 != 0, 13),
        (phy(7) & 0x04 != 0, 14),
        (phy(8) & 0x10 != 0, 15),
        (phy(8) & 0x01 != 0, 16),
        (phy(2) & 0x02 != 0, 17),
        (phy(0) & 0x60 != 0, 18),
        (phy(9) & 0x04 != 0, 19),
        (phy(9) & 0x08 != 0, 20),
    ];
    let capacidad = tabla.iter().filter(|(si, _)| *si).fold(0u32, |v, (_, bit)| v | 1 << bit);
    f.tlv(14, |e| {
        e.le32(capacidad);
        e.u8(mac(1) >> 2 & 3).u8(mac(3) >> 3 & 3).u8(phy(0) >> 1).u8(phy(1) >> 4 & 1);
        e.u8(phy(3) & 3).u8(phy(3) >> 2 & 1).u8(phy(3) >> 3 & 3).u8(phy(3) >> 5 & 1);
        e.u8(phy(8) >> 6).u8(phy(1) & 0x0f).u8(2).u8(0);
        mapas_he(e, h, o.enlace.ancho);
        e.ceros(2);
    });
    f.tlv(0x19, |e| {
        e.fijo(h.get(..6).unwrap_or(&[]), 6);
        let mut p = [0u8; 11];
        for (i, v) in p.iter_mut().enumerate() {
            *v = phy(i);
        }
        if !ldpc {
            p[1] &= !0x20;
        }
        // Relleno de paquete de 16 µs.
        e.bytes(&p).u8(2);
        mapas_he(e, h, o.enlace.ancho);
    });
}

/// Los modos (bits de tipo de PHY) que usa la otra en esa banda.
pub fn tipos_phy(banda: Banda, ht: bool, vht: bool, con_he: bool) -> u8 {
    let mut m = if banda == Banda::G2 { 1 | 1 << 1 } else { 1 << 3 };
    if ht {
        m |= 1 << 4;
    }
    if vht && banda != Banda::G2 {
        m |= 1 << 5;
    }
    if con_he {
        m |= 1 << 6;
    }
    m
}

/// El registro de una estación: conexión, capacidades, control de tasa y tabla.
/// `estado`: 0 nueva, 1 autenticada, 2 asociada.
pub fn estacion(p: &Propia, o: &Otra<'_>, estado: u8, nueva: bool) -> Vec<u8> {
    let enl = o.enlace;
    let ht = enl.ht.as_ref();
    let vht = enl.vht.as_ref().filter(|_| p.banda != Banda::G2);
    let con_he = he_valido(enl);
    let cap_ht = ht.map(|h| u16::from_le_bytes([h[0], h[1]]));
    let cap_vht = vht.map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]));

    let mut f = Ficha::nueva(p.indice, o.fila, p.indice);
    f.tlv(0, |e| {
        // Con una estación delante, el tipo es el del otro extremo.
        let conexion = if p.punto_de_acceso { ordenes::CONEXION_DE_ESTACION } else { ordenes::CONEXION_DE_PUNTO };
        e.le32(conexion).u8(2).u8(u8::from(o.wmm)).le16(if p.punto_de_acceso { o.aid } else { p.aid });
        e.bytes(&o.mac).le16(1 | if nueva { 2 } else { 0 });
    });
    if let Some(c) = cap_ht {
        let c = if p.ldpc { c } else { c & !1 };
        f.tlv(9, |e| {
            e.le16(c).le16(0);
        });
    }
    if let (Some(c), Some(v)) = (cap_vht, vht) {
        let c = if p.ldpc { c } else { c & !(1 << 4) };
        f.tlv(10, |e| {
            e.le32(c).bytes(&v[4..6]).bytes(&v[8..10]).ceros(4);
        });
    }
    if let Some(h) = con_he {
        he(&mut f, o, h, p.ldpc);
        if p.banda == Banda::G6 && estado == 2 {
            let capa = enl.he_6ghz.unwrap_or(0);
            f.tlv(0x17, |e| {
                e.le16(capa).le16(0);
            });
        }
    }
    let phy = tipos_phy(p.banda, ht.is_some(), vht.is_some(), con_he.is_some());
    let basicas = if p.banda == Banda::G2 { p.basicas } else { p.basicas >> 4 };
    let rcpi = (i16::from(if o.senal == 0 { -60 } else { o.senal }) * 2 + 220).clamp(0, 255) as u8;
    let ampdu = ht.map(|h| h[2] & 0x1f).unwrap_or(0);
    f.tlv(0x15, |e| {
        e.le16(basicas).u8(phy).u8(ampdu).u8(0).u8(rcpi).u8(0).u8(0);
    });
    let legadas = (enl.tasas >> 4 & 0xff) << 6 | (enl.tasas & 0xf);
    let mut mcs = [0u8; 10];
    if let Some(h) = ht {
        mcs.copy_from_slice(&h[3..13]);
    }
    f.tlv(1, |e| {
        e.le16(legadas).bytes(&mcs);
    });
    let modo = if vht.is_some() {
        let ancho: u8 = match enl.ancho {
            Ancho::M20SinHt | Ancho::M20 => 0,
            Ancho::M40 => 1,
            Ancho::M80 => 2,
            _ => 3,
        };
        ancho | enl.flujos.saturating_sub(1).min(7) << 4
    } else {
        0
    };
    f.tlv(7, |e| {
        e.le32(0).u8(estado).u8(modo).u8(0).u8(0);
    });
    f.tabla(o.fila, 1, |t| {
        tabla_comun(t, p, Some(o));
        let ldpc_ht = p.ldpc && cap_ht.is_some_and(|c| c & 1 != 0);
        let seis = enl.he_6ghz.filter(|_| p.banda == Banda::G6);
        // El mayor A-MPDU y la menor separación que admite.
        let mut factor = ht.map(|h| h[2] & 3).unwrap_or(0);
        let densidad = match (ht, seis) {
            (Some(h), _) => h[2] >> 2 & 7,
            (None, Some(s)) => (s & 7) as u8,
            _ => 0,
        };
        if let Some(s) = seis {
            factor = (s >> 3 & 7) as u8;
        }
        if let Some(c) = cap_vht {
            factor = factor.max((c >> 23 & 7) as u8);
        }
        if ht.is_some() || seis.is_some() {
            t.tlv(2, |e| {
                e.u8(1).u8(u8::from(ldpc_ht)).u8(factor).u8(densidad).ceros(4);
            });
        }
        if cap_vht.is_some() || seis.is_some() {
            let ldpc = p.ldpc && cap_vht.is_some_and(|c| c & 1 << 4 != 0);
            t.tlv(3, |e| {
                e.u8(u8::from(ldpc)).u8(0).u8(1).u8(0).ceros(4);
            });
        }
        t.tlv(13, |e| {
            e.ceros(4);
        });
    });
    f.fin()
}

/// La baja de una estación.
pub fn baja(p: &Propia, fila: u16, mac: [u8; 6]) -> Vec<u8> {
    let mut f = Ficha::nueva(p.indice, fila, p.indice);
    f.tlv(0, |e| {
        let conexion = if p.punto_de_acceso { ordenes::CONEXION_DE_ESTACION } else { ordenes::CONEXION_DE_PUNTO };
        e.le32(conexion).u8(0).u8(0).le16(0).bytes(&mac).le16(1);
    });
    f.tabla(fila, 1, |_| {});
    f.fin()
}

/// El código del MCU de cada cifrado que hace el chip.
pub fn codigo_de_cifrado(c: Cifrado) -> Option<u8> {
    match c {
        Cifrado::Wep40 => Some(1),
        Cifrado::Wep104 => Some(2),
        Cifrado::Tkip => Some(4),
        Cifrado::Ccmp128 => Some(5),
        Cifrado::Ccmp256 => Some(6),
        Cifrado::Gcmp128 => Some(7),
        Cifrado::Gcmp256 => Some(8),
        _ => None,
    }
}

/// Pone o quita la clave de una fila. `propia_es_punto`: somos el autenticador.
pub fn clave(bss: u8, fila: u16, muar: u8, clave: Option<&Clave>, propia_es_punto: bool) -> Option<Vec<u8>> {
    let mut f = Ficha::nueva(bss, fila, muar);
    match clave {
        Some(c) => {
            let codigo = codigo_de_cifrado(c.cifrado)?;
            let mut material = [0u8; 32];
            let n = c.clave.len().min(32);
            material[..n].copy_from_slice(&c.clave[..n]);
            // En TKIP el chip quiere primero el MIC de lo que recibe: la estación
            // recibe con el del autenticador, que ya va primero.
            if c.cifrado == Cifrado::Tkip && propia_es_punto {
                material[16..32].rotate_left(8);
            }
            let m = ClaveMcu { cifrado: codigo, indice: c.indice, clave: &material[..n] };
            ordenes::clave(&mut f, Some(&m));
            material.fill(0);
        }
        None => ordenes::clave(&mut f, None),
    }
    Some(f.fin())
}

/// Los dos mensajes que abren o cierran una agregación.
pub struct Agregacion {
    pub tid: u8,
    /// Se envía (si no, se recibe).
    pub envio: bool,
    pub poner: bool,
    pub secuencia: u16,
    pub ventana: u16,
    pub amsdu: bool,
}

pub fn agregacion(bss: u8, fila: u16, mac: [u8; 6], a: &Agregacion) -> [Vec<u8>; 2] {
    let tipo: u8 = if a.envio { 1 } else { 2 };
    let ventana = if a.poner { a.ventana } else { 0 };
    let mut t = Ficha::nueva(bss, fila, bss);
    t.tabla(fila, 2, |t| {
        t.tlv(8, |e| {
            e.u8(a.tid).u8(tipo).ceros(2);
            if a.envio {
                e.le16(if a.poner { a.secuencia } else { 0 }).u8(u8::from(a.poner)).u8(0).le16(ventana).ceros(6).ceros(4);
            } else {
                // Recibir: se vacía lo que hubiera de ese TID con esa MAC.
                e.le16(0).u8(0).u8(0).le16(ventana).bytes(&mac).u8(a.tid).u8(0).u8(1).u8(0);
            }
            e.ceros(4);
        });
    });
    let mut s = Ficha::nueva(bss, fila, bss);
    s.tlv(6, |e| {
        e.u8(a.tid).u8(tipo).u8(u8::from(a.amsdu)).u8(u8::from(a.poner) << (a.tid & 7));
        e.le16(a.secuencia).le16(a.ventana);
    });
    [t.fin(), s.fin()]
}
