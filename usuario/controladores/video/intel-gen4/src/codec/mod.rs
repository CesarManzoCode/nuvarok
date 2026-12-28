//! La decodificación y codificación de video por la unidad MFX.
//!
//! | Gráfica | Normas | Órdenes |
//! |---|---|---|
//! | Sandy Bridge | MPEG-2 y H.264 | direcciones de 32 bits; las suyas propias |
//! | Ivy Bridge, Valleyview | MPEG-2 y H.264 | direcciones de 32 bits |
//! | Haswell (de la revisión B0 en adelante) | MPEG-2 y H.264 | direcciones de 64 bits |
//! | Broadwell, Cherryview | MPEG-2 y H.264 | direcciones de 64 bits |
//!
//! VC-1, de Sandy Bridge (solo progresivo) en adelante; JPEG, de Ivy Bridge en
//! adelante; VP8, en Broadwell y Cherryview.
//! En G4x e Ironlake la unidad solo lee el flujo: la transformada y la
//! compensación de movimiento las hacen programas de las unidades de ejecución,
//! que este módulo no tiene.
//!
//! La unidad escribe y lee imágenes NV12 en mosaico Y; las del cliente son
//! lineales. Por eso cada sesión tiene sus imágenes en mosaico, donde quedan
//! también las referencias, y al terminar cada cuadro el motor de copia lo pasa
//! al búfer del cliente.
//!
//! | Norma | Qué lee el módulo | Qué lee la unidad |
//! |---|---|---|
//! | MPEG-2 | secuencia, imagen, matrices y cabecera de cada rebanada | los macrobloques |
//! | H.264 | conjuntos de parámetros y cada cabecera de rebanada | los macrobloques (formato largo) |
//! | JPEG | los segmentos | los datos de cada barrido |
//! | VC-1 | todo hasta el primer macrobloque, con los planos de bits | los macrobloques |
//! | VP8 | la cabecera del cuadro, sus probabilidades y referencias | los macrobloques |

mod h264;
mod h264_cab;
mod h264_codificar;
mod h264_listas;
mod jpeg;
mod vp8;
mod vp8_tablas;
mod vc1;
mod vc1_cabeceras;
mod mpeg2;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::tipos::Formato;
use controlador::familias::video::{CapacidadCodec, Codificado, Codificar, Decodificar, Norma, PedidoCodec, Tasa};
use controlador::{Causa, Fallo};

use crate::chip::{Chip, Plataforma};
use crate::memoria::Bufers;
use crate::mmio::Mmio;
use crate::motor::{Motores, PLAZO_US};

// Las órdenes de la unidad: tipo 3, tubería 2, operación y suboperaciones.
const MFX_WAIT: u32 = 0x6800_0000 | 1 << 8;
const PIPE_MODE_SELECT: u32 = 0x7000_0000;
const SURFACE_STATE: u32 = 0x7001_0000;
const PIPE_BUF_ADDR: u32 = 0x7002_0000;
const IND_OBJ_BASE_ADDR: u32 = 0x7003_0000;
const BSP_BUF_BASE_ADDR: u32 = 0x7004_0000;
const QM_STATE: u32 = 0x7007_0000;

const NORMA_MPEG2: u32 = 0;
const NORMA_VC1: u32 = 1;
const NORMA_H264: u32 = 2;
const NORMA_JPEG: u32 = 3;
const NORMA_VP8: u32 = 5;
const SALIDA_SIN_FILTRO: u32 = 1 << 8;
const SALIDA_FILTRADA: u32 = 1 << 9;

const SESIONES: usize = 16;

/// Los huecos de referencias que la unidad admite.
const REFERENCIAS: usize = 16;

/// La revisión a partir de la cual Haswell usa las órdenes largas.
const HASWELL_B0: u8 = 2;

/// Un búfer propio de una sesión.
#[derive(Clone, Copy)]
struct Interno {
    id: u32,
    direccion: u64,
    bytes: u64,
}

