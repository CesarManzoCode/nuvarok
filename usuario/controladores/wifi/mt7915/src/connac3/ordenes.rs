//! Las órdenes unificadas del MT7996 y parientes. Solo arman bytes.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Canal, Edca, EnlaceEstacion};
use mediatek_wifi::bytes::{Escritor, le16};

use crate::ordenes::{CONEXION_ESTACION, CONEXION_PUNTO, Registros, ancho_mcu, numero_de_centro};

/// Identificadores de las órdenes unificadas.
pub mod id {
    pub const APARATO: u16 = 0x01;
    pub const BSS: u16 = 0x02;
    pub const ESTACION: u16 = 0x03;
    pub const EDCA: u16 = 0x04;
    pub const BANDA: u16 = 0x08;
    pub const ENERGIA: u16 = 0x0f;
    pub const REGISTRO: u16 = 0x0d;
    pub const CHIP: u16 = 0x0e;
    pub const TRADUCCION_RX: u16 = 0x12;
    pub const POTENCIA: u16 = 0x2b;
    pub const EFUSE: u16 = 0x2d;
    pub const CANAL: u16 = 0x34;
    pub const TERMICO: u16 = 0x35;
    pub const AIRE: u16 = 0x37;
    pub const TASA_FIJA: u16 = 0x40;
    pub const RRO: u16 = 0x57;
    pub const EEPROM: u16 = 0x74;
    pub const SDO: u16 = 0x88;
    pub const MLD_DE_LA_OTRA: u16 = 0x83;
}

/// El tipo de conexión de las tramas de grupo.
const CONEXION_GRUPO: u32 = 1 << 5 | 1 << 16;
/// Estados de una estación.
pub const DESCONECTADA: u8 = 0;
pub const CONECTADA: u8 = 1;
pub const AUTORIZADA: u8 = 2;
/// Parámetros del procesador de datos (WA) y del SDO que lo sustituye.
pub const WA_FIJAR: u8 = 1;
pub const WA_DESCARTE: u32 = 0x0e;
pub const WA_FORMATO_HIF: u32 = 0x2f;
/// El formato de descriptor entre anfitrión y firmware.
pub const HIF_TXD_V2_1: u32 = 0x21;
/// Motivos de un cambio de canal.
pub const CAMBIO_NORMAL: u8 = 0;
pub const CAMBIO_BUSQUEDA: u8 = 9;
/// Qué parte del canal se fija.
pub const CANAL_CONMUTAR: u16 = 0;
pub const CANAL_RECEPCION: u16 = 1;

// --- Capacidades, memoria de fábrica y radio -----------------------------------

/// Que el firmware deje de correr y el procesador vuelva a su código de ROM.
pub const APAGAR_MCU: [u8; 12] = [0, 0, 0, 0, 0, 0, 8, 0, 1, 0, 0, 0];

/// Qué BSSID usa cada banda en el MT7992 y el MT7990: la primera dirección.
pub fn mapa_de_bssid(banda: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(banda).ceros(3).le16(0x12).le16(8).u8(0).ceros(3);
    e.fin()
}

/// Cuánto puede transmitir una banda en un nivel de calor (`ciclo`: tanto por
/// ciento).
pub fn ciclo_termico(banda: u8, nivel: u8, ciclo: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(8).le16(8).u8(0).u8(banda).u8(nivel).u8(ciclo);
    e.fin()
}

/// La protección térmica de una banda: apagarla, o encenderla para que entre
/// a 120 grados y salga a 110.
pub fn termico(banda: u8, encender: bool) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    // Protege bajando el tiempo de aire, al subir.
    e.ceros(4).le16(if encender { 6 } else { 7 }).le16(if encender { 20 } else { 8 }).u8(0).u8(banda).u8(1).u8(1);
    if encender {
        e.le32(120).le32(110).le16(10).ceros(2);
    }
    e.fin()
}

/// Pide las capacidades grabadas en el chip.
pub fn capacidades() -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(3).le16(4);
    e.fin()
}

/// El mapa de las estaciones que el firmware duplica para el multienlace.
pub fn filas_duplicadas(base: u16, cuantas: u16) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(4).le16(12).le16(base).le16(cuantas).ceros(4);
    e.fin()
}

