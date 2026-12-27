//! El archivo de topología de ALSA (`.tplg`, versión 5) con los datos de SOF:
//! los componentes (*widgets*), sus conexiones, los PCM y la configuración de
//! los enlaces de fondo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::bytes::{Lector, u32_en};

const MAGIA: u32 = 0x4153_6f43;
const LARGO_CABECERA: usize = 36;
const NOMBRE: usize = 44;

const BLOQUE_GRAFO: u32 = 4;
const BLOQUE_WIDGET: u32 = 5;
const BLOQUE_DAI_ENLACE: u32 = 6;
const BLOQUE_PCM: u32 = 7;
const BLOQUE_MANIFIESTO: u32 = 8;
const BLOQUE_ENLACE_FONDO: u32 = 10;

const CONTROL_MEZCLADOR: u32 = 1;
const CONTROL_BYTES: u32 = 2;
const CONTROL_ENUM: u32 = 3;

/// Clase de componente (`SND_SOC_TPLG_DAPM_*`).
pub mod clase {
    pub const ENTRADA: u32 = 0;
    pub const SALIDA: u32 = 1;
    pub const MUX: u32 = 2;
    pub const MEZCLADOR: u32 = 3;
    pub const PGA: u32 = 4;
    pub const ADC: u32 = 6;
    pub const DAC: u32 = 7;
    pub const AIF_ENTRADA: u32 = 11;
    pub const AIF_SALIDA: u32 = 12;
    pub const DAI_ENTRADA: u32 = 13;
    pub const DAI_SALIDA: u32 = 14;
    pub const BUFER: u32 = 16;
    pub const PLANIFICADOR: u32 = 17;
    pub const EFECTO: u32 = 18;
    pub const SIGGEN: u32 = 19;
    pub const SRC: u32 = 20;
    pub const ASRC: u32 = 21;
}

#[derive(Clone, Debug)]
pub enum Valor {
    Numero(u32),
    Texto(String),
    Uuid([u8; 16]),
}

/// Los pares de datos propios, en el orden del archivo (los formatos se repiten).
#[derive(Clone, Debug, Default)]
pub struct Datos(pub Vec<(u32, Valor)>);

impl Datos {
    pub fn numero(&self, token: u32) -> Option<u32> {
        self.0.iter().find_map(|(t, v)| match v {
            Valor::Numero(n) if *t == token => Some(*n),
            _ => None,
        })
    }

    pub fn numero_o(&self, token: u32, si_no: u32) -> u32 {
        self.numero(token).unwrap_or(si_no)
    }

    /// Todas las apariciones, en orden.
    pub fn numeros(&self, token: u32) -> Vec<u32> {
        self.0
            .iter()
            .filter_map(|(t, v)| match v {
                Valor::Numero(n) if *t == token => Some(*n),
                _ => None,
            })
            .collect()
    }

    pub fn texto(&self, token: u32) -> Option<&str> {
        self.0.iter().find_map(|(t, v)| match v {
            Valor::Texto(s) if *t == token => Some(s.as_str()),
            _ => None,
        })
    }

    pub fn uuid(&self, token: u32) -> Option<[u8; 16]> {
        self.0.iter().find_map(|(t, v)| match v {
            Valor::Uuid(u) if *t == token => Some(*u),
            _ => None,
        })
    }

