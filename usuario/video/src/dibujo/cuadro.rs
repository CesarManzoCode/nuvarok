//! Un cuadro: una superficie de destino y los dibujos que van en ella, y su
//! traducción a paquetes PM4 y tablas de recursos.
//!
//! Cada dibujo tiene su tabla, que los sombreadores leen por `s[0:1]`:
//!
//! | Desde | Qué |
//! |---|---|
//! | 0x00 | descriptor del búfer de vértices (4 palabras) |
//! | 0x20 | muestreador (4) |
//! | 0x40 | textura (8) |
//! | 0x80 | matriz por columnas (16 `f32`) |
//! | 0xC0 | color del dibujo (4 `f32`) |
//! | 0x100 | recursos propios, donde diga cada uno |

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use super::estado;
use super::pm4::{self, Ordenes, alta, baja};
use super::recursos::{self, Borde, Filtro, LADO_MAXIMO, Textura, Zona};
use super::registros::*;
use super::sombreadores::{Incluido, Programa};
use crate::interfaz::{Falla, R, Superficie};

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

impl Profundidad {
    /// Bytes que ocupa para una superficie de `ancho` por `alto`.
    pub fn largo(ancho: u32, alto: u32) -> u64 {
        u64::from(ancho.div_ceil(estado::CASILLA)) * u64::from(alto.div_ceil(estado::CASILLA)) * estado::LARGO_CASILLA
    }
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

/// Memoria que toca un cuadro, para comprobarla antes de mandarlo.
#[derive(Clone, Copy, Debug)]
pub struct Uso {
    pub zona: Zona,
    pub escribe: bool,
    pub ejecuta: bool,
    pub que: &'static str,
}

const TABLA_VERTICES: usize = 0x00;
const TABLA_MUESTREADOR: usize = 0x20;
const TABLA_TEXTURA: usize = 0x40;
const TABLA_MATRIZ: usize = 0x80;
const TABLA_COLOR: usize = 0xC0;
/// Primer byte de la tabla para recursos propios, y tope de una tabla.
pub const TABLA_PROPIOS: u32 = 0x100;
pub const TABLA_MAXIMA: u32 = 0x1000;
const ALINEACION_TABLA: usize = 256;

/// Un cuadro ya traducido.
pub struct Compuesto {
    pub ordenes: Vec<u32>,
    /// Contenido de la memoria de tablas, en palabras.
    pub tablas: Vec<u32>,
}

/// Memoria que usa el cuadro. Comprueba de paso cada superficie y cada cuenta.
pub fn usos(cuadro: &Cuadro) -> R<Vec<Uso>> {
    let mut v = Vec::new();
    let mut usar = |zona, escribe, ejecuta, que| v.push(Uso { zona, escribe, ejecuta, que });
    let destino = recursos::zona_de(&cuadro.destino)?;
    usar(destino, true, false, "el destino");
    let mut escritas = vec![destino];
    if let Some(p) = &cuadro.profundidad {
        let zona = Zona::nueva(p.direccion, Profundidad::largo(cuadro.destino.ancho, cuadro.destino.alto));
        if p.direccion % estado::LARGO_CASILLA != 0 || zona.fin().is_none() {
            return Err(Falla::nueva(format!("dibujo: la profundidad en {:#x} no es múltiplo de 64 KiB o se sale de los 48 bits", p.direccion)));
        }
        if zona.cruza(&destino) {
            return Err(Falla::nueva(format!("dibujo: la profundidad {:x?} se cruza con el destino {:x?}", zona, destino)));
        }
        usar(zona, true, false, "la profundidad");
        escritas.push(zona);
    }
    for (n, d) in cuadro.dibujos.iter().enumerate() {
        let falla = |que: &str| Err(Falla::nueva(format!("dibujo {} del cuadro: {}", n, que)));
        if d.cuenta == 0 || d.cuenta % 3 != 0 {
            return falla(&format!("{} índices no son triángulos enteros", d.cuenta));
        }
        let largo_indices = u64::from(d.cuenta) * d.ancho_indice.bytes();
        if d.indices.direccion % d.ancho_indice.bytes() != 0 || largo_indices > d.indices.largo {
            return falla(&format!("{} índices de {} bytes no caben alineados en {:x?}", d.cuenta, d.ancho_indice.bytes(), d.indices));
        }
        if (d.prueba.is_some() || d.escribir_z) && cuadro.profundidad.is_none() {
            return falla("usa profundidad y el cuadro no la tiene");
        }
        usar(d.vertices, false, false, "los vértices");
        usar(d.indices, false, false, "los índices");
        let mut leida = |s: &Superficie| -> R<()> {
            let zona = recursos::zona_de(s)?;
            if escritas.iter().any(|e| e.cruza(&zona)) {
                return Err(Falla::nueva(format!("dibujo {} del cuadro: la textura {:x?} se cruza con lo que el cuadro escribe", n, zona)));
            }
            usar(zona, false, false, "una textura");
            Ok(())
        };
        match &d.sombreado {
            Sombreado::Color => {}
            Sombreado::Textura(t) | Sombreado::TexturaAlfa(t) => leida(&t.superficie)?,
            Sombreado::Propios(p) => {
                if let Some(t) = &p.textura {
                    leida(&t.superficie)?;
                }
                for r in &p.recursos {
                    if let ValorRecurso::Textura(s) = &r.valor {
                        leida(s)?;
                    }
                }
                p.vertices.comprobar(false)?;
                p.pixeles.comprobar(true)?;
                if p.pixeles.parametros > p.vertices.parametros {
                    return falla(&format!("el sombreador de píxeles lee {} parámetros y el de vértices da {}", p.pixeles.parametros, p.vertices.parametros));
                }
                for (r, que) in [(&p.vertices, "el sombreador de vértices"), (&p.pixeles, "el sombreador de píxeles")] {
                    usar(Zona::nueva(r.direccion, u64::from(r.largo)), false, true, que);
                }
                for r in &p.recursos {
                    if let ValorRecurso::Bufer { zona, .. } | ValorRecurso::Direccion(zona) = &r.valor {
                        usar(*zona, false, false, "un recurso propio");
                    }
                }
            }
        }
    }
    Ok(v)
}

/// Traduce el cuadro. `incluidos` es la dirección de los sombreadores incluidos y
/// `tablas`, la de la memoria donde se va a copiar `Compuesto::tablas`.
pub fn componer(cuadro: &Cuadro, incluidos: u64, tablas: u64) -> R<Compuesto> {
    let mut c = Compositor { ordenes: Ordenes::nueva(), tablas: Vec::new(), base: tablas, incluidos, cuadro };
    estado::limpiar_graficos(&mut c.ordenes);
    estado::destino(&mut c.ordenes, &cuadro.destino);
    if let Some(p) = &cuadro.profundidad {
        let zona = Zona::nueva(p.direccion, 0);
        estado::profundidad(&mut c.ordenes, zona, cuadro.destino.ancho, cuadro.destino.alto);
    }
    c.limpiar()?;
    for d in &cuadro.dibujos {
        c.dibujar(d)?;
    }
    estado::cerrar_graficos(&mut c.ordenes);
    Ok(Compuesto { ordenes: c.ordenes.palabras, tablas: c.tablas })
}

struct Compositor<'a> {
    ordenes: Ordenes,
    tablas: Vec<u32>,
    base: u64,
    incluidos: u64,
    cuadro: &'a Cuadro,
}

