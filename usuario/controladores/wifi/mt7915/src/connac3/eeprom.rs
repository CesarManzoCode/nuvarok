//! La calibración del MT7996 y parientes: la que está grabada en el chip (o en
//! la EEPROM de la placa), la del archivo de referencia de su variante, y las
//! correcciones que cada integrado de radio trae de fábrica.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use mediatek_wifi::bytes;
use mediatek_wifi::mcu::{Generacion, Orden, PLAZO, PLAZO_ARRANQUE};
use mediatek_wifi::registros::Bus;

use super::chip::{Chip, Fem, Tipo};
use super::ordenes::{self, id};
use super::regs::{self, Variante};

/// Bytes de la calibración.
pub const TAMANO: usize = 7680;
/// Bloques de la memoria del chip y de la EEPROM de la placa.
const BLOQUE_EFUSE: usize = 16;
const BLOQUE_EXTERNA: usize = 1024;
/// Con tantos bloques libres, la memoria del chip está sin grabar.
const LIBRES_DE_UNA_VACIA: u8 = 59;
/// Dónde empiezan las rutas de antena en la calibración.
const CONF_WIFI: usize = 0x190;
/// El registro con el que un integrado de radio dice cuál es.
const ID_DEL_INTEGRADO: u32 = 0x0f00_002c;
/// Dónde la memoria del chip dice la versión del MT7976.
const VERSION_7976: usize = 0x470;
/// Donde empieza lo de cada integrado de radio en la memoria del chip.
const BASE_RADIO0: usize = 0x400;
const BASE_RADIO1: usize = 0x1e00;
const BASE_RADIO1_7992: usize = 0x1200;
const BASE_RADIO2: usize = 0x1200;
/// En el MT7996 4x4 la segunda banda cae más abajo.
const CORRIMIENTO_444: usize = 0x1200 - 0x500;

/// Qué se copia de cada integrado: (dónde está en su zona, dónde va).
type Correcciones = &'static [(u16, u16)];

const DEL_7975: Correcciones = &[
    (0x5cd, 0x451), (0x5cf, 0x453), (0x5d1, 0x455), (0x5d3, 0x457), (0x6c0, 0x44c), (0x6c1, 0x44d),
    (0x6c2, 0x44e), (0x6c3, 0x44f), (0x7a1, 0xba1), (0x7a6, 0xba6), (0x7a8, 0xba8), (0x7aa, 0xbaa),
];
const DEL_7976: Correcciones = &[
    (0x4c, 0x44c), (0x4d, 0x44d), (0x4e, 0x44e), (0x4f, 0x44f), (0x50, 0x450), (0x51, 0x451), (0x53, 0x453),
    (0x55, 0x455), (0x57, 0x457), (0x59, 0x459), (0x70, 0x470), (0x71, 0x471), (0x790, 0xb90), (0x791, 0xb91),
    (0x794, 0xb94), (0x795, 0xb95), (0x7a6, 0xba6), (0x7a8, 0xba8), (0x7aa, 0xbaa),
];
const DEL_7977: Correcciones = &[
    (0x4c, 0x124c), (0x4d, 0x124d), (0x4e, 0x124e), (0x4f, 0x124f), (0x50, 0x1250), (0x51, 0x1251),
    (0x53, 0x1253), (0x55, 0x1255), (0x57, 0x1257), (0x59, 0x1259), (0x69, 0x1269), (0x6a, 0x126a),
    (0x7a, 0x127a), (0x7b, 0x127b), (0x7c, 0x127c), (0x7d, 0x127d), (0x7e, 0x127e),
];
const DEL_7978: Correcciones = &[
    (0x91, 0xb91), (0x95, 0xb95), (0x100, 0x480), (0x102, 0x482), (0x104, 0x484), (0x106, 0x486), (0x107, 0x487),
    (0x108, 0x488), (0x109, 0x489), (0x10a, 0x48a), (0x10b, 0x48b), (0x10c, 0x48c), (0x10e, 0x48e), (0x110, 0x490),
];
const DEL_7979: Correcciones = &[
    (0x4c, 0x124c), (0x4d, 0x124d), (0x4e, 0x124e), (0x4f, 0x124f), (0x50, 0x1250), (0x51, 0x1251),
    (0x53, 0x1253), (0x55, 0x1255), (0x57, 0x1257), (0x59, 0x1259), (0x69, 0x1269), (0x6a, 0x126a),
    (0x7a, 0x127a), (0x7b, 0x127b), (0x7c, 0x127c), (0x7e, 0x127e), (0x80, 0x1280),
];

