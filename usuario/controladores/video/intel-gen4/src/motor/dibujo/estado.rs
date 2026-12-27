//! Lo que las cuatro familias de estado 3D comparten: la hoja donde se escribe
//! el estado de un trabajo, los trabajos ya resueltos y las palabras que son
//! iguales entre generaciones.
//!
//! La forma de cada palabra sale de los `genxml` de Mesa y de los lotes que el
//! propio compilador de Mesa (crocus) escribió para estos mismos sombreadores
//! contra un dispositivo de prueba (I-089).

use alloc::vec::Vec;

use controlador::familias::video::cuadro::{LARGO_VERTICE, Mezcla};
use controlador::{Causa, Fallo};

use crate::chip::Plataforma;

/// Lo que mide la hoja de estado de un lote.
pub const BYTES_HOJA: u32 = 64 * 1024;
/// Los últimos bytes de la hoja: donde escriben los `PIPE_CONTROL`.
pub const BORRADOR: u32 = BYTES_HOJA - 64;
/// Dibujos que caben en un trabajo (en la hoja y en el lote).
pub const DIBUJOS_POR_TRABAJO: usize = 40;

/// Códigos de `3D_Color_Buffer_Blend_Factor`.
const UNO: u32 = 1;
const ALFA_ORIGEN: u32 = 3;
const CERO: u32 = 17;
const UNO_MENOS_ALFA_ORIGEN: u32 = 19;

/// Formatos de superficie (`isl.h`).
pub const B8G8R8A8: u32 = 192;
pub const B10G10R10A2: u32 = 209;
pub const R10G10B10A2: u32 = 194;
pub const R8G8B8A8: u32 = 199;
pub const B5G6R5: u32 = 256;
pub const R8: u32 = 320;
pub const R8G8: u32 = 262;
pub const R16: u32 = 266;
pub const R16G16: u32 = 204;
pub const R32G32B32A32_FLOAT: u32 = 0;
pub const R32G32_FLOAT: u32 = 133;

/// Los canales de una superficie tal cual (gen 7.5 en adelante).
pub const CANALES: u32 = 4 << 25 | 5 << 22 | 6 << 19 | 7 << 16;

/// Los modos de borde del muestreador.
pub const REPETIR: u32 = 0;
pub const ESPEJO: u32 = 1;
pub const ESTIRAR: u32 = 2;

/// `Cull Mode`.
pub const SIN_DESCARTE: u32 = 1;
pub const DESCARTAR_FRONTALES: u32 = 2;
pub const DESCARTAR_TRASERAS: u32 = 3;

/// Una superficie como la ve el motor.
#[derive(Clone, Copy, Debug)]
pub struct Imagen {
    pub direccion: u64,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
    pub formato: u32,
}

/// De dónde salen los vértices: del módulo (van en la hoja) o del programa.
#[derive(Clone, Debug)]
pub enum Vertices {
    Propios(Vec<[f32; 10]>),
    Ajenos { direccion: u64, largo: u64 },
}

#[derive(Clone, Copy, Debug)]
pub struct Indices {
    pub direccion: u64,
    /// 2 o 4 bytes cada uno.
    pub ancho: u32,
}

/// Por dónde pasa la imagen en la ventana y qué profundidad toma.
#[derive(Clone, Copy, Debug)]
pub struct Encuadre {
    pub x: f32,
    pub y: f32,
    pub ancho: f32,
    pub alto: f32,
    pub z_cerca: f32,
    pub z_lejos: f32,
}

/// El rectángulo que se puede escribir, con los dos extremos dentro.
#[derive(Clone, Copy, Debug)]
pub struct Recorte {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

/// Un dibujo ya resuelto: lo que hace falta para escribir su estado.
#[derive(Clone, Debug)]
pub struct Dibujado {
    /// Cuál de los programas de la tabla.
    pub programa: usize,
    pub texturas: Vec<Imagen>,
    pub bilineal: bool,
    pub borde: u32,
    pub vertices: Vertices,
    pub indices: Option<Indices>,
    /// Vértices (o índices) que se dibujan.
    pub cuenta: u32,
    /// La matriz por columnas y el tinte; 96 bytes como los lee el motor.
    pub constantes: [u32; 24],
    pub mezcla: Mezcla,
    /// La comparación (`3D_Compare_Function`) y si se escribe.
    pub profundidad: Option<(u32, bool)>,
    pub color: bool,
    pub descarte: u32,
    pub encuadre: Encuadre,
    pub recorte: Recorte,
}

impl Dibujado {
    /// Entradas de su tabla de superficies: el destino y sus texturas.
    pub fn superficies(&self) -> u32 {
        1 + self.texturas.len() as u32
    }

