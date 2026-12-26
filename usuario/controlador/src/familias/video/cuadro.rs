//! Un cuadro: una superficie de destino y los dibujos que van en ella, sin nada
//! propio de una gráfica salvo los sombreadores que traiga el cliente. Cada
//! módulo lo traduce a sus órdenes.

use alloc::vec::Vec;

use super::tipos::Superficie;

/// Direcciones de 48 bits.
pub const FIN_DIRECCIONES: u64 = 1 << 48;

/// Un trozo de memoria de la gráfica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zona {
    pub direccion: u64,
    pub largo: u64,
}

impl Zona {
    pub fn nueva(direccion: u64, largo: u64) -> Zona {
        Zona { direccion, largo }
    }

    pub fn fin(&self) -> Option<u64> {
        self.direccion.checked_add(self.largo).filter(|f| *f <= FIN_DIRECCIONES)
    }

    pub fn contiene(&self, otra: &Zona) -> bool {
        match (self.fin(), otra.fin()) {
            (Some(a), Some(b)) => otra.direccion >= self.direccion && b <= a,
            _ => false,
        }
    }

    pub fn cruza(&self, otra: &Zona) -> bool {
        match (self.fin(), otra.fin()) {
            (Some(a), Some(b)) => self.direccion < b && otra.direccion < a,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filtro {
    /// El téxel más cercano.
    Vecino,
    Bilineal,
}

/// Qué se lee fuera de la textura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Borde {
    Repetir,
    Espejo,
    /// El téxel del borde.
    Estirar,
}

#[derive(Clone, Copy, Debug)]
pub struct Textura {
    pub superficie: Superficie,
    pub filtro: Filtro,
    pub borde: Borde,
}

/// Vértice de los sombreadores incluidos.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vertice {
    /// Antes de la matriz. Tras ella: x a la derecha y y hacia abajo, de -w a w;
    /// z de 0 a w.
    pub posicion: [f32; 4],
    /// Rojo, verde, azul y alfa.
    pub color: [f32; 4],
    /// Coordenadas de textura, de 0 a 1.
    pub textura: [f32; 2],
}

pub const LARGO_VERTICE: u32 = size_of::<Vertice>() as u32;

impl Vertice {
    pub fn palabras(&self) -> [u32; 10] {
        let mut p = [0; 10];
        for (d, o) in p.iter_mut().zip(self.posicion.iter().chain(&self.color).chain(&self.textura)) {
            *d = o.to_bits();
        }
        p
    }
}

pub const IDENTIDAD: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchoIndice {
    Bits16,
    Bits32,
}

impl AnchoIndice {
    pub fn bytes(self) -> u64 {
        match self {
            AnchoIndice::Bits16 => 2,
            AnchoIndice::Bits32 => 4,
        }
    }
}

/// Cómo se junta el color que sale con el que había.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mezcla {
    Ninguna,
    /// El color ya viene multiplicado por su alfa.
    Premultiplicada,
    /// El color viene sin multiplicar.
    Recta,
    Suma,
}

/// Cuándo pasa un píxel la prueba de profundidad, comparado con lo guardado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparacion {
    Nunca,
    Menor,
    Igual,
    MenorIgual,
    Mayor,
    Distinto,
    MayorIgual,
    Siempre,
}