/// Las rutas de antena de una banda: (cadenas de envío, de recepción, flujos).
pub fn rutas(e: &[u8], banda: usize) -> (u8, u8, u8) {
    let b = |i: usize| e.get(CONF_WIFI + i).copied().unwrap_or(0);
    match banda {
        1 => (b(2) & 7, b(3) >> 3 & 7, b(5) & 7),
        2 => (b(2) >> 3 & 7, b(4) & 7, b(5) >> 3 & 7),
        _ => (b(1) >> 3 & 7, b(3) & 7, b(4) >> 3 & 7),
    }
}

/// Qué banda de radio sirve cada banda del chip: 1 2,4 GHz, 2 5 GHz, 3 6 GHz.
pub fn banda_de_radio(e: &[u8], banda: usize) -> u8 {
    let b = |i: usize| e.get(CONF_WIFI + i).copied().unwrap_or(0);
    match banda {
        1 => b(0) >> 3 & 7,
        2 => b(1) & 7,
        _ => b(0) & 7,
    }
}

impl Chip {
    fn respuesta(&mut self, orden: u16, cuerpo: &[u8]) -> Result<Vec<u8>, Fallo> {
        let r = self.mcu.pedir(&mut self.t, Orden::UniConsulta(orden), cuerpo, PLAZO)?;
        Ok(r.get(Generacion::Connac3.cabecera_evento()..).unwrap_or(&[]).to_vec())
    }

    /// Un bloque de la calibración grabada; `None` si no tiene nada válido.
    fn bloque(&mut self, direccion: usize, externa: bool, largo: usize) -> Result<Option<Vec<u8>>, Fallo> {
        let tam = if externa { BLOQUE_EXTERNA } else { BLOQUE_EFUSE };
        let orden = if externa { id::EEPROM } else { id::EFUSE };
        let direccion = direccion - direccion % tam;
        let r = self.respuesta(orden, &ordenes::leer_eeprom(direccion as u32, externa, largo as u32))?;
        if bytes::le32(&r, 16).is_none_or(|v| v == 0) {
            return Ok(None);
        }
        let datos = if externa {
            let n = (bytes::le32(&r, 48).unwrap_or(0) as usize).min(largo);
            r.get(52..52 + n)
        } else {
            r.get(48..48 + largo.min(BLOQUE_EFUSE))
        };
        Ok(datos.map(<[u8]>::to_vec))
    }

    /// La calibración grabada entera; `None` si no la hay o no es de este chip.
    fn grabada(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        let v = self.t.variante;
        // El MT7996 la tiene en el chip; los otros, en una EEPROM de la placa.
        let externa = v != Variante::Mt7996;
        if !externa {
            let r = self.respuesta(id::EFUSE, &ordenes::efuse_libres())?;
            if r.get(8).is_none_or(|l| *l >= LIBRES_DE_UNA_VACIA) {
                return Ok(None);
            }
        }
        let tam = if externa { BLOQUE_EXTERNA } else { BLOQUE_EFUSE };
        let mut e = alloc::vec![0u8; TAMANO];
        for n in 0..TAMANO.div_ceil(tam) {
            let o = n * tam;
            let largo = tam.min(TAMANO - o);
            let leido = self.bloque(o, externa, largo)?;
            if let Some(d) = &leido {
                let n = d.len().min(largo);
                e[o..o + n].copy_from_slice(&d[..n]);
            }
            // La cabecera dice de qué chip es.
            if o == 0 && (leido.is_none() || bytes::le16(&e, 0) != Some(v.id())) {
                return Ok(None);
            }
        }
        Ok(Some(e))
    }

    /// De qué tipo son los amplificadores, que decide el archivo de referencia.
    pub fn amplificadores(&mut self) -> Result<Fem, Fallo> {
        let gpio = self.t.leer(regs::PAD_GPIO);
        let (integrado, combinacion) = if self.t.variante == Variante::Mt7992 {
            (u32::from(gpio & 1 << 15 == 0), gpio >> 16 & 3)
        } else {
            (0, gpio >> 15 & 3)
        };
        let r = self.respuesta(id::REGISTRO, &ordenes::leer_radio(ID_DEL_INTEGRADO + (integrado << 28)))?;
        let valor = bytes::le32(&r, 16).ok_or_else(|| Fallo::protocolo("el integrado de radio no dijo cuál es"))?;
        let version = valor as u16;
        let grabado = self.bloque(VERSION_7976, false, BLOQUE_EFUSE)?;
        let es_7976c = matches!(version, 0x8a10 | 0x8b00 | 0x8c10) || grabado.is_some_and(|b| b.first() == Some(&0xc));
        let integrado = valor >> 16;
        Ok(match integrado {
            0x7975 | 0x7979 => Fem::Interno,
            0x7976 if es_7976c => Fem::Interno,
            0x7977 if combinacion == 1 => Fem::Mixto,
            _ => Fem::Externo,
        })
    }

