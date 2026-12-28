//! Los cuerpos de las órdenes al MCU connac1. Solo arman bytes. La del aparato,
//! la del MAC, la del RTS y la de despertar son las de connac2.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Canal, Edca, EnlaceEstacion};
use mediatek_wifi::bytes::Escritor;

/// Identificadores de las órdenes extendidas que no comparte con connac2.
pub mod id {
    pub const WTBL: u8 = 0x32;
    pub const EDCA: u8 = 0x27;
    pub const DESCARGA_BALIZA: u8 = 0x49;
    pub const POTENCIA: u8 = 0x58;
}

/// Operaciones sobre una fila de la tabla.
pub const REINICIAR_Y_PONER: u8 = 1;
pub const PONER: u8 = 2;
const REINICIAR_TODAS: u8 = 4;

const RED_INFRA: u32 = 1 << 16;
const CONEXION_ESTACION: u32 = 1 << 0 | RED_INFRA;
const CONEXION_PUNTO: u32 = 1 << 1 | RED_INFRA;
const CONEXION_GRUPO: u32 = 1 << 5 | RED_INFRA;

pub const DESCONECTADA: u8 = 0;
pub const AUTORIZADA: u8 = 2;

fn ancho_mcu(a: Ancho) -> u8 {
    match a {
        Ancho::M20SinHt | Ancho::M20 => 0,
        Ancho::M40 => 1,
        Ancho::M80 => 2,
        Ancho::M160 | Ancho::M320 => 3,
        Ancho::M80Mas80 => 6,
    }
}

fn numero_de_centro(banda: Banda, mhz: u16) -> u8 {
    let base = if banda == Banda::G2 { 2407 } else { 5000 };
    (mhz.saturating_sub(base) / 5) as u8
}

/// Los registros de una cabecera con cuenta.
struct Registros {
    e: Escritor,
    n: u16,
}

impl Registros {
    fn nuevos(indice: u8, fila: u16, muar: u8) -> Registros {
        let mut e = Escritor::nuevo();
        e.u8(indice).u8(fila as u8).le16(0).u8(1).u8(muar).u8((fila >> 8) as u8).u8(0);
        Registros { e, n: 0 }
    }

    fn tlv(&mut self, etiqueta: u16, f: impl FnOnce(&mut Escritor)) {
        self.e.tlv(etiqueta, f);
        self.n = self.n.saturating_add(1);
    }

    fn fin(mut self) -> Vec<u8> {
        self.e.fijar_le16(2, self.n);
        self.e.fin()
    }
}

/// Lo que describe un BSS.
pub struct Bss {
    /// El de la interfaz: su MAC propia y su BSS de hardware.
    pub indice: u8,
    pub activo: bool,
    pub punto: bool,
    pub bssid: [u8; 6],
    pub fila: u16,
    pub intervalo: u16,
    pub dtim: u8,
    pub wmm: u8,
    pub banda: Banda,
    pub vht: bool,
}

pub fn bss(b: &Bss) -> Vec<u8> {
    let mut r = Registros::nuevos(b.indice, 0, 0);
    if b.activo {
        let conexion = if b.punto { CONEXION_PUNTO } else { CONEXION_ESTACION };
        r.tlv(0, |e| {
            e.u8(b.indice).u8(b.indice).u8(0).u8(0).le32(conexion).le32(0);
        });
    }
    r.tlv(1, |e| {
        e.le32(RED_INFRA).u8(u8::from(b.activo)).u8(0).le16(b.intervalo).bytes(&b.bssid);
        e.u8(b.wmm).u8(b.dtim).u8(b.fila as u8).u8(0);
        e.u8(crate::ordenes::modos(b.banda, true, b.vht, false)).u8(0).u8(0).u8((b.fila >> 8) as u8).ceros(2);
    });
    r.fin()
}

// --- La tabla ------------------------------------------------------------------

/// Lo de la interfaz que entra en los registros de sus estaciones.
#[derive(Clone, Copy)]
pub struct Propia {
    pub indice: u8,
    pub punto: bool,
    pub bssid: [u8; 6],
    pub aid: u16,
}

/// La estación de la que se arma el registro.
pub struct Otra<'a> {
    pub mac: [u8; 6],
    pub aid: u16,
    pub wmm: bool,
    pub enlace: &'a EnlaceEstacion,
}

/// La petición de tabla: cabecera (fila, operación y cuántos registros) y sus
/// registros.
fn peticion(fila: u16, operacion: u8, n: u16, registros: &[u8]) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(fila as u8).u8(operacion).le16(n).u8((fila >> 8) as u8).ceros(3).bytes(registros);
    e.fin()
}

/// Vacía la tabla entera.
pub fn vaciar_tabla() -> Vec<u8> {
    peticion(0, REINICIAR_TODAS, 0, &[])
}

/// El factor de agregación y si admite LDPC, de sus capacidades.
fn factor(l: &EnlaceEstacion) -> u8 {
    let ht = l.ht.map(|h| h[2] & 3).unwrap_or(0);
    let vht = l.vht.map(|v| (u32::from_le_bytes([v[0], v[1], v[2], v[3]]) >> 23 & 7) as u8).unwrap_or(0);
    ht.max(vht)
}

