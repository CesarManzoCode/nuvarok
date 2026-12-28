//! Los cuerpos de las órdenes extendidas al MCU (connac2 de estos chips).
//! Solo arman bytes.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Canal, Edca, EnlaceEstacion};
use mediatek_wifi::aire;
use mediatek_wifi::bytes::{Escritor, le16};

/// Identificadores de las órdenes extendidas.
pub mod id {
    pub const EFUSE: u8 = 0x01;
    pub const ENERGIA: u8 = 0x07;
    pub const CANAL: u8 = 0x08;
    pub const EFUSE_BUFFER: u8 = 0x21;
    pub const ESTACION: u8 = 0x25;
    pub const BSS: u8 = 0x26;
    pub const EDCA: u8 = 0x27;
    pub const APARATO: u8 = 0x2a;
    pub const GRUPO: u8 = 0x36;
    pub const PROTECCION: u8 = 0x3e;
    pub const MAC: u8 = 0x46;
    pub const TRADUCCION_RX: u8 = 0x47;
    pub const RUTA_RX: u8 = 0x4e;
    pub const EFUSE_LIBRE: u8 = 0x4f;
    pub const POTENCIA: u8 = 0x58;
    pub const TERMICO: u8 = 0x23;
}

/// Tipos de conexión: rol y red de infraestructura.
const RED_INFRA: u32 = 1 << 16;
pub const CONEXION_ESTACION: u32 = 1 << 0 | RED_INFRA;
pub const CONEXION_PUNTO: u32 = 1 << 1 | RED_INFRA;
const CONEXION_GRUPO: u32 = 1 << 5 | RED_INFRA;

/// Estados de una conexión.
pub const DESCONECTADA: u8 = 0;
pub const CONECTADA: u8 = 1;
pub const AUTORIZADA: u8 = 2;

/// El código de ancho del MCU.
pub(crate) fn ancho_mcu(a: Ancho) -> u8 {
    match a {
        Ancho::M20SinHt | Ancho::M20 => 0,
        Ancho::M40 => 1,
        Ancho::M80 => 2,
        Ancho::M160 => 3,
        Ancho::M80Mas80 => 6,
        Ancho::M320 => 7,
    }
}

/// El número de canal de una frecuencia central (que no es un canal de 20).
pub(crate) fn numero_de_centro(banda: Banda, mhz: u16) -> u8 {
    let base = match banda {
        Banda::G2 => 2407,
        Banda::G5 => 5000,
        Banda::G6 => 5950,
    };
    (mhz.saturating_sub(base) / 5) as u8
}

/// Los bits de modo de la banda: a, b, g, n, ac, ax en 2,4 y ax en las demás.
pub fn modos(banda: Banda, ht: bool, vht: bool, he: bool) -> u8 {
    match banda {
        Banda::G2 => 1 << 1 | 1 << 2 | u8::from(ht) << 3 | u8::from(he) << 6,
        Banda::G5 => 1 | u8::from(ht) << 4 | u8::from(vht) << 5 | u8::from(he) << 7,
        // En 6 GHz no se anuncian HT ni VHT, pero el chip los quiere puestos.
        Banda::G6 => 1 | 1 << 4 | 1 << 5 | 1 << 7,
    }
}

// --- Interfaz propia -----------------------------------------------------------

/// Pone o quita una MAC propia (`omac`) en una banda.
pub fn aparato(omac: u8, banda: u8, activo: bool, mac: &[u8; 6]) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(omac).u8(banda).le16(1).u8(1).ceros(3);
    e.tlv(0, |e| {
        e.u8(u8::from(activo)).u8(banda).bytes(mac);
    });
    e.fin()
}

