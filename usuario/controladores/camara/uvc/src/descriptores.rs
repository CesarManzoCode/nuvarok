//! Los descriptores de la clase de video (UVC 1.5, capítulo 3): las unidades y
//! terminales del control y los formatos y cuadros de cada flujo. Todo viene del
//! aparato: cada campo se lee con su largo comprobado.

use alloc::vec::Vec;

use controlador::familias::camara::{Empaquetado, Formato, Intervalos, OrdenBayer};

use crate::rarezas;

const CS_INTERFACE: u8 = 0x24;

// Subtipos del control (3.7.2).
const VC_HEADER: u8 = 0x01;
const VC_INPUT_TERMINAL: u8 = 0x02;
const VC_OUTPUT_TERMINAL: u8 = 0x03;
const VC_SELECTOR_UNIT: u8 = 0x04;
const VC_PROCESSING_UNIT: u8 = 0x05;
const VC_EXTENSION_UNIT: u8 = 0x06;
// Subtipos del flujo (3.9.2).
const VS_INPUT_HEADER: u8 = 0x01;
const VS_STILL_IMAGE_FRAME: u8 = 0x03;
const VS_FORMAT_UNCOMPRESSED: u8 = 0x04;
const VS_FRAME_UNCOMPRESSED: u8 = 0x05;
const VS_FORMAT_MJPEG: u8 = 0x06;
const VS_FRAME_MJPEG: u8 = 0x07;
const VS_FORMAT_MPEG2TS: u8 = 0x0a;
const VS_FORMAT_DV: u8 = 0x0c;
const VS_FORMAT_FRAME_BASED: u8 = 0x10;
const VS_FRAME_FRAME_BASED: u8 = 0x11;
const VS_FORMAT_STREAM_BASED: u8 = 0x12;
const VS_FORMAT_H264: u8 = 0x13;
const VS_FRAME_H264: u8 = 0x14;
const VS_FORMAT_H264_SIMULCAST: u8 = 0x15;

/// Terminal de entrada que es la cámara.
pub const ITT_CAMERA: u16 = 0x0201;

/// Formatos y cuadros que se guardan como mucho.
const MAX_FORMATOS: usize = 32;
const MAX_CUADROS: usize = 64;
const MAX_ENTIDADES: usize = 64;

fn u16_en(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(i..i + 2)?.try_into().ok()?))
}

fn u32_en(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?))
}

#[derive(Clone, Debug)]
pub enum Clase {
    /// Terminal de entrada; si es la cámara, sus controles.
    Entrada { tipo: u16, controles: u32 },
    Salida,
    Selector,
    Proceso { controles: u32 },
    Extension { guid: [u8; 16], controles: u32 },
}

#[derive(Clone, Debug)]
pub struct Entidad {
    pub id: u8,
    pub clase: Clase,
    /// De qué entidades recibe.
    pub fuentes: Vec<u8>,
}

/// La interfaz de control.
#[derive(Default, Debug)]
pub struct Control {
    /// `bcdUVC`.
    pub version: u16,
    pub reloj: u32,
    /// Las interfaces de flujo que van con ella.
    pub flujos: Vec<u8>,
    pub entidades: Vec<Entidad>,
}

/// Un mapa de bits de controles como número: los que pasan de 32 se ignoran.
fn mapa(b: &[u8]) -> u32 {
    b.iter().take(4).rev().fold(0, |m, &x| m << 8 | u32::from(x))
}

