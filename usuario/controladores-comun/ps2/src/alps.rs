//! Paneles ALPS por PS/2, protocolos v1 a v8: se reconocen por sus tres
//! informes (`E6`, `E7`, `EC`) y cada familia tiene su forma de entrar en modo
//! absoluto y sus paquetes. El v9 se reconoce y se rechaza: no hay de dónde
//! saber su formato.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{InfoAparato, Salida, Suceso, boton};

use crate::panel::{self, Botones, Ficha, Limites, Paquete, Punto, Seguidor};
use crate::{Protocolo, Puerto, orden};

// Órdenes PS/2 que aquí se usan con otro sentido.
const ESCALA_1: u8 = 0xe6;
const ESCALA_2: u8 = 0xe7;
/// `EA`: modo de flujo; dentro del modo de órdenes, salir de él.
const FLUJO: u8 = 0xea;
/// `EC`: entrar en modo de órdenes.
const ORDENES: u8 = 0xec;
/// `F0`: modo remoto.
const REMOTO: u8 = 0xf0;
const POR_DEFECTO: u8 = 0xf6;

// Banderas del modelo.
const PALANCA: u16 = 0x002;
const PASO: u16 = 0x004;
const RUEDA: u16 = 0x008;
const ADELANTE_ATRAS_1: u16 = 0x010;
const ADELANTE_ATRAS_2: u16 = 0x020;
const CUATRO: u16 = 0x040;
const INTERCALADO: u16 = 0x080;
const CLICKPAD: u16 = 0x200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Version {
    #[default]
    V1,
    V2,
    V3,
    /// V3 «Rushmore».
    V3R,
    V4,
    V5,
    V6,
    V7,
    V8,
}

#[derive(Clone, Copy, Default)]
struct Modelo {
    version: Version,
    mascara: u8,
    primero: u8,
    banderas: u16,
}

const fn modelo(version: Version, mascara: u8, primero: u8, banderas: u16) -> Modelo {
    Modelo { version, mascara, primero, banderas }
}

/// Los que se reconocen por el informe `E7` completo.
const CONOCIDOS: [([u8; 3], Modelo); 22] = [
    ([0x20, 0x02, 0x0e], modelo(Version::V2, 0xf8, 0xf8, PASO | PALANCA)),
    ([0x22, 0x02, 0x0a], modelo(Version::V2, 0xf8, 0xf8, PASO | PALANCA)),
    ([0x22, 0x02, 0x14], modelo(Version::V2, 0xff, 0xff, PASO | PALANCA)),
    ([0x32, 0x02, 0x14], modelo(Version::V2, 0xf8, 0xf8, PASO | PALANCA)),
    ([0x33, 0x02, 0x0a], modelo(Version::V1, 0x88, 0xf8, 0)),
    ([0x52, 0x01, 0x14], modelo(Version::V2, 0xff, 0xff, PASO | PALANCA | INTERCALADO)),
    ([0x53, 0x02, 0x0a], modelo(Version::V2, 0xf8, 0xf8, 0)),
    ([0x53, 0x02, 0x14], modelo(Version::V2, 0xf8, 0xf8, 0)),
    ([0x60, 0x03, 0xc8], modelo(Version::V2, 0xf8, 0xf8, 0)),
    ([0x62, 0x02, 0x14], modelo(Version::V2, 0xcf, 0xcf, PASO | PALANCA | INTERCALADO)),
    ([0x63, 0x02, 0x0a], modelo(Version::V2, 0xf8, 0xf8, 0)),
    ([0x63, 0x02, 0x14], modelo(Version::V2, 0xf8, 0xf8, 0)),
    ([0x63, 0x02, 0x28], modelo(Version::V2, 0xf8, 0xf8, ADELANTE_ATRAS_2)),
    ([0x63, 0x02, 0x3c], modelo(Version::V2, 0x8f, 0x8f, RUEDA)),
    ([0x63, 0x02, 0x50], modelo(Version::V2, 0xef, 0xef, ADELANTE_ATRAS_1)),
    ([0x63, 0x02, 0x64], modelo(Version::V2, 0xf8, 0xf8, 0)),
    ([0x63, 0x03, 0xc8], modelo(Version::V2, 0xf8, 0xf8, PASO | PALANCA)),
    ([0x73, 0x00, 0x0a], modelo(Version::V2, 0xf8, 0xf8, PALANCA)),
    ([0x73, 0x00, 0x14], modelo(Version::V6, 0xff, 0xff, PALANCA)),
    ([0x73, 0x02, 0x0a], modelo(Version::V2, 0xf8, 0xf8, 0)),
    ([0x73, 0x02, 0x14], modelo(Version::V2, 0xf8, 0xf8, ADELANTE_ATRAS_2)),
    ([0x73, 0x02, 0x50], modelo(Version::V2, 0xcf, 0xcf, CUATRO)),
];

fn mandar(p: &mut dyn Puerto, b: u8) -> Result<(), Fallo> {
    p.orden(b, &[], &mut [])
}

fn frecuencia(p: &mut dyn Puerto, f: u8) -> Result<(), Fallo> {
    p.orden(orden::FRECUENCIA, &[f], &mut [])
}

fn estado(p: &mut dyn Puerto) -> Result<[u8; 3], Fallo> {
    let mut r = [0u8; 3];
    p.orden(orden::ESTADO, &[], &mut r)?;
    Ok(r)
}

/// Tres veces la misma orden y el estado.
fn informe(p: &mut dyn Puerto, repetida: u8) -> Result<[u8; 3], Fallo> {
    for _ in 0..3 {
        mandar(p, repetida)?;
    }
    estado(p)
}

fn entrar(p: &mut dyn Puerto) -> Result<(), Fallo> {
    let r = informe(p, ORDENES)?;
    let valido = r[0] == 0x73 || (r[0] == 0x88 && (matches!(r[1], 0x07 | 0x08) || matches!(r[1] & 0xf0, 0xb0 | 0xc0)));
    if valido { Ok(()) } else { Err(Fallo::protocolo(format!("el ALPS no entró en modo de órdenes: {:02x?}", r))) }
}

fn salir(p: &mut dyn Puerto) -> Result<(), Fallo> {
    mandar(p, FLUJO)
}