    /// Atributos que lee el sombreador de píxeles: el programa de color solo
    /// el color; los demás, color y coordenada.
    pub fn atributos(&self) -> u32 {
        if self.texturas.is_empty() { 1 } else { 2 }
    }
}

#[derive(Clone, Debug)]
pub struct Trabajo {
    pub destino: Imagen,
    /// La profundidad, D32 en mosaico Y.
    pub profundidad: Option<u64>,
    pub dibujos: Vec<Dibujado>,
}

/// La memoria de estado de un trabajo, escrita por el procesador.
pub struct Hoja {
    cpu: usize,
    /// Dónde la ve el motor.
    direccion: u64,
    pos: u32,
}

impl Hoja {
    /// `cpu` es el mapeo de `BYTES_HOJA` bytes propios del módulo.
    pub fn nueva(cpu: usize, direccion: u64) -> Hoja {
        Hoja { cpu, direccion, pos: 0 }
    }

    /// Escribe `datos` en la siguiente dirección múltiplo de `alinear` y da su
    /// desplazamiento en la hoja.
    pub fn poner(&mut self, datos: &[u32], alinear: u32) -> Result<u32, Fallo> {
        let en = self.pos.next_multiple_of(alinear.max(4));
        let fin = u32::try_from(datos.len()).ok().and_then(|n| n.checked_mul(4)).and_then(|n| en.checked_add(n));
        let Some(fin) = fin.filter(|&f| f <= BORRADOR) else {
            return Err(Fallo::nuevo(Causa::Lleno, "el estado del trabajo no cabe en su hoja"));
        };
        for (i, &p) in datos.iter().enumerate() {
            // SEGURIDAD: `en + 4·len ≤ BORRADOR < BYTES_HOJA`, que es lo que
            // mide el mapeo.
            unsafe { core::ptr::write_volatile((self.cpu + en as usize + i * 4) as *mut u32, p) };
        }
        self.pos = fin;
        Ok(en)
    }

    pub fn flotantes(&mut self, datos: &[f32], alinear: u32) -> Result<u32, Fallo> {
        let palabras: Vec<u32> = datos.iter().map(|f| f.to_bits()).collect();
        self.poner(&palabras, alinear)
    }

    /// El código de máquina de los sombreadores, al principio de la hoja.
    pub fn codigo(&mut self, codigo: &[u8]) -> Result<u32, Fallo> {
        let palabras: Vec<u32> =
            codigo.chunks_exact(4).map(|c| c.iter().rev().fold(0u32, |v, &b| v << 8 | u32::from(b))).collect();
        self.poner(&palabras, 64)
    }

    pub fn direccion(&self, en: u32) -> u64 {
        self.direccion + u64::from(en)
    }

    pub fn borrador(&self) -> u64 {
        self.direccion(BORRADOR)
    }

