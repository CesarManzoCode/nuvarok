//! Buscar por el chip: el firmware recorre los canales, sondea y vuelve entre
//! uno y otro al de la conexión. Se le dejan las sondas y la lista de canales en
//! las páginas reservadas y él va contando por dónde va (hoja I-094). Solo lo
//! anuncia el firmware del 8822C.

use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::{Banda, Buscar, numero_de};

use crate::canal::Sintonia;
use crate::chip::Chip;
use crate::descriptor::{self, InfoTx, QSEL_GESTION};
use crate::equipo::Equipo;
use crate::ordenes;

/// Nombres por los que se puede preguntar en una búsqueda: con más, las sondas
/// no caben en las páginas que el firmware reserva para ellas.
pub const NOMBRES: usize = 2;
/// Páginas de esa zona.
const PAGINAS: usize = 24;

/// Lo que dice la cabecera del firmware que sabe hacer.
const ANUNCIA: u32 = 1 << 0;
const AVISO_DE_BUSQUEDA: u32 = 1 << 6;
const BUSQUEDA_PROPIA: u32 = 1 << 8;

/// Tipos de canal de la lista.
const ACTIVO: u8 = 1;
const CON_RADAR: u8 = 2;
/// Escucha mínima en un canal donde no se puede sondear sin oír antes.
const ESCUCHA_MS: u16 = 105;
/// Cuánto se amplía la escucha en un canal con radar que tiene tráfico.
const AMPLIACION_MS: u8 = 20;
/// Tiempo en el canal de la conexión y entre salidas.
const EN_CASA_MS: u16 = 45;
const HUECO_MS: u16 = 100;

/// La búsqueda en marcha.
pub struct EnCurso {
    pub interfaz: u8,
    /// El canal de la conexión y su frecuencia primaria, si hay una.
    pub casa: Option<(Sintonia, u16)>,
    /// La frecuencia que había antes de empezar.
    pub mhz_antes: u16,
    /// El firmware no está en el canal de la conexión.
    pub fuera: bool,
    /// La banda en la que está el frente de radio.
    pub g5: bool,
    /// Segundos que lleva.
    pub segundos: u8,
}

fn anunciado(micro: &[u8]) -> u32 {
    let v = micro.get(12..16).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes);
    if v & ANUNCIA != 0 { v } else { 0 }
}

/// Solo el firmware 3081 lleva esa cabecera.
pub fn la_admite(e: &Equipo, micro: &[u8]) -> bool {
    e.es_3081() && anunciado(micro) & BUSQUEDA_PROPIA != 0
}

pub fn avisa_al_firmware(e: &Equipo, micro: &[u8]) -> bool {
    e.es_3081() && anunciado(micro) & AVISO_DE_BUSQUEDA != 0
}

/// Cada sonda ocupa un número fijo de páginas; los firmware del 8822C
/// anteriores al 9.9.13 usan la mitad.
fn paginas_por_sonda(chip: Chip, micro: &[u8]) -> usize {
    let en = |i: usize| micro.get(i).copied().unwrap_or(0);
    let version = (u16::from_le_bytes([en(4), en(5)]), en(6), en(7));
    if chip == Chip::R8822c && version < (9, 9, 13) { 2 } else { 4 }
}

/// Bytes de elementos propios que admite cada sonda, tras la cabecera, el
/// nombre más largo y las tasas.
pub fn extra_maximo(e: &Equipo, micro: &[u8]) -> u16 {
    let sonda = paginas_por_sonda(e.chip(), micro) * e.par.pagina as usize;
    sonda.saturating_sub(e.par.desc_tx + 24 + 34 + 16) as u16
}

fn sonda(que: &Buscar, nombre: &[u8], g5: bool) -> Vec<u8> {
    let banda = if g5 { Banda::G5 } else { Banda::G2 };
    let mut t = Vec::with_capacity(128);
    t.extend_from_slice(&[0x40, 0, 0, 0]);
    t.extend_from_slice(&que.bssid);
    t.extend_from_slice(&que.mac);
    t.extend_from_slice(&que.bssid);
    t.extend_from_slice(&[0, 0]);
    let nombre = nombre.get(..32).unwrap_or(nombre);
    t.extend_from_slice(&[0, nombre.len() as u8]);
    t.extend_from_slice(nombre);
    // Tasas en pasos de 500 kb/s; las que pasan de ocho van aparte.
    if g5 {
        t.extend_from_slice(&[1, 8, 0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c]);
    } else {
        t.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24]);
        t.extend_from_slice(&[50, 4, 0x30, 0x48, 0x60, 0x6c]);
    }
    if let Some(extra) = que.extra.get(banda as usize) {
        t.extend_from_slice(extra);
    }
    t
}