/// Cómo se manda cada medio byte: tres tablas según la familia.
fn medio(p: &mut dyn Puerto, v: Version, n: u8) -> Result<(), Fallo> {
    const RITMOS: [u8; 7] = [0x0a, 0x14, 0x28, 0x3c, 0x50, 0x64, 0xc8];
    let n = n & 0x0f;
    if v == Version::V6 {
        return match n {
            0 => mandar(p, orden::ENCENDER),
            1..=7 => frecuencia(p, RITMOS[usize::from(n - 1) % 7]),
            8 => p.orden(orden::IDENTIFICAR, &[], &mut [0]),
            9 => estado(p).map(|_| ()),
            0x0a..=0x0d => p.orden(orden::RESOLUCION, &[n - 0x0a], &mut []),
            0x0e => mandar(p, ESCALA_2),
            _ => mandar(p, ESCALA_1),
        };
    }
    match n {
        0 => mandar(p, if v == Version::V4 { orden::ENCENDER } else { REMOTO }),
        1 => mandar(p, POR_DEFECTO),
        2 => mandar(p, ESCALA_2),
        3..=9 => frecuencia(p, RITMOS[usize::from(n - 3) % 7]),
        0x0a => p.orden(orden::IDENTIFICAR, &[], &mut [0]),
        0x0b..=0x0e => p.orden(orden::RESOLUCION, &[n - 0x0b], &mut []),
        _ => mandar(p, ESCALA_1),
    }
}

fn dirigir(p: &mut dyn Puerto, v: Version, registro: u16) -> Result<(), Fallo> {
    mandar(p, if v == Version::V4 { orden::APAGAR } else { ORDENES })?;
    for corrimiento in [12u16, 8, 4, 0] {
        medio(p, v, (registro >> corrimiento) as u8)?;
    }
    Ok(())
}

fn leer(p: &mut dyn Puerto, v: Version, registro: u16) -> Result<u8, Fallo> {
    dirigir(p, v, registro)?;
    let r = estado(p)?;
    if u16::from(r[0]) << 8 | u16::from(r[1]) != registro {
        return Err(Fallo::protocolo(format!("el ALPS contestó {:02x?} al leer el registro {:#06x}", r, registro)));
    }
    Ok(r[2])
}

/// Escribe en el registro ya apuntado.
fn dar(p: &mut dyn Puerto, v: Version, valor: u8) -> Result<(), Fallo> {
    medio(p, v, valor >> 4)?;
    medio(p, v, valor)
}

fn escribir(p: &mut dyn Puerto, v: Version, registro: u16, valor: u8) -> Result<(), Fallo> {
    dirigir(p, v, registro)?;
    dar(p, v, valor)
}

/// Lee un registro, le pone y quita bits y lo vuelve a escribir.
fn cambiar(p: &mut dyn Puerto, v: Version, registro: u16, poner: u8, quitar: u8) -> Result<(), Fallo> {
    let actual = leer(p, v, registro)?;
    dar(p, v, (actual | poner) & !quitar)
}

/// Corre `f` en modo de órdenes y sale de él aunque falle.
fn en_ordenes<T>(p: &mut dyn Puerto, f: impl FnOnce(&mut dyn Puerto) -> Result<T, Fallo>) -> Result<T, Fallo> {
    let hecho = entrar(p).and_then(|()| f(p));
    let fuera = salir(p);
    let valor = hecho?;
    fuera?;
    Ok(valor)
}

/// V1, V2 y V6: hablar con el panel o con lo que tiene detrás.
fn paso_v2(p: &mut dyn Puerto, abrir: bool) -> Result<(), Fallo> {
    let cual = if abrir { ESCALA_2 } else { ESCALA_1 };
    for _ in 0..3 {
        mandar(p, cual)?;
    }
    mandar(p, orden::APAGAR)
}

fn palanca_ampliada(p: &mut dyn Puerto) -> Result<(), Fallo> {
    for _ in 0..3 {
        mandar(p, ESCALA_1)?;
    }
    frecuencia(p, 0xc8)?;
    frecuencia(p, 0x14)
}

#[derive(Default)]
struct Alps {
    modelo: Modelo,
    /// El informe `E7`.
    id: [u8; 3],
    limites: Limites,
    bits_x: u32,
    bits_y: u32,
    paquete: Paquete,
    botones: Botones,
    dedos: Seguidor,
    /// El primer paquete de un par (mapas o dedos de más).
    guardado: Option<[u8; 6]>,
    /// V4: los dos últimos bytes de tres paquetes seguidos.
    mapas: [u8; 6],
    vuelta: usize,
    /// La esquina del segundo dedo en los de mapa de bits.
    esquina: Option<usize>,
    /// V3: la palanca manda sus botones en sus propios paquetes.
    botones_en_palanca: bool,
    /// V2: este equipo manda los botones de la palanca en el primer byte.
    botones_aparte: bool,
}

/// Geometría de V3 «Rushmore» y V7: cuentas por milímetro según el paso y el
/// número de electrodos.
fn resolucion_v3_v7(p: &mut dyn Puerto, v: Version, registro: u16, l: &mut Limites) -> Result<(), Fallo> {
    let medios = |r: u8| (i32::from((r << 4) as i8 >> 4), i32::from(r as i8 >> 4));
    let (px, py) = medios(leer(p, v, registro)?);
    let (ex, ey) = medios(leer(p, v, registro.wrapping_add(1))?);
    // En décimas de milímetro.
    let ancho = (50 + 2 * px) * (17 + ex - 1);
    let alto = (36 + 2 * py) * (13 + ey - 1);
    if ancho > 0 && alto > 0 {
        (l.x_res, l.y_res) = (l.x_max * 10 / ancho, l.y_max * 10 / alto);
    }
    Ok(())
}

impl Alps {
    fn geometria(&mut self, p: &mut dyn Puerto) -> Result<(), Fallo> {
        let mut l = Limites { x_max: 2000, y_max: 1400, ..Limites::default() };
        (self.bits_x, self.bits_y) = (15, 11);
        let v = self.modelo.version;
        match v {
            Version::V1 | Version::V2 => (l.x_max, l.y_max) = (1023, 767),
            Version::V3 | Version::V3R => {
                let base = if v == Version::V3R {
                    (self.bits_x, self.bits_y) = (16, 12);
                    0xc2c0
                } else {
                    0
                };
                // El bit 7 dice si hay palanca.
                let hay = en_ordenes(p, |p| Ok(leer(p, v, base + 8)? & 0x80 != 0)).unwrap_or(false);
                if !hay {
                    self.modelo.banderas &= !PALANCA;
                }
            }
            Version::V4 => {}
            Version::V5 => {
                (self.bits_x, self.bits_y) = (23, 12);
                let r = en_ordenes(p, |p| {
                    mandar(p, 0xee)?;
                    mandar(p, REMOTO)?;
                    mandar(p, REMOTO)?;
                    frecuencia(p, 0x0a)?;
                    frecuencia(p, 0x0a)?;
                    estado(p)
                })?;
                let ex = 8 + i32::from(r[2] & 0x0f);
                let ey = 1 + i32::from(r[2] >> 4);
                if ex < 2 || ey < 2 {
                    return Err(Fallo::protocolo(format!("el ALPS v5 dio {}x{} electrodos", ex, ey)));
                }
                (self.bits_x, self.bits_y) = (ex as u32, ey as u32);
                (l.x_max, l.y_max) = ((ex - 1) * 64, (ey - 1) * 64);
            }
            Version::V6 => (l.x_max, l.y_max) = (2047, 1535),
            Version::V7 => {
                (l.x_max, l.y_max) = (0xfff, 0x7ff);
                if !en_ordenes(p, |p| Ok(leer(p, v, 0xc2c8)? & 0x80 != 0)).unwrap_or(false) {
                    self.modelo.banderas &= !PALANCA;
                }
            }
            Version::V8 => self.geometria_v8(p, &mut l)?,
        }
        self.limites = l;
        Ok(())
    }