    /// Los vértices de un dibujo: dónde empiezan y cuántos bytes hay.
    pub fn vertices(&mut self, v: &Vertices) -> Result<(u64, u64), Fallo> {
        match v {
            Vertices::Ajenos { direccion, largo } => Ok((*direccion, *largo)),
            Vertices::Propios(lista) => {
                let planos: Vec<f32> = lista.iter().flatten().copied().collect();
                let en = self.flotantes(&planos, 64)?;
                Ok((self.direccion(en), lista.len() as u64 * u64::from(LARGO_VERTICE)))
            }
        }
    }
}

/// Factores de color origen y destino y de alfa origen y destino.
pub fn factores(m: Mezcla) -> Option<(u32, u32, u32, u32)> {
    match m {
        Mezcla::Ninguna => None,
        Mezcla::Premultiplicada => Some((UNO, UNO_MENOS_ALFA_ORIGEN, UNO, UNO_MENOS_ALFA_ORIGEN)),
        Mezcla::Recta => Some((ALFA_ORIGEN, UNO_MENOS_ALFA_ORIGEN, UNO, UNO_MENOS_ALFA_ORIGEN)),
        Mezcla::Suma => Some((UNO, UNO, UNO, UNO)),
    }
}

/// Sin mezcla: origen tal cual.
pub const SIN_MEZCLA: (u32, u32, u32, u32) = (UNO, CERO, UNO, CERO);

/// La banda de guarda (en coordenadas normalizadas) que mantiene lo recortado
/// dentro de ±16384 píxeles.
pub fn guarda(e: &Encuadre) -> [f32; 4] {
    let lado = |centro: f32, medio: f32| {
        let medio = medio.max(0.5);
        [((-16384.0 - centro) / medio).min(-1.0), ((16384.0 - centro) / medio).max(1.0)]
    };
    let [xa, xb] = lado(e.x + e.ancho / 2.0, e.ancho / 2.0);
    let [ya, yb] = lado(e.y + e.alto / 2.0, e.alto / 2.0);
    [xa, xb, ya, yb]
}

/// La matriz de la ventana: m00, m11, m22, m30, m31 y m32.
pub fn ventana(e: &Encuadre) -> [f32; 6] {
    [
        e.ancho / 2.0,
        e.alto / 2.0,
        e.z_lejos - e.z_cerca,
        e.x + e.ancho / 2.0,
        e.y + e.alto / 2.0,
        e.z_cerca,
    ]
}

/// La profundidad más baja y la más alta que se guardan.
pub fn limites_z(e: &Encuadre) -> [f32; 2] {
    [e.z_cerca.min(e.z_lejos), e.z_cerca.max(e.z_lejos)]
}

/// El muestreador de gen 6: filtros en la primera palabra, bordes en la
/// segunda y el redondeo de direcciones en la cuarta.
pub fn muestreador_6(d: &Dibujado) -> [u32; 4] {
    let f = u32::from(d.bilineal);
    let b = d.borde;
    [1 << 28 | f << 17 | f << 14, b << 6 | b << 3 | b, 0, if d.bilineal { 0x3f << 13 } else { 0 }]
}

/// El de gen 7 y 8: los bordes pasan a la cuarta palabra.
pub fn muestreador_7(d: &Dibujado) -> [u32; 4] {
    let f = u32::from(d.bilineal);
    let b = d.borde;
    let redondeo = if d.bilineal { 0x3f << 13 } else { 0 };
    [2 << 27 | f << 17 | f << 14, 0, 0, b << 6 | b << 3 | b | redondeo]
}

/// Un `PIPE_CONTROL` de gen 6 a 8 en un espacio propio.
pub fn pipe_control(c: &mut Vec<u32>, generacion: u8, banderas: u32, direccion: u64) {
    if generacion >= 8 {
        c.extend_from_slice(&[0x7a00_0004, banderas, direccion as u32, (direccion >> 32) as u32, 0, 0]);
    } else {
        c.extend_from_slice(&[0x7a00_0003, banderas, direccion as u32, 0, 0]);
    }
}

pub const PARAR_Y_ESPERAR: u32 = 1 << 20 | 1 << 1;
pub const ESCRIBIR_AL_TERMINAR: u32 = 1 << 14;
pub const PARAR_PROFUNDIDAD: u32 = 1 << 13;
pub const VACIAR_PROFUNDIDAD: u32 = 1;

/// `MI_LOAD_REGISTER_IMM` de un registro.
pub fn cargar(c: &mut Vec<u32>, registro: u32, valor: u32) {
    c.extend_from_slice(&[0x1100_0001, registro, valor]);
}

/// El rectángulo de dibujo: toda la superficie de destino.
pub fn rectangulo(c: &mut Vec<u32>, destino: &Imagen) {
    let ultimo = destino.alto.saturating_sub(1) << 16 | destino.ancho.saturating_sub(1);
    c.extend_from_slice(&[0x7900_0002, 0, ultimo, 0]);
}

/// Qué plataforma de gen 7 o 7.5 es, para sus cuentas de hilos.
pub fn es_haswell(p: Plataforma) -> bool {
    p == Plataforma::Haswell
}