/// Lo que describe un BSS.
pub struct Bss {
    /// El de la interfaz, que es también su MAC propia y su grupo de colas.
    pub indice: u8,
    /// La banda del chip donde vive.
    pub radio: u8,
    pub activo: bool,
    pub punto: bool,
    pub bssid: [u8; 6],
    /// La fila de las tramas de grupo (punto) o la del punto (estación).
    pub fila: u16,
    pub intervalo: u16,
    pub dtim: u8,
    pub cifrado: u8,
    pub canal: Canal,
    pub flujos: u8,
    /// Flujos en 160 MHz; 0 si no llega.
    pub flujos160: u8,
    pub ht: bool,
    pub vht: bool,
    pub he: bool,
    /// El color de la red (0 apagado) y el umbral de RTS en HE.
    pub color: u8,
    pub rts_he: u16,
}

/// Cabecera de una orden de BSS o de estación y sus registros.
pub(crate) struct Registros {
    e: Escritor,
    n: u16,
}

impl Registros {
    pub(crate) fn nuevos(indice: u8, fila: u16, muar: u8) -> Registros {
        let mut e = Escritor::nuevo();
        e.u8(indice).u8(fila as u8).le16(0).u8(1).u8(muar).u8((fila >> 8) as u8).u8(0);
        Registros { e, n: 0 }
    }

    pub(crate) fn tlv(&mut self, etiqueta: u16, f: impl FnOnce(&mut Escritor)) {
        self.e.tlv(etiqueta, f);
        self.n = self.n.saturating_add(1);
    }

    pub(crate) fn fin(mut self) -> Vec<u8> {
        self.e.fijar_le16(2, self.n);
        self.e.fin()
    }
}

pub fn bss(b: &Bss) -> Vec<u8> {
    let mut r = Registros::nuevos(b.indice, 0, 0);
    let conexion = if b.punto { CONEXION_PUNTO } else { CONEXION_ESTACION };
    if b.activo {
        r.tlv(0, |e| {
            e.u8(b.indice).u8(b.indice).u8(b.radio).u8(0).le32(conexion).le32(0);
        });
    }
    let banda = b.canal.banda;
    r.tlv(1, |e| {
        e.le32(RED_INFRA).u8(u8::from(b.activo)).u8(0).le16(b.intervalo).bytes(&b.bssid);
        e.u8(b.indice % 4).u8(b.dtim).u8(b.fila as u8).u8(b.cifrado);
        e.u8(modos(banda, b.ht, b.vht, b.he)).u8(0).u8(0).u8((b.fila >> 8) as u8).ceros(2);
    });
    if b.activo {
        let centro = numero_de_centro(banda, b.canal.centro);
        let segundo = if b.canal.centro2 != 0 { numero_de_centro(banda, b.canal.centro2) } else { 0 };
        // Sin HE, o como punto de acceso, el chip no contesta disparos HE.
        let sin_disparos = !b.he || b.punto;
        r.tlv(2, |e| {
            e.u8(b.canal.numero()).u8(centro).u8(segundo).u8(ancho_mcu(b.canal.ancho)).u8(0).u8(u8::from(sin_disparos)).ceros(2);
        });
        // Tasas de difusión: preámbulo corto en 2,4; OFDM de 6 en las demás.
        r.tlv(8, |e| {
            if banda == Banda::G2 {
                e.le16(0).le16(0).u8(1);
            } else {
                e.le16(0x2000).le16(0x2080).u8(0);
            }
            e.ceros(7);
        });
        // El control de tasas del firmware para el BSS.
        r.tlv(10, |e| {
            e.u8(u8::from(b.punto)).u8(0).u8(1).u8(b.flujos).u8(b.flujos).u8(4);
            // Sin SGI ni GF forzados, sin filtros por ancho ni antena.
            e.ceros(10).u8(2).ceros(3);
            e.le16(110).le16((-70i16) as u16).le16(2).le16(0);
            e.le32(0xfdf).le32(500).le32(100);
        });
        r.tlv(11, |e| {
            e.le32(0xffff).le32(0xff7f_ffff).le16(2).u8(1).u8(0);
        });
        if b.he {
            r.tlv(12, |e| {
                e.u8(u8::from(b.color == 0)).u8(b.color).ceros(2);
            });
            // Extensión de paquete 4 (16 µs) y el umbral de RTS en unidades de
            // 32 µs; después, el mapa de MCS para 80, 160 y 80+80 MHz.
            r.tlv(13, |e| {
                let rts = if b.rts_he == 0 { 1023 } else { b.rts_he };
                let mapa160 = if b.flujos160 == 0 { 0 } else { aire::mapa_he(b.flujos160) };
                e.u8(4).u8(0).le16(rts).le16(aire::mapa_he(b.flujos)).le16(mapa160).le16(0).ceros(6);
            });
        }
    }
    r.fin()
}