/// Lee un registro de un integrado de radio (`reg`: integrado en los bits
/// altos y registro en los 12 bajos).
pub fn leer_radio(reg: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(1).le16(16).le16((reg >> 24) as u16).ceros(2).le32(reg & 0xfff).le32(0);
    e.fin()
}

/// Cuántos bloques de la memoria de fábrica quedan libres.
pub fn efuse_libres() -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(3).le16(8).u8(0).u8(2).u8(0).u8(0);
    e.fin()
}

/// Lee un bloque de la memoria de fábrica (`externa`: la EEPROM de la placa,
/// en bloques de `largo`).
pub fn leer_eeprom(direccion: u32, externa: bool, largo: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(1).le16(16).le32(direccion).le32(0).le32(if externa { largo } else { 0 });
    e.fin()
}

/// Una página de la calibración que el firmware guarda en su memoria.
pub fn guardar_eeprom(pagina: u8, paginas: u8, datos: &[u8]) -> Vec<u8> {
    let formato = (paginas.saturating_sub(1) & 7) << 5 | (pagina & 7) << 2 | 1;
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(2).le16(8 + datos.len() as u16).u8(1).u8(formato).le16(datos.len() as u16).bytes(datos);
    e.fin()
}

/// El reparto de aire de lo que se recibe, en las bandas que hay.
pub fn aire_de_recepcion(bandas: &[u8]) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4);
    for &b in bandas {
        for etiqueta in [0x0e, 0x0b] {
            e.tlv(etiqueta, |e| {
                e.u8(1).u8(b).ceros(2);
            });
        }
    }
    e.fin()
}

/// El reordenado por hardware, que aquí no se usa: hay que decirlo.
pub fn rro(etiqueta: u16, valor: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(etiqueta).le16(12).u8(valor).ceros(7);
    e.fin()
}

/// Los tres argumentos de un parámetro del procesador de datos.
pub fn parametro_wa(a: u32, b: u32) -> [u8; 12] {
    let mut v = [0u8; 12];
    v[..4].copy_from_slice(&a.to_le_bytes());
    v[4..8].copy_from_slice(&b.to_le_bytes());
    v
}

/// Lo mismo, en el SDO del MT7990.
pub fn parametro_sdo(a: u32, b: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(1).le16(16).le32(a).le32(b).le32(0);
    e.fin()
}

/// Sin traducir cabeceras al recibir.
pub fn sin_traduccion() -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4);
    e.tlv(0, |e| {
        e.ceros(4);
    });
    e.tlv(1, |e| {
        e.ceros(4);
    });
    e.fin()
}

/// Una fila de la tabla de tasas fijas. `modo_indice`: modo en los bits 6 a 9
/// y tasa en los bajos.
pub fn tasa_fija(fila: u8, modo_indice: u16) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    // Intervalo de guarda y HE-LTF de una; la antena la elige la fila de grupo.
    e.ceros(4).le16(0).le16(16).u8(fila).u8(0).le16(modo_indice).u8(1).u8(0).u8(1).u8(1).ceros(4);
    e.fin()
}

/// Enciende o apaga la radio de una banda.
pub fn radio(banda: u8, encendida: bool) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(banda).ceros(3).le16(0).le16(8).u8(u8::from(encendida)).ceros(3);
    e.fin()
}

/// El umbral de RTS de una banda.
pub fn umbral_rts(banda: u8, bytes: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(banda).ceros(3).le16(8).le16(12).le32(bytes).le32(2);
    e.fin()
}

/// El canal de una banda del chip.
pub fn canal(etiqueta: u16, c: &Canal, banda: u8, cadenas_tx: u8, mascara_rx: u8, motivo: u8) -> Vec<u8> {
    let centro = numero_de_centro(c.banda, c.centro);
    let segundo = if c.centro2 != 0 { numero_de_centro(c.banda, c.centro2) } else { 0 };
    // Al conmutar va la cuenta de antenas de recepción; si no, la máscara.
    let rx = if etiqueta == CANAL_CONMUTAR { mascara_rx.count_ones() as u8 } else { mascara_rx };
    let de_radio = match c.banda {
        Banda::G2 => 0u8,
        Banda::G5 => 1,
        Banda::G6 => 2,
    };
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(etiqueta).le16(76);
    e.u8(c.numero()).u8(centro).u8(ancho_mcu(c.ancho)).u8(cadenas_tx).u8(rx).u8(motivo).u8(banda).u8(segundo);
    e.le16(0).u8(de_radio).u8(0).le32(0).u8(0).u8(0).u8(0).ceros(53);
    e.fin()
}

