//! Los paneles MIPI DSI. No tienen EDID ni se detectan: todo lo que se sabe
//! de ellos está en el VBT, el bloque 52 (cómo es el enlace y cuánto espera) y
//! el 53 (las órdenes que hay que darles para encenderlos y apagarlos).

use alloc::vec::Vec;

use controlador::fallo::Fallo;

use crate::vbt::Vbt;

/// Los puertos DSI en el campo `puerto_dvo` del VBT.
pub const PUERTO_DVO_A: u8 = 21;
pub const PUERTO_DVO_C: u8 = 23;

const BLOQUE_CONFIGURACION: u8 = 52;
const BLOQUE_SECUENCIAS: u8 = 53;
const BLOQUE_LUZ: u8 = 43;

/// Lo que mide cada configuración del bloque 52 y los retardos que las siguen.
const PANELES: usize = 6;
const LARGO_CONFIGURACION: usize = 122;
const LARGO_RETARDOS: usize = 10;

/// Las formas de mandar la imagen en modo de video.
pub mod video {
    pub const RAFAGA_NO_CON_PULSOS: u8 = 1;
    pub const RAFAGA_NO_CON_EVENTOS: u8 = 2;
    pub const RAFAGA: u8 = 3;
}

/// Los formatos de píxel, con los códigos del VBT (que son los del registro).
pub mod formato {
    pub const RGB565: u8 = 1;
    pub const RGB666_APRETADO: u8 = 2;
    pub const RGB666: u8 = 3;
    pub const RGB888: u8 = 4;
}

/// Los números de las secuencias del bloque 53.
pub mod secuencia {
    pub const QUITAR_REINICIO: usize = 1;
    pub const INICIAL: usize = 2;
    pub const MOSTRAR: usize = 3;
    pub const OCULTAR: usize = 4;
    pub const PONER_REINICIO: usize = 5;
    pub const LUZ_SI: usize = 6;
    pub const LUZ_NO: usize = 7;
    pub const ENCENDER: usize = 10;
    pub const APAGAR: usize = 11;
    pub const CUANTAS: usize = 12;
}

mod elemento {
    pub const FIN: u8 = 0;
    pub const PAQUETE: u8 = 1;
    pub const ESPERA: u8 = 2;
    pub const GPIO: u8 = 3;
    pub const I2C: u8 = 4;
}

#[derive(Clone, Copy, Debug)]
pub struct Configuracion {
    pub tramado: bool,
    /// El panel guarda la imagen y se le mandan órdenes, en vez de video.
    pub de_ordenes: bool,
    /// Ver `video`.
    pub modo_video: u8,
    /// Ver `formato`.
    pub formato: u8,
    pub bta: bool,
    /// La luz y la energía del panel van por pines del procesador; si no, por
    /// el chip de energía de la placa (PMIC).
    pub pines_del_procesador: bool,
    /// 0 un enlace; 1 dos, por mitades; 2 dos, por píxeles alternos.
    pub doble_enlace: u8,
    pub carriles: u8,
    /// Píxeles que se repiten en la costura de dos enlaces por mitades.
    pub solape: u8,
    pub bgr: bool,
    /// Por qué puertos se mandan las órdenes de luz y de ahorro (bit 0 = A, bit 2 = C).
    pub puertos_luz: u8,
    pub puertos_cabc: u8,
    pub rafaga_khz: u32,
    /// El divisor del reloj lento, como lo pide el registro (0 = 20 MHz).
    pub divisor_escape: u8,
    pub sin_eot: bool,
    pub parar_reloj: bool,
    pub tope_envio: u32,
    pub tope_recepcion: u32,
    pub tope_vuelta: u32,
    pub tiempo_reinicio: u32,
    pub cuenta_inicial: u32,
    pub ancho_dbi: u32,
    /// Tiempos del PHY, en nanosegundos.
    pub tclk_prepare: u8,
    pub tclk_prepare_clkzero: u16,
    pub tclk_trail: u8,
    pub ths_prepare: u8,
    pub ths_prepare_hszero: u16,
    pub ths_trail: u8,
}

/// Las esperas del panel, en milisegundos.
#[derive(Clone, Copy, Debug)]
pub struct Retardos {
    pub encendido: u32,
    pub luz_encender: u32,
    pub luz_apagar: u32,
    pub apagado: u32,
    pub ciclo: u32,
}

#[derive(Clone, Debug)]
pub enum Elemento {
    /// Un paquete DSI. `segundo_puerto` solo cuenta con dos enlaces.
    Paquete { segundo_puerto: bool, canal: u8, rapido: bool, tipo: u8, datos: Vec<u8> },
    /// En microsegundos.
    Espera(u32),
    Gpio { fuente: u8, numero: u8, alto: bool },
    /// I²C, SPI o PMIC: con su número de operación.
    Otro(u8),
}

pub struct Mipi {
    pub configuracion: Configuracion,
    pub retardos: Retardos,
    /// Versión del bloque de secuencias, o 0 si no hay.
    pub version: u8,
    /// La luz se gradúa con órdenes DCS al panel.
    pub luz_dcs: bool,
    secuencias: [Vec<Elemento>; secuencia::CUANTAS],
}