    fn es_plus(&self) -> bool {
        self.id == [0x73, 0x03, 0x28]
    }

    fn geometria_v8(&mut self, p: &mut dyn Puerto, l: &mut Limites) -> Result<(), Fallo> {
        // Dos bloques de la memoria de fábrica.
        mandar(p, REMOTO)?;
        mandar(p, REMOTO)?;
        let uno = estado(p)?;
        mandar(p, FLUJO)?;
        mandar(p, FLUJO)?;
        let cero = estado(p)?;
        let plus = self.es_plus();
        let (ex, ey, paso_x, paso_y, cuentas) = if plus {
            (
                16 + i32::from(cero[2] & 0x0f),
                5 + i32::from(cero[2] >> 4),
                i32::from(cero[1] & 0x0f) + 37,
                i32::from(cero[1] >> 4) + 37,
                128,
            )
        } else {
            (
                7 + i32::from(uno[0] & 0x0f),
                7 + i32::from(uno[0] >> 4),
                i32::from(uno[2] >> 2 & 7) + 50,
                i32::from(uno[2] >> 5 & 7) + 50,
                256,
            )
        };
        (l.x_max, l.y_max) = ((ex - 1) * cuentas, (ey - 1) * cuentas);
        let (ancho, alto) = (paso_x * (ex - 1), paso_y * (ey - 1));
        if ancho <= 0 || alto <= 0 {
            return Err(Fallo::protocolo("el ALPS v8 dio una geometría imposible"));
        }
        (l.x_res, l.y_res) = (l.x_max * 10 / ancho, l.y_max * 10 / alto);
        let sin_botones = if plus { uno[0] >> 1 & 1 } else { uno[1] >> 3 & 1 };
        if sin_botones != 0 {
            self.modelo.banderas |= CLICKPAD;
        }
        // La palanca: en los «plus», su bit o el registro 0xD7.
        if plus {
            let mut doble = cero[0] >> 4 & 1 != 0;
            if !doble {
                let r = en_ordenes(p, |p| leer(p, Version::V8, 0x00d7)).unwrap_or(0);
                doble = matches!(r, 0x0c | 0x1d);
            }
            if doble {
                self.modelo.banderas |= PALANCA;
            }
        }
        Ok(())
    }

    /// Pasa al modo absoluto.
    fn configurar(&mut self, p: &mut dyn Puerto) -> Result<(), Fallo> {
        let v = self.modelo.version;
        let palanca = self.modelo.banderas & PALANCA != 0;
        match v {
            Version::V1 | Version::V2 => {
                let paso = self.modelo.banderas & PASO != 0;
                if paso {
                    paso_v2(p, true)?;
                }
                // Toques del propio panel encendidos.
                estado(p)?;
                mandar(p, orden::APAGAR)?;
                mandar(p, orden::APAGAR)?;
                frecuencia(p, 0x0a)?;
                informe(p, orden::APAGAR)?;
                // Modo absoluto: cuatro apagados y un encendido.
                for _ in 0..4 {
                    mandar(p, orden::APAGAR)?;
                }
                mandar(p, orden::ENCENDER)?;
                mandar(p, REMOTO)?;
                if paso {
                    paso_v2(p, false)?;
                }
                mandar(p, FLUJO)
            }
            Version::V3 | Version::V3R => {
                let base = if v == Version::V3R { 0xc2c0 } else { 0 };
                if palanca && self.preparar_palanca_v3(p, base).is_err() {
                    self.modelo.banderas &= !PALANCA;
                }
                if v == Version::V3 {
                    en_ordenes(p, |p| {
                        cambiar(p, v, 0x0004, 0x06, 0)?;
                        cambiar(p, v, 0x0006, 0x01, 0)?;
                        cambiar(p, v, 0x0007, 0x01, 0)?;
                        leer(p, v, 0x0144)?;
                        dar(p, v, 0x04)?;
                        leer(p, v, 0x0159)?;
                        dar(p, v, 0x03)?;
                        leer(p, v, 0x0163)?;
                        escribir(p, v, 0x0163, 0x03)?;
                        leer(p, v, 0x0162)?;
                        escribir(p, v, 0x0162, 0x04)
                    })?;
                    frecuencia(p, 0x64)
                } else {
                    let mut l = self.limites;
                    en_ordenes(p, |p| {
                        leer(p, v, 0xc2d9)?;
                        escribir(p, v, 0xc2cb, 0x00)?;
                        resolucion_v3_v7(p, v, 0xc2da, &mut l)?;
                        cambiar(p, v, 0xc2c6, 0, 0x02)?;
                        escribir(p, v, 0xc2c9, 0x64)?;
                        cambiar(p, v, 0xc2c4, 0x02, 0)
                    })?;
                    self.limites = l;
                    Ok(())
                }
            }
            Version::V4 => {
                en_ordenes(p, |p| {
                    cambiar(p, v, 0x0004, 0x02, 0)?;
                    for (r, valor) in [
                        (0x0007, 0x8c),
                        (0x0149, 0x03),
                        (0x0160, 0x03),
                        (0x017f, 0x15),
                        (0x0151, 0x01),
                        (0x0168, 0x03),
                        (0x014a, 0x03),
                        (0x0161, 0x03),
                    ] {
                        escribir(p, v, r, valor)?;
                    }
                    Ok(())
                })?;
                for f in [0xc8, 0x64, 0x50] {
                    frecuencia(p, f)?;
                }
                p.orden(orden::IDENTIFICAR, &[], &mut [0])?;
                frecuencia(p, 0x64)
            }
            Version::V5 => {
                mandar(p, FLUJO)?;
                frecuencia(p, 0x64)?;
                frecuencia(p, 0x28)
            }
            Version::V6 => {
                paso_v2(p, true)?;
                let hecho = palanca_ampliada(p);
                paso_v2(p, false)?;
                hecho?;
                // Modo monitor: registro 0 = 0x181.
                mandar(p, ORDENES)?;
                estado(p)?;
                mandar(p, orden::APAGAR)?;
                mandar(p, orden::APAGAR)?;
                mandar(p, ESCALA_2)?;
                mandar(p, ESCALA_1)?;
                mandar(p, ESCALA_2)?;
                estado(p)?;
                let escrito = (|| -> Result<(), Fallo> {
                    mandar(p, orden::ENCENDER)?;
                    for palabra in [0x00a0u16, 0x0000, 0x0181] {
                        for corrimiento in [0u16, 4, 8] {
                            medio(p, v, (palabra >> corrimiento) as u8)?;
                        }
                    }
                    mandar(p, orden::APAGAR)
                })();
                mandar(p, ORDENES)?;
                escrito
            }
            Version::V7 => {
                let mut l = self.limites;
                en_ordenes(p, |p| {
                    leer(p, v, 0xc2d9)?;
                    resolucion_v3_v7(p, v, 0xc397, &mut l)?;
                    escribir(p, v, 0xc2c9, 0x64)?;
                    cambiar(p, v, 0xc2c4, 0x02, 0)
                })?;
                self.limites = l;
                Ok(())
            }
            Version::V8 => {
                mandar(p, FLUJO)?;
                mandar(p, FLUJO)?;
                frecuencia(p, 0x64)?;
                frecuencia(p, 0x28)?;
                en_ordenes(p, |p| escribir(p, v, 0x001d, 0x20))
            }
        }
    }