/// Activa los límites de potencia por tasa de la radio `banda`.
pub fn activar_limites(banda: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(0).le16(8).u8(0).u8(1).u8(banda).u8(0);
    e.fin()
}

/// Valores de tasa de la tabla de límites y largo total, con los de camino.
const TASAS_CON_LIMITE: usize = 417;
const LARGO_DE_LIMITES: usize = 494;

/// El límite de cada tasa de la radio, en medios dBm por cadena: CCK, OFDM,
/// HT, VHT, HE y EHT. Los valores por camino, que no se usan, van a cero.
pub fn limites_por_tasa(banda: u8, tope: i8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    // El largo cuenta desde la etiqueta.
    e.ceros(4).le16(4).le16((7 + LARGO_DE_LIMITES) as u16).u8(4).u8(0).u8(banda);
    e.bytes(&[tope as u8; TASAS_CON_LIMITE]).ceros(LARGO_DE_LIMITES - TASAS_CON_LIMITE);
    e.fin()
}

// --- Interfaz propia -----------------------------------------------------------

/// Pone o quita una MAC propia (`omac`) en una banda.
pub fn aparato(omac: u8, banda: u8, activo: bool, mac: &[u8; 6]) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(omac).u8(banda).ceros(2);
    e.tlv(0, |e| {
        e.u8(u8::from(activo)).u8(0).bytes(mac);
    });
    e.fin()
}

/// Lo que describe un BSS.
pub struct Bss {
    /// El de la interfaz, que es también el de su conjunto EDCA.
    pub indice: u8,
    pub omac: u8,
    pub banda_chip: u8,
    pub activo: bool,
    pub punto: bool,
    pub bssid: [u8; 6],
    /// La fila de las tramas de grupo.
    pub fila_grupo: u16,
    /// La del punto (estación) o la de grupo.
    pub fila_par: u16,
    pub intervalo: u16,
    pub dtim: u8,
    pub wmm: u8,
    pub cifrado: u8,
    pub canal: Canal,
    pub flujos: u8,
    /// Ranura de 9 µs en 2,4 GHz.
    pub ranura_corta: bool,
    /// El mapa de MCS HE propio.
    pub mapa_he: u16,
    pub eht: bool,
    /// Con varios enlaces: la dirección del MLD y el número de este.
    pub multi: Option<([u8; 6], u8)>,
}

/// Los bits de modo de la banda: a, b, g, n, ac, ax 2,4 y ax 5 GHz.
fn modos(banda: Banda) -> u8 {
    match banda {
        Banda::G2 => 1 << 1 | 1 << 2 | 1 << 3 | 1 << 6,
        Banda::G5 | Banda::G6 => 1 | 1 << 4 | 1 << 5 | 1 << 7,
    }
}