    /// Los arreglos de `snd_soc_tplg_private`. Si no son arreglos (datos crudos),
    /// no se toman.
    fn leer(datos: &[u8]) -> Datos {
        let mut d = Datos::default();
        let mut l = Lector(datos);
        while l.largo() >= 12 {
            let largo = u32_en(l.0, 0) as usize;
            if largo < 12 || largo > l.largo() {
                break;
            }
            let Ok(arreglo) = l.tomar(largo) else { break };
            let tipo = u32_en(arreglo, 4);
            let cuantos = u32_en(arreglo, 8) as usize;
            let elementos = arreglo.get(12..).unwrap_or(&[]);
            let paso = match tipo {
                0 => 20,
                1 => 4 + NOMBRE,
                2..=5 => 8,
                _ => break,
            };
            for e in elementos.chunks_exact(paso).take(cuantos) {
                let token = u32_en(e, 0);
                let v = match tipo {
                    0 => {
                        let mut u = [0u8; 16];
                        u.copy_from_slice(&e[4..20]);
                        Valor::Uuid(u)
                    }
                    1 => Valor::Texto(nombre(&e[4..])),
                    _ => Valor::Numero(u32_en(e, 4)),
                };
                d.0.push((token, v));
            }
        }
        d
    }
}

fn nombre(b: &[u8]) -> String {
    let fin = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..fin]).into_owned()
}

fn leer_nombre(l: &mut Lector<'_>) -> Result<String, Fallo> {
    Ok(nombre(l.tomar(NOMBRE)?))
}

/// Un control de volumen o interruptor de un componente.
#[derive(Clone, Debug)]
pub struct Control {
    pub nombre: String,
    /// Valor máximo del control.
    pub maximo: u32,
    pub canales: u32,
    /// Escala en centésimas de dB: mínimo y paso.
    pub minimo_cdb: i32,
    pub paso_cdb: i32,
}

#[derive(Clone, Debug)]
pub struct Widget {
    /// La tubería a la que pertenece.
    pub tuberia: u32,
    pub clase: u32,
    pub nombre: String,
    /// El nombre de su flujo (AIF, DAI) o del que la planifica.
    pub flujo: String,
    pub datos: Datos,
    pub controles: Vec<Control>,
}

#[derive(Clone, Debug)]
pub struct Ruta {
    pub origen: String,
    pub control: String,
    pub destino: String,
}

/// Lo que un PCM admite en un sentido.
#[derive(Clone, Debug, Default)]
pub struct Capacidades {
    pub flujo: String,
    pub formatos: u64,
    pub frecuencias: u32,
    pub canales_min: u32,
    pub canales_max: u32,
}

#[derive(Clone, Debug)]
pub struct Pcm {
    pub nombre: String,
    pub id: u32,
    pub reproduccion: Option<Capacidades>,
    pub captura: Option<Capacidades>,
    pub datos: Datos,
}

/// Una configuración de hardware de un enlace.
#[derive(Clone, Copy, Debug, Default)]
pub struct ConfigHw {
    pub id: u32,
    /// `SND_SOC_DAI_FORMAT_*`.
    pub formato: u32,
    pub bclk_invertido: bool,
    pub fsync_invertido: bool,
    /// `true` si el códec consume el reloj de bit.
    pub codec_consume_bclk: bool,
    pub codec_consume_fsync: bool,
    pub mclk_entrada_del_codec: bool,
    pub mclk_hz: u32,
    pub bclk_hz: u32,
    pub fsync_hz: u32,
    pub ranuras: u32,
    pub bits_ranura: u32,
    pub tx: u32,
    pub rx: u32,
}

/// Un enlace de fondo (el lado del códec).
#[derive(Clone, Debug)]
pub struct Enlace {
    pub id: u32,
    pub nombre: String,
    pub flujo: String,
    pub configs: Vec<ConfigHw>,
    pub por_defecto: u32,
    pub datos: Datos,
}

impl Enlace {
    pub fn config(&self) -> Option<&ConfigHw> {
        self.configs.iter().find(|c| c.id == self.por_defecto).or_else(|| self.configs.first())
    }
}

#[derive(Default)]
pub struct Topologia {
    pub widgets: Vec<Widget>,
    pub rutas: Vec<Ruta>,
    pub pcms: Vec<Pcm>,
    pub enlaces: Vec<Enlace>,
    /// Los datos privados del manifiesto, sin interpretar.
    pub manifiesto: Vec<u8>,
    pub version_abi: u32,
}