impl Control {
    pub fn leer<'a>(descriptores: impl Iterator<Item = &'a [u8]>) -> Control {
        let mut c = Control::default();
        for d in descriptores {
            if d.get(1) != Some(&CS_INTERFACE) || c.entidades.len() >= MAX_ENTIDADES {
                continue;
            }
            c.agregar(d);
        }
        c
    }

    fn agregar(&mut self, d: &[u8]) -> Option<()> {
        match *d.get(2)? {
            VC_HEADER => {
                self.version = u16_en(d, 3)?;
                self.reloj = u32_en(d, 7)?;
                let n = usize::from(*d.get(11)?);
                self.flujos = d.get(12..12 + n)?.to_vec();
            }
            VC_INPUT_TERMINAL => {
                let id = *d.get(3)?;
                let tipo = u16_en(d, 4)?;
                let controles = if tipo == ITT_CAMERA {
                    let n = usize::from(*d.get(14)?);
                    mapa(d.get(15..15 + n)?)
                } else {
                    0
                };
                self.entidades.push(Entidad { id, clase: Clase::Entrada { tipo, controles }, fuentes: Vec::new() });
            }
            VC_OUTPUT_TERMINAL => {
                let id = *d.get(3)?;
                let fuente = *d.get(7)?;
                self.entidades.push(Entidad { id, clase: Clase::Salida, fuentes: alloc::vec![fuente] });
            }
            VC_SELECTOR_UNIT => {
                let id = *d.get(3)?;
                let n = usize::from(*d.get(4)?);
                let fuentes = d.get(5..5 + n)?.to_vec();
                self.entidades.push(Entidad { id, clase: Clase::Selector, fuentes });
            }
            VC_PROCESSING_UNIT => {
                let id = *d.get(3)?;
                let fuente = *d.get(4)?;
                let n = usize::from(*d.get(7)?);
                let controles = mapa(d.get(8..8 + n)?);
                self.entidades.push(Entidad { id, clase: Clase::Proceso { controles }, fuentes: alloc::vec![fuente] });
            }
            VC_EXTENSION_UNIT => {
                let id = *d.get(3)?;
                let mut guid = [0u8; 16];
                guid.copy_from_slice(d.get(4..20)?);
                let p = usize::from(*d.get(21)?);
                let fuentes = d.get(22..22 + p)?.to_vec();
                let n = usize::from(*d.get(22 + p)?);
                let controles = mapa(d.get(23 + p..23 + p + n)?);
                self.entidades.push(Entidad { id, clase: Clase::Extension { guid, controles }, fuentes });
            }
            _ => {}
        }
        Some(())
    }

    pub fn entidad(&self, id: u8) -> Option<&Entidad> {
        self.entidades.iter().find(|e| e.id == id && !matches!(e.clase, Clase::Salida))
    }

    /// Las unidades de la cadena que termina en la salida `terminal`, con las de
    /// extensión que cuelgan de ella.
    pub fn cadena(&self, terminal: u8) -> Vec<u8> {
        let mut cadena: Vec<u8> = Vec::new();
        let salida = self.entidades.iter().find(|e| e.id == terminal && matches!(e.clase, Clase::Salida));
        let mut pendientes: Vec<u8> = salida.map(|s| s.fuentes.clone()).unwrap_or_default();
        while let Some(id) = pendientes.pop() {
            if cadena.contains(&id) || cadena.len() >= MAX_ENTIDADES {
                continue;
            }
            if let Some(e) = self.entidad(id) {
                cadena.push(id);
                pendientes.extend_from_slice(&e.fuentes);
            }
        }
        // Una extensión puede colgar de un lado de la cadena sin estar en ella.
        for e in &self.entidades {
            if matches!(e.clase, Clase::Extension { .. }) && !cadena.contains(&e.id) && e.fuentes.iter().any(|f| cadena.contains(f)) {
                cadena.push(e.id);
            }
        }
        cadena
    }
}

/// GUID que empieza con las cuatro letras del formato (`{XXXX}-0000-0010-8000-00AA00389B71`).
const COLA: [u8; 12] = [0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71];
/// La de las variantes de la iSight.
const COLA_ISIGHT: [u8; 12] = [0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x38, 0x9b, 0x71];
/// Los de DirectShow (RGB).
const COLA_RGB: [u8; 12] = [0x4f, 0x52, 0xce, 0x11, 0x9f, 0x53, 0x00, 0x20, 0xaf, 0x0b, 0xa7, 0x70];