    fn preparar_palanca_v3(&mut self, p: &mut dyn Puerto, base: u16) -> Result<(), Fallo> {
        let v = self.modelo.version;
        en_ordenes(p, |p| cambiar(p, v, base + 8, 0x01, 0))?;
        let hecho = informe(p, ESCALA_2).and_then(|_| palanca_ampliada(p));
        en_ordenes(p, |p| cambiar(p, v, base + 8, 0, 0x01))?;
        hecho?;
        en_ordenes(p, |p| cambiar(p, v, base + 8, 0x02, 0))
    }

    /// Contactos a partir de posiciones sin número: las que sobren sobre las
    /// que se saben se ponen donde la primera.
    fn contar(&mut self, aparato: u16, conocidas: &[Punto], cuantos: usize, salida: &mut Salida) {
        let mut puntos: Vec<Punto> = conocidas.iter().take(cuantos).copied().collect();
        if let Some(&primero) = puntos.first() {
            while puntos.len() < cuantos.min(panel::DEDOS) {
                puntos.push(primero);
            }
        }
        self.dedos.informar(aparato, &puntos, salida);
    }

    fn movimiento(&self, aparato: u16, dx: i32, dy: i32, salida: &mut Salida) {
        if dx != 0 || dy != 0 {
            salida.push((aparato, Suceso::Movimiento { dx, dy }));
        }
    }

    fn v1_v2(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        let banderas = self.modelo.banderas;
        let (izq, der, mut medio_, x, y, z) = if self.modelo.version == Version::V1 {
            (
                b[2] & 0x10 != 0,
                b[2] & 0x08 != 0,
                false,
                i32::from(b[1]) | i32::from(b[0] & 0x07) << 7,
                i32::from(b[4]) | i32::from(b[3] & 0x07) << 7,
                b[5],
            )
        } else {
            (
                b[3] & 1 != 0,
                b[3] & 2 != 0,
                b[3] & 4 != 0,
                i32::from(b[1]) | i32::from(b[2] & 0x78) << 4,
                i32::from(b[4]) | i32::from(b[3] & 0x70) << 3,
                b[5],
            )
        };
        let (mut atras, mut adelante) = (false, false);
        if banderas & ADELANTE_ATRAS_1 != 0 {
            (atras, adelante) = (b[0] & 0x10 != 0, b[2] & 4 != 0);
        }
        if banderas & ADELANTE_ATRAS_2 != 0 {
            (atras, adelante) = (b[3] & 4 != 0, b[2] & 4 != 0);
            if atras && adelante {
                (medio_, atras, adelante) = (true, false, false);
            }
        }
        // Con palanca, presión 127 marca su movimiento.
        if banderas & PALANCA != 0 && z == 127 {
            self.botones.tres(aparato, izq, der, medio_, salida);
            let dx = if x > 383 { x - 768 } else { x };
            let dy = if y > 255 { y - 512 } else { y };
            self.movimiento(aparato, dx, -dy, salida);
            return;
        }
        let (gesto, dedo) = (b[2] & 1 != 0, b[2] & 2 != 0);
        let aparte = if self.botones_aparte && self.modelo.version == Version::V2 { b[0] } else { 0 };
        self.botones.tres(aparato, izq || aparte & 1 != 0, der || aparte & 2 != 0, medio_ || aparte & 4 != 0, salida);
        let z = if gesto && !dedo { 40 } else { z };
        if banderas & (ADELANTE_ATRAS_1 | ADELANTE_ATRAS_2) != 0 {
            self.botones.poner(aparato, 3, boton::ADELANTE, adelante, salida);
            self.botones.poner(aparato, 4, boton::ATRAS, atras, salida);
        }
        if banderas & CUATRO != 0 {
            for (i, puesto) in [b[2] & 4, b[0] & 0x10, b[3] & 4, b[0] & 0x20].into_iter().enumerate() {
                self.botones.poner(aparato, 16 + i as u32, boton::GENERICO + i as u16, puesto != 0, salida);
            }
        }
        if banderas & RUEDA != 0 {
            let r = i32::from((b[2] << 1) & 0x08) - i32::from((b[0] >> 4) & 0x07);
            if r != 0 {
                let vertical = r * controlador::familias::entrada::PASOS_RUEDA;
                salida.push((aparato, Suceso::Rueda { vertical, horizontal: 0 }));
            }
        }
        let punto = Punto { x, y, presion: u16::from(z.min(127)) * 516, ..Punto::default() };
        self.contar(aparato, &[punto], usize::from(z > 25), salida);
    }

    /// Los grupos de electrodos de un mapa: cuántos hay y (principio, largo)
    /// del primero y del último.
    fn grupos(mapa: u32) -> (i32, [(i32, i32); 2]) {
        let mut g = [(0i32, 0i32); 2];
        let (mut n, mut antes) = (0i32, false);
        for i in 0..32 {
            let puesto = mapa >> i & 1 != 0;
            if puesto {
                if !antes {
                    n += 1;
                    g[usize::from(n > 1)] = (i, 0);
                }
                g[usize::from(n > 1)].1 += 1;
            }
            antes = puesto;
        }
        (n, g)
    }