/// Todo lo del BSS en una orden; los datos básicos van primero.
pub fn bss(b: &Bss) -> Vec<u8> {
    let banda = b.canal.banda;
    let conexion = if b.punto { CONEXION_PUNTO } else { CONEXION_ESTACION };
    let hw = if b.omac > 0x10 { 0 } else { b.omac };
    let mut e = Escritor::nuevo();
    e.u8(b.indice).ceros(3);
    e.tlv(0, |e| {
        e.u8(u8::from(b.activo)).u8(b.omac).u8(hw).u8(b.banda_chip);
        e.le32(conexion).u8(u8::from(!b.activo)).u8(b.wmm).bytes(&b.bssid);
        e.le16(b.fila_grupo).le16(b.intervalo).u8(b.dtim).u8(modos(banda));
        // Bits de `phymode_ext`: AX en 6 GHz y BE en cada banda.
        let mas: u8 = match (banda, b.eht) {
            (Banda::G2, true) => 1 << 1,
            (Banda::G5, true) => 1 << 2,
            (Banda::G6, true) => 1 | 1 << 3,
            (Banda::G6, false) => 1,
            _ => 0,
        };
        e.le16(b.fila_par).le16(0).u8(mas).u8(b.multi.map_or(0, |m| m.1));
    });
    e.tlv(16, |e| {
        e.ceros(2).u8(b.cifrado).u8(0);
    });
    if b.activo {
        let centro = numero_de_centro(banda, b.canal.centro);
        let segundo = if b.canal.centro2 != 0 { numero_de_centro(banda, b.canal.centro2) } else { 0 };
        let de_radio = match banda {
            Banda::G2 => 1u8,
            Banda::G5 => 2,
            Banda::G6 => 3,
        };
        e.tlv(2, |e| {
            e.u8(b.canal.numero()).u8(centro).u8(segundo).u8(ancho_mcu(b.canal.ancho));
            e.u8(b.flujos).u8(b.flujos).u8(0).u8(0).u8(de_radio).ceros(3);
        });
        // Tasas de grupo por la tabla de tasas fijas.
        e.tlv(11, |e| {
            let fija = super::chip::TABLA_DE_TASAS + if banda == Banda::G2 { 0 } else { 8 };
            e.ceros(4).le16(0).le16(0).u8(u8::from(banda == Banda::G2)).u8(fija).u8(fija).ceros(9);
        });
        e.tlv(1, |e| {
            e.u8(1).ceros(11);
        });
        e.tlv(18, |e| {
            e.u8(1).ceros(3);
        });
        let dos = banda == Banda::G2;
        e.tlv(23, |e| {
            let ranura = if dos && !b.ranura_corta { 20 } else { 9 };
            e.u8(1).u8(1).u8(1).u8(1).le16(ranura).le16(10).le16(2).le16(if dos { 78 } else { 84 });
            e.u8(u8::from(dos)).u8(0).le16(if dos { 314 } else { 0 });
        });
        e.tlv(5, |e| {
            e.le16(1023).u8(4).u8(0).le16(b.mapa_he).le16(0).le16(0).ceros(2);
        });
        // Sin varios enlaces, grupo y reubicación en 0xff; con ellos, el grupo y
        // la reubicación 0 (hay una sola conexión así).
        e.tlv(26, |e| {
            let (grupo, mld, reubicacion, enlace) = match b.multi {
                Some((mld, enlace)) => (0, mld, 0, enlace),
                None => (0xff, [0; 6], 0xff, 0),
            };
            e.u8(grupo).u8(b.indice.saturating_add(16)).bytes(&mld).u8(reubicacion).u8(enlace).ceros(2);
        });
    }
    e.fin()
}

/// La baliza que emite el firmware: `paquete` es su descriptor y la trama;
/// `tim`: dónde empieza el elemento TIM en la trama.
pub fn baliza(indice: u8, paquete: Option<(&[u8], u16)>) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    e.tlv(7, |e| {
        let Some((datos, tim)) = paquete else {
            e.ceros(10);
            return;
        };
        e.le16(tim).le16(0).le16(0).u8(1).u8(0).le16(datos.len() as u16).bytes(datos);
        // El TLV entero va en múltiplos de 4.
        e.ceros((4 - (datos.len() + 14) % 4) % 4);
    });
    e.fin()
}

/// Los parámetros de acceso al medio. La orden numera las categorías de voz a
/// fondo; las ventanas van como exponentes.
pub fn edca(indice: u8, parametros: &[Edca; 4]) -> Vec<u8> {
    let exponente = |v: u16, falta: u8| if v == 0 { falta } else { (u16::BITS - v.leading_zeros()) as u8 };
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    for ac in 0..4u8 {
        let p = parametros[usize::from(3 - ac)];
        e.tlv(0, |e| {
            e.u8(ac).u8(0x0f).u8(exponente(p.cw_min, 5)).u8(exponente(p.cw_max, 10)).le16(p.txop).u8(p.aifsn).u8(0);
        });
    }
    e.fin()
}

// --- Estaciones ----------------------------------------------------------------

/// Lo de la interfaz que entra en los registros de sus estaciones.
#[derive(Clone, Copy)]
pub struct Propia {
    pub indice: u8,
    pub omac: u8,
    pub punto: bool,
    pub bssid: [u8; 6],
    pub aid: u16,
    pub banda: Banda,
}

/// La estación de la que se arma el registro.
/// Lo de una estación de varios enlaces.
pub struct Multi {
    /// La dirección de su MLD y la fila del enlace principal.
    pub mld: [u8; 6],
    pub principal: u16,
    /// Cada enlace: su número, su BSS, su fila y su radio; el principal primero.
    pub enlaces: Vec<(u8, u8, u16, u8)>,
}