/// El bloque `priv` (largo y datos) que cierra casi todas las estructuras.
fn leer_privado<'a>(l: &mut Lector<'a>) -> Result<&'a [u8], Fallo> {
    let n = l.u32()? as usize;
    l.tomar(n)
}

/// Un control de un componente: se lee entero aunque solo se use el mezclador.
fn leer_control(l: &mut Lector<'_>) -> Result<Option<Control>, Fallo> {
    let _largo_cab = l.u32()?;
    let tipo = l.u32()?;
    let nom = leer_nombre(l)?;
    let _acceso = l.u32()?;
    l.saltar(12)?;
    // TLV: largo, tipo y la escala de dB (mínimo, paso, mudo) al principio.
    let tlv = l.tomar(136)?;
    let minimo_cdb = u32_en(tlv, 8) as i32;
    let paso_cdb = (u32_en(tlv, 12) & 0xffff) as i32;
    let _largo = l.u32()?;
    match tipo {
        CONTROL_MEZCLADOR => {
            let _minimo = l.u32()?;
            let maximo = l.u32()?;
            let _tope = l.u32()?;
            let _invertido = l.u32()?;
            let canales = l.u32()?;
            l.saltar(8 * 16)?;
            leer_privado(l)?;
            Ok(Some(Control { nombre: nom, maximo, canales, minimo_cdb, paso_cdb }))
        }
        CONTROL_ENUM => {
            // Canales, elementos, máscara, cuántos, textos y valores.
            l.saltar(4 + 8 * 16 + 12 + 16 * NOMBRE + 4 * (16 * NOMBRE / 4))?;
            leer_privado(l)?;
            Ok(None)
        }
        CONTROL_BYTES => {
            // Máximo, máscara, base, registros y operaciones externas.
            l.saltar(16 + 12)?;
            leer_privado(l)?;
            Ok(None)
        }
        otro => Err(Fallo::protocolo(format!("control de topología de tipo {}", otro))),
    }
}

fn leer_widget(l: &mut Lector<'_>, tuberia: u32) -> Result<Widget, Fallo> {
    let _largo = l.u32()?;
    let clase = l.u32()?;
    let nom = leer_nombre(l)?;
    let flujo = leer_nombre(l)?;
    // reg, shift, mask, subseq, invert, ignore_suspend y los eventos.
    l.saltar(6 * 4 + 4)?;
    let cuantos = l.u32()?;
    let datos = Datos::leer(leer_privado(l)?);
    let mut controles = Vec::new();
    for _ in 0..cuantos.min(64) {
        if let Some(c) = leer_control(l)? {
            controles.push(c);
        }
    }
    Ok(Widget { tuberia, clase, nombre: nom, flujo, datos, controles })
}

fn leer_capacidades(b: &[u8]) -> Capacidades {
    // largo, nombre, formatos (64), frecuencias, mínimo, máximo, canales…
    let u64_en = |en| u64::from(u32_en(b, en)) | (u64::from(u32_en(b, en + 4)) << 32);
    Capacidades {
        flujo: nombre(b.get(4..4 + NOMBRE).unwrap_or(&[])),
        formatos: u64_en(48),
        frecuencias: u32_en(b, 56),
        canales_min: u32_en(b, 68),
        canales_max: u32_en(b, 72),
    }
}

fn leer_pcm(l: &mut Lector<'_>) -> Result<Pcm, Fallo> {
    let _largo = l.u32()?;
    let nom = leer_nombre(l)?;
    let _dai = leer_nombre(l)?;
    let id = l.u32()?;
    let _dai_id = l.u32()?;
    let reproduccion = l.u32()? != 0;
    let captura = l.u32()? != 0;
    let _comprimido = l.u32()?;
    // Ocho configuraciones de flujo de 72 bytes y cuántas son.
    l.saltar(8 * 72 + 4)?;
    let cap_r = leer_capacidades(l.tomar(104)?);
    let cap_c = leer_capacidades(l.tomar(104)?);
    l.saltar(8)?;
    let datos = Datos::leer(leer_privado(l)?);
    Ok(Pcm {
        nombre: nom,
        id,
        reproduccion: reproduccion.then_some(cap_r),
        captura: captura.then_some(cap_c),
        datos,
    })
}