impl Interno {
    /// El búfer de `donde`, hecho o agrandado hasta `bytes`.
    fn asegurar(donde: &mut Option<Interno>, regs: &Mmio, bufers: &mut Bufers, bytes: u64) -> Result<Interno, Fallo> {
        if let Some(i) = donde
            && i.bytes >= bytes
        {
            return Ok(*i);
        }
        // Los trabajos anteriores ya terminaron: cada cuadro se espera.
        if let Some(viejo) = donde.take() {
            bufers.destruir(regs, viejo.id)?;
        }
        let (id, direccion) = bufers.interno(regs, bytes)?;
        let i = Interno { id, direccion, bytes };
        *donde = Some(i);
        Ok(i)
    }
}

/// Las medidas de las imágenes en mosaico de una sesión.
#[derive(Clone, Copy)]
struct Marco {
    /// En macrobloques.
    ancho: u32,
    alto: u32,
}

impl Marco {
    fn paso(&self) -> u32 {
        (self.ancho * 16).next_multiple_of(128)
    }

    /// La línea en la que empieza la crominancia.
    fn linea_croma(&self) -> u32 {
        (self.alto * 16).next_multiple_of(32)
    }

    fn bytes(&self) -> u64 {
        u64::from(self.paso()) * u64::from(self.linea_croma() + (self.alto * 8).next_multiple_of(32))
    }
}

/// Cómo son las órdenes de la unidad en cada gráfica.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ordenes {
    Sandy,
    Ivy,
    Haswell,
    Broadwell,
}

/// Las direcciones que pide cada cuadro.
struct Direcciones {
    destino: u64,
    referencias: [u64; REFERENCIAS],
    /// Las filas de trabajo; las que la norma no usa, en cero.
    fila_intra: u64,
    fila_filtro: u64,
    fila_bsd: u64,
    fila_mpr: u64,
    /// Los planos de bits de VC-1.
    planos: u64,
    datos: u64,
}

fn direccion(c: &mut Vec<u32>, d: u64) {
    c.push(d as u32);
    c.push((d >> 32) as u32);
}

/// Lo que empieza igual en las dos normas: el modo, la forma de las imágenes y
/// dónde está cada cosa.
fn cabecera(c: &mut Vec<u32>, ordenes: Ordenes, norma: u32, salida: u32, marco: &Marco, d: &Direcciones) {
    c.push(MFX_WAIT);
    // Decodificar por flujo de bits.
    if ordenes == Ordenes::Sandy {
        // Con la fuerza de borde del filtro siempre calculada y el bit que la
        // unidad pide.
        c.extend_from_slice(&[PIPE_MODE_SELECT | 2, norma | salida, 1 << 6 | 1, 0]);
    } else {
        // Con el formato largo: las cabeceras las lee el módulo.
        c.extend_from_slice(&[PIPE_MODE_SELECT | 3, norma | salida | 1 << 17, 0, 0, 0]);
    }
    c.push(MFX_WAIT);

    c.extend_from_slice(&[SURFACE_STATE | 4, 0]);
    c.push(if ordenes == Ordenes::Sandy {
        (marco.alto * 16 - 1) << 19 | (marco.ancho * 16 - 1) << 6
    } else {
        (marco.alto * 16 - 1) << 18 | (marco.ancho * 16 - 1) << 4
    });
    // NV12 con la crominancia entrelazada, en mosaico Y.
    c.push(4 << 28 | 1 << 27 | (marco.paso() - 1) << 3 | 1 << 1 | 1);
    c.push(marco.linea_croma());
    c.push(0);

    if matches!(ordenes, Ordenes::Sandy | Ordenes::Ivy) {
        return direcciones_cortas(c, ordenes, salida, d);
    }
    let desde = c.len();
    c.push(PIPE_BUF_ADDR | 59);
    for bit in [SALIDA_SIN_FILTRO, SALIDA_FILTRADA] {
        direccion(c, if salida & bit != 0 { d.destino } else { 0 });
        c.push(0);
    }
    // La imagen original y la copia de la salida son del codificador.
    c.extend_from_slice(&[0; 6]);
    for fila in [d.fila_intra, d.fila_filtro] {
        direccion(c, fila);
        c.push(0);
    }
    for r in d.referencias {
        direccion(c, r);
    }
    c.resize(desde + 61, 0);

    let desde = c.len();
    c.push(IND_OBJ_BASE_ADDR | 24);
    direccion(c, d.datos);
    // Haswell pide además el tope de lo que se puede leer.
    c.extend_from_slice(&[0, if ordenes == Ordenes::Haswell { 0x8000_0000 } else { 0 }]);
    c.resize(desde + 26, 0);

    c.push(BSP_BUF_BASE_ADDR | 8);
    for fila in [d.fila_bsd, d.fila_mpr, d.planos] {
        direccion(c, fila);
        c.push(0);
    }
}

