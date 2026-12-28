//! De lo que pide el servicio al descriptor del chip, y de vuelta: con qué tasa,
//! a qué identificador y por qué cola sale cada trama, y qué dice el chip de
//! cada una que entra.

use controlador::familias::wifi::{Ancho, Envio, Estacion, Tasa, Trama, recibida};
use realtek_wifi::Cola;

use crate::chip::Chip;
use crate::descriptor::{InfoTx, QSEL_ALTA, QSEL_GESTION, Recibido};
use crate::ordenes::Tasas;
use crate::r8814a;

/// Lo que hace falta saber de una estación para enviarle.
#[derive(Clone, Copy, Default)]
pub struct Perfil {
    pub tasas: Tasas,
    /// La tasa más alta con la que arranca el firmware.
    pub tope: u32,
    pub max_agregados: u32,
    pub densidad: u32,
    pub stbc: bool,
}

const CCK: u64 = 0x0000f;
const OFDM: u64 = 0x00ff0;
const HT_1: u64 = 0xff000;
const HT_2: u64 = 0xff000 << 8;
const HT_3: u64 = 0xff000 << 16;
const VHT_1: u64 = 0x3ff000;
const VHT_2: u64 = 0x3ff000 << 10;
const VHT_3: u64 = 0x3ff000 << 20;

/// El grupo de tasas que entiende el firmware para estas normas, ancho y
/// cadenas.
fn grupo(b: bool, g: bool, n: bool, ac: bool, ancho: u8, flujos: u8) -> u32 {
    let por = |una: u32, con_dos: u32| if flujos >= 2 { con_dos } else { una };
    if flujos >= 3 && ac {
        13
    } else if flujos >= 3 && n {
        14
    } else if ac {
        match (b, ancho >= 2) {
            (false, _) | (true, true) => por(10, 9),
            (true, false) => por(11, 12),
        }
    } else if n {
        match (b, ancho) {
            (false, _) => por(5, 4),
            (true, 1) => por(1, 0),
            (true, _) => por(3, 2),
        }
    } else if b && g {
        6
    } else if g {
        7
    } else {
        8
    }
}

