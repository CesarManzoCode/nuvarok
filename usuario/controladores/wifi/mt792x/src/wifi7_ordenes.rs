//! Los cuerpos de las órdenes unificadas del MT7925 (connac3). Solo arman bytes.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Canal, CanalPermitido, Edca};
use mediatek_wifi::bytes::Escritor;

use crate::ordenes::{self, ancho_mcu, banda_radio};

/// Identificadores de las órdenes unificadas.
pub mod id {
    pub const APARATO: u16 = 0x01;
    pub const BSS: u16 = 0x02;
    pub const ESTACION: u16 = 0x03;
    pub const EDCA: u16 = 0x04;
    pub const RADIO: u16 = 0x08;
    pub const CHIP: u16 = 0x0e;
    pub const CANALES: u16 = 0x15;
    pub const BUSQUEDA: u16 = 0x16;
    pub const FISGON: u16 = 0x24;
    pub const PERMANECER: u16 = 0x27;
    pub const EFUSE: u16 = 0x2d;
}

/// Los eventos que se atienden.
pub mod evento {
    pub const SIN_BALIZAS: u8 = 0x0c;
    pub const FIN_BUSQUEDA: u8 = 0x0e;
    pub const PERMANECER: u8 = 0x27;
    pub const CAIDA: u8 = 0x0a;
}

/// Modos de cifrado del BSS.
const MODO_ABIERTO: u8 = 0;
const MODO_WPA2_PSK: u8 = 7;
const MODO_WPA3_SAE: u8 = 11;

/// Los códigos de cifrado de connac3.
pub fn codigo_de_cifrado(c: controlador::familias::wifi::Cifrado) -> Option<u8> {
    use controlador::familias::wifi::Cifrado;
    match c {
        Cifrado::Tkip => Some(2),
        Cifrado::Ccmp128 => Some(4),
        Cifrado::Ccmp256 => Some(10),
        Cifrado::Gcmp128 => Some(11),
        Cifrado::Gcmp256 => Some(12),
        _ => None,
    }
}

/// Pide las capacidades del chip.
pub fn capacidades() -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(3).le16(4);
    e.fin()
}

/// Que la calibración salga de la memoria del chip.
pub fn efuse() -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).le16(2).le16(8).u8(0).u8(1).le16(0);
    e.fin()
}

/// La MAC propia: se pone antes del BSS y se quita después.
pub fn aparato(omac: u8, activo: bool, mac: &[u8; 6]) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(omac).u8(0).le16(0);
    e.tlv(0, |e| {
        e.u8(u8::from(activo)).u8(omac).bytes(mac);
    });
    e.fin()
}

/// Lo que describe un BSS.
pub struct Bss {
    pub indice: u8,
    /// El número de la MAC propia.
    pub omac: u8,
    /// Con varios enlaces: el índice del principal y el número de este.
    pub multi: Option<(u8, u8)>,
    pub eht: bool,
    /// Estaciones: siempre; punto de acceso: mientras emite.
    pub activo: bool,
    pub conectado: bool,
    pub conexion: u32,
    pub mac: [u8; 6],
    pub bssid: [u8; 6],
    pub fila: u16,
    pub intervalo: u16,
    pub dtim: u8,
    pub banda: Banda,
    pub ranura_corta: bool,
    /// El código de cifrado de connac3; 0 sin cifrar.
    pub cifrado: u8,
    pub qos: bool,
    pub color: u8,
    pub rts_he: u16,
    pub mapa_he: u16,
    pub ancho160: bool,
    /// El canal, si ya se eligió.
    pub canal: Option<Canal>,
    pub flujos: u8,
}