/// En Sandy Bridge e Ivy Bridge cada dirección es una palabra.
fn direcciones_cortas(c: &mut Vec<u32>, ordenes: Ordenes, salida: u32, d: &Direcciones) {
    c.push(PIPE_BUF_ADDR | 22);
    for bit in [SALIDA_SIN_FILTRO, SALIDA_FILTRADA] {
        c.push(if salida & bit != 0 { d.destino as u32 } else { 0 });
    }
    c.extend_from_slice(&[0, 0, d.fila_intra as u32, d.fila_filtro as u32]);
    c.extend(d.referencias.iter().map(|r| *r as u32));
    c.push(0);

    // La segunda palabra es el tope de lo que se puede leer.
    let tope = if ordenes == Ordenes::Sandy { 0 } else { 0x8000_0000 };
    c.extend_from_slice(&[IND_OBJ_BASE_ADDR | 9, d.datos as u32, tope, 0, 0, 0, 0, 0, 0, 0, 0]);

    c.extend_from_slice(&[BSP_BUF_BASE_ADDR | 2, d.fila_bsd as u32, d.fila_mpr as u32, d.planos as u32]);
}

/// Una matriz de cuantización: 64 bytes en orden de filas.
fn matriz(c: &mut Vec<u32>, cual: u32, bytes: &[u8; 64]) {
    c.extend_from_slice(&[QM_STATE | 16, cual]);
    c.extend(bytes.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)));
}

fn leido(e: &'static str) -> Fallo {
    let causa = if e.starts_with("no soportado") { Causa::NoSoportado } else { Causa::Argumento };
    Fallo::nuevo(causa, e)
}

enum Estado {
    Mpeg2(mpeg2::Estado),
    H264(h264::Estado),
    Jpeg(jpeg::Estado),
    Vp8(vp8::Estado),
    Vc1(vc1::Estado),
    Codificar(h264_codificar::Estado),
}

struct Sesion {
    ordenes: Ordenes,
    cliente: u32,
    /// El tamaño pedido, que es el de las imágenes del cliente.
    ancho: u32,
    alto: u32,
    /// El de las imágenes en mosaico.
    marco: Marco,
    estado: Estado,
    /// Por hueco: la imagen en mosaico.
    imagenes: Vec<Option<Interno>>,
    /// Por hueco: los vectores de movimiento, para la predicción directa.
    vectores: Vec<Option<Interno>>,
    filas: Option<Interno>,
    datos: Option<Interno>,
}

/// Un cuadro listo para mandarse: las órdenes y en qué hueco queda.
struct Trabajo {
    ordenes: Vec<u32>,
    hueco: usize,
}