pub struct Otra<'a> {
    pub multi: Option<&'a Multi>,
    pub mac: [u8; 6],
    pub aid: u16,
    pub wmm: bool,
    pub enlace: &'a EnlaceEstacion,
}

/// Sin traducir cabeceras: las tramas van y vienen en 802.11.
fn sin_traducir(r: &mut Registros, punto: bool) {
    r.tlv(0x2b, |e| {
        e.u8(u8::from(punto)).u8(u8::from(!punto)).u8(1).u8(0);
    });
}

/// Registra una estación (`otra`) o la fila de grupo de la interfaz (`None`).
pub fn estacion(p: &Propia, fila: u16, otra: Option<&Otra>, estado: u8, nueva: bool) -> Vec<u8> {
    let muar = if otra.is_some() { p.omac } else { 0xe };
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
    if estado == DESCONECTADA {
        return r.fin();
    }
    sin_traducir(&mut r, p.punto);
    // Envío: sin traducir ni sumas de comprobación en el chip.
    r.tlv(8, |e| {
        e.le32(0);
    });
    let Some(o) = otra else { return r.fin() };
    r.tlv(0x28, |e| {
        e.u8(1).ceros(3);
    });
    let enl = o.enlace;
    if let Some(h) = enl.ht {
        r.tlv(9, |e| {
            e.le16(u16::from_le_bytes([h[0], h[1]])).le16(0).u8(h[2]).ceros(3);
        });
    }
    if let Some(v) = enl.vht.filter(|_| p.banda != Banda::G2) {
        r.tlv(10, |e| {
            e.bytes(&v[0..4]).bytes(&v[4..6]).bytes(&v[8..10]).ceros(4);
        });
    }
    if let Some(h) = enl.he.as_deref().filter(|h| h.len() >= 21) {
        r.tlv(0x19, |e| {
            e.fijo(h.get(..6).unwrap_or(&[]), 6);
            e.fijo(h.get(6..17).unwrap_or(&[]), 11).u8(2);
            let de = |i: usize| le16(h, i).unwrap_or(0xffff);
            let ancho_160 = matches!(enl.ancho, Ancho::M160 | Ancho::M80Mas80);
            let mas_80 = h.get(6).is_some_and(|b| b & 0x10 != 0);
            e.le16(de(17));
            e.le16(if ancho_160 { de(21) } else { 0 });
            e.le16(if ancho_160 && mas_80 { de(25) } else { 0 });
        });
        if let Some(c) = enl.he_6ghz.filter(|_| p.banda == Banda::G6) {
            r.tlv(0x17, |e| {
                e.le16(c).le16(0);
            });
        }
        if let Some(x) = enl.eht.as_deref()
            && let Some(eht) = mediatek_wifi::connac3::registro_eht(x, h, p.banda == Banda::G2)
        {
            r.tlv(0x22, |e| {
                e.bytes(&eht);
            });
        }
    }
    if let Some(m) = o.multi {
        let segunda = m.enlaces.get(1).map_or(m.principal, |e| e.2);
        r.tlv(0x20, |e| {
            // Los enlaces ya se dijeron antes con la orden del MLD (marca 4).
            e.bytes(&m.mld).le16(m.principal).le16(segunda).le16(m.principal).u8(m.enlaces.len().min(3) as u8).u8(4).ceros(2);
            for (_, bss, fila, _) in m.enlaces.iter().take(3) {
                e.le16(*fila).u8(*bss).u8(0);
            }
        });
        // Transmisión y recepción simultáneas en los tres pares de bandas.
        r.tlv(0x21, |e| {
            e.u8(0).ceros(2).u8(7).u8(7).u8(7).le16(0).ceros(4);
        });
    }
    r.fin()
}