/// Lo que se le puede mandar a `estacion` en un canal de ancho `canal` (0, 1 o
/// 2) con `cadenas` flujos propios.
pub fn perfil(estacion: &Estacion, macid: u8, g5: bool, canal: u8, cadenas: u8) -> Perfil {
    let Some(e) = estacion.enlaces.first() else {
        let solo = if g5 { OFDM } else { CCK };
        return Perfil { tasas: Tasas { macid, rate_id: if g5 { 7 } else { 8 }, mascara: solo, ..Tasas::default() }, ..Perfil::default() };
    };
    let flujos = cadenas.min(e.flujos).max(1);
    let dos = flujos >= 2;
    let le16 = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let (ht, vht) = (e.ht, e.vht);
    let mut mascara = 0u64;
    let (mut ldpc, mut stbc) = (false, false);
    if let Some(v) = &vht {
        let mapa = le16(v, 4);
        for i in 0..4 {
            let hasta: u64 = match (mapa >> (2 * i)) & 3 {
                0 => 0xff,
                1 => 0x1ff,
                2 => 0x3ff,
                _ => 0,
            };
            mascara |= hasta << (12 + 10 * i);
        }
        stbc = v[1] & 0x07 != 0;
        ldpc = v[0] & 0x10 != 0;
    } else if let Some(h) = &ht {
        for i in 0..4 {
            mascara |= u64::from(h[3 + i]) << (12 + 8 * i);
        }
        stbc = h[1] & 0x03 != 0;
        ldpc = h[0] & 0x01 != 0;
    }
    let altas = if vht.is_some() { (VHT_1, VHT_2, VHT_3) } else { (HT_1, HT_2, HT_3) };
    mascara &= altas.0 | if dos { altas.1 } else { 0 } | if flujos >= 3 { altas.2 } else { 0 };
    let legado = u64::from(e.tasas) & if g5 { OFDM } else { CCK | OFDM };
    mascara |= legado;
    let resguardo = mascara;
    let (b, mut g, n, ac);
    if g5 {
        (b, g, n, ac) = (false, true, ht.is_some() && vht.is_none(), vht.is_some());
        if ac {
            mascara &= VHT_1 | VHT_2 | VHT_3 | 0x10;
        } else if n {
            mascara &= HT_1 | HT_2 | HT_3 | 0x30;
        }
    } else {
        (b, g, n, ac) = (true, true, ht.is_some(), vht.is_some());
        if ac {
            mascara &= VHT_1 | VHT_2 | VHT_3 | 0x15;
        } else if n {
            mascara &= HT_1 | HT_2 | HT_3 | 0x15;
        } else if u64::from(e.tasas) & OFDM == 0 {
            g = false;
        } else {
            mascara &= OFDM | 0x05;
        }
    }
    // Que el recorte no deje la lista sin tasas.
    if mascara & !(CCK | OFDM) == 0 {
        mascara |= resguardo & !(CCK | OFDM);
    }
    if mascara == 0 {
        mascara = resguardo & (CCK | OFDM);
    }
    let pedido = match e.ancho {
        Ancho::M20SinHt | Ancho::M20 => 0,
        Ancho::M40 => 1,
        _ => 2,
    };
    let ancho = pedido.min(canal);
    let gi_corto = match ancho {
        2 => vht.is_some_and(|v| v[0] & 0x20 != 0),
        1 => ht.is_some_and(|h| h[0] & 0x40 != 0),
        _ => ht.is_some_and(|h| h[0] & 0x20 != 0),
    };
    let rate_id = grupo(b, g, n, ac, ancho, flujos);
    let tope = if let Some(v) = &vht {
        let mapa = le16(v, 8);
        let (desde, bits) = if dos { (0x3d, (mapa >> 2) & 3) } else { (0x33, mapa & 3) };
        desde + u32::from(bits.min(2))
    } else if ht.is_some() {
        if dos && ht.is_some_and(|h| h[4] != 0) { 0x1b } else { 0x13 }
    } else if u64::from(e.tasas) & OFDM == 0 {
        3
    } else {
        11
    };
    let (factor, densidad) = ht.map_or((0, 0), |h| (h[2] & 3, (h[2] >> 2) & 7));
    Perfil {
        tasas: Tasas { macid, rate_id: rate_id as u8, mascara, ancho, gi_corto, ldpc, vht: vht.is_some() },
        tope,
        max_agregados: (4u32 << factor) - 1,
        densidad: u32::from(densidad),
        stbc,
    }
}

/// Lo que el controlador decide antes de armar el descriptor.
pub struct Destino<'a> {
    /// `None` para lo que no va a una estación puesta.
    pub perfil: Option<&'a Perfil>,
    pub macid: u8,
    pub g5: bool,
    /// Tasas obligatorias de la red, bits de `TASAS_LEGADAS`.
    pub tasas_basicas: u16,
    /// Lo que el motor de cifrado hace: 0 nada, 1 WEP o TKIP, 3 CCMP.
    pub cifrado: u32,
    pub rts: bool,
    /// Número del informe de entrega, si el servicio lo pidió.
    pub informe: Option<u16>,
    pub punto_de_acceso: bool,
}