/// La fila de una estación (`otra`) o la de grupo de la interfaz (`None`), o
/// su borrado (`poner` falso).
pub fn fila(p: &Propia, fila: u16, otra: Option<&Otra>, poner: bool) -> Vec<u8> {
    let mut t = Escritor::nuevo();
    let mut n = 0u16;
    if poner {
        let (mac, muar, qos, aid) = match otra {
            Some(o) => (o.mac, p.indice, o.wmm, if p.punto { o.aid } else { p.aid }),
            None => ([0xff; 6], 0xe, false, 0),
        };
        t.tlv(0, |e| {
            e.bytes(&mac).u8(muar).u8(0).u8(0).u8(u8::from(qos)).u8(0).u8(0).le16(aid).u8(0).u8(0);
        });
        let rca1 = otra.is_none() || !p.punto;
        t.tlv(1, |e| {
            e.u8(0).u8(u8::from(rca1)).u8(1).u8(1).ceros(4);
        });
        // El índice de la ruta espacial.
        t.tlv(16, |e| {
            e.u8(24).ceros(3);
        });
        n += 3;
        if let Some(o) = otra {
            let l = o.enlace;
            if let Some(h) = l.ht {
                let ldpc = u8::from(h[0] & 1 != 0);
                t.tlv(2, |e| {
                    e.u8(1).u8(ldpc).u8(factor(l)).u8(h[2] >> 2 & 7).ceros(4);
                });
                n += 1;
            }
            if let Some(v) = l.vht {
                let ldpc = u8::from(v[0] & 1 << 4 != 0);
                t.tlv(3, |e| {
                    e.u8(ldpc).u8(0).u8(1).u8(0).ceros(4);
                });
                n += 1;
            }
            if let Some(h) = l.ht {
                let dinamico = (h[0] >> 2) & 3 == 1;
                t.tlv(13, |e| {
                    e.u8(u8::from(dinamico)).ceros(3);
                });
                // La guarda corta por ancho, directa a la palabra 5 de la fila.
                let mut sgi = 0u32;
                if h[0] & 1 << 5 != 0 {
                    sgi |= 1 << 8;
                }
                if h[0] & 1 << 6 != 0 {
                    sgi |= 1 << 9;
                }
                if let Some(v) = l.vht {
                    if v[0] & 1 << 5 != 0 {
                        sgi |= 1 << 10;
                    }
                    if v[0] & 1 << 6 != 0 {
                        sgi |= 1 << 11;
                    }
                }
                t.tlv(14, |e| {
                    e.u8(1).u8(5).le16(0).le32(!(0xf << 8)).le32(sgi);
                });
                n += 2;
            }
        }
        // Sin traducir cabeceras: las tramas van y vienen como 802.11.
        t.tlv(6, |e| {
            e.u8(u8::from(!p.punto)).u8(u8::from(p.punto)).u8(1).u8(0);
        });
        n += 1;
    }
    let registros = t.fin();
    peticion(fila, REINICIAR_Y_PONER, n, &registros)
}

/// El registro de una estación (o de la fila de grupo) en el firmware.
pub fn estacion(p: &Propia, fila: u16, otra: Option<&Otra>, estado: u8, nueva: bool) -> Vec<u8> {
    let muar = if otra.is_some() { p.indice } else { 0 };
    let mut r = Registros::nuevos(p.indice, fila, muar);
    let (conexion, aid, mac, qos) = match otra {
        Some(o) if p.punto => (CONEXION_ESTACION, o.aid, o.mac, o.wmm),
        Some(o) => (CONEXION_PUNTO, p.aid, o.mac, o.wmm),
        None if !p.punto && p.bssid != [0; 6] => (CONEXION_GRUPO, p.aid, p.bssid, false),
        None => (CONEXION_GRUPO, 0, [0xff; 6], false),
    };
    let extra: u16 = if nueva && estado != DESCONECTADA { 3 } else { 1 };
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
                e.bytes(&v[0..4]).bytes(&v[4..6]).bytes(&v[8..10]);
            });
        }
    }
    r.fin()
}

/// Un acuerdo de bloque en un sentido.
pub struct Acuerdo {
    pub tid: u8,
    pub envio: bool,
    pub poner: bool,
    pub secuencia: u16,
    pub ventana: u16,
    pub amsdu: bool,
}

/// La parte de la agregación que va en la tabla.
fn ba_tabla(mac: [u8; 6], a: &Acuerdo) -> Vec<u8> {
    let ventana = if a.poner && a.envio { a.ventana } else { 0 };
    let secuencia = if a.poner && a.envio { a.secuencia } else { 0 };
    // El índice del mayor tamaño de ventana que cabe en el acordado.
    let indice = [4u16, 8, 12, 24, 36, 48, 54, 64].iter().rposition(|t| ventana >= *t).unwrap_or(0) as u8;
    let mut t = Escritor::nuevo();
    t.tlv(8, |e| {
        e.u8(a.tid).u8(if a.envio { 1 } else { 2 }).ceros(2);
        if a.envio {
            e.le16(secuencia).u8(u8::from(a.poner)).u8(if a.poner { indice } else { 0 }).le16(ventana);
            e.ceros(10).ceros(4);
        } else {
            // Recibir: se vacía lo que hubiera de ese TID con esa MAC.
            e.le16(0).u8(0).u8(0).le16(0).bytes(&mac).u8(a.tid).u8(0).u8(1).u8(0).ceros(4);
        }
    });
    t.fin()
}