    /// Las posiciones de dos dedos a partir de los mapas de ejes: la del
    /// paquete de posición y la esquina opuesta del rectángulo.
    fn mapa(&mut self, x: u32, y: u32, primero: Punto) -> (usize, Punto) {
        if x == 0 || y == 0 {
            return (0, primero);
        }
        let (nx, mut gx) = Self::grupos(x);
        let (ny, mut gy) = Self::grupos(y);
        // Un solo grupo en un eje: los dos dedos lo comparten.
        for (n, g) in [(nx, &mut gx), (ny, &mut gy)] {
            if n == 1 {
                let i = (g[0].1 - 1) / 2;
                g[0].1 -= i;
                g[1] = (g[0].0 + i, i.max(1));
            }
        }
        let centro = |maximo: i32, (ini, largo): (i32, i32), bits: u32| {
            let divisor = 2 * (bits as i32 - 1).max(1);
            maximo.saturating_mul(2 * ini + largo - 1) / divisor
        };
        let l = self.limites;
        let xs = [centro(l.x_max, gx[0], self.bits_x), centro(l.x_max, gx[1], self.bits_x)];
        let ys = [centro(l.y_max, gy[0], self.bits_y), centro(l.y_max, gy[1], self.bits_y)];
        let mut esquinas = [(xs[0], ys[0]), (xs[1], ys[0]), (xs[1], ys[1]), (xs[0], ys[1])];
        for (ex, ey) in &mut esquinas {
            match self.modelo.version {
                Version::V5 => *ex = l.x_max - *ex,
                Version::V3 | Version::V3R | Version::V4 => *ey = l.y_max - *ey,
                _ => {}
            }
        }
        let esquina = *self.esquina.get_or_insert_with(|| {
            let distancia = |(cx, cy): (i32, i32)| {
                let (dx, dy) = (i64::from(primero.x - cx), i64::from(primero.y - cy));
                dx * dx + dy * dy
            };
            let cercana = (0..4).min_by_key(|&i| distancia(esquinas[i])).unwrap_or(0);
            (cercana + 2) % 4
        });
        let (cx, cy) = esquinas[esquina % 4];
        (nx.max(ny).max(0) as usize, Punto { x: cx, y: cy, ..primero })
    }

    /// El paquete de posición ya entero, con su mapa si lo hubo.
    fn semi(&mut self, aparato: u16, primero: Punto, presion: u8, mapa: Option<(u32, u32, usize)>, salida: &mut Salida) {
        let mut dedos = 0;
        let mut segundo = primero;
        if let Some((x, y, cuantos)) = mapa {
            let (grupos, otro) = self.mapa(x, y, primero);
            if grupos > 0 {
                dedos = cuantos;
                segundo = otro;
            }
        }
        if dedos < 2 {
            self.esquina = None;
            dedos = usize::from(presion > 0);
            segundo = primero;
        }
        self.contar(aparato, &[primero, segundo], dedos, salida);
    }

    fn v3_v5(&mut self, aparato: u16, salida: &mut Salida) {
        let mut b = [0u8; 6];
        b.copy_from_slice(&self.paquete.b[..6]);
        let v = self.modelo.version;
        // Palanca de V3.
        if v != Version::V5 && b[5] == 0x3f {
            if self.modelo.banderas & PALANCA == 0 || b[0] & 0x40 == 0 || (b[1], b[2], b[4]) == (0x7f, 0x7f, 0x7f) {
                return;
            }
            let dx = i32::from((((b[0] & 0x20) << 2) | (b[1] & 0x7f)) as i8) / 8;
            let dy = i32::from((((b[0] & 0x10) << 3) | (b[2] & 0x7f)) as i8) / 8;
            self.botones_en_palanca |= b[3] & 0x07 != 0;
            if self.botones_en_palanca {
                self.botones.poner(aparato, 8, boton::IZQUIERDO, b[3] & 1 != 0, salida);
                self.botones.poner(aparato, 9, boton::DERECHO, b[3] & 2 != 0, salida);
                self.botones.poner(aparato, 10, boton::MEDIO, b[3] & 4 != 0, salida);
            }
            self.movimiento(aparato, dx, -dy, salida);
            return;
        }
        let es_mapa = |p: &[u8; 6]| match v {
            Version::V3 => p[0] & 0x40 != 0,
            Version::V3R => p[5] & 0x40 != 0,
            _ => p[0] & 0x20 != 0,
        };
        let empieza = if v == Version::V5 { b[0] & 0x02 != 0 } else { b[4] & 0x40 != 0 };
        // Un par: la posición (que lo anuncia) y después el mapa.
        let mut mapa = None;
        if let Some(antes) = self.guardado.take()
            && es_mapa(&b)
        {
            let (x, y, dedos) = self.mapas_v3_v5(&b);
            mapa = Some((x, y, dedos));
            b = antes;
        } else if es_mapa(&b) {
            return;
        } else if empieza {
            self.guardado = Some(b);
            return;
        }
        let (x, y, z) = if v == Version::V5 {
            (
                i32::from(b[1] & 0x7f) | i32::from(b[4] & 0x0f) << 7,
                i32::from(b[2] & 0x7f) | i32::from(b[4] & 0xf0) << 3,
                if b[0] & 4 != 0 { 0 } else { b[5] & 0x7f },
            )
        } else {
            (
                i32::from(b[1] & 0x7f) << 4 | i32::from(b[4] & 0x30) >> 2 | i32::from(b[0] & 0x30) >> 4,
                i32::from(b[2] & 0x7f) << 4 | i32::from(b[4] & 0x0f),
                b[5] & 0x7f,
            )
        };
        if x != 0 && y != 0 && z == 0 {
            return;
        }
        self.botones.tres(aparato, b[3] & 1 != 0, b[3] & 2 != 0, b[3] & 4 != 0, salida);
        if self.modelo.banderas & PALANCA != 0 && !self.botones_en_palanca {
            self.botones.poner(aparato, 8, boton::IZQUIERDO, b[3] & 0x10 != 0, salida);
            self.botones.poner(aparato, 9, boton::DERECHO, b[3] & 0x20 != 0, salida);
            self.botones.poner(aparato, 10, boton::MEDIO, b[3] & 0x40 != 0, salida);
        }
        let primero = Punto { x, y, presion: u16::from(z) * 516, ..Punto::default() };
        self.semi(aparato, primero, z, mapa, salida);
    }