/// La cola y el descriptor de una trama 802.11 completa; `None` si no tiene ni
/// la cabecera.
pub fn armar_envio(envio: &Envio<'_>, trama: &[u8], d: &Destino<'_>) -> Option<(Cola, InfoTx)> {
    if trama.len() < 24 {
        return None;
    }
    let tipo = (trama[0] >> 2) & 3;
    let subtipo = trama[0] >> 4;
    let de_grupo = trama[4] & 1 != 0;
    let secuencia = u32::from(u16::from_le_bytes([trama[22], trama[23]]) >> 4);
    let nula = tipo == 2 && (subtipo & 0x07) == 0x04;
    let mut info = InfoTx {
        macid: u32::from(d.macid),
        de_grupo,
        tipo_cifrado: d.cifrado,
        secuencia,
        informe: d.informe,
        rts: d.rts,
        ..InfoTx::default()
    };
    let cola = if tipo == 2 && !nula {
        if de_grupo && envio.tras_dtim && d.punto_de_acceso {
            info.qsel = QSEL_ALTA;
            Cola::Alta
        } else {
            info.qsel = u32::from(envio.tid.unwrap_or(0) & 7);
            match envio.acceso {
                controlador::familias::wifi::Acceso::Fondo => Cola::Fondo,
                controlador::familias::wifi::Acceso::Normal => Cola::Normal,
                controlador::familias::wifi::Acceso::Video => Cola::Video,
                controlador::familias::wifi::Acceso::Voz => Cola::Voz,
            }
        }
    } else {
        info.qsel = QSEL_GESTION;
        Cola::Gestion
    };
    // La tasa obligatoria más baja: para gestión, grupo y quien no es estación.
    let minima = if d.g5 { 4 } else { 0 };
    let basica = if d.tasas_basicas == 0 { minima } else { d.tasas_basicas.trailing_zeros().max(minima) };
    match d.perfil {
        Some(p) if tipo == 2 && !nula && !de_grupo && !envio.sin_acuse => {
            info.rate_id = u32::from(p.tasas.rate_id);
            info.rate = p.tope;
            info.ancho = u32::from(p.tasas.ancho);
            info.ldpc = p.tasas.ldpc;
            info.stbc = p.stbc;
            info.gi_corto = p.tasas.gi_corto;
            if envio.agregable {
                info.agregar = true;
                info.max_agregados = p.max_agregados;
                info.densidad = p.densidad;
            }
        }
        _ => {
            info.rate_id = if d.g5 { 7 } else { 8 };
            info.rate = basica;
            info.tasa_fija = true;
            info.sin_bajar_tasa = true;
            // La numeración de estas la lleva el chip por fuera de las colas
            // de datos solo si el servicio no la puso.
            info.sin_secuencia_por_cola = tipo == 0;
        }
    }
    Some((cola, info))
}

/// La tasa de un código del chip.
pub fn tasa_de(codigo: u32, ancho: u32, gi_corto: bool) -> Option<Tasa> {
    const LEGADAS: [u16; 12] = controlador::familias::wifi::TASAS_LEGADAS;
    let ancho = match ancho {
        1 => Ancho::M40,
        2 => Ancho::M80,
        _ => Ancho::M20,
    };
    Some(match codigo {
        0..=11 => Tasa::Legado { x100k: LEGADAS[codigo as usize], preambulo_corto: false },
        12..=43 => Tasa::Ht { mcs: (codigo - 12) as u8, ancho, gi_corto },
        44..=83 => Tasa::Vht { mcs: ((codigo - 44) % 10) as u8, flujos: ((codigo - 44) / 10 + 1) as u8, ancho, gi_corto },
        _ => return None,
    })
}