/// La baliza que el firmware emite: `paquete` es su descriptor y la trama.
/// `tim`: dónde empieza el elemento TIM dentro de la trama.
pub fn baliza(indice: u8, paquete: Option<(&[u8], u16)>) -> Vec<u8> {
    let mut r = Registros::nuevos(indice, 0, 0);
    r.tlv(15, |e| {
        // La cabecera del TLV de balizas: versión, puesta y sus hijos.
        let Some((datos, tim)) = paquete else {
            e.u8(0).u8(0).le16(0);
            return;
        };
        e.u8(0).u8(1).le16(1);
        let largo = (12 + datos.len()).next_multiple_of(4);
        let inicio = e.largo();
        e.le16(3).le16(largo as u16).le16(tim).le16(0).le16(0).le16(datos.len() as u16).bytes(datos);
        let falta = largo.saturating_sub(e.largo() - inicio);
        e.ceros(falta);
    });
    r.fin()
}

// --- Estaciones ----------------------------------------------------------------

/// Lo de la interfaz que entra en los registros de sus estaciones.
#[derive(Clone, Copy)]
pub struct Propia {
    pub indice: u8,
    pub radio: u8,
    pub punto: bool,
    pub bssid: [u8; 6],
    pub aid: u16,
    pub banda: Banda,
}

/// La estación de la que se arma el registro.
pub struct Otra<'a> {
    pub fila: u16,
    pub mac: [u8; 6],
    pub aid: u16,
    pub wmm: bool,
    pub enlace: &'a EnlaceEstacion,
}

/// La fila de la tabla: se reinicia al registrarla. Con `otra` en `None` es la
/// de grupo de la interfaz.
fn tabla(r: &mut Registros, p: &Propia, fila: u16, otra: Option<&Otra>) {
    let mut t = Escritor::nuevo();
    let mut n = 0u16;
    let (mac, muar, qos, aid) = match otra {
        Some(o) => (o.mac, p.indice, o.wmm, if p.punto { o.aid } else { p.aid }),
        None => (if p.punto { [0xff; 6] } else { p.bssid }, 0xe, false, 0),
    };
    t.tlv(0, |e| {
        e.bytes(&mac).u8(muar).u8(0).u8(0).u8(u8::from(qos)).u8(0).u8(0).le16(aid).u8(0).u8(0);
    });
    let rca1 = otra.is_none() || !p.punto;
    t.tlv(1, |e| {
        e.u8(0).u8(u8::from(rca1)).u8(1).u8(1).ceros(4);
    });
    // Sin traducir cabeceras: las tramas van y vienen como 802.11.
    t.tlv(6, |e| {
        e.u8(u8::from(!p.punto)).u8(u8::from(p.punto)).u8(1).u8(0);
    });
    n += 3;
    if let Some(o) = otra {
        let ht = o.enlace.ht;
        let vht = o.enlace.vht;
        // En 6 GHz no hay HT ni VHT: sus largos vienen en la capacidad HE.
        let seis = o.enlace.he_6ghz.filter(|_| p.banda == Banda::G6);
        let mut factor = ht.map(|h| h[2] & 3).unwrap_or(0);
        if let Some(v) = vht {
            factor = factor.max((u32::from_le_bytes([v[0], v[1], v[2], v[3]]) >> 23 & 7) as u8);
        }
        if let Some(c) = seis {
            factor = (c >> 3 & 7) as u8;
        }
        let de_ht = ht.map(|h| (u8::from(h[0] & 1 != 0), h[2] >> 2 & 7)).or(seis.map(|c| (0, (c & 7) as u8)));
        if let Some((ldpc, densidad)) = de_ht {
            t.tlv(2, |e| {
                e.u8(1).u8(ldpc).u8(factor).u8(densidad).ceros(4);
            });
            n += 1;
        }
        if vht.is_some() || seis.is_some() {
            let ldpc = u8::from(vht.is_some_and(|v| v[0] & 1 << 4 != 0));
            t.tlv(3, |e| {
                e.u8(ldpc).u8(0).u8(1).u8(0).ceros(4);
            });
            n += 1;
        }
        if let Some(h) = ht {
            // Ahorro de antenas dinámico: los bits 2 y 3 valen 1.
            let dinamico = (h[0] >> 2) & 3 == 1;
            t.tlv(13, |e| {
                e.u8(u8::from(dinamico)).ceros(3);
            });
            n += 1;
        }
    }
    let registros = t.fin();
    r.tlv(13, |e| {
        e.u8(fila as u8).u8(1).le16(n).u8((fila >> 8) as u8).ceros(3).bytes(&registros);
    });
}