impl Sesion {
    fn imagen(&mut self, regs: &Mmio, bufers: &mut Bufers, hueco: usize) -> Result<u64, Fallo> {
        let bytes = self.marco.bytes();
        let donde = self.imagenes.get_mut(hueco).ok_or_else(|| Fallo::protocolo("un hueco de imagen que no existe"))?;
        Ok(Interno::asegurar(donde, regs, bufers, bytes)?.direccion)
    }

    fn soltar(self, regs: &Mmio, bufers: &mut Bufers) {
        let propios = match self.estado {
            Estado::Jpeg(e) => [e.lineal, None, None],
            Estado::Vp8(e) => [e.tabla, e.mapa, None],
            Estado::Vc1(e) => [e.planos, None, None],
            Estado::Codificar(e) => [e.origen, e.flujo, e.anotado],
            _ => [None, None, None],
        };
        for i in self.imagenes.into_iter().chain(self.vectores).chain([self.filas, self.datos]).chain(propios).flatten() {
            let _ = bufers.destruir(regs, i.id);
        }
    }
}

pub struct Codecs {
    chip: Chip,
    /// La revisión PCI de la gráfica.
    revision: u8,
    sesiones: BTreeMap<u32, Sesion>,
    siguiente: u32,
}

impl Codecs {
    pub fn nuevo(chip: Chip, revision: u8) -> Codecs {
        Codecs { chip, revision, sesiones: BTreeMap::new(), siguiente: 0 }
    }

    /// Las normas que se decodifican y las que se codifican.
    pub fn capacidades(&self) -> Vec<CapacidadCodec> {
        let mpeg2 = CapacidadCodec { norma: Norma::Mpeg2, codifica: false, ancho_maximo: 1920, alto_maximo: 1152, bits: 8 };
        let h264 = CapacidadCodec { norma: Norma::H264, codifica: false, ancho_maximo: 4096, alto_maximo: 2304, bits: 8 };
        // La unidad de Sandy Bridge llega a menos.
        let chica = CapacidadCodec { ancho_maximo: 1920, alto_maximo: 1152, ..h264 };
        let jpeg = CapacidadCodec { norma: Norma::Jpeg, ancho_maximo: 4096, alto_maximo: 4096, ..mpeg2 };
        let vp8 = CapacidadCodec { norma: Norma::Vp8, ..h264 };
        let vc1 = CapacidadCodec { norma: Norma::Vc1, ancho_maximo: 1920, alto_maximo: 1152, ..h264 };
        // Lo que cabe en un lote, con un objeto por macrobloque.
        let codifica = CapacidadCodec { codifica: true, ancho_maximo: 1920, alto_maximo: 1088, ..h264 };
        match self.ordenes() {
            Some(Ordenes::Sandy) => alloc::vec![mpeg2, chica, vc1, codifica],
            Some(Ordenes::Ivy | Ordenes::Haswell) => alloc::vec![mpeg2, h264, vc1, jpeg, codifica],
            Some(Ordenes::Broadwell) => alloc::vec![mpeg2, h264, vc1, jpeg, vp8, codifica],
            None => Vec::new(),
        }
    }

    fn ordenes(&self) -> Option<Ordenes> {
        match self.chip.plataforma {
            Plataforma::SandyBridge => Some(Ordenes::Sandy),
            Plataforma::IvyBridge | Plataforma::Valleyview => Some(Ordenes::Ivy),
            Plataforma::Haswell if self.revision >= HASWELL_B0 => Some(Ordenes::Haswell),
            Plataforma::Broadwell | Plataforma::Cherryview => Some(Ordenes::Broadwell),
            _ => None,
        }
    }