impl Compositor<'_> {
    /// Aparta sitio en las tablas y devuelve en qué palabra empieza.
    fn apartar(&mut self, bytes: usize) -> usize {
        let desde = self.tablas.len();
        self.tablas.resize(desde + bytes.next_multiple_of(ALINEACION_TABLA) / 4, 0);
        desde
    }

    fn direccion(&self, palabra: usize) -> u64 {
        self.base + palabra as u64 * 4
    }

    /// Llena color y profundidad con un triángulo que cubre toda la superficie.
    fn limpiar(&mut self) -> R<()> {
        let cuadro = self.cuadro;
        if cuadro.limpiar.is_none() && cuadro.limpiar_z.is_none() {
            return Ok(());
        }
        let z = match cuadro.limpiar_z {
            Some(_) if cuadro.profundidad.is_none() => return Err(Falla::nueva("dibujo: se pide limpiar la profundidad y el cuadro no la tiene")),
            Some(z) if !(0.0..=1.0).contains(&z) => return Err(Falla::nueva(format!("dibujo: profundidad de limpieza {} fuera de 0 a 1", z))),
            Some(z) => z,
            None => 0.0,
        };
        const INDICES: usize = 3 * LARGO_VERTICE as usize;
        let t = self.apartar(INDICES + 6);
        for (n, (x, y)) in [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)].into_iter().enumerate() {
            let v = Vertice { posicion: [x, y, z, 1.0], color: [1.0; 4], textura: [0.0; 2] };
            self.tablas[t + n * 10..][..10].copy_from_slice(&v.palabras());
        }
        self.tablas[t + INDICES / 4] = 1 << 16;
        self.tablas[t + INDICES / 4 + 1] = 2;
        let en = self.direccion(t);
        let mut d = Llamada::nueva(
            Zona::nueva(en, INDICES as u64),
            Zona::nueva(en + INDICES as u64, 6),
            AnchoIndice::Bits16,
            3,
            Sombreado::Color,
        );
        d.color = cuadro.limpiar.unwrap_or_default();
        d.escribir_color = cuadro.limpiar.is_some();
        if cuadro.limpiar_z.is_some() {
            d.prueba = Some(Comparacion::Siempre);
            d.escribir_z = true;
        }
        self.dibujar(&d)
    }

    fn tabla(&mut self, d: &Llamada, paso: u32, textura: Option<&Textura>, propios: &[Recurso]) -> R<u64> {
        let mut largo = TABLA_PROPIOS;
        let mut valores: Vec<(u32, Vec<u32>)> = Vec::new();
        for r in propios {
            let v = match &r.valor {
                ValorRecurso::Bufer { zona, paso } => recursos::bufer(*zona, *paso)?.to_vec(),
                ValorRecurso::Textura(s) => recursos::textura(s)?.to_vec(),
                ValorRecurso::Muestreador { filtro, borde } => recursos::muestreador(*filtro, *borde).to_vec(),
                ValorRecurso::Direccion(z) => vec![baja(z.direccion), alta(z.direccion)],
                ValorRecurso::Constantes(c) => c.clone(),
            };
            let fin = u64::from(r.desplazamiento) + v.len() as u64 * 4;
            if r.desplazamiento < TABLA_PROPIOS || r.desplazamiento % 4 != 0 || fin > u64::from(TABLA_MAXIMA) {
                return Err(Falla::nueva(format!(
                    "dibujo: recurso propio en {:#x} con {} palabras: va alineado a 4 entre {:#x} y {:#x}",
                    r.desplazamiento, v.len(), TABLA_PROPIOS, TABLA_MAXIMA
                )));
            }
            largo = largo.max(fin as u32);
            valores.push((r.desplazamiento, v));
        }
        let t = self.apartar(largo as usize);
        let tabla = &mut self.tablas[t..];
        let mut poner = |byte: usize, v: &[u32]| tabla[byte / 4..][..v.len()].copy_from_slice(v);
        poner(TABLA_VERTICES, &recursos::bufer(d.vertices, paso)?);
        if let Some(x) = textura {
            poner(TABLA_MUESTREADOR, &recursos::muestreador(x.filtro, x.borde));
            poner(TABLA_TEXTURA, &recursos::textura(&x.superficie)?);
        }
        poner(TABLA_MATRIZ, &d.matriz.map(f32::to_bits));
        poner(TABLA_COLOR, &d.color.map(f32::to_bits));
        for (byte, v) in &valores {
            poner(*byte as usize, v);
        }
        Ok(self.direccion(t))
    }

    fn dibujar(&mut self, d: &Llamada) -> R<()> {
        let Some(recorte) = self.recorte(d) else { return Ok(()) };
        let incluido = |i: Incluido| i.programa(self.incluidos);
        let (vertices, pixeles, tabla) = match &d.sombreado {
            Sombreado::Color => {
                let p = (incluido(Incluido::Vertices), incluido(Incluido::Color));
                (p.0, p.1, self.tabla(d, LARGO_VERTICE, None, &[])?)
            }
            Sombreado::Textura(t) => {
                let p = (incluido(Incluido::Vertices), incluido(Incluido::Textura));
                (p.0, p.1, self.tabla(d, LARGO_VERTICE, Some(t), &[])?)
            }
            Sombreado::TexturaAlfa(t) => {
                let p = (incluido(Incluido::Vertices), incluido(Incluido::TexturaAlfa));
                (p.0, p.1, self.tabla(d, LARGO_VERTICE, Some(t), &[])?)
            }
            Sombreado::Propios(p) => (p.vertices, p.pixeles, self.tabla(d, p.paso_vertices, p.textura.as_ref(), &p.recursos)?),
        };
        self.programas(&vertices, &pixeles, tabla);
        self.salida(d, pixeles.descarta);
        self.ventana(d)?;
        let o = &mut self.ordenes;
        const SIN_DESPLAZAR: u32 = 1 << 31;
        let r = recorte;
        o.contexto(SC_RECORTE0, &[r.x | r.y << 16 | SIN_DESPLAZAR, (r.x + r.ancho) | (r.y + r.alto) << 16]);

        o.usuario_indice(VGT_TIPO_INDICE, 2, if d.ancho_indice == AnchoIndice::Bits16 { 0 } else { 1 });
        o.paquete(pm4::REPETICIONES, &[1]);
        let caben = u32::try_from(d.indices.largo / d.ancho_indice.bytes()).unwrap_or(u32::MAX);
        const INDICES_POR_DMA: u32 = 0;
        o.paquete(pm4::DIBUJAR_INDICES, &[caben, baja(d.indices.direccion), alta(d.indices.direccion), d.cuenta, INDICES_POR_DMA]);
        Ok(())
    }

    /// Recorte dentro del destino; `None` si no queda nada que dibujar.
    fn recorte(&self, d: &Llamada) -> Option<Rectangulo> {
        let (ancho, alto) = (self.cuadro.destino.ancho, self.cuadro.destino.alto);
        let r = d.recorte.unwrap_or(Rectangulo { x: 0, y: 0, ancho, alto });
        if r.x >= ancho || r.y >= alto || r.ancho == 0 || r.alto == 0 {
            return None;
        }
        Some(Rectangulo { ancho: r.ancho.min(ancho - r.x), alto: r.alto.min(alto - r.y), ..r })
    }

    fn programas(&mut self, v: &Programa, p: &Programa, tabla: u64) {
        /// Los dos primeros registros escalares: la dirección de la tabla.
        const DATOS_DE_USUARIO: u32 = 2 << 1;
        let o = &mut self.ordenes;
        let codigo = |p: &Programa| [baja(p.direccion >> 8), alta(p.direccion >> 8), p.recursos1(), DATOS_DE_USUARIO];
        let datos = [baja(tabla), alta(tabla)];
        o.sombreado(VERTICES_CODIGO, &codigo(v));
        o.sombreado(VERTICES_DATOS, &datos);
        o.sombreado(PIXELES_CODIGO, &codigo(p));
        o.sombreado(PIXELES_DATOS, &datos);

        o.contexto(SPI_SALIDA_VERTICES, &[(u32::from(v.parametros) - 1) << 1]);
        const CUATRO_COMPONENTES: u32 = 4;
        o.contexto(SPI_FORMATO_POSICION, &[CUATRO_COMPONENTES]);
        if p.parametros > 0 {
            let entradas: Vec<u32> = (0..u32::from(p.parametros)).collect();
            o.contexto(SPI_ENTRADA_PIXEL0, &entradas);
        }
        o.contexto(SPI_ENTRADAS_PIXEL, &[p.entradas, p.entradas]);
        o.contexto(SPI_CONTROL_PIXEL, &[u32::from(p.parametros)]);
        const FLOTANTE_16: u32 = 4;
        // Sin profundidad propia; color en 16 bits de coma flotante.
        o.contexto(SPI_FORMATO_Z, &[0, FLOTANTE_16]);
    }

    /// Mezcla, profundidad y caras.
    fn salida(&mut self, d: &Llamada, descarta: bool) {
        const CERO: u32 = 0;
        const UNO: u32 = 1;
        const ALFA: u32 = 4;
        const UNO_MENOS_ALFA: u32 = 5;
        const ACTIVA: u32 = 1 << 30;
        const ALFA_APARTE: u32 = 1 << 29;
        let mezcla = |color: (u32, u32), alfa: (u32, u32)| color.0 | color.1 << 8 | alfa.0 << 16 | alfa.1 << 24 | ALFA_APARTE | ACTIVA;
        let m = match d.mezcla {
            Mezcla::Ninguna => CERO,
            Mezcla::Premultiplicada => mezcla((UNO, UNO_MENOS_ALFA), (UNO, UNO_MENOS_ALFA)),
            Mezcla::Recta => mezcla((ALFA, UNO_MENOS_ALFA), (UNO, UNO_MENOS_ALFA)),
            Mezcla::Suma => mezcla((UNO, UNO), (UNO, UNO)),
        };
        let o = &mut self.ordenes;
        o.contexto(CB_MEZCLA0, &[m]);
        o.contexto(CB_MASCARA_DESTINO, &[if d.escribir_color { 0xF } else { 0 }, 0xF]);

        // Escribir sin prueba también exige la prueba encendida: pasa siempre.
        let z = if d.prueba.is_some() || d.escribir_z {
            1 << 1 | u32::from(d.escribir_z) << 2 | (d.prueba.unwrap_or(Comparacion::Siempre) as u32) << 4
        } else {
            0
        };
        // Los cuadros dobles de RB+ van apagados en el color y en la profundidad.
        const SIN_CUADROS_DOBLES: u32 = 1;
        const MODO_NORMAL: u32 = 1 << 4;
        const COPIAR: u32 = 0xCC << 16;
        const Z_TEMPRANA_LUEGO_TARDIA: u32 = 1 << 4;
        const DB_SIN_CUADROS_DOBLES: u32 = 1 << 15;
        o.contexto(
            DB_CONTROL_PROFUNDIDAD,
            &[
                z,
                1 << 16,
                SIN_CUADROS_DOBLES | MODO_NORMAL | COPIAR,
                Z_TEMPRANA_LUEGO_TARDIA | u32::from(descarta) << 6 | DB_SIN_CUADROS_DOBLES,
            ],
        );
        debug_assert!(DB_CONTROL_SOMBREADOR == DB_CONTROL_PROFUNDIDAD + 3);
        let caras = match d.descarte {
            Descarte::Ninguno => 0,
            Descarte::Frontales => 1,
            Descarte::Traseras => 2,
        };
        // Frontal: sentido del reloj. Los dos lados se rellenan como triángulos.
        o.contexto(SU_MODO, &[caras | 1 << 2 | 2 << 5 | 2 << 8]);
    }

    fn ventana(&mut self, d: &Llamada) -> R<()> {
        let lado = LADO_MAXIMO as f32;
        let v = d.ventana.unwrap_or(Ventana {
            x: 0.0,
            y: 0.0,
            ancho: self.cuadro.destino.ancho as f32,
            alto: self.cuadro.destino.alto as f32,
            z_cerca: 0.0,
            z_lejos: 1.0,
        });
        let dentro = |a: f32, min: f32, max: f32| a >= min && a <= max;
        let bien = dentro(v.x, -lado, lado)
            && dentro(v.y, -lado, lado)
            && v.ancho > 0.0
            && v.alto > 0.0
            && dentro(v.x + v.ancho, -lado, lado)
            && dentro(v.y + v.alto, -lado, lado)
            && dentro(v.z_cerca, 0.0, 1.0)
            && dentro(v.z_lejos, 0.0, 1.0);
        if !bien {
            return Err(Falla::nueva(format!("dibujo: ventana {:?} fuera de -16384 a 16384 o con profundidad fuera de 0 a 1", v)));
        }
        let (sx, sy) = (v.ancho / 2.0, v.alto / 2.0);
        let (tx, ty) = (v.x + sx, v.y + sy);
        let o = &mut self.ordenes;
        o.contexto(CL_VENTANA, &[sx, tx, sy, ty, v.z_lejos - v.z_cerca, v.z_cerca].map(f32::to_bits));
        // Banda de guarda: hasta dónde se pinta fuera de la ventana sin partir el
        // triángulo, dentro de los 16 bits que tiene una posición con signo.
        const POSICION_MAXIMA: f32 = 32767.0;
        let banda = |t: f32, s: f32| {
            let t = if t < 0.0 { -t } else { t };
            (POSICION_MAXIMA - t) / s
        };
        // Centro de píxel en el medio, redondeo al par, 8 bits de fracción.
        let vertice = 1 | 2 << 1 | 5 << 3;
        o.contexto(SU_VERTICE, &[vertice, banda(ty, sy).to_bits(), 1f32.to_bits(), banda(tx, sx).to_bits(), 1f32.to_bits()]);
        Ok(())
    }
}