/// Qué caras no se dibujan. Es frontal la que gira como el reloj en pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descarte {
    Ninguno,
    Frontales,
    Traseras,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ventana {
    pub x: f32,
    pub y: f32,
    pub ancho: f32,
    pub alto: f32,
    pub z_cerca: f32,
    pub z_lejos: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rectangulo {
    pub x: u32,
    pub y: u32,
    pub ancho: u32,
    pub alto: u32,
}

/// Un recurso de un sombreador propio y en qué byte de la tabla lo espera.
#[derive(Clone, Debug)]
pub struct Recurso {
    pub desplazamiento: u32,
    pub valor: ValorRecurso,
}

#[derive(Clone, Debug)]
pub enum ValorRecurso {
    /// Descriptor de 4 palabras; con `paso` 0 se lee por byte.
    Bufer { zona: Zona, paso: u32 },
    /// Descriptor de 8 palabras.
    Textura(Superficie),
    /// Descriptor de 4 palabras.
    Muestreador { filtro: Filtro, borde: Borde },
    /// Dirección de 64 bits.
    Direccion(Zona),
    /// Valores que se copian tal cual.
    Constantes(Vec<u32>),
}

/// Sombreadores que trae el cliente, con el contrato de `sombreadores`.
#[derive(Clone, Debug)]
pub struct Propios {
    pub vertices: Programa,
    pub pixeles: Programa,
    /// Bytes de un vértice al siguiente en el búfer de vértices.
    pub paso_vertices: u32,
    pub textura: Option<Textura>,
    pub recursos: Vec<Recurso>,
}

#[derive(Clone, Debug)]
pub enum Sombreado {
    Color,
    /// La textura sin su alfa.
    Textura(Textura),
    TexturaAlfa(Textura),
    Propios(Propios),
}

/// Una lista de triángulos indexada.
#[derive(Clone, Debug)]
pub struct Llamada {
    pub vertices: Zona,
    pub indices: Zona,
    pub ancho_indice: AnchoIndice,
    /// Índices que se dibujan, múltiplo de 3.
    pub cuenta: u32,
    pub sombreado: Sombreado,
    /// Matriz por columnas.
    pub matriz: [f32; 16],
    pub color: [f32; 4],
    pub mezcla: Mezcla,
    /// Prueba de profundidad; exige que el cuadro la tenga.
    pub prueba: Option<Comparacion>,
    pub escribir_z: bool,
    pub escribir_color: bool,
    pub descarte: Descarte,
    /// Toda la superficie si no se dice.
    pub ventana: Option<Ventana>,
    pub recorte: Option<Rectangulo>,
}

impl Llamada {
    pub fn nueva(vertices: Zona, indices: Zona, ancho_indice: AnchoIndice, cuenta: u32, sombreado: Sombreado) -> Llamada {
        Llamada {
            vertices,
            indices,
            ancho_indice,
            cuenta,
            sombreado,
            matriz: IDENTIDAD,
            color: [1.0; 4],
            mezcla: Mezcla::Ninguna,
            prueba: None,
            escribir_z: false,
            escribir_color: true,
            descarte: Descarte::Ninguno,
            ventana: None,
            recorte: None,
        }
    }
}

/// Memoria de profundidad de un cuadro, del mismo tamaño que su destino.
#[derive(Clone, Copy, Debug)]
pub struct Profundidad {
    /// Múltiplo de 64 KiB.
    pub direccion: u64,
}

#[derive(Clone, Debug)]
pub struct Cuadro {
    pub destino: Superficie,
    pub profundidad: Option<Profundidad>,
    /// Color con que se llena el destino antes de dibujar; si no, se conserva.
    pub limpiar: Option<[f32; 4]>,
    /// Profundidad (de 0 a 1) con que se llena antes de dibujar.
    pub limpiar_z: Option<f32>,
    pub dibujos: Vec<Llamada>,
}

/// Lo que el motor tiene que saber de un sombreador para arrancarlo. El código es
/// de `Capacidades::arquitectura`, y los registros y las entradas se cuentan como
/// los cuenta ella; los nombres son los de GCN y RDNA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Programa {
    /// Dirección del código en el espacio donde corre, múltiplo de 256.
    pub direccion: u64,
    /// Largo del código en bytes.
    pub largo: u32,
    /// Registros escalares que usa (hasta 96) y vectoriales (hasta 256).
    pub escalares: u8,
    pub vectoriales: u16,
    /// Vértices: parámetros que exporta. Píxeles: parámetros que interpola.
    pub parametros: u8,
    /// Píxeles: entradas que pide (bits de `SPI_PS_INPUT_ENA`), que llegan
    /// seguidas desde `v0`. Vértices: 0.
    pub entradas: u32,
    /// Píxeles: descarta píxeles por su cuenta (`exec` o `kill`).
    pub descarta: bool,
}