/// Todo lo del BSS en una orden, en el orden que pide el firmware.
pub fn bss(b: &Bss) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(b.indice).ceros(3);
    // Bits: A, B, G, GN, AN, AC, AX 2,4 y AX 5 GHz.
    let modos: u8 = match b.banda {
        Banda::G2 => 1 << 1 | 1 << 2 | 1 << 3 | 1 << 6,
        Banda::G5 | Banda::G6 => 1 | 1 << 4 | 1 << 5 | 1 << 7,
    };
    // Los enlaces de una conexión de varios comparten el conjunto WMM.
    let wmm = if b.multi.is_some() { 0 } else { b.indice % 4 };
    // Bits de `phymode_ext`: AX en 6 GHz y BE en cada banda.
    let mas: u8 = match (b.banda, b.eht) {
        (Banda::G2, true) => 1 << 1,
        (Banda::G5, true) => 1 << 2,
        (Banda::G6, true) => 1 | 1 << 3,
        (Banda::G6, false) => 1,
        _ => 0,
    };
    e.tlv(0, |e| {
        e.u8(u8::from(b.activo)).u8(b.omac).u8(b.omac).u8(0);
        e.le32(b.conexion).u8(u8::from(!b.conectado)).u8(wmm).bytes(&b.bssid);
        e.le16(b.fila).le16(b.intervalo).u8(b.dtim).u8(modos);
        e.le16(b.fila).le16(if b.banda == Banda::G2 { 1 } else { 3 });
        e.u8(mas).u8(b.multi.map_or(b.indice, |m| u8::from(b.indice != m.0)));
    });
    e.tlv(16, |e| {
        let (modo, estado) = match b.cifrado {
            2 => (MODO_WPA2_PSK, 4),
            4 | 10 => (MODO_WPA2_PSK, 6),
            11 | 12 => (MODO_WPA3_SAE, 8),
            _ => (MODO_ABIERTO, 1),
        };
        e.u8(modo).u8(estado).u8(b.cifrado).u8(0);
    });
    e.tlv(11, |e| {
        let dos = b.banda == Banda::G2;
        e.ceros(2).le16(if dos { 0x000f } else { 1 << 6 | 1 << 8 | 1 << 10 });
        let fija = crate::wifi7::TABLA_DE_TASAS + if dos { 0 } else { 4 };
        e.le16(0).le16(0).u8(u8::from(dos)).u8(fija).u8(fija).u8(0);
    });
    e.tlv(15, |e| {
        e.u8(u8::from(b.qos)).ceros(3);
    });
    // Sin varios enlaces, el grupo y el enlace van en 0xff.
    let (grupo, enlace) = b.multi.unwrap_or((0xff, 0xff));
    e.tlv(26, |e| {
        e.u8(grupo).u8(b.indice.saturating_add(32)).bytes(&b.mac).u8(0xff).u8(enlace).u8(0).u8(0).u8(0).ceros(3);
    });
    e.tlv(23, |e| {
        // Solo la ranura: larga en 2,4 GHz si la red no admite la corta.
        let ranura = if b.banda == Banda::G2 && !b.ranura_corta { 20 } else { 9 };
        e.u8(1).ceros(3).le16(ranura).le16(0).le16(0).le16(0).u8(0).u8(0).le16(0);
    });
    e.tlv(5, |e| {
        let rts = if b.rts_he == 0 { 1023 } else { b.rts_he };
        e.le16(rts).u8(4).u8(0);
        e.le16(b.mapa_he).le16(if b.ancho160 { b.mapa_he } else { 0 }).le16(0).ceros(2);
    });
    e.tlv(4, |e| {
        e.u8(u8::from(b.color != 0)).u8(b.color).ceros(2);
    });
    if let (true, Some(c)) = (b.conectado, &b.canal) {
        rlm(&mut e, c, b.flujos);
    }
    e.fin()
}

/// El canal de un BSS (solo eso: cambiar de canal).
pub fn bss_canal(indice: u8, c: &Canal, flujos: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    rlm(&mut e, c, flujos);
    e.fin()
}

fn rlm(e: &mut Escritor, c: &Canal, flujos: u8) {
    let (centro, centro2) = ordenes::centros(c);
    let ancho = ancho_mcu(c.ancho);
    e.tlv(2, |e| {
        e.u8(c.numero()).u8(centro).u8(centro2).u8(ancho).u8(flujos).u8(flujos);
        e.u8(if ancho == 0 { 0 } else { 4 }).u8(ordenes::lado(c)).u8(banda_radio(c.banda)).ceros(3);
    });
}