impl Mipi {
    pub fn pasos(&self, n: usize) -> &[Elemento] {
        self.secuencias.get(n).map_or(&[], Vec::as_slice)
    }
}

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(alloc::format!("VBT, panel DSI: {}", que))
}

fn u16en(b: &[u8], i: usize) -> u16 {
    b.get(i..i + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]))
}

fn u32en(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

fn configuracion(d: &[u8], version: u16, puerto_c: bool) -> Configuracion {
    let byte = |i: usize| d.get(i).copied().unwrap_or(0);
    let general = u32en(d, 2);
    let puertos = u16en(d, 6);
    let banderas = u16en(d, 24);
    let doble_enlace = (puertos & 3) as u8;
    let cabc = general & 1 << 8 != 0;
    let propio: u8 = if puerto_c { 1 << 2 } else { 1 };
    let elegidos = |codigo: u16| match codigo {
        0 => 1u8,
        1 => 1 << 2,
        _ => 1 | 1 << 2,
    };
    let (puertos_luz, puertos_cabc) = if doble_enlace == 0 || version < 197 {
        (propio, if cabc { propio } else { 0 })
    } else {
        (elegidos(puertos >> 10 & 3), if cabc { elegidos(puertos >> 8 & 3) } else { 0 })
    };
    Configuracion {
        tramado: general & 1 != 0,
        de_ordenes: general & 1 << 5 != 0,
        modo_video: (general >> 6 & 3) as u8,
        formato: (general >> 10 & 0xf) as u8,
        bta: general & 1 << 16 != 0,
        pines_del_procesador: general & 1 << 9 != 0,
        doble_enlace,
        carriles: (puertos >> 2 & 3) as u8 + 1,
        solape: (puertos >> 4 & 7) as u8,
        bgr: puertos & 1 << 7 != 0,
        puertos_luz,
        puertos_cabc,
        rafaga_khz: u32en(d, 11),
        divisor_escape: byte(23) & 3,
        sin_eot: banderas & 1 << 1 != 0,
        parar_reloj: banderas & 1 << 2 != 0,
        tope_envio: u32en(d, 26),
        tope_recepcion: u32en(d, 30),
        tope_vuelta: u32en(d, 34),
        tiempo_reinicio: u32en(d, 38),
        cuenta_inicial: u32en(d, 42),
        ancho_dbi: u32en(d, 46),
        tclk_prepare: byte(94),
        tclk_trail: byte(97),
        tclk_prepare_clkzero: u16en(d, 98),
        ths_prepare: byte(104),
        ths_prepare_hszero: u16en(d, 105),
        ths_trail: byte(110),
    }
}

/// Lee una secuencia que empieza en `datos[0]` (su número) y devuelve sus
/// pasos y lo que ocupa. `version` decide cómo vienen los largos.
fn leer_secuencia(datos: &[u8], version: u8) -> Result<(Vec<Elemento>, usize), Fallo> {
    let cortada = || mal("una secuencia cortada");
    let mut i = 1usize;
    // Desde la versión 3 cada secuencia y cada paso dicen cuánto miden.
    if version >= 3 {
        i += 4;
    }
    let mut pasos = Vec::new();
    loop {
        let operacion = *datos.get(i).ok_or_else(cortada)?;
        i += 1;
        if operacion == elemento::FIN {
            return Ok((pasos, i));
        }
        let declarado = if version >= 3 {
            let l = usize::from(*datos.get(i).ok_or_else(cortada)?);
            i += 1;
            Some(l)
        } else {
            None
        };
        let resto = datos.get(i..).ok_or_else(cortada)?;
        let byte = |n: usize| resto.get(n).copied().ok_or_else(cortada);
        let (paso, largo) = match operacion {
            elemento::PAQUETE => {
                let banderas = byte(0)?;
                let tipo = byte(1)?;
                let n = usize::from(u16::from_le_bytes([byte(2)?, byte(3)?]));
                let cuerpo = resto.get(4..4 + n).ok_or_else(cortada)?;
                let paso = Elemento::Paquete {
                    segundo_puerto: banderas >> 3 & 3 != 0,
                    canal: banderas >> 1 & 3,
                    rapido: banderas & 1 != 0,
                    tipo,
                    datos: cuerpo.to_vec(),
                };
                (paso, 4 + n)
            }
            elemento::ESPERA => (Elemento::Espera(u32::from_le_bytes([byte(0)?, byte(1)?, byte(2)?, byte(3)?])), 4),
            elemento::GPIO if version >= 3 => (Elemento::Gpio { fuente: 0, numero: byte(1)?, alto: byte(2)? & 1 != 0 }, 3),
            elemento::GPIO => {
                let valor = byte(1)?;
                let fuente = if version == 2 { valor >> 1 & 3 } else { 0 };
                (Elemento::Gpio { fuente, numero: byte(0)?, alto: valor & 1 != 0 }, 2)
            }
            elemento::I2C if declarado.is_none() => (Elemento::Otro(operacion), 7 + usize::from(byte(6)?)),
            otra => match declarado {
                Some(l) => (Elemento::Otro(otra), l),
                None => return Err(mal("un paso desconocido en una secuencia sin largos")),
            },
        };
        // Si el paso dice su largo, manda ese.
        i = i.checked_add(declarado.unwrap_or(largo)).ok_or_else(cortada)?;
        pasos.push(paso);
    }
}

/// Las secuencias del panel `panel` dentro del bloque 53 (que empieza en su
/// byte de versión).
fn secuencias(bloque: &[u8], panel: u8) -> Result<(u8, [Vec<Elemento>; secuencia::CUANTAS]), Fallo> {
    let version = *bloque.first().ok_or_else(|| mal("el bloque de secuencias está vacío"))?;
    if version >= 4 {
        return Err(mal(&alloc::format!("secuencias de versión {}, posterior a estos chips", version)));
    }
    // Desde la 3, delante de los paneles va el largo total.
    let mut i = if version >= 3 { 5usize } else { 1 };
    let cabecera = if version >= 3 { 5usize } else { 3 };
    let datos = loop {
        let Some(c) = bloque.get(i..i + cabecera) else { return Err(mal("no hay secuencias para este panel")) };
        let largo = if version >= 3 { u32en(c, 1) as usize } else { usize::from(u16en(c, 1)) };
        i += cabecera;
        let cuerpo = bloque.get(i..i.saturating_add(largo)).ok_or_else(|| mal("las secuencias de un panel se salen"))?;
        if c[0] == panel {
            break cuerpo;
        }
        i += largo;
    };
    let mut lista: [Vec<Elemento>; secuencia::CUANTAS] = Default::default();
    let mut i = 0usize;
    loop {
        let numero = usize::from(*datos.get(i).ok_or_else(|| mal("las secuencias no terminan"))?);
        if numero == 0 {
            return Ok((version, lista));
        }
        if numero >= secuencia::CUANTAS {
            return Err(mal(&alloc::format!("la secuencia desconocida {}", numero)));
        }
        let (pasos, largo) = leer_secuencia(&datos[i..], version)?;
        lista[numero] = pasos;
        i += largo;
    }
}

/// Algunos VBT de versión 1 para Valleyview no traen la secuencia que quita el
/// reinicio: es el principio de la inicial, hasta su primer paquete.
fn separar_reinicio(lista: &mut [Vec<Elemento>; secuencia::CUANTAS]) {
    if !lista[secuencia::QUITAR_REINICIO].is_empty() || lista[secuencia::PONER_REINICIO].is_empty() {
        return;
    }
    let inicial = &mut lista[secuencia::INICIAL];
    let Some(primero) = inicial.iter().position(|p| matches!(p, Elemento::Paquete { .. })) else { return };
    if primero == 0 || !inicial[..primero].iter().all(|p| matches!(p, Elemento::Espera(_) | Elemento::Gpio { .. })) {
        return;
    }
    let resto = inicial.split_off(primero);
    lista[secuencia::QUITAR_REINICIO] = core::mem::replace(inicial, resto);
}

/// Lee el panel `panel` (`Vbt::tipo_panel`) del puerto DSI `puerto_dvo`.
pub fn leer(vbt: &Vbt, panel: u8, puerto_dvo: u8, valleyview: bool) -> Result<Mipi, Fallo> {
    let bloque = vbt.bloque(BLOQUE_CONFIGURACION).ok_or_else(|| mal("no hay bloque de configuración (52)"))?;
    let n = usize::from(panel);
    if n >= PANELES {
        return Err(mal(&alloc::format!("el panel {} no tiene configuración (hay {})", n, PANELES)));
    }
    let d = bloque
        .get(n * LARGO_CONFIGURACION..(n + 1) * LARGO_CONFIGURACION)
        .ok_or_else(|| mal("la configuración queda fuera del bloque"))?;
    let base = PANELES * LARGO_CONFIGURACION + n * LARGO_RETARDOS;
    let r = bloque.get(base..base + LARGO_RETARDOS).ok_or_else(|| mal("los retardos quedan fuera del bloque"))?;
    // Vienen en unidades de 100 µs.
    let ms = |i: usize| u32::from(u16en(r, i)) / 10;
    let retardos =
        Retardos { encendido: ms(0), luz_encender: ms(2), luz_apagar: ms(4), apagado: ms(6), ciclo: ms(8) };
    let configuracion = configuracion(d, vbt.version, puerto_dvo == PUERTO_DVO_C);
    let (version, mut lista) = match vbt.bloque(BLOQUE_SECUENCIAS) {
        Some(b) => secuencias(b, panel)?,
        None => (0, Default::default()),
    };
    if valleyview && version == 1 && !configuracion.de_ordenes {
        separar_reinicio(&mut lista);
    }
    // El tipo de control de la luz de cada panel está en el bloque 43 desde
    // la versión 191; 3 es por órdenes DCS.
    let luz_dcs = vbt.version >= 191
        && vbt.bloque(BLOQUE_LUZ).and_then(|b| b.get(113 + n).copied()).is_some_and(|v| v & 0xf == 3);
    Ok(Mipi { configuracion, retardos, version, luz_dcs, secuencias: lista })
}