/// Registra una estación (`otra`) o la fila de grupo de la interfaz (`None`).
pub fn estacion(p: &Propia, fila: u16, otra: Option<&Otra>, estado: u8, nueva: bool) -> Vec<u8> {
    let muar = if otra.is_some() { p.indice } else { 0xe };
    let mut r = Registros::nuevos(p.indice, fila, muar);
    let (conexion, aid, mac, qos) = match otra {
        Some(o) if p.punto => (CONEXION_ESTACION, o.aid, o.mac, o.wmm),
        Some(o) => (CONEXION_PUNTO, p.aid, o.mac, o.wmm),
        None if !p.punto && p.bssid != [0; 6] => (CONEXION_GRUPO, p.aid, p.bssid, false),
        None => (CONEXION_GRUPO, 0, [0xff; 6], false),
    };
    let mut extra = 1u16;
    if nueva && estado != DESCONECTADA {
        extra |= 2;
    }
    r.tlv(0, |e| {
        e.le32(conexion).u8(estado).u8(u8::from(qos)).le16(aid).bytes(&mac).le16(extra);
    });
    if let Some(o) = otra
        && estado != DESCONECTADA
    {
        if let Some(h) = o.enlace.ht {
            r.tlv(9, |e| {
                e.le16(u16::from_le_bytes([h[0], h[1]])).le16(0);
            });
        }
        if let Some(v) = o.enlace.vht {
            // Capacidades, mapa de recepción y mapa de envío.
            r.tlv(10, |e| {
                e.bytes(&v[0..4]).bytes(&v[4..6]).bytes(&v[8..10]).ceros(4);
            });
        }
    }
    if nueva || estado != DESCONECTADA {
        tabla(&mut r, p, fila, otra);
    }
    if let Some(o) = otra
        && estado != DESCONECTADA
        && let Some(h) = o.enlace.he.as_deref().filter(|h| h.len() >= LARGO_DE_HE)
    {
        let en_160 = matches!(o.enlace.ancho, Ancho::M160 | Ancho::M80Mas80);
        r.tlv(14, |e| {
            he_de_estacion(e, h, en_160);
        });
        let vht_mu = o.enlace.vht.is_some_and(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]) & 0x0008_0000 != 0);
        r.tlv(18, |e| {
            muru(e, h, vht_mu);
        });
    }
    r.fin()
}

/// El mínimo de un `HE Capabilities`: MAC (6), PHY (11) y los mapas de 80 MHz.
const LARGO_DE_HE: usize = 21;