/// La baliza que emite el firmware: el cuerpo desde el campo de capacidades,
/// con la posición del TIM contada desde ahí.
pub fn bss_baliza(indice: u8, cuerpo: &[u8], tim: u16) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    e.tlv(7, |e| {
        let largo = cuerpo.len().min(510) as u16;
        e.le16(tim).le16(0).le16(0).u8(1).u8(1).le16(largo).fijo(cuerpo, 510);
    });
    e.fin()
}

/// Los parámetros EDCA, por categoría de acceso en el orden del aire (voz,
/// video, normal y fondo); las ventanas van como exponentes.
pub fn edca(indice: u8, e4: &[Edca; 4]) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    let exponente = |v: u16, falta: u8| if v == 0 { falta } else { (16 - v.leading_zeros()) as u8 };
    for ac in 0..4u8 {
        let p = e4[usize::from(3 - ac)];
        e.tlv(0, |e| {
            e.u8(ac).u8(0x0f).u8(exponente(p.cw_min, 5)).u8(exponente(p.cw_max, 10)).le16(p.txop).u8(p.aifsn).u8(0);
        });
    }
    e.fin()
}

/// Los canales que permite el país.
pub fn canales(pais: [u8; 2], lista: &[CanalPermitido]) -> Vec<u8> {
    // El formato de cada canal es el de connac2; la cabecera cambia.
    let viejo = ordenes::canales_permitidos(pais, lista);
    let resto = viejo.get(12..).unwrap_or(&[]);
    let mut e = Escritor::nuevo();
    // País, y anchos: 20 y 40 en 2,4 GHz; hasta 160 en las otras.
    e.bytes(&pais).ceros(2).u8(0).u8(3).u8(3).u8(0);
    let cuentas = viejo.get(8..11).unwrap_or(&[0; 3]);
    e.le16(2).le16(u16::try_from(8 + resto.len()).unwrap_or(u16::MAX)).bytes(cuentas).u8(0).bytes(resto);
    e.fin()
}

/// El umbral de RTS de la radio.
pub fn umbral_rts(largo: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4);
    e.tlv(0x08, |e| {
        e.le32(largo).le32(2);
    });
    e.fin()
}

/// El filtro de recepción por marcas del firmware.
pub fn filtro(marcas: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4);
    e.tlv(0x0c, |e| {
        e.u8(u8::from(marcas == 0)).ceros(3).le32(marcas).le32(0).u8(0).ceros(51);
    });
    e.fin()
}

/// Los modos (bits de PHY) de las tasas legadas de la estación, para el control
/// de tasa.
fn legadas(banda: Banda, tasas: u16) -> u16 {
    if banda == Banda::G2 { (tasas >> 4 & 0xff) << 6 | (tasas & 0xf) } else { (tasas >> 4 & 0xff) << 6 }
}

/// La cabecera de un `STA_REC` (la misma que en connac2).
pub type Ficha = ordenes::Ficha;

/// Lo que se sabe de la otra estación.
pub struct Multi {
    /// La dirección del MLD de la otra.
    pub mld: [u8; 6],
    /// El BSS y la fila de cada enlace, el principal primero.
    pub enlaces: Vec<(u8, u16)>,
}

pub struct Otra<'a> {
    /// El número de la MAC propia del BSS.
    pub muar: u8,
    pub multi: Option<Multi>,
    pub mac: [u8; 6],
    pub aid: u16,
    pub wmm: bool,
    pub conexion: u32,
    /// 0 nueva, 1 autenticada, 2 asociada.
    pub estado: u8,
    pub nueva: bool,
    pub banda: Banda,
    pub basicas: u16,
    pub ldpc: bool,
    /// El índice del BSS.
    pub bss: u8,
    pub fila: u16,
    pub punto_de_acceso: bool,
    pub enlace: &'a controlador::familias::wifi::EnlaceEstacion,
}