    pub fn abrir(&mut self, cliente: u32, p: &PedidoCodec) -> Result<u32, Fallo> {
        let que = if p.codifica { "codificar" } else { "decodificar" };
        let capacidad = self
            .capacidades()
            .into_iter()
            .find(|c| c.norma == p.norma && c.codifica == p.codifica)
            .ok_or_else(|| Fallo::no_soportado(&format!("{} {:?} en esta gráfica", que, p.norma)))?;
        if p.formato != Formato::Nv12 {
            return Err(Fallo::no_soportado(&format!("{} con {:?} (solo NV12)", que, p.formato)));
        }
        if p.codifica && (p.ancho % 2 != 0 || p.alto % 2 != 0) {
            return Err(Fallo::no_soportado("codificar un ancho o alto impar"));
        }
        // Sin el ritmo de cuadros no hay cómo repartir los bits por segundo.
        let cuantizador = match p.tasa {
            None => 26,
            Some(Tasa::Fija { cuantizador }) => cuantizador,
            Some(_) if p.codifica => {
                return Err(Fallo::no_soportado("codificar con control de tasa (solo cuantizador fijo)"));
            }
            Some(_) => 26,
        };
        if p.ancho == 0 || p.alto == 0 || p.ancho > capacidad.ancho_maximo || p.alto > capacidad.alto_maximo {
            return Err(Fallo::no_soportado(&format!("video de {}×{}", p.ancho, p.alto)));
        }
        if self.sesiones.len() >= SESIONES {
            return Err(Fallo::nuevo(Causa::Argumento, "hay demasiados códecs abiertos"));
        }
        let ancho = p.ancho.div_ceil(16);
        // En MPEG-2 y VC-1 entrelazados el alto va de dos en dos macrobloques.
        let (estado, huecos, alto) = match p.norma {
            Norma::Mpeg2 => (Estado::Mpeg2(mpeg2::Estado::nuevo()), mpeg2::HUECOS, 2 * p.alto.div_ceil(32)),
            Norma::H264 => (Estado::H264(h264::Estado::nuevo()), h264::HUECOS, p.alto.div_ceil(16)),
            Norma::Jpeg => (Estado::Jpeg(jpeg::Estado::default()), 1, p.alto.div_ceil(16)),
            Norma::Vp8 => (Estado::Vp8(vp8::Estado::nuevo()), vp8::HUECOS, p.alto.div_ceil(16)),
            Norma::Vc1 => (Estado::Vc1(vc1::Estado::nuevo()), vc1::HUECOS, 2 * p.alto.div_ceil(32)),
            n => return Err(Fallo::no_soportado(&format!("decodificar {:?} en esta gráfica", n))),
        };
        let (estado, huecos) = if p.codifica {
            (Estado::Codificar(h264_codificar::Estado::nuevo(cuantizador)), 1)
        } else {
            (estado, huecos)
        };
        let marco = Marco { ancho, alto };
        let ordenes = self.ordenes().ok_or_else(|| Fallo::no_soportado("decodificar video en esta gráfica"))?;
        self.siguiente += 1;
        let sesion = Sesion {
            ordenes,
            cliente,
            ancho: p.ancho,
            alto: p.alto,
            marco,
            estado,
            imagenes: (0..huecos).map(|_| None).collect(),
            vectores: (0..huecos).map(|_| None).collect(),
            filas: None,
            datos: None,
        };
        self.sesiones.insert(self.siguiente, sesion);
        Ok(self.siguiente)
    }