/// El registro HE de una estación, sacado de su `HE Capabilities`.
fn he_de_estacion(e: &mut Escritor, h: &[u8], en_160: bool) {
    let mac = |i: usize| h.get(i).copied().unwrap_or(0);
    let fis = |i: usize| h.get(6 + i).copied().unwrap_or(0);
    // (byte, bit) de la capacidad y el bit del registro.
    let marcas: [(u8, u8, u32); 21] = [
        (mac(0), 0x01, 0),
        (mac(4), 0x04, 1),
        (mac(2), 0x08, 2),
        (mac(3), 0x02, 3),
        (mac(4), 0x40, 4),
        (fis(1), 0x20, 6),
        (fis(6), 0x10, 7),
        (fis(6), 0x20, 8),
        (fis(2), 0x04, 9),
        (fis(2), 0x08, 10),
        (fis(7), 0x40, 11),
        (fis(7), 0x80, 12),
        (fis(1), 0x40, 13),
        (fis(7), 0x04, 14),
        (fis(8), 0x10, 15),
        (fis(8), 0x01, 16),
        (fis(2), 0x02, 17),
        (fis(0), 0x60, 18),
        (fis(9), 0x04, 19),
        (fis(9), 0x08, 20),
        (0, 0, 31),
    ];
    let capacidad = marcas.iter().filter(|(v, m, _)| v & m != 0).fold(0u32, |c, (_, _, bit)| c | 1 << bit);
    e.le32(capacidad);
    // Relleno de los disparos, largo de A-MPDU, anchos, clase y preámbulo
    // perforado.
    e.u8((mac(1) & 0x0c) >> 2).u8((mac(3) & 0x18) >> 3).u8(fis(0) >> 1).u8((fis(1) & 0x10) >> 4);
    // DCM al enviar y al recibir, RU máxima, preámbulo y extensión de paquete.
    e.u8(fis(3) & 0x03).u8((fis(3) & 0x04) >> 2).u8((fis(3) & 0x18) >> 3).u8((fis(3) & 0x20) >> 5);
    e.u8((fis(8) & 0xc0) >> 6).u8(fis(1) & 0x0f).u8(2).u8(0);
    let mapa = |o: usize| le16(h, o).unwrap_or(0);
    let mas_80 = fis(0) & 0x10 != 0;
    e.le16(mapa(17)).le16(if en_160 { mapa(21) } else { 0 }).le16(if en_160 && mas_80 { mapa(25) } else { 0 }).ceros(2);
}

/// Lo que puede el reparto en frecuencia y antenas con esa estación.
fn muru(e: &mut Escritor, h: &[u8], vht_mu: bool) {
    let mac = |i: usize| h.get(i).copied().unwrap_or(0);
    let fis = |i: usize| h.get(6 + i).copied().unwrap_or(0);
    // Solo reparto en frecuencia al enviar: no hay sondeo de haces.
    e.u8(1).u8(0).u8(0).u8(0).ceros(4);
    e.u8(fis(1) & 0x0f).u8((fis(8) & 0x02) >> 1).u8((fis(8) & 0x04) >> 2).u8((fis(8) & 0x08) >> 3).ceros(4);
    e.u8((mac(1) & 0x0c) >> 2).u8((mac(2) & 0x40) >> 6).u8((mac(3) & 0x04) >> 2).u8(0).u8(0).u8((mac(3) & 0x80) >> 7).ceros(2);
    e.u8(u8::from(vht_mu)).u8((fis(6) & 0x40) >> 6).ceros(2);
    e.u8((fis(2) & 0x40) >> 6).u8((fis(2) & 0x80) >> 7).ceros(2);
}