/// Sube las sondas y le dice al firmware dónde quedó cada una. Devuelve las
/// páginas que ocupan, con la primera, que es la del descriptor del envío.
fn subir_sondas(e: &mut Equipo, micro: &[u8], que: &Buscar, nombres: &[Vec<u8>], primera: u16) -> Result<u16, Fallo> {
    let pagina = e.par.pagina as usize;
    let desc = e.par.desc_tx;
    let por_sonda = paginas_por_sonda(e.chip(), micro);
    let suma = e.palabras_suma();
    let mut bloque = alloc::vec![0u8; pagina.saturating_sub(desc)];
    let mut ocupadas = 1usize;
    let bandas: &[bool] = if e.par.bandas_5 { &[false, true] } else { &[false] };
    for nombre in nombres {
        for &g5 in bandas {
            let trama = sonda(que, nombre, g5);
            let info = InfoTx {
                qsel: QSEL_GESTION,
                rate_id: if g5 { 7 } else { 8 },
                rate: if g5 { 4 } else { 0 },
                tasa_fija: true,
                sin_bajar_tasa: true,
                de_grupo: que.bssid[0] & 1 != 0,
                sin_secuencia_por_cola: true,
                numera_chip: true,
                ..InfoTx::default()
            };
            let paquete = descriptor::armar(&info, &trama, desc, suma);
            if paquete.len() > por_sonda * pagina {
                return Err(Fallo::nuevo(Causa::Lleno, "la sonda no cabe en sus páginas"));
            }
            let lugar = primera.saturating_sub(e.memoria.limite) + ocupadas as u16;
            ordenes::sonda_de_busqueda(e, lugar as u8, paquete.len() as u16)?;
            bloque.resize(pagina * ocupadas - desc, 0);
            bloque.extend_from_slice(&paquete);
            ocupadas += por_sonda;
        }
    }
    if !nombres.is_empty() {
        e.escribir_reservada(primera, &bloque, 0)?;
    }
    Ok(ocupadas as u16)
}

/// La lista de canales, como la lee el firmware.
fn lista(que: &Buscar, con_5ghz: bool) -> (Vec<u8>, u8) {
    let mut v = Vec::new();
    let mut canales = 0u8;
    for &(mhz, activa) in &que.canales {
        let en_banda = match Banda::de_mhz(mhz) {
            Some(Banda::G2) => true,
            Some(Banda::G5) => con_5ghz,
            _ => false,
        };
        let Some(numero) = numero_de(mhz).filter(|_| en_banda) else {
            continue;
        };
        if canales == 64 {
            break;
        }
        // Sin nombres por los que preguntar, solo se escucha.
        let activa = activa && !que.nombres.is_empty();
        let ms = if activa { que.activa_ms } else { que.pasiva_ms.max(ESCUCHA_MS) };
        // 20 MHz, con el primario en el primer lugar.
        v.extend_from_slice(&[numero, 0x01, ms.clamp(1, 255) as u8]);
        if activa {
            v.push(ACTIVO);
        } else {
            // Con un dato más: cuánto ampliar la escucha.
            v.extend_from_slice(&[CON_RADAR | 0x80, 0x00, 0x01, AMPLIACION_MS]);
        }
        canales += 1;
    }
    (v, canales)
}

/// Deja todo en las páginas reservadas y pone al firmware a buscar.
pub fn pedir(e: &mut Equipo, micro: &[u8], que: &Buscar, casa: Option<Sintonia>) -> Result<(), Fallo> {
    // La zona va detrás de las páginas propias del controlador.
    let primera = e.memoria.limite + e.par.paginas_reservadas;
    let nombres: Vec<Vec<u8>> = que.nombres.iter().take(NOMBRES).cloned().collect();
    let (canales, cuantos) = lista(que, e.par.bandas_5);
    if cuantos == 0 {
        return Err(Fallo::nuevo(Causa::Argumento, "ningún canal de la búsqueda es de este chip"));
    }
    let sondas = subir_sondas(e, micro, que, &nombres, primera)?;
    let de_lista = (canales.len() + e.par.desc_tx).div_ceil(e.par.pagina as usize);
    if usize::from(sondas) + de_lista > PAGINAS {
        return Err(Fallo::nuevo(Causa::Lleno, "la búsqueda no cabe en las páginas reservadas"));
    }
    let en_pagina = primera + sondas;
    e.escribir_reservada(en_pagina, &canales, 0)?;
    let relativa = |p: u16| u32::from(p.saturating_sub(e.memoria.limite)) & 0xff;
    let (canal, sub, ancho) = casa.map_or((0, 0, 0), |s| (s.central, s.sub, s.ancho));
    let palabras = [
        1 | (u32::from(casa.is_some()) << 1) | (u32::from(cuantos) << 8) | ((canales.len() as u32) << 16),
        relativa(en_pagina) | (u32::from(canal) << 8) | (u32::from(sub) << 16) | (u32::from(ancho) << 20),
        u32::from(EN_CASA_MS) | (u32::from(HUECO_MS) << 16),
        ((nombres.len() as u32) << 4) | (relativa(primera + 1) << 8),
    ];
    ordenes::buscar_por_chip(e, palabras)
}

/// Le pide que deje de buscar.
pub fn parar(e: &mut Equipo, con_casa: bool) -> Result<(), Fallo> {
    ordenes::buscar_por_chip(e, [u32::from(con_casa) << 1, 0, 0, 0])
}