/// El registro entero de una estación.
pub fn estacion(o: &Otra<'_>) -> Vec<u8> {
    use mediatek_wifi::bytes::le16;
    let enl = o.enlace;
    let ht = enl.ht.as_ref();
    let vht = enl.vht.as_ref().filter(|_| o.banda != Banda::G2);
    let he = enl.he.as_deref().filter(|h| h.len() >= 21);
    let eht = enl.eht.as_deref().filter(|e| e.len() >= 14 && he.is_some());
    let mut f = Ficha::nueva(o.bss, o.fila, o.muar);
    f.tlv(0, |e| {
        e.le32(o.conexion).u8(2).u8(u8::from(o.wmm)).le16(o.aid);
        e.bytes(&o.mac).le16(1 | if o.nueva { 2 } else { 0 });
    });
    // El mayor A-MPDU y la menor separación que admite.
    let mut factor = ht.map(|h| h[2] & 3).unwrap_or(0);
    let mut densidad = ht.map(|h| h[2] >> 2 & 7).unwrap_or(0);
    if let Some(v) = vht {
        factor = factor.max(((u32::from_le_bytes([v[0], v[1], v[2], v[3]]) >> 23) & 7) as u8);
    }
    if let Some(s) = enl.he_6ghz.filter(|_| o.banda == Banda::G6) {
        factor = (s >> 3 & 7) as u8;
        densidad = (s & 7) as u8;
    }
    let phy = crate::estaciones::tipos_phy(o.banda, ht.is_some(), vht.is_some(), he.is_some()) | u8::from(eht.is_some()) << 7;
    let basicas = if o.banda == Banda::G2 { o.basicas } else { o.basicas >> 4 };
    f.tlv(0x15, |e| {
        e.le16(basicas).u8(phy).u8((factor & 3) | densidad << 2).u8(0).u8(0).u8(factor).u8(0);
    });
    if let Some(h) = ht {
        let c = u16::from_le_bytes([h[0], h[1]]);
        let c = if o.ldpc { c } else { c & !1 };
        f.tlv(9, |e| {
            e.le16(c).le16(0);
        });
    }
    if let Some(v) = vht {
        let c = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
        let c = if o.ldpc { c } else { c & !(1 << 4) };
        f.tlv(10, |e| {
            e.le32(c).bytes(&v[4..6]).bytes(&v[8..10]).ceros(4);
        });
    }
    if let Some(h) = he {
        f.tlv(0x19, |e| {
            e.fijo(h.get(..6).unwrap_or(&[]), 6);
            let mut p = [0u8; 11];
            for (i, v) in p.iter_mut().enumerate() {
                *v = h.get(6 + i).copied().unwrap_or(0);
            }
            if !o.ldpc {
                p[1] &= !0x20;
            }
            // Relleno de paquete de 16 µs.
            e.bytes(&p).u8(2);
            let de = |i: usize| le16(h, i).unwrap_or(0xffff);
            let ancho_160 = matches!(enl.ancho, Ancho::M160 | Ancho::M80Mas80);
            let mas_80_80 = h.get(6).is_some_and(|b| b & 0x10 != 0);
            e.le16(de(17));
            e.le16(if ancho_160 { de(21) } else { 0 });
            e.le16(if ancho_160 && mas_80_80 { de(25) } else { 0 });
        });
        if let Some(c) = enl.he_6ghz.filter(|_| o.banda == Banda::G6) {
            f.tlv(0x17, |e| {
                e.le16(c).le16(0);
            });
        }
    }
    if let (Some(e_ht), Some(h)) = (eht, he) {
        let dos = o.banda == Banda::G2;
        f.tlv(0x22, |e| {
            // Todos los TID; capacidades MAC, los 8 primeros bytes de PHY y el 9.º.
            e.u8(0xff).u8(0).bytes(&e_ht[..2]).bytes(&e_ht[2..10]).u8(e_ht[10]).ceros(7);
            eht_mapas(e, e_ht, h, dos);
        });
    }
    let mut mcs = [0u8; 10];
    if let Some(h) = ht {
        mcs.copy_from_slice(&h[3..13]);
    }
    f.tlv(1, |e| {
        e.le16(legadas(o.banda, enl.tasas)).bytes(&mcs);
    });
    let modo_vht = if vht.is_some() {
        let ancho: u8 = match enl.ancho {
            Ancho::M20SinHt | Ancho::M20 => 0,
            Ancho::M40 => 1,
            Ancho::M80 => 2,
            _ => 3,
        };
        ancho | enl.flujos.min(7) << 4
    } else {
        0
    };
    f.tlv(7, |e| {
        e.u8(o.estado).ceros(3).le32(0).u8(modo_vht).u8(0).ceros(2);
    });
    if o.estado != 0 {
        match &o.multi {
            // Un enlace solo: la estación y su fila.
            None => {
                f.tlv(0x20, |e| {
                    e.bytes(&o.mac).le16(o.fila).le16(0).le16(o.fila).u8(1).ceros(3);
                    e.le16(o.fila).u8(o.bss).u8(0).ceros(4);
                });
            }
            Some(m) => {
                let primera = m.enlaces.first().map_or(o.fila, |e| e.1);
                let segunda = m.enlaces.get(1).map_or(0, |e| e.1);
                f.tlv(0x20, |e| {
                    let cuantos = m.enlaces.len().min(2);
                    e.bytes(&m.mld).le16(primera).le16(segunda).le16(primera).u8(cuantos as u8).ceros(3);
                    for i in 0..2 {
                        let (bss, fila) = m.enlaces.get(i).copied().unwrap_or((0, 0));
                        e.le16(fila).u8(bss).u8(0);
                    }
                });
                // Sin EMLSR: los dos enlaces cada uno por su cuenta.
                f.tlv(0x21, |e| {
                    e.u8(0).u8(0xff).u8(0).u8(1 << 1).ceros(2).ceros(3).ceros(3);
                });
            }
        }
    }
    // Sin traducir cabeceras: las tramas van y vienen en 802.11.
    f.tlv(0x2b, |e| {
        e.u8(u8::from(o.punto_de_acceso)).u8(u8::from(!o.punto_de_acceso)).u8(1).u8(0);
    });
    f.fin()
}