/// La señal por cadena, en dBm, del informe de la capa física. Cada familia de
/// banda base lo escribe a su manera; `cck` dice si la trama llegó en CCK.
fn senales(phy: &[u8], chip: Chip, cck: bool) -> [i8; 4] {
    let menos = |v: u8, piso: i16| (i16::from(v) - piso).clamp(-127, 0) as i8;
    let dbm = |v: u8| menos(v, 110);
    let mut s = [0i8; 4];
    let Some(cabeza) = phy.get(..8) else {
        return s;
    };
    match chip {
        // 802.11ac de primera generación: no hay páginas.
        Chip::R8812a | Chip::R8821a => {
            if cck {
                let (lna, vga) = (cabeza[5] >> 5, i16::from(cabeza[5] & 0x1f));
                let v: i16 = if chip == Chip::R8812a {
                    match lna {
                        7 if vga <= 27 => -94 + 2 * (27 - vga),
                        7 => -94,
                        6 => -42 + 2 * (2 - vga),
                        5 => -36 + 2 * (7 - vga),
                        4 => -30 + 2 * (7 - vga),
                        3 => -18 + 2 * (7 - vga),
                        2 => 2 * (5 - vga),
                        1 => 14 - 2 * vga,
                        0 => 20 - 2 * vga,
                        _ => 0,
                    }
                } else {
                    match lna {
                        0 => 15 - 2 * vga,
                        1 => -1 - 2 * vga,
                        2 => -17 - 2 * vga,
                        4 => -30 - 2 * vga,
                        5 => -38 - 2 * vga,
                        _ => 0,
                    }
                };
                s[0] = v.clamp(-127, 0) as i8;
            } else {
                s[0] = dbm(cabeza[0] & 0x7f);
                if chip == Chip::R8812a {
                    s[1] = dbm(cabeza[1] & 0x7f);
                }
            }
        }
        Chip::R8814a => {
            if cck {
                let (lna, vga) = (cabeza[5] >> 5, i16::from(cabeza[5] & 0x1f));
                let base: Option<i16> = match lna {
                    7 => Some(-38),
                    5 => Some(-28),
                    3 => Some(-8),
                    2 => Some(-1),
                    _ => None,
                };
                s[0] = base.map_or(0, |b| (b - 2 * vga).clamp(-127, 0) as i8);
            } else {
                // Las ganancias de C y D van más adentro del informe.
                s[0] = dbm(cabeza[0] & 0x7f);
                s[1] = dbm(cabeza[1] & 0x7f);
                if let (Some(&c), Some(&d)) = (phy.get(23), phy.get(24)) {
                    s[2] = dbm(c & 0x7f);
                    s[3] = dbm(d & 0x7f);
                }
            }
        }
        // 802.11n: una cadena.
        Chip::R8723d | Chip::R8703b => s[0] = menos(cabeza[1], if cabeza[0] & 0x0f == 0 { 97 } else { 110 }),
        _ => {
            if cabeza[0] & 0x0f == 0 {
                s[0] = dbm(cabeza[1]);
                if chip == Chip::R8822c {
                    s[1] = dbm(cabeza[4]);
                }
            } else {
                s[0] = dbm(cabeza[1]);
                s[1] = dbm(cabeza[2]);
            }
        }
    }
    s
}

/// Cuánto se desvía en frecuencia lo recibido, por cadena y en pasos de
/// 2,5 kHz, donde el chip lo informa: solo las tramas OFDM de los chips que
/// siguen el cristal así.
pub fn desvio(phy: &[u8], chip: Chip, tasa: u32) -> Option<[i8; 2]> {
    let desde = match chip {
        Chip::R8812a | Chip::R8821a | Chip::R8814a if tasa > 3 => 9,
        // El informe por páginas: la 1 es la de OFDM.
        Chip::R8822c if phy.first().is_some_and(|&b| b & 0x0f == 1) => 20,
        _ => return None,
    };
    let v = phy.get(desde..desde + 2)?;
    Some([v[0] as i8, v[1] as i8])
}

/// Lo recibido como lo quiere el servicio; `None` si no es una trama entera.
pub fn recibir(r: &Recibido<'_>, mhz: u16, chip: Chip, cadenas: usize) -> Option<Trama> {
    // El chip entrega las tramas con su FCS.
    let datos = r.trama.get(..r.trama.len().checked_sub(4)?)?;
    if datos.len() < 10 {
        return None;
    }
    let mut t = Trama { datos: datos.to_vec(), mhz, tsf: u64::from(r.tsf), tasa: tasa_de(r.tasa, r.ancho, false), ..Trama::default() };
    if r.crc_mal {
        t.marcas |= recibida::FCS_MAL;
    }
    if r.descifrada && !r.icv_mal && !r.crc_mal {
        t.marcas |= recibida::DESCIFRADA;
    }
    if let Some(phy) = r.phy {
        t.senal_antena = senales(phy, chip, r.tasa <= 3);
        if cadenas < 2 && chip != Chip::R8814a {
            t.senal_antena[1] = 0;
        }
        t.senal = t.senal_antena.iter().copied().filter(|&v| v != 0).max().unwrap_or(0);
        if chip == Chip::R8814a && r.tasa > 3 {
            t.senal = r8814a::senal(senales(phy, chip, false));
        }
    }
    Some(t)
}