fn formato_de(guid: &[u8; 16]) -> Formato {
    let [a, b, c, d] = [guid[0], guid[1], guid[2], guid[3]];
    let cola = &guid[4..];
    let codigo = u32::from_le_bytes([a, b, c, d]);
    if cola == COLA_RGB {
        return match codigo {
            0xe436_eb7d => Formato::Bgr24,
            0xe436_eb7e => Formato::Bgrx32,
            _ => Formato::Otro(codigo),
        };
    }
    // D3DFMT_L8 y la imagen infrarroja de Windows.
    if codigo == 0x32 && guid[6..] == COLA[2..] {
        return Formato::Gris8;
    }
    if cola != COLA && cola != COLA_ISIGHT {
        return match &[a, b, c, d] {
            b"INVZ" => Formato::Profundidad16,
            b"INVI" => Formato::Gris16 { bits: 10 },
            _ => Formato::Otro(codigo),
        };
    }
    let bayer = |orden, bits| Formato::Bayer { orden, bits, empaquetado: Empaquetado::Suelto };
    match &[a, b, c, d] {
        b"YUY2" => Formato::Yuy2,
        b"UYVY" => Formato::Uyvy,
        b"NV12" => Formato::Nv12,
        b"NV21" => Formato::Nv21,
        b"YV12" => Formato::Yv12,
        b"I420" => Formato::I420,
        b"Y800" | b"Y8  " => Formato::Gris8,
        b"Y10 " => Formato::Gris16 { bits: 10 },
        b"Y12 " => Formato::Gris16 { bits: 12 },
        b"Y16 " => Formato::Gris16 { bits: 16 },
        b"Z16 " => Formato::Profundidad16,
        b"BY8 " | b"BA81" => bayer(OrdenBayer::Bggr, 8),
        b"GBRG" => bayer(OrdenBayer::Gbrg, 8),
        b"GRBG" => bayer(OrdenBayer::Grbg, 8),
        b"RGGB" => bayer(OrdenBayer::Rggb, 8),
        b"BG16" => bayer(OrdenBayer::Bggr, 16),
        b"GB16" => bayer(OrdenBayer::Gbrg, 16),
        b"RG16" => bayer(OrdenBayer::Rggb, 16),
        b"GR16" => bayer(OrdenBayer::Grbg, 16),
        b"RW10" => Formato::Bayer { orden: OrdenBayer::Rggb, bits: 10, empaquetado: Empaquetado::Mipi },
        b"H264" => Formato::H264,
        b"H265" | b"HEVC" => Formato::H265,
        b"MJPG" => Formato::Mjpeg,
        _ => Formato::Otro(codigo),
    }
}

#[derive(Clone, Debug)]
pub struct Cuadro {
    pub indice: u8,
    pub ancho: u32,
    pub alto: u32,
    /// Bytes de un cuadro como mucho.
    pub maximo: u32,
    pub defecto: u32,
    pub intervalos: Intervalos,
}

#[derive(Clone, Debug)]
pub struct FormatoUvc {
    pub indice: u8,
    pub formato: Formato,
    pub bpp: u8,
    pub comprimido: bool,
    pub cuadros: Vec<Cuadro>,
    /// Tamaños de foto fija; el índice del aparato es la posición + 1.
    pub fotos: Vec<(u32, u32)>,
    /// Un descriptor H.264 de la clase (0x13): su negociación dice para qué es.
    pub h264: bool,
    /// Un chorro de bytes sin cuadros: cada búfer sale al llenarse.
    pub continuo: bool,
    /// En MPEG-2 TS con relleno: dónde empieza el paquete, cuánto mide y cada
    /// cuánto se repite.
    pub relleno: Option<(u8, u8, u8)>,
}

impl FormatoUvc {
    fn nuevo(indice: u8, formato: Formato) -> FormatoUvc {
        FormatoUvc {
            indice,
            formato,
            bpp: 0,
            comprimido: true,
            cuadros: Vec::new(),
            fotos: Vec::new(),
            h264: false,
            continuo: false,
            relleno: None,
        }
    }

    /// Un formato sin descriptores de cuadro: se le pone uno sin medidas, que
    /// se negocia con el índice 0 y sin intervalo.
    fn sin_cuadros(mut self) -> FormatoUvc {
        let intervalos = Intervalos::Lista(Vec::new());
        self.cuadros.push(Cuadro { indice: 0, ancho: 0, alto: 0, maximo: 0, defecto: 0, intervalos });
        self
    }
}