/// El control de tasas del firmware para una estación.
pub fn tasas(p: &Propia, fila: u16, o: &Otra, canal: &Canal, flujos: u8) -> Vec<u8> {
    let mut r = Registros::nuevos(p.indice, fila, p.omac);
    let l = o.enlace;
    let cck = if p.banda == Banda::G2 { (l.tasas & 0x0f) as u8 } else { 0 };
    let ofdm = (l.tasas >> 4) as u8;
    let flujos = l.flujos.clamp(1, 4).min(flujos.max(1));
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
    if let Some(v) = l.vht.filter(|_| p.banda != Banda::G2) {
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
    if l.he.is_some() {
        modo |= 1 << 4;
        capacidad |= 1 << 28;
        if let Some(c) = l.he_6ghz.filter(|_| p.banda == Banda::G6) {
            factor = (c >> 3 & 7) as u8;
        }
    }
    let ancho = ancho_mcu(l.ancho).min(ancho_mcu(canal.ancho)).min(3);
    let mut fase = modos(p.banda);
    if l.ht.is_none() {
        fase &= !(1 << 3 | 1 << 4);
    }
    if l.vht.is_none() {
        fase &= !(1 << 5);
    }
    if l.he.is_none() {
        fase &= !(1 << 6 | 1 << 7);
    }
    r.tlv(1, |e| {
        e.u8(1).u8(1).u8(fase).u8(canal.numero()).u8(ancho).u8(0).u8(0).u8(0);
        e.bytes(&ht_mcs).u8(mmps).u8(0).u8(factor).u8(0).u8((cck.count_ones() + ofdm.count_ones()) as u8);
        e.u8(modo).u8(cck).u8(ofdm).le32(u32::from_le_bytes(ht_mcs));
        for m in vht_mcs {
            e.le16(m);
        }
        e.ceros(4).le32(capacidad);
        // Descripción física (solo el ancho) y la señal de partida.
        e.ceros(4).u8(ancho).ceros(7).u8(180).u8(180).u8(180).u8(180);
    });
    r.fin()
}

/// Quita una estación y su fila.
pub fn baja(p: &Propia, fila: u16, mac: [u8; 6]) -> Vec<u8> {
    let mut r = Registros::nuevos(p.indice, fila, p.omac);
    let conexion = if p.punto { CONEXION_ESTACION } else { CONEXION_PUNTO };
    r.tlv(0, |e| {
        e.le32(conexion).u8(DESCONECTADA).u8(0).le16(0).bytes(&mac).le16(1);
    });
    r.fin()
}

/// Instala una clave: `cifrado` es el código del MCU.
pub fn clave(indice: u8, fila: u16, muar: u8, cifrado: u8, id: u8, material: &[u8]) -> Vec<u8> {
    let mut r = Registros::nuevos(indice, fila, muar);
    r.tlv(17, |e| {
        // Poner, una clave.
        e.u8(0).u8(1).ceros(2);
        e.le16(fila).u8(0).u8(cifrado).u8(48).u8(id).u8(material.len().min(32) as u8).u8(0);
        e.fijo(material, 32).ceros(6).u8(0).u8(0);
        // El hueco de la segunda.
        e.ceros(48);
    });
    r.fin()
}

/// Abre o cierra un acuerdo de bloque en un sentido.
pub fn agregacion(p: &Propia, fila: u16, tid: u8, envio: bool, poner: bool, secuencia: u16, ventana: u16, amsdu: bool) -> Vec<u8> {
    let mut r = Registros::nuevos(p.indice, fila, p.omac);
    r.tlv(6, |e| {
        e.u8(tid).u8(if envio { 1 } else { 2 }).u8(u8::from(amsdu)).u8(u8::from(poner) << (tid & 7));
        e.le16(secuencia).le16(ventana).u8(0).ceros(3);
    });
    r.fin()
}

/// El MLD de la otra estación y sus enlaces, antes de asociarse.
pub fn mld_de_la_otra(m: &Multi) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    // Versión, su dirección y el identificador: la fila del enlace principal.
    e.u8(0).bytes(&m.mld).u8(0).le16(m.principal).le16(0);
    e.tlv(1, |e| {
        let segunda = m.enlaces.get(1).map_or(m.principal, |x| x.2);
        e.u8(0).u8(m.enlaces.len().min(3) as u8).ceros(2).le16(m.principal).le16(segunda).le16(m.principal).ceros(2);
        for (enlace, bss, fila, radio) in m.enlaces.iter().take(3) {
            e.le16(*fila).u8(*enlace).u8(*bss).le16(*fila).u8(*radio).u8(0);
        }
    });
    // A-MSDU de hasta 3895 bytes y 31 tramas, lo que todos admiten.
    e.tlv(2, |e| {
        e.u8(0).u8(0).le16(0).ceros(8).le32(1).le32(0).le32(2).le32(31);
    });
    e.fin()
}