/// El control de tasas del firmware para una estación.
pub fn tasas(p: &Propia, fila: u16, o: &Otra, canal: &Canal, flujos: u8) -> Vec<u8> {
    let mut r = Registros::nuevos(p.indice, fila, p.indice);
    let l = o.enlace;
    let cck = (l.tasas & 0x0f) as u8;
    let ofdm = (l.tasas >> 4) as u8;
    let cck = if p.banda == Banda::G2 { cck } else { 0 };
    let flujos = l.flujos.clamp(1, 4).min(flujos.max(1));
    // STA_CAP: WMM, SGI, STBC, LDPC, HT y VHT.
    let mut capacidad = u32::from(o.wmm);
    let mut modo = 0u8;
    if cck != 0 {
        modo |= 1 << 0;
    }
    if ofdm != 0 {
        modo |= 1 << 1;
    }
    let mut factor = 0u8;
    let mut ht_mcs = [0u8; 4];
    let mut mmps = 3u8;
    if let Some(h) = l.ht {
        modo |= 1 << 2;
        factor = h[2] & 3;
        let c = u16::from_le_bytes([h[0], h[1]]);
        capacidad |= 1 << 26;
        for (bit, marca) in [(0x20u16, 4u32), (0x40, 5), (0x80, 6), (0x300, 7), (0x01, 24)] {
            if c & bit != 0 {
                capacidad |= 1 << marca;
            }
        }
        for (i, m) in ht_mcs.iter_mut().enumerate().take(usize::from(flujos)) {
            *m = h[3 + i];
        }
        mmps = match (c >> 2) & 3 {
            0 => 0,
            1 => 1,
            _ => 3,
        };
    }
    let mut vht_mcs = [0u16; 4];
    if let Some(v) = l.vht {
        modo |= 1 << 3;
        let c = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
        factor = factor.max((c >> 23 & 7) as u8);
        capacidad |= 1 << 27;
        for (bit, marca) in [(1u32 << 5, 16u32), (1 << 6, 17), (1 << 7, 18), (7 << 8, 19), (1 << 4, 23)] {
            if c & bit != 0 {
                capacidad |= 1 << marca;
            }
        }
        let mapa = u16::from_le_bytes([v[4], v[5]]);
        for (i, m) in vht_mcs.iter_mut().enumerate().take(usize::from(flujos)) {
            *m = match mapa >> (2 * i) & 3 {
                0 => 0x0ff,
                1 => 0x1ff,
                2 => 0x3ff,
                _ => 0,
            };
        }
    }
    let he = l.he.as_deref().filter(|h| h.len() >= LARGO_DE_HE);
    if he.is_some() {
        modo |= 1 << 4;
        capacidad |= 1 << 28;
        if let Some(c) = l.he_6ghz.filter(|_| p.banda == Banda::G6) {
            factor = (c >> 3 & 7) as u8;
        }
    }
    let ancho = ancho_mcu(l.ancho).min(ancho_mcu(canal.ancho)).min(3);
    let fase = modos(p.banda, l.ht.is_some(), l.vht.is_some(), he.is_some());
    // El control de tasas lee de aquí lo de HE.
    if let Some(h) = he {
        let en_160 = matches!(l.ancho, Ancho::M160 | Ancho::M80Mas80);
        r.tlv(14, |e| {
            he_de_estacion(e, h, en_160);
        });
    }
    r.tlv(1, |e| {
        e.u8(1).u8(1).u8(fase).u8(canal.numero()).u8(ancho).u8(0).u8(0).u8(0);
        e.bytes(&ht_mcs).u8(mmps).u8(0).u8(factor).u8(0).u8((cck.count_ones() + ofdm.count_ones()) as u8);
        e.u8(modo).u8(cck).u8(ofdm).le32(u32::from_le_bytes(ht_mcs));
        for m in vht_mcs {
            e.le16(m);
        }
        e.ceros(4).le32(capacidad);
        // Descripción física: solo el ancho.
        e.ceros(4).u8(ancho).ceros(4);
    });
    r.fin()
}

/// Quita una estación y su fila.
pub fn baja(p: &Propia, fila: u16, mac: [u8; 6]) -> Vec<u8> {
    let mut r = Registros::nuevos(p.indice, fila, p.indice);
    let conexion = if p.punto { CONEXION_ESTACION } else { CONEXION_PUNTO };
    r.tlv(0, |e| {
        e.le32(conexion).u8(DESCONECTADA).u8(0).le16(0).bytes(&mac).le16(1);
    });
    r.fin()
}