fn leer_config_hw(b: &[u8]) -> ConfigHw {
    let byte = |en: usize| b.get(en).copied().unwrap_or(0);
    ConfigHw {
        id: u32_en(b, 4),
        formato: u32_en(b, 8),
        bclk_invertido: byte(13) != 0,
        fsync_invertido: byte(14) != 0,
        codec_consume_bclk: byte(15) != 0,
        codec_consume_fsync: byte(16) != 0,
        mclk_entrada_del_codec: byte(17) != 0,
        mclk_hz: u32_en(b, 20),
        bclk_hz: u32_en(b, 24),
        fsync_hz: u32_en(b, 28),
        ranuras: u32_en(b, 32),
        bits_ranura: u32_en(b, 36),
        tx: u32_en(b, 40),
        rx: u32_en(b, 44),
    }
}

fn leer_enlace(l: &mut Lector<'_>) -> Result<Enlace, Fallo> {
    let _largo = l.u32()?;
    let id = l.u32()?;
    let nom = leer_nombre(l)?;
    let flujo = leer_nombre(l)?;
    l.saltar(8 * 72 + 4)?;
    let bloques = l.tomar(8 * 120)?;
    let cuantas = l.u32()? as usize;
    let por_defecto = l.u32()?;
    l.saltar(8)?;
    let datos = Datos::leer(leer_privado(l)?);
    let configs = bloques.chunks_exact(120).take(cuantas).map(leer_config_hw).collect();
    Ok(Enlace { id, nombre: nom, flujo, configs, por_defecto, datos })
}

    /// La tabla NHLT que trae la topología del IPC 4 en su manifiesto
    /// (`sof_manifest`: tres versiones y la cuenta, y entradas tipo, largo,
    /// datos; el tipo 1 es la NHLT).
    pub fn nhlt(&self) -> Option<&[u8]> {
        let mut l = Lector(&self.manifiesto);
        l.saltar(6).ok()?;
        let cuantos = l.u16().ok()?;
        for _ in 0..cuantos {
            let tipo = l.u32().ok()?;
            let largo = l.u32().ok()? as usize;
            let datos = l.tomar(largo).ok()?;
            if tipo == 1 {
                return Some(datos);
            }
        }
        None
    }

impl Topologia {
    pub fn leer(archivo: &[u8]) -> Result<Topologia, Fallo> {
        let mut t = Topologia::default();
        let mut l = Lector(archivo);
        while l.largo() >= LARGO_CABECERA {
            let en = archivo.len() - l.largo();
            let magia = l.u32()?;
            let abi = l.u32()?;
            let _version = l.u32()?;
            let tipo = l.u32()?;
            let largo_cab = l.u32()? as usize;
            let _tipo_vendedor = l.u32()?;
            let carga = l.u32()? as usize;
            let indice = l.u32()?;
            let cuantos = l.u32()?;
            if magia != MAGIA || largo_cab != LARGO_CABECERA || !(4..=5).contains(&abi) {
                return Err(Fallo::protocolo(format!(
                    "cabecera de topología inválida en {:#x}: magia {:#010x}, ABI {}, largo {}",
                    en, magia, abi, largo_cab
                )));
            }
            t.version_abi = abi;
            let mut b = Lector(l.tomar(carga)?);
            match tipo {
                BLOQUE_WIDGET => {
                    for _ in 0..cuantos {
                        t.widgets.push(leer_widget(&mut b, indice)?);
                    }
                }
                BLOQUE_GRAFO => {
                    for _ in 0..cuantos {
                        let destino = leer_nombre(&mut b)?;
                        let control = leer_nombre(&mut b)?;
                        let origen = leer_nombre(&mut b)?;
                        t.rutas.push(Ruta { origen, control, destino });
                    }
                }
                BLOQUE_PCM => {
                    for _ in 0..cuantos {
                        t.pcms.push(leer_pcm(&mut b)?);
                    }
                }
                BLOQUE_ENLACE_FONDO | BLOQUE_DAI_ENLACE => {
                    for _ in 0..cuantos {
                        t.enlaces.push(leer_enlace(&mut b)?);
                    }
                }
                BLOQUE_MANIFIESTO => {
                    // largo, seis cuentas y veinte reservados.
                    b.saltar(4 + 6 * 4 + 20 * 4)?;
                    t.manifiesto = leer_privado(&mut b)?.to_vec();
                }
                _ => {}
            }
        }
        if t.widgets.is_empty() {
            return Err(Fallo::protocolo("la topología no trae componentes"));
        }
        Ok(t)
    }