/// La petición de tabla de una agregación.
pub fn agregacion_tabla(fila: u16, mac: [u8; 6], a: &Acuerdo) -> Vec<u8> {
    peticion(fila, PONER, 1, &ba_tabla(mac, a))
}

/// El registro de la agregación en la estación. Con `anidada`, lleva dentro la
/// de tabla (MT7663).
pub fn agregacion_estacion(p: &Propia, fila: u16, a: &Acuerdo, anidada: Option<&[u8]>) -> Vec<u8> {
    let mut r = Registros::nuevos(p.indice, fila, p.indice);
    r.tlv(6, |e| {
        e.u8(a.tid).u8(if a.envio { 1 } else { 2 }).u8(u8::from(a.amsdu)).u8(u8::from(a.poner) << (a.tid & 7));
        e.le16(a.secuencia).le16(a.ventana);
    });
    if let Some(tabla) = anidada {
        r.tlv(13, |e| {
            e.bytes(tabla);
        });
    }
    r.fin()
}

/// El registro de estación con su fila dentro (MT7663).
pub fn con_tabla(registro: Vec<u8>, tabla: &[u8]) -> Vec<u8> {
    let cuenta = registro.get(2).copied().unwrap_or(0);
    let mut e = Escritor::nuevo();
    e.bytes(&registro);
    e.tlv(13, |e| {
        e.bytes(tabla);
    });
    e.fijar_le16(2, u16::from(cuenta) + 1);
    e.fin()
}

// --- Radio ---------------------------------------------------------------------

/// Los parámetros de una cola de acceso: `cola` del hardware.
pub fn edca(cola: u8, p: &Edca) -> Vec<u8> {
    let exponente = |v: u16| (u16::BITS - v.leading_zeros()) as u8;
    let minimo = if p.cw_min != 0 { exponente(p.cw_min) } else { 5 };
    let maximo = if p.cw_max != 0 { exponente(p.cw_max) } else { 10 };
    let mut e = Escritor::nuevo();
    e.u8(1).ceros(3).u8(cola).u8(0x0f).u8(p.aifsn).u8(minimo).le16(u16::from(maximo)).le16(p.txop);
    e.fin()
}

/// Motivos de un cambio de canal.
pub const CAMBIO_NORMAL: u8 = 0;
pub const CAMBIO_BUSQUEDA: u8 = 9;

/// El canal, sus antenas y la potencia por tasa (`potencia` en medios dBm).
/// En el MT7615 las entradas tras las de tasa son las rebajas por flujos.
pub fn canal(c: &Canal, es_7663: bool, antenas: u8, motivo: u8, potencia: u8) -> Vec<u8> {
    let centro = numero_de_centro(c.banda, c.centro);
    let segundo = if c.centro2 != 0 { numero_de_centro(c.banda, c.centro2) } else { 0 };
    let mut tabla = [potencia; 53];
    if !es_7663 {
        tabla[49..].fill(0);
    }
    let mascara = (1u8 << antenas.clamp(1, 4)) - 1;
    let mut e = Escritor::nuevo();
    e.u8(c.numero()).u8(centro).u8(ancho_mcu(c.ancho)).u8(antenas).u8(mascara).u8(motivo).u8(0).u8(segundo);
    e.le16(0).u8(0).u8(0).le32(0).ceros(4).bytes(&tabla).ceros(3);
    e.fin()
}

/// Activa los límites de potencia por tasa.
pub fn potencia_por_tasa() -> [u8; 4] {
    [0, 1, 0, 0]
}

/// La calibración del equipo: el trozo de la memoria de fábrica que pide cada
/// chip.
pub fn calibracion(es_7663: bool, datos: &[u8]) -> Vec<u8> {
    let trozo = if es_7663 { datos.get(..0x600) } else { datos.get(0x34..0x3bf) }.unwrap_or(&[]);
    let mut e = Escritor::nuevo();
    e.u8(1).u8(u8::from(es_7663)).le16(trozo.len() as u16).bytes(trozo);
    e.fin()
}

/// La baliza que el firmware emite: `paquete` es descriptor y trama; `tim`,
/// dónde empieza el elemento TIM dentro de él.
pub fn baliza(indice: u8, fila: u16, paquete: Option<(&[u8], u16)>) -> Vec<u8> {
    let (datos, tim) = paquete.unwrap_or((&[], 0));
    let mut e = Escritor::nuevo();
    e.u8(indice).u8(u8::from(paquete.is_some())).u8(fila as u8).u8(0).u8(0).u8(0);
    e.le16(0).le16(datos.len() as u16).le16(tim).fijo(datos, 512).u8(0).u8(0).le16(0);
    e.fin()
}