/// Pone (`material` con su código e índice) o quita la clave de una fila.
pub fn clave(indice: u8, fila: u16, muar: u8, material: Option<(u8, u8, &[u8])>) -> Vec<u8> {
    let mut r = Registros::nuevos(indice, fila, muar);
    r.tlv(17, |e| match material {
        Some((cifrado, id, datos)) => {
            e.u8(0).u8(1).le16(0);
            e.u8(cifrado).u8(36).u8(id).u8(datos.len().min(32) as u8).fijo(datos, 32);
        }
        None => {
            e.u8(1).u8(0).le16(0);
        }
    });
    r.fin()
}

/// Un acuerdo de bloque en un sentido.
pub struct Acuerdo {
    pub tid: u8,
    /// Se envía (si no, se recibe).
    pub envio: bool,
    pub poner: bool,
    pub secuencia: u16,
    pub ventana: u16,
    pub amsdu: bool,
}

/// Las dos órdenes que abren o cierran una agregación: la fila de la tabla y
/// el registro de la estación.
pub fn agregacion(p: &Propia, fila: u16, mac: [u8; 6], a: &Acuerdo) -> [Vec<u8>; 2] {
    let tipo: u8 = if a.envio { 1 } else { 2 };
    let ventana = if a.poner { a.ventana } else { 0 };
    let secuencia = if a.poner { a.secuencia } else { 0 };
    let mut t = Escritor::nuevo();
    t.tlv(8, |e| {
        e.u8(a.tid).u8(tipo).ceros(2);
        if a.envio {
            e.le16(secuencia).u8(u8::from(a.poner)).u8(0).le16(ventana).ceros(6).ceros(4);
        } else {
            // Recibir: se vacía lo que hubiera de ese TID con esa MAC.
            e.le16(0).u8(0).u8(0).le16(ventana).bytes(&mac).u8(a.tid).u8(0).u8(1).u8(p.radio);
        }
        e.ceros(4);
    });
    let registros = t.fin();
    let mut tabla = Registros::nuevos(p.indice, fila, p.indice);
    tabla.tlv(13, |e| {
        e.u8(fila as u8).u8(2).le16(1).u8((fila >> 8) as u8).ceros(3).bytes(&registros);
    });
    let mut estacion = Registros::nuevos(p.indice, fila, p.indice);
    estacion.tlv(6, |e| {
        e.u8(a.tid).u8(tipo).u8(u8::from(a.amsdu)).u8(u8::from(a.poner) << (a.tid & 7));
        e.le16(a.secuencia).le16(a.ventana);
    });
    [tabla.fin(), estacion.fin()]
}

/// El grupo de reparto de aire de una fila.
pub fn grupo(fila: u16, grupo: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.le32(1).u8(fila as u8).u8(0).u8((fila >> 8) as u8).ceros(5).le32(grupo).ceros(8);
    e.fin()
}

/// Los parámetros de acceso al medio, en el orden de las colas del chip.
pub fn edca(indice: u8, parametros: &[Edca; 4]) -> Vec<u8> {
    let exponente = |v: u16| (u16::BITS - v.leading_zeros()) as u8;
    let mut e = Escritor::nuevo();
    e.u8(4).u8(0).u8(1).u8(1);
    for (cola, p) in parametros.iter().enumerate() {
        let minimo = if p.cw_min != 0 { exponente(p.cw_min) } else { 5 };
        let maximo = if p.cw_max != 0 { exponente(p.cw_max) } else { 10 };
        e.u8((indice % 4) * 4 + cola as u8).u8(0x0f).u8(p.aifsn).u8(minimo);
        e.le16(u16::from(maximo)).le16(p.txop);
    }
    e.fin()
}

// --- Radio ---------------------------------------------------------------------

/// Enciende o apaga el MAC de una banda.
pub fn mac(banda: u8, encendido: bool) -> [u8; 4] {
    [u8::from(encendido), banda, 0, 0]
}

/// Sin traducir cabeceras al recibir.
pub fn sin_traduccion() -> [u8; 8] {
    [0; 8]
}

/// El umbral de RTS de una banda.
pub fn umbral_rts(banda: u8, bytes: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(1).u8(banda).le16(0).le32(bytes).le32(2);
    e.fin()
}