    /// Si la calibración grabada concuerda con la de referencia de su variante.
    fn concuerda(&self, propia: &[u8], referencia: &[u8]) -> bool {
        let fem = |i: usize| propia.get(CONF_WIFI + 6 + i).copied().unwrap_or(0) & 3;
        let (a, b) = (fem(0), fem(1));
        let amplificadores = match self.fem {
            Fem::Externo => a == 3 && b == 3,
            Fem::Interno => a == 0 && b == 0,
            Fem::Mixto => a == 0 && b == 3,
        };
        amplificadores
            && (0..self.t.variante.bandas()).all(|n| {
                let (p, r) = (rutas(propia, n), rutas(referencia, n));
                p.0 <= r.0 && p.1 <= r.1 && p.2 <= r.2
            })
    }

    /// Las correcciones de cada integrado de radio, sobre la calibración.
    fn corregir(&mut self, e: &mut [u8]) -> Result<(), Fallo> {
        let tipo = self.tipo;
        let fem = self.fem;
        let v = self.t.variante;
        let mut radios: [Correcciones; 3] = [&[], &[], &[]];
        match v {
            Variante::Mt7996 => {
                radios[0] = if fem == Fem::Interno && tipo != Tipo::T233 { DEL_7975 } else { DEL_7976 };
                if tipo == Tipo::T444 {
                    radios[1] = DEL_7977;
                }
                radios[2] = DEL_7977;
            }
            Variante::Mt7992 => {
                radios[0] = if tipo == Tipo::T44 && fem != Fem::Externo {
                    DEL_7975
                } else if tipo == Tipo::T24 {
                    DEL_7978
                } else {
                    DEL_7976
                };
                if tipo == Tipo::T44 && fem != Fem::Interno {
                    radios[1] = DEL_7977;
                } else if tipo != Tipo::T23 {
                    radios[1] = DEL_7979;
                }
            }
            Variante::Mt7990 => radios[0] = DEL_7976,
        }
        for (n, correcciones) in radios.iter().enumerate() {
            let base = match n {
                0 => BASE_RADIO0,
                1 if v == Variante::Mt7992 => BASE_RADIO1_7992,
                1 => BASE_RADIO1,
                _ => BASE_RADIO2,
            };
            let mut leido: Option<(usize, Vec<u8>)> = None;
            for &(de, a) in *correcciones {
                let direccion = base + usize::from(de);
                let bloque = direccion - direccion % BLOQUE_EFUSE;
                if leido.as_ref().is_none_or(|(b, _)| *b != bloque) {
                    leido = self.bloque(bloque, false, BLOQUE_EFUSE)?.map(|d| (bloque, d));
                }
                let Some((_, datos)) = &leido else { continue };
                let mut destino = usize::from(a);
                if v == Variante::Mt7996 && n == 1 && tipo == Tipo::T444 {
                    destino = destino.saturating_sub(CORRIMIENTO_444);
                }
                if let (Some(d), Some(o)) = (e.get_mut(destino), datos.get(direccion % BLOQUE_EFUSE)) {
                    *d = *o;
                }
            }
        }
        Ok(())
    }

    /// Lee la calibración, la completa y se la manda al firmware. Devuelve la
    /// que quedó.
    pub fn calibrar(&mut self) -> Result<Vec<u8>, Fallo> {
        self.fem = self.amplificadores().map_err(|f| f.en("mirar los amplificadores"))?;
        let nombre = self.archivo_de_referencia();
        let archivo = self.firmware.leer(nombre).map_err(|f| f.en("leer la calibración de referencia"))?;
        let referencia = archivo.get(..TAMANO).ok_or_else(|| Fallo::protocolo(format!("{} es más corto que {} bytes", nombre, TAMANO)))?;
        let propia = self.grabada().map_err(|f| f.en("leer la memoria de fábrica"))?;
        let mut e = match propia {
            Some(p) if self.concuerda(&p, referencia) => p,
            _ => {
                self.diario.avisar(format!("la memoria de fábrica no sirve: se usa {}", nombre));
                referencia.to_vec()
            }
        };
        self.corregir(&mut e).map_err(|f| f.en("leer las correcciones de la radio"))?;
        let paginas = e.len().div_ceil(1024);
        for (i, pagina) in e.chunks(1024).enumerate() {
            let cuerpo = ordenes::guardar_eeprom(i as u8, paginas as u8, pagina);
            self.mcu
                .pedir(&mut self.t, Orden::Uni(id::EFUSE), &cuerpo, PLAZO_ARRANQUE)
                .map_err(|f| f.en("cargar la calibración"))?;
        }
        Ok(e)
    }
}