/// Los mapas de MCS de EHT: 4 bytes en 20 MHz y 3 por 80, 160 y 320 MHz.
fn eht_mapas(e: &mut Escritor, eht: &[u8], he: &[u8], dos: bool) {
    let anchos = he.get(6).copied().unwrap_or(0);
    let mapas = eht.get(11..).unwrap_or(&[]);
    // Solo de 20 MHz: ni 40 en 2,4 GHz ni 40, 80 o 160 en las otras.
    let solo_20 = anchos & (0x02 | 0x04 | 0x08) == 0;
    let mut en_20 = [0u8; 4];
    let mut en_80 = [0u8; 3];
    let mut en_160 = [0u8; 3];
    let mut en_320 = [0u8; 3];
    let copiar = |a: &mut [u8], desde: usize| {
        if let Some(t) = mapas.get(desde..desde + a.len()) {
            a.copy_from_slice(t);
        }
    };
    if solo_20 {
        copiar(&mut en_20, 0);
    } else {
        copiar(&mut en_80, 0);
        let hay_160 = !dos && anchos & 0x08 != 0;
        if hay_160 {
            copiar(&mut en_160, 3);
        }
        if eht.get(2).is_some_and(|f| f & 0x02 != 0) {
            copiar(&mut en_320, if hay_160 { 6 } else { 3 });
        }
    }
    e.bytes(&en_20).bytes(&en_80).bytes(&en_160).bytes(&en_320).ceros(3);
}

/// La fila de la propia interfaz (tramas de grupo).
pub fn propia(bss: u8, fila: u16, punto_de_acceso: bool) -> Vec<u8> {
    let mut f = Ficha::nueva(bss, fila, 0xe);
    f.tlv(0x2b, |e| {
        e.u8(u8::from(punto_de_acceso)).u8(u8::from(!punto_de_acceso)).u8(1).u8(0);
    });
    f.fin()
}

/// La baja de una estación.
pub fn baja(bss: u8, muar: u8, fila: u16) -> Vec<u8> {
    let mut f = Ficha::nueva(bss, fila, muar);
    f.tlv(0x25, |e| {
        e.u8(0).ceros(3);
    });
    f.tlv(0x23, |_| {});
    f.fin()
}