/// Saca la banda del ahorro de energía del firmware.
pub fn despierto(banda: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    // Función 5, salir; el resto de campos va en cero.
    e.u8(5).u8(2).ceros(18).u8(banda).ceros(11);
    e.fin()
}

/// Motivos de un cambio de canal.
pub const CAMBIO_NORMAL: u8 = 0;
pub const CAMBIO_BUSQUEDA: u8 = 9;

/// El canal de una banda del chip. Para `RUTA_RX`, `antenas_rx` es la máscara;
/// para `CANAL`, la cuenta.
pub fn canal(c: &Canal, banda: u8, flujos: u8, antenas_rx: u8, motivo: u8) -> Vec<u8> {
    let centro = numero_de_centro(c.banda, c.centro);
    let segundo = if c.centro2 != 0 { numero_de_centro(c.banda, c.centro2) } else { 0 };
    let banda_de_radio = match c.banda {
        Banda::G2 => 0u8,
        Banda::G5 => 1,
        Banda::G6 => 2,
    };
    let mut e = Escritor::nuevo();
    e.u8(c.numero()).u8(centro).u8(ancho_mcu(c.ancho)).u8(flujos).u8(antenas_rx).u8(motivo).u8(banda).u8(segundo);
    e.le16(0).u8(banda_de_radio).u8(0).le32(0).ceros(3).ceros(57);
    e.fin()
}

/// Cuánto puede transmitir la radio en cada uno de los cuatro niveles de la
/// protección térmica (en %).
pub fn ciclo_termico(banda: u8, nivel: u8, porciento: u8) -> [u8; 4] {
    [4, banda, nivel, porciento]
}

/// Quita la protección térmica de la radio (para volver a ponerla).
pub fn sin_termico(banda: u8) -> [u8; 4] {
    [3, banda, 1, 1]
}

/// La activa: recorta a los `GRADOS_DE_RECORTE` y vuelve a lo normal al bajar
/// a los `GRADOS_DE_VUELTA`.
pub fn termico(banda: u8) -> Vec<u8> {
    const GRADOS_DE_RECORTE: u32 = 120;
    const GRADOS_DE_VUELTA: u32 = 100;
    let mut e = Escritor::nuevo();
    // Recortar el tiempo de envío al pasar el umbral alto, medido 10 veces.
    e.u8(2).u8(banda).u8(1).u8(1).le32(GRADOS_DE_RECORTE).le32(GRADOS_DE_VUELTA).le16(10).ceros(2);
    e.fin()
}

/// Activa los límites de potencia por tasa de la radio `banda`.
pub fn activar_limites(banda: u8) -> [u8; 4] {
    [0, 1, banda, 0]
}

/// El límite de cada tasa de la radio, en medios dBm por cadena: CCK (4), OFDM
/// (8), HT (8 y 9), VHT (4 anchos de 12) y HE (7 unidades de 12).
pub fn limites_por_tasa(banda: u8, tope: i8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(4).u8(0).u8(banda).bytes(&[tope as u8; 161]);
    e.fin()
}

/// Lectura de un bloque de 16 bytes de la memoria de fábrica.
pub fn leer_efuse(direccion: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.le32(direccion).le32(0).ceros(16);
    e.fin()
}

/// Cuántos bloques de la memoria de fábrica quedan libres.
pub const EFUSE_LIBRES: [u8; 4] = [0, 1, 0, 0];

/// La calibración sale de la memoria de fábrica.
pub const CALIBRACION_DEL_CHIP: [u8; 4] = [0, 1, 0, 0];

/// Una página (de hasta 1 KiB) de una calibración dada por el anfitrión.
pub fn calibracion(pagina: u8, paginas: u8, datos: &[u8]) -> Vec<u8> {
    let formato = (paginas.saturating_sub(1) & 7) << 5 | (pagina & 7) << 2 | 1;
    let mut e = Escritor::nuevo();
    e.u8(1).u8(formato).le16(datos.len() as u16).bytes(datos);
    e.fin()
}