    pub fn cerrar(&mut self, regs: &Mmio, bufers: &mut Bufers, id: u32) -> Result<(), Fallo> {
        let s = self.sesiones.remove(&id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay códec {}", id)))?;
        s.soltar(regs, bufers);
        Ok(())
    }

    pub fn cerrar_cliente(&mut self, regs: &Mmio, bufers: &mut Bufers, cliente: u32) {
        let suyos: Vec<u32> = self.sesiones.iter().filter(|(_, s)| s.cliente == cliente).map(|(id, _)| *id).collect();
        for id in suyos {
            let _ = self.cerrar(regs, bufers, id);
        }
    }

    /// Codifica un cuadro y da el número de su trabajo.
    pub fn codificar(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        motores: &mut Motores,
        id: u32,
        cuadro: &Codificar,
    ) -> Result<u64, Fallo> {
        let s = self.sesiones.get_mut(&id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay códec {}", id)))?;
        h264_codificar::codificar(s, regs, bufers, motores, cuadro)
    }

    pub fn tomar_codificado(&mut self, id: u32, trabajo: u64) -> Result<Codificado, Fallo> {
        let s = self.sesiones.get_mut(&id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay códec {}", id)))?;
        let Estado::Codificar(e) = &mut s.estado else {
            return Err(Fallo::nuevo(Causa::Argumento, "el códec no codifica"));
        };
        e.tomar(trabajo)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay nada codificado del trabajo {}", trabajo)))
    }

    /// Decodifica un cuadro y da el número del trabajo que lo deja en `destino`.
    pub fn decodificar(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        motores: &mut Motores,
        id: u32,
        cuadro: &Decodificar<'_>,
    ) -> Result<u64, Fallo> {
        let s = self.sesiones.get_mut(&id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay códec {}", id)))?;
        let (forma, destino, paso) = bufers.forma(cuadro.destino)?;
        let bytes = bufers.dar(cuadro.destino)?.bytes;
        let marco = s.marco;
        let lineas = u64::from(forma.alto) + u64::from(forma.alto.div_ceil(2));
        if forma.formato != Formato::Nv12
            || (forma.ancho, forma.alto) != (s.ancho, s.alto)
            || paso % 4 != 0
            || bytes < u64::from(paso) * lineas
        {
            return Err(Fallo::nuevo(Causa::Argumento, "el destino no es una imagen NV12 con la forma del códec"));
        }
        if cuadro.datos.is_empty() || cuadro.datos.len() > 16 << 20 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un cuadro de {} bytes", cuadro.datos.len())));
        }
        // Los bytes del cuadro, donde los lee la unidad (con sitio de sobra,
        // que adelanta lecturas).
        let datos = Interno::asegurar(&mut s.datos, regs, bufers, (cuadro.datos.len() as u64 + 4096).next_multiple_of(4096))?;
        let cpu = bufers.dar_mut(datos.id)?.cpu()?;
        // SEGURIDAD: el búfer propio mide al menos 4096 bytes más que los datos.
        unsafe { core::ptr::copy_nonoverlapping(cuadro.datos.as_ptr(), cpu as *mut u8, cuadro.datos.len()) };

        let trabajos = match s.estado {
            Estado::Mpeg2(_) => mpeg2::preparar(s, regs, bufers, cuadro, datos.direccion)?,
            Estado::H264(_) => h264::preparar(s, regs, bufers, cuadro, datos.direccion)?,
            Estado::Jpeg(_) => jpeg::preparar(s, regs, bufers, cuadro, datos.direccion)?,
            Estado::Vp8(_) => vp8::preparar(s, regs, bufers, cuadro, datos.direccion)?,
            Estado::Vc1(_) => vc1::preparar(s, regs, bufers, cuadro, datos.direccion)?,
            Estado::Codificar(_) => return Err(Fallo::nuevo(Causa::Argumento, "el códec no decodifica")),
        };
        let mut hueco = None;
        for t in trabajos {
            let video = motores.indice_video()?;
            let numero = motores.enviar_propio(regs, bufers, video, &t.ordenes)?;
            motores.esperar(regs, numero, PLAZO_US)?;
            hueco = Some(t.hueco);
        }
        let hueco = hueco.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el cuadro no trae ninguna imagen"))?;
        if matches!(s.estado, Estado::Jpeg(_)) {
            return jpeg::sacar(s, regs, bufers, motores, cuadro.destino, paso);
        }
        let origen = s.imagen(regs, bufers, hueco)?;
        let ancho = forma.ancho.next_multiple_of(4).min(paso);
        motores.sacar_de_mosaico(
            regs,
            bufers,
            (destino, paso),
            (origen, marco.paso()),
            (ancho, forma.alto, marco.linea_croma()),
        )
    }
}