    /// Mapas de ejes y número de dedos de un paquete de mapa.
    fn mapas_v3_v5(&self, p: &[u8; 6]) -> (u32, u32, usize) {
        let u = |i: usize| u32::from(p[i]);
        match self.modelo.version {
            Version::V3 => (
                (u(4) & 0x7e) << 8 | (u(1) & 0x7f) << 2 | (u(0) & 0x30) >> 4,
                (u(3) & 0x70) << 4 | (u(2) & 0x7f) << 1 | (u(4) & 0x01),
                (p[5] & 3) as usize + 1,
            ),
            Version::V3R => (
                (u(5) & 0x10) << 11 | (u(4) & 0x7e) << 8 | (u(1) & 0x7f) << 2 | (u(0) & 0x30) >> 4,
                (u(5) & 0x20) << 6 | (u(3) & 0x70) << 4 | (u(2) & 0x7f) << 1 | (u(4) & 0x01),
                (p[5] & 3).max(p[5] >> 2 & 3) as usize + 1,
            ),
            _ => {
                let todo = u64::from(p[1] & 0x7f)
                    | u64::from(p[2] & 0x7f) << 7
                    | u64::from(p[4] & 0x7f) << 14
                    | u64::from(p[5] & 0x7f) << 21
                    | u64::from(p[3] & 0x07) << 28
                    | u64::from(p[3] & 0x70) << 27
                    | u64::from(p[0] & 0x01) << 34;
                let y = todo & ((1u64 << self.bits_y.min(31)) - 1);
                let x = todo.wrapping_shr(self.bits_y) & ((1u64 << self.bits_x.min(31)) - 1);
                (x as u32, y as u32, ((p[0] & 0x06) >> 1 | (p[0] & 0x10) >> 2) as usize)
            }
        }
    }

    fn v4(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        if b[6] & 0x40 != 0 {
            self.vuelta = 0;
        }
        if self.vuelta > 2 {
            self.vuelta = 0;
        }
        self.mapas[2 * self.vuelta] = b[6];
        self.mapas[2 * self.vuelta + 1] = b[7];
        self.botones.tres(aparato, b[4] & 1 != 0, b[4] & 2 != 0, false, salida);
        let primero = Punto {
            x: i32::from(b[1] & 0x7f) << 4 | i32::from(b[3] & 0x30) >> 2 | i32::from(b[0] & 0x30) >> 4,
            y: i32::from(b[2] & 0x7f) << 4 | i32::from(b[3] & 0x0f),
            presion: u16::from(b[5] & 0x7f) * 516,
            ..Punto::default()
        };
        self.vuelta += 1;
        let mut mapa = None;
        if self.vuelta > 2 {
            self.vuelta = 0;
            let m = |i: usize| u32::from(self.mapas[i]);
            let x = (m(2) & 0x1f) << 10 | (m(3) & 0x60) << 3 | (m(0) & 0x3f) << 2 | (m(1) & 0x60) >> 5;
            let y = (m(5) & 0x01) << 10 | (m(3) & 0x1f) << 5 | (m(1) & 0x1f);
            let cuantos = Self::grupos(x).0.max(Self::grupos(y).0) as usize;
            mapa = Some((x, y, cuantos));
        }
        self.semi(aparato, primero, b[5] & 0x7f, mapa, salida);
    }

    fn v6(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        if b[5] == 0x7f {
            if self.modelo.banderas & PALANCA == 0 {
                return;
            }
            let (mut x, mut y) = (b[1] | (b[3] & 0x20) << 2, b[2] | (b[3] & 0x40) << 1);
            if (x, y, b[4]) == (0x7f, 0x7f, 0x7f) {
                (x, y) = (0, 0);
            }
            self.botones.poner(aparato, 8, boton::IZQUIERDO, b[3] & 1 != 0, salida);
            self.botones.poner(aparato, 9, boton::DERECHO, b[3] & 2 != 0, salida);
            self.botones.poner(aparato, 10, boton::MEDIO, b[3] & 4 != 0, salida);
            self.movimiento(aparato, i32::from(x as i8) / 4, -(i32::from(y as i8) / 4), salida);
            return;
        }
        let z = b[5];
        self.botones.tres(aparato, b[3] & 1 != 0, b[3] & 2 != 0, false, salida);
        let punto = Punto {
            x: i32::from(b[1]) | i32::from(b[3] & 0x78) << 4,
            y: i32::from(b[2]) | i32::from(b[4] & 0x78) << 4,
            presion: u16::from(z.min(127)) * 516,
            ..Punto::default()
        };
        self.contar(aparato, &[punto], usize::from(z > 25), salida);
    }

    fn v7(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        if b[0] == 0x48 && b[4] & 0x47 == 0x06 {
            if self.modelo.banderas & PALANCA == 0 {
                return;
            }
            let x = (b[2] & 0xbf) | (b[3] & 0x10) << 2;
            let y = (b[3] & 0x07) | (b[4] & 0xb8) | (b[3] & 0x20) << 1;
            self.botones.poner(aparato, 8, boton::IZQUIERDO, b[1] & 1 != 0, salida);
            self.botones.poner(aparato, 9, boton::DERECHO, b[1] & 2 != 0, salida);
            self.botones.poner(aparato, 10, boton::MEDIO, b[1] & 4 != 0, salida);
            self.movimiento(aparato, i32::from(x as i8), -i32::from(y as i8), salida);
            return;
        }
        // Clase del paquete: dos dedos, varios, dedo nuevo, reposo.
        let (dos, varios) = if b[4] & 0x40 != 0 {
            (true, false)
        } else if b[4] & 0x01 != 0 {
            (false, true)
        } else if b[1] == 0 && b[4] == 0 && b[0] & 0x10 == 0 {
            self.contar(aparato, &[], 0, salida);
            return;
        } else {
            return;
        };
        let u = |i: usize| i32::from(b[i]);
        let x0 = (u(2) & 0x80) << 4 | (u(2) & 0x3f) << 5 | (u(3) & 0x30) >> 1 | (u(3) & 0x07);
        let y0 = u(1) << 3 | (u(0) & 0x07);
        let mut x1 = (u(3) & 0x80) << 4 | (u(4) & 0x80) << 3 | (u(4) & 0x3f) << 4;
        let mut y1 = (u(5) & 0x80) << 3 | (u(5) & 0x3f) << 4;
        if dos {
            x1 &= !0x0f;
            y1 |= 0x0f;
            if y1 == 0x7ff && x1 == 0xff0 {
                x1 = 0;
            }
        } else if varios {
            x1 &= !0x3f;
            y1 &= !0x20;
            y1 |= (u(4) & 0x02) << 4;
            y1 |= 0x1f;
        }
        let mut puntos = [(x0, 0x7ff - y0), (x1, 0x7ff - y1)];
        let presentes = puntos.iter().filter(|p| **p != (0, 0)).count();
        let mut dedos = if dos { presentes } else { 3 + usize::from(b[5] & 0x03) };
        let izquierdo = b[0] & 0x80 != 0;
        if self.modelo.banderas & CLICKPAD != 0 {
            dedos += usize::from(b[0] & 0x20 != 0) + usize::from(b[0] & 0x10 != 0);
            self.botones.tres(aparato, izquierdo, false, false, salida);
        } else {
            self.botones.tres(aparato, izquierdo, b[0] & 0x20 != 0, b[0] & 0x10 != 0, salida);
        }
        if puntos[0] == (0, 0) {
            puntos.swap(0, 1);
        }
        let puntos = puntos.map(|(x, y)| Punto { x, y, presion: 0x8000, ..Punto::default() });
        let n = puntos.iter().filter(|p| (p.x, p.y) != (0, 0)).count();
        self.contar(aparato, &puntos[..n], dedos, salida);
    }