    pub fn widget(&self, nombre: &str) -> Option<usize> {
        self.widgets.iter().position(|w| w.nombre == nombre)
    }

    /// Los componentes a los que va la salida de uno.
    pub fn siguientes(&self, i: usize) -> Vec<usize> {
        let Some(w) = self.widgets.get(i) else { return Vec::new() };
        self.rutas.iter().filter(|r| r.origen == w.nombre).filter_map(|r| self.widget(&r.destino)).collect()
    }

    /// Los que alimentan su entrada.
    pub fn anteriores(&self, i: usize) -> Vec<usize> {
        let Some(w) = self.widgets.get(i) else { return Vec::new() };
        self.rutas.iter().filter(|r| r.destino == w.nombre).filter_map(|r| self.widget(&r.origen)).collect()
    }

    /// El camino de un PCM en un sentido: desde su extremo de anfitrión hasta el
    /// primer DAI, en el sentido en que corre el audio.
    pub fn camino(&self, pcm: &Pcm, captura: bool) -> Option<Vec<usize>> {
        let caps = if captura { pcm.captura.as_ref()? } else { pcm.reproduccion.as_ref()? };
        let (aif, dai) = if captura {
            (clase::AIF_SALIDA, clase::DAI_SALIDA)
        } else {
            (clase::AIF_ENTRADA, clase::DAI_ENTRADA)
        };
        let inicio = self.widgets.iter().position(|w| w.clase == aif && w.flujo == caps.flujo)?;
        // Búsqueda en anchura hasta un DAI.
        let mut vistos = alloc::vec![usize::MAX; self.widgets.len()];
        let mut cola = alloc::vec![inicio];
        let mut visto = 0;
        while visto < cola.len() {
            let i = cola[visto];
            visto += 1;
            if self.widgets.get(i).is_some_and(|w| w.clase == dai) {
                let mut camino = alloc::vec![i];
                let mut x = i;
                while x != inicio {
                    x = vistos[x];
                    camino.push(x);
                }
                // De anfitrión a DAI al reproducir; al capturar, de DAI a anfitrión.
                if !captura {
                    camino.reverse();
                }
                return Some(camino);
            }
            let vecinos = if captura { self.anteriores(i) } else { self.siguientes(i) };
            for v in vecinos {
                if v != inicio && vistos[v] == usize::MAX {
                    vistos[v] = i;
                    cola.push(v);
                }
            }
        }
        None
    }

    /// El enlace de fondo de un componente DAI.
    pub fn enlace_de(&self, i: usize) -> Option<&Enlace> {
        let w = self.widgets.get(i)?;
        self.enlaces
            .iter()
            .find(|e| e.nombre == w.flujo || e.flujo == w.flujo)
            .or_else(|| self.enlaces.iter().find(|e| !w.flujo.is_empty() && e.nombre.contains(w.flujo.as_str())))
    }

    /// El planificador de una tubería.
    pub fn planificador(&self, tuberia: u32) -> Option<usize> {
        self.widgets.iter().position(|w| w.clase == clase::PLANIFICADOR && w.tuberia == tuberia)
    }
}