/// Pone (con su material) o quita la clave de una fila.
#[allow(clippy::too_many_arguments)]
pub fn clave(bss: u8, fila: u16, muar: u8, de_estacion: bool, par: &[u8; 6], indice: u8, poner: Option<(u8, &[u8])>) -> Vec<u8> {
    let mut f = Ficha::nueva(bss, fila, muar);
    f.tlv(0x27, |e| {
        e.u8(u8::from(poner.is_some())).u8(u8::from(de_estacion)).u8(u8::from(de_estacion)).u8(0);
        let (cifrado, material) = poner.unwrap_or((0, &[]));
        e.bytes(par).u8(bss).u8(cifrado).u8(indice).u8(material.len().min(32) as u8).u8(fila as u8).u8(1);
        e.fijo(material, 32).ceros(16);
    });
    f.fin()
}

/// Abre o cierra una agregación.
pub fn agregacion(bss: u8, muar: u8, fila: u16, a: &crate::estaciones::Agregacion) -> Vec<u8> {
    let mut f = Ficha::nueva(bss, fila, muar);
    f.tlv(6, |e| {
        e.u8(a.tid).u8(if a.envio { 1 } else { 2 }).u8(u8::from(a.amsdu)).u8(u8::from(a.poner) << (a.tid & 7));
        e.le16(a.secuencia).le16(a.ventana).u8(0).ceros(3);
    });
    f.fin()
}

/// Una tanda de búsqueda por el hardware.
pub fn buscar(b: &ordenes::Busqueda<'_>) -> Vec<u8> {
    let con_nombre: Vec<&Vec<u8>> = b.nombres.iter().filter(|n| !n.is_empty() && n.len() <= 32).take(10).collect();
    let activa = !b.nombres.is_empty();
    let canales = &b.canales[..b.canales.len().min(64)];
    let ies = &b.ies[..b.ies.len().min(600)];
    let mut e = Escritor::nuevo();
    e.u8(b.secuencia).u8(b.bss).ceros(2);
    e.tlv(1, |e| {
        e.u8(u8::from(activa)).u8(if activa { 2 } else { 0 });
        // Repartida en tandas; con la MAC al azar si se pide.
        e.u8(1 << 5 | u8::from(b.mac_al_azar.is_some())).u8(0);
        e.le16(0).le16(0).le16(0).le16(0).le32(0);
    });
    e.tlv(10, |e| {
        e.u8(if con_nombre.is_empty() { 1 } else { 1 << 2 }).u8(con_nombre.len() as u8).ceros(2);
        for i in 0..10 {
            let n: &[u8] = con_nombre.get(i).map(|n| n.as_slice()).unwrap_or(&[]);
            e.le32(n.len() as u32).fijo(n, 32);
        }
    });
    e.tlv(11, |e| {
        e.bytes(&b.bssid).u8(0).u8(0).u8(0).u8(0).ceros(2);
    });
    e.tlv(12, |e| {
        e.u8(4).u8(canales.len() as u8).ceros(2);
        for i in 0..64 {
            match canales.get(i) {
                Some(mhz) => {
                    let banda = Banda::de_mhz(*mhz).map(banda_radio).unwrap_or(1);
                    e.u8(banda).u8(controlador::familias::wifi::numero_de(*mhz).unwrap_or(0));
                }
                None => {
                    e.ceros(2);
                }
            }
        }
    });
    e.tlv(14, |e| {
        e.bytes(&b.mac_al_azar.unwrap_or([0; 6])).ceros(2);
    });
    e.tlv(13, |e| {
        e.le16(ies.len() as u16).u8(0).u8(0).bytes(ies);
        // Los elementos van rellenos a 4 bytes.
        e.ceros((4 - ies.len() % 4) % 4);
    });
    e.fin()
}

/// Cancela la búsqueda en marcha.
pub fn cancelar_busqueda(secuencia: u8, bss: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(secuencia).u8(bss).ceros(2);
    e.tlv(2, |e| {
        e.u8(0).ceros(3);
    });
    e.fin()
}