    /// V8: la posición `i` (0 o 1) de un paquete de dos o de varios.
    fn dedo_v8(&self, p: &[u8; 6], i: usize, con_bit_de_botones: bool) -> (i32, i32) {
        let b0 = i32::from(p[i * 3]);
        let b1 = i32::from(p[1 + i * 3]);
        let b2 = i32::from(p[2 + i * 3]);
        let mut x = if self.es_plus() {
            ((b0 << 4) & 0x70) | ((b1 << 4) & 0x0f80)
        } else {
            ((b0 << 5) & 0xe0) | ((b1 << 5) & 0x1f00)
        };
        let mut y = ((b1 << 3) & 0x10) | ((b2 << 5) & 0x01e0) | ((b2 << 4) & 0x0e00);
        if con_bit_de_botones {
            x |= if self.es_plus() { (b0 >> 4) & 0x08 } else { (b0 >> 3) & 0x10 };
            y |= (b0 >> 3) & 0x08;
        }
        (x, y)
    }

    fn v8(&mut self, aparato: u16, salida: &mut Salida) {
        let mut b = [0u8; 6];
        b.copy_from_slice(&self.paquete.b[..6]);
        let clase = b[3] & 0x30;
        let botones = (b[0] >> 5) & 0x07;
        if clase == 0x20 {
            self.guardado = None;
            if self.modelo.banderas & PALANCA == 0 {
                return;
            }
            let x = i32::from((((b[0] & 0x01) << 7) | (b[1] & 0x7f)) as i8);
            let y = i32::from((((b[3] & 0x01) << 7) | (b[2] & 0x7f)) as i8);
            self.botones.poner(aparato, 8, boton::IZQUIERDO, botones & 1 != 0, salida);
            self.botones.poner(aparato, 9, boton::DERECHO, botones & 2 != 0, salida);
            self.botones.poner(aparato, 10, boton::MEDIO, botones & 4 != 0, salida);
            // La palanca ya cuenta hacia arriba con el signo cambiado.
            self.movimiento(aparato, x, y, salida);
            return;
        }
        let clickpad = self.modelo.banderas & CLICKPAD != 0;
        // Con más de dos dedos llegan dos paquetes: los dos primeros y el resto.
        let mut extra: Option<usize> = None;
        if let Some(antes) = self.guardado.take()
            && clase == 0x30
        {
            let sin_x = match (self.es_plus(), clickpad) {
                (true, true) => 4088,
                (true, false) => 4080,
                (false, true) => 8176,
                (false, false) => 8160,
            };
            let sin_y = if clickpad { 4088 } else { 4080 };
            extra = Some(if b[2] & 0x10 != 0 {
                5
            } else if self.dedo_v8(&b, 1, clickpad) == (sin_x, sin_y) {
                3
            } else {
                4
            });
            b = antes;
        } else if clase == 0x30 {
            return;
        } else if clase == 0x10 && b[2] & 0x10 != 0 {
            self.guardado = Some(b);
            return;
        }
        let botones = (b[0] >> 5) & 0x07;
        if clickpad {
            self.botones.tres(aparato, botones & 1 != 0, false, false, salida);
        } else {
            self.botones.tres(aparato, botones & 1 != 0, botones & 2 != 0, botones & 4 != 0, salida);
        }
        let mut puntos = [Punto { presion: 0x8000, ..Punto::default() }; 2];
        let dedos = if b[3] & 0x30 == 0x10 {
            for (i, p) in puntos.iter_mut().enumerate() {
                (p.x, p.y) = self.dedo_v8(&b, i, clickpad);
            }
            extra.unwrap_or(2)
        } else {
            let reposo = b[0] == 0x18 && b[1] == 0x10 && b[2] == 0 && b[3] & 0x88 == 0x08 && b[4] == 0x10 && b[5] == 0;
            let u = |i: usize| i32::from(b[i]);
            puntos[0].x = (u(0) & 0x07) | ((u(1) << 3) & 0x78) | ((u(1) << 2) & 0x0380) | ((u(2) << 5) & 0x1c00);
            puntos[0].y = (u(2) & 0x0f) | ((u(3) >> 2) & 0x30) | ((u(4) << 6) & 0x03c0) | ((u(4) << 5) & 0x0c00);
            let z = ((u(5) & 0x0f) | ((u(5) >> 1) & 0x70) | (u(4) & 0x80)) * 2 & 0x7f;
            puntos[0].presion = (z as u16).saturating_mul(516);
            usize::from(!reposo && z > 0)
        };
        let conocidas = dedos.min(2);
        self.contar(aparato, &puntos[..conocidas], dedos, salida);
    }

    fn procesar(&mut self, aparato: u16, salida: &mut Salida) {
        match self.modelo.version {
            Version::V1 | Version::V2 => self.v1_v2(aparato, salida),
            Version::V3 | Version::V3R | Version::V5 => self.v3_v5(aparato, salida),
            Version::V4 => self.v4(aparato, salida),
            Version::V6 => self.v6(aparato, salida),
            Version::V7 => self.v7(aparato, salida),
            Version::V8 => self.v8(aparato, salida),
        }
    }

    /// Los tres bytes de un ratón (externo o palanca) dentro del flujo.
    fn suelto(&mut self, aparato: u16, paquete: [u8; 3], salida: &mut Salida) {
        panel::relativo(aparato, paquete, &mut self.botones, 8, salida);
    }
}