/// Una interfaz de flujo.
#[derive(Default, Debug)]
pub struct Flujo {
    pub punto: u8,
    /// La terminal de salida a la que va.
    pub terminal: u8,
    pub metodo_foto: u8,
    /// El punto bulk por el que salen las fotos (método 3).
    pub punto_foto: u8,
    pub disparador: bool,
    pub formatos: Vec<FormatoUvc>,
}

impl Flujo {
    pub fn leer<'a>(descriptores: impl Iterator<Item = &'a [u8]>, rarezas: u32) -> Flujo {
        let mut f = Flujo::default();
        for d in descriptores {
            if d.get(1) != Some(&CS_INTERFACE) {
                continue;
            }
            f.agregar(d, rarezas);
        }
        f.formatos.retain(|x| !x.cuadros.is_empty());
        f
    }

    fn agregar(&mut self, d: &[u8], rarezas: u32) -> Option<()> {
        match *d.get(2)? {
            VS_INPUT_HEADER => {
                self.punto = *d.get(6)?;
                self.terminal = *d.get(8)?;
                self.metodo_foto = *d.get(9)?;
                self.disparador = *d.get(10)? == 1;
            }
            tipo @ (VS_FORMAT_UNCOMPRESSED | VS_FORMAT_FRAME_BASED) if self.formatos.len() < MAX_FORMATOS => {
                let indice = *d.get(3)?;
                let mut guid = [0u8; 16];
                guid.copy_from_slice(d.get(5..21)?);
                let mut formato = formato_de(&guid);
                let mut bpp = *d.get(21)?;
                if rarezas & rarezas::ES_GRIS != 0 && formato == Formato::Yuy2 {
                    formato = Formato::Gris8;
                    bpp = 8;
                }
                if rarezas & rarezas::BPP_DEL_FORMATO != 0 {
                    bpp = match formato {
                        Formato::Gris8 => 8,
                        Formato::Yuy2 | Formato::Uyvy => 16,
                        Formato::Nv12 | Formato::I420 | Formato::Yv12 => 12,
                        _ => bpp,
                    };
                }
                // En los basados en cuadros, el último byte dice si cada uno tiene largo propio.
                let comprimido = formato.comprimido() || (tipo == VS_FORMAT_FRAME_BASED && d.get(27) != Some(&0));
                self.formatos.push(FormatoUvc { bpp, comprimido, ..FormatoUvc::nuevo(indice, formato) });
            }
            VS_FORMAT_MJPEG if self.formatos.len() < MAX_FORMATOS => {
                let indice = *d.get(3)?;
                self.formatos.push(FormatoUvc::nuevo(indice, Formato::Mjpeg));
            }
            tipo @ (VS_FORMAT_H264 | VS_FORMAT_H264_SIMULCAST) if self.formatos.len() < MAX_FORMATOS => {
                let mut f = FormatoUvc::nuevo(*d.get(3)?, Formato::H264);
                f.h264 = true;
                // El de varias codificaciones a la vez no se usa; queda sin índice
                // para que sus cuadros no caigan en el anterior.
                if tipo == VS_FORMAT_H264_SIMULCAST {
                    f.indice = 0;
                }
                self.formatos.push(f);
            }
            VS_FRAME_H264 => {
                let formato = self.formatos.last_mut()?;
                if !formato.h264 || formato.indice == 0 || formato.cuadros.len() >= MAX_CUADROS {
                    return None;
                }
                let indice = *d.get(3)?;
                let (ancho, alto) = (u32::from(u16_en(d, 4)?), u32::from(u16_en(d, 6)?));
                let defecto = u32_en(d, 39)?;
                let cuantos = usize::from(*d.get(43)?);
                let lista: Vec<u32> = (0..cuantos.min(64)).filter_map(|i| u32_en(d, 44 + 4 * i).filter(|&v| v != 0)).collect();
                if lista.is_empty() || ancho == 0 || alto == 0 {
                    return None;
                }
                let maximo = ancho.saturating_mul(alto).saturating_mul(2);
                let intervalos = Intervalos::Lista(lista);
                formato.cuadros.push(Cuadro { indice, ancho, alto, maximo, defecto: defecto.max(1), intervalos });
            }
            VS_FORMAT_MPEG2TS if self.formatos.len() < MAX_FORMATOS => {
                let mut f = FormatoUvc::nuevo(*d.get(3)?, Formato::Otro(u32::from_le_bytes(*b"MPEG"))).sin_cuadros();
                f.continuo = true;
                // Desde 1.1: dónde va cada paquete dentro de su tramo.
                if let (Some(&desde), Some(&largo), Some(&paso)) = (d.get(4), d.get(5), d.get(6))
                    && largo != 0
                    && paso > largo
                    && u16::from(desde) + u16::from(largo) <= u16::from(paso)
                {
                    f.relleno = Some((desde, largo, paso));
                }
                self.formatos.push(f);
            }
            VS_FORMAT_DV if self.formatos.len() < MAX_FORMATOS => {
                let f = FormatoUvc::nuevo(*d.get(3)?, Formato::Otro(u32::from_le_bytes(*b"dvsd")));
                self.formatos.push(f.sin_cuadros());
            }
            VS_FORMAT_STREAM_BASED if self.formatos.len() < MAX_FORMATOS => {
                let mut guid = [0u8; 16];
                guid.copy_from_slice(d.get(4..20)?);
                let mut f = FormatoUvc::nuevo(*d.get(3)?, formato_de(&guid)).sin_cuadros();
                f.continuo = true;
                self.formatos.push(f);
            }
            tipo @ (VS_FRAME_UNCOMPRESSED | VS_FRAME_MJPEG | VS_FRAME_FRAME_BASED) => {
                let basado = tipo == VS_FRAME_FRAME_BASED;
                let formato = self.formatos.last_mut()?;
                if formato.cuadros.len() >= MAX_CUADROS {
                    return None;
                }
                let indice = *d.get(3)?;
                let mut ancho = u32::from(u16_en(d, 5)?);
                let alto = u32::from(u16_en(d, 7)?);
                if rarezas & rarezas::ES_GRIS != 0 && formato.formato == Formato::Gris8 {
                    ancho *= 2;
                }
                let (mut maximo, defecto, cuantos) = if basado {
                    (0, u32_en(d, 17)?, *d.get(21)?)
                } else {
                    (u32_en(d, 17)?, u32_en(d, 21)?, *d.get(25)?)
                };
                // El tamaño de los sin comprimir se calcula: muchos lo dicen mal.
                if !formato.comprimido && formato.bpp != 0 {
                    maximo = u32::try_from(u64::from(ancho) * u64::from(alto) * u64::from(formato.bpp) / 8).ok()?;
                } else if maximo == 0 {
                    maximo = ancho.saturating_mul(alto).saturating_mul(2);
                }
                let leer = |i: usize| u32_en(d, 26 + 4 * i).map(|v| v.max(1));
                let mut intervalos = if cuantos == 0 {
                    Intervalos::Continuo { minimo: leer(0)?, maximo: leer(1)?, paso: u32_en(d, 34)? }
                } else {
                    Intervalos::Lista((0..usize::from(cuantos).min(64)).filter_map(leer).collect())
                };
                if matches!(&intervalos, Intervalos::Lista(l) if l.is_empty()) {
                    return None;
                }
                if rarezas & rarezas::UN_INTERVALO != 0 {
                    intervalos = Intervalos::Lista(alloc::vec![defecto.max(1)]);
                }
                if ancho == 0 || alto == 0 || maximo == 0 {
                    return None;
                }
                formato.cuadros.push(Cuadro { indice, ancho, alto, maximo, defecto: defecto.max(1), intervalos });
            }
            VS_STILL_IMAGE_FRAME => {
                let punto = *d.get(3)?;
                if punto != 0 {
                    self.punto_foto = punto;
                }
                let formato = self.formatos.last_mut()?;
                let n = usize::from(*d.get(4)?);
                for i in 0..n.min(MAX_CUADROS) {
                    let ancho = u32::from(u16_en(d, 5 + 4 * i)?);
                    let alto = u32::from(u16_en(d, 7 + 4 * i)?);
                    formato.fotos.push((ancho, alto));
                }
            }
            _ => {}
        }
        Some(())
    }
}