/// Los tres informes. `None` si no es ALPS.
fn identificar(p: &mut dyn Puerto) -> Result<Option<(Modelo, [u8; 3], [u8; 3])>, Fallo> {
    p.orden(orden::RESOLUCION, &[0], &mut [])?;
    let e6 = informe(p, ESCALA_1)?;
    if e6[0] & 0xf8 != 0 || e6[1] != 0 || !matches!(e6[2], 10 | 100) {
        return Ok(None);
    }
    p.orden(orden::RESOLUCION, &[0], &mut [])?;
    let e7 = informe(p, ESCALA_2)?;
    p.orden(orden::RESOLUCION, &[0], &mut [])?;
    let ec = informe(p, ORDENES)?;
    salir(p)?;
    let conocido = CONOCIDOS.iter().find(|c| c.0 == e7).map(|c| c.1);
    let m = if let Some(m) = conocido {
        m
    } else if e7 == [0x73, 0x02, 0x64] && ec[2] == 0x8a {
        modelo(Version::V4, 0x8f, 0x8f, 0)
    } else if e7 == [0x73, 0x03, 0x50] && ec[0] == 0x73 && matches!(ec[1], 0x01 | 0x02) {
        modelo(Version::V5, 0xc8, 0xd8, 0)
    } else if ec[0] == 0x88 && matches!(ec[1] & 0xf0, 0xb0 | 0xc0) {
        let clickpad = if ec[1] != 0xba { CLICKPAD } else { 0 };
        modelo(Version::V7, 0x48, 0x48, PALANCA | clickpad)
    } else if ec[0] == 0x88 && ec[1] == 0x08 {
        modelo(Version::V3R, 0x8f, 0x8f, PALANCA)
    } else if ec[0] == 0x88 && ec[1] == 0x07 && (0x90..=0x9d).contains(&ec[2]) {
        modelo(Version::V3, 0x8f, 0x8f, PALANCA)
    } else if e7[0] == 0x73 && e7[1] == 0x03 && matches!(e7[2], 0x14 | 0x28) {
        modelo(Version::V8, 0x18, 0x18, 0)
    } else if e7 == [0x73, 0x03, 0xc8] {
        return Err(Fallo::no_soportado(&format!("el panel ALPS v9 (E7 {:02x?}, EC {:02x?})", e7, ec)));
    } else {
        return Ok(None);
    };
    Ok(Some((m, e7, ec)))
}

/// Si en ese equipo los botones de la palanca llegan aparte de los del panel.
pub fn botones_aparte(equipo: &str) -> bool {
    ["Latitude D420", "Latitude D430", "Latitude D620", "Latitude D630"].contains(&equipo)
}

pub fn detectar(puerto: &mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo> {
    mandar(puerto, POR_DEFECTO)?;
    if identificar(puerto)?.is_none() {
        return Ok(None);
    }
    let mut a = Alps::default();
    a.botones_aparte = puerto.equipo().is_some_and(|e| botones_aparte(&e));
    a.reiniciar(puerto)?;
    Ok(Some(Box::new(a)))
}

impl Protocolo for Alps {
    fn aparato(&self) -> InfoAparato {
        let banderas = self.modelo.banderas;
        let clickpad = banderas & CLICKPAD != 0;
        let mut botones = Vec::from([boton::IZQUIERDO]);
        if !clickpad {
            botones.extend_from_slice(&[boton::DERECHO, boton::MEDIO]);
        }
        panel::aparato(&Ficha {
            nombre: match self.modelo.version {
                Version::V1 => "panel ALPS v1",
                Version::V2 => "panel ALPS v2",
                Version::V3 => "panel ALPS v3",
                Version::V3R => "panel ALPS v3 Rushmore",
                Version::V4 => "panel ALPS v4",
                Version::V5 => "panel ALPS v5",
                Version::V6 => "panel ALPS v6",
                Version::V7 => "panel ALPS v7",
                Version::V8 => "panel ALPS v8",
            },
            limites: self.limites,
            contactos: match self.modelo.version {
                Version::V1 | Version::V2 | Version::V6 => 1,
                _ => panel::DEDOS as u8,
            },
            clickpad,
            presion: true,
            tamano: false,
            con_puntero: banderas & (PALANCA | PASO) != 0,
            botones: &botones,
        })
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        let n = self.paquete.agregar(byte);
        if n == 0 {
            return;
        }
        let v = self.modelo.version;
        let primero = self.paquete.b[0];
        // Un ratón suelto de tres bytes (V8 no los intercala).
        if v != Version::V8 && primero & 0xc8 == 0x08 {
            if n == 3 {
                self.paquete.vaciar();
                let p = [primero, self.paquete.b[1], self.paquete.b[2]];
                self.suelto(aparato, p, salida);
            }
            return;
        }
        let valido_primero = |b: u8, m: &Modelo| b & m.mascara == m.primero;
        // Tres bytes de ratón metidos en medio de un paquete.
        if self.modelo.banderas & INTERCALADO != 0 && n >= 4 && self.paquete.b[3] & 0x0f == 0x0f {
            if n < 7 {
                return;
            }
            let b = self.paquete.b;
            if b[6] & 0x80 != 0 {
                if (b[3] | b[4] | b[5]) & 0x80 != 0 || !valido_primero(b[6], &self.modelo) {
                    self.paquete.vaciar();
                    return;
                }
                self.procesar(aparato, salida);
                self.paquete.vaciar();
                self.paquete.agregar(b[6]);
            } else {
                self.suelto(aparato, [b[3], b[4], b[5]], salida);
                self.paquete.b[3] = b[6] & 0xf7;
                self.paquete.n = 4;
            }
            return;
        }
        if !valido_primero(primero, &self.modelo) {
            self.paquete.vaciar();
            return;
        }
        let largo = if v == Version::V4 { 8 } else { 6 };
        let antiguo = matches!(v, Version::V1 | Version::V2 | Version::V3 | Version::V3R | Version::V4);
        if antiguo && n >= 2 && byte & 0x80 != 0 {
            self.paquete.vaciar();
            return;
        }
        let mal = match v {
            Version::V7 => (n == 3 && byte & 0x40 == 0) || (n == 4 && byte & 0x48 != 0x48) || (n == 6 && byte & 0x40 != 0),
            Version::V8 => (n == 4 && byte & 0x08 == 0) || (n == 6 && byte & 0x10 != 0),
            _ => false,
        };
        if mal {
            self.paquete.vaciar();
            return;
        }
        if n == largo {
            self.procesar(aparato, salida);
            self.paquete.vaciar();
        }
    }

    fn al_principio(&self) -> bool {
        self.paquete.n == 0
    }

    fn cortar(&mut self) {
        self.paquete.vaciar();
        self.guardado = None;
    }

    fn reiniciar(&mut self, puerto: &mut dyn Puerto) -> Result<(), Fallo> {
        let Some((m, e7, _)) = identificar(puerto)? else {
            return Err(Fallo::protocolo("el panel ya no se identifica como ALPS"));
        };
        *self = Alps { modelo: m, id: e7, ..Alps::default() };
        self.geometria(puerto)?;
        self.configurar(puerto)
    }
}
