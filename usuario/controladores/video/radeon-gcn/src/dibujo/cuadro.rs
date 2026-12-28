//! La traducción de un cuadro (`controlador::familias::video::cuadro`) a
//! paquetes PM4 y tablas.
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

use controlador::familias::video::cuadro::{
    AnchoIndice, Comparacion, Cuadro, LARGO_VERTICE, Llamada, Programa, Rectangulo, Recurso, Sombreado, Textura,
    ValorRecurso, Ventana, Vertice, Zona,
};
use controlador::familias::video::Superficie;
use controlador::{Causa, Fallo};

use super::recursos::{self, LADO_MAXIMO};
use super::sombreadores::{self, Incluido};
use super::estado;
use crate::chip::Chip;
use crate::pm4::{self, poner};

const TABLA_VERTICES: usize = 0x00;
const TABLA_MUESTREADOR: usize = 0x20;
const TABLA_TEXTURA: usize = 0x40;
const TABLA_MATRIZ: usize = 0x80;
const TABLA_COLOR: usize = 0xc0;
/// Primer byte de la tabla para recursos propios, y tope de una tabla.
const TABLA_PROPIOS: u32 = 0x100;
const TABLA_MAXIMA: u32 = 0x1000;
const ALINEACION_TABLA: usize = 256;
/// Lo que puede ocupar un cuadro.
const DIBUJOS_MAXIMOS: usize = 512;
const ORDENES_MAXIMAS: usize = 24 << 10;
const TABLAS_MAXIMAS: usize = 24 << 10;
/// Lo más que ocupan las tablas y las órdenes de un cuadro, con su alineación.
pub const PALABRAS_MAXIMAS: u64 = (TABLAS_MAXIMAS / 4 + ORDENES_MAXIMAS + 1024) as u64;
/// La profundidad de un cuadro va alineada a esto.
const ALINEACION_PROFUNDIDAD: u64 = 64 << 10;

/// Memoria que toca un cuadro, para comprobarla antes de mandarlo.
#[derive(Clone, Copy, Debug)]
pub struct Uso {
    pub zona: Zona,
    pub escribe: bool,
    pub ejecuta: bool,
    pub que: &'static str,
}

/// Un cuadro ya traducido.
pub struct Compuesto {
    pub ordenes: Vec<u32>,
    /// Contenido de la memoria de tablas, en palabras.
    pub tablas: Vec<u32>,
}

fn argumento(que: impl Into<alloc::string::String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, que)
}

/// Memoria que usa el cuadro. Comprueba de paso cada superficie y cada cuenta.
pub fn usos(cuadro: &Cuadro) -> Result<Vec<Uso>, Fallo> {
    if cuadro.dibujos.len() > DIBUJOS_MAXIMOS {
        return Err(argumento(format!("dibujo: un cuadro lleva hasta {DIBUJOS_MAXIMOS} dibujos")));
    }
    let mut v = Vec::new();
    let mut usar = |zona, escribe, ejecuta, que| v.push(Uso { zona, escribe, ejecuta, que });
    let destino = recursos::zona_de(&cuadro.destino)?;
    usar(destino, true, false, "el destino");
    let mut escritas = vec![destino];
    if let Some(p) = &cuadro.profundidad {
        let zona = Zona::nueva(p.direccion, estado::largo_profundidad(cuadro.destino.ancho, cuadro.destino.alto));
        if p.direccion % ALINEACION_PROFUNDIDAD != 0 || zona.fin().is_none_or(|f| f > 1 << 40) {
            return Err(argumento(format!(
                "dibujo: la profundidad en {:#x} no es múltiplo de 64 KiB o se sale de los 40 bits",
                p.direccion
            )));
        }
        if zona.cruza(&destino) {
            return Err(argumento(format!("dibujo: la profundidad {zona:x?} se cruza con el destino {destino:x?}")));
        }
        usar(zona, true, false, "la profundidad");
        escritas.push(zona);
    }
    for (n, d) in cuadro.dibujos.iter().enumerate() {
        let falla = |que: &str| Err(argumento(format!("dibujo {n} del cuadro: {que}")));
        if d.cuenta == 0 || d.cuenta % 3 != 0 {
            return falla(&format!("{} índices no son triángulos enteros", d.cuenta));
        }
        let largo_indices = u64::from(d.cuenta) * d.ancho_indice.bytes();
        if d.indices.direccion % d.ancho_indice.bytes() != 0 || largo_indices > d.indices.largo {
            return falla(&format!("{} índices no caben alineados en {:x?}", d.cuenta, d.indices));
        }
        if (d.prueba.is_some() || d.escribir_z) && cuadro.profundidad.is_none() {
            return falla("usa profundidad y el cuadro no la tiene");
        }
        usar(d.vertices, false, false, "los vértices");
        usar(d.indices, false, false, "los índices");
        let mut leida = |s: &Superficie| -> Result<(), Fallo> {
            let zona = recursos::zona_de(s)?;
            if escritas.iter().any(|e| e.cruza(&zona)) {
                return Err(argumento(format!(
                    "dibujo {n} del cuadro: la textura {zona:x?} se cruza con lo que el cuadro escribe"
                )));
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
                sombreadores::comprobar(&p.vertices, false)?;
                sombreadores::comprobar(&p.pixeles, true)?;
                if p.pixeles.parametros > p.vertices.parametros {
                    return falla("el sombreador de píxeles lee más parámetros de los que da el de vértices");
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

/// Traduce un cuadro ya comprobado con `usos`. `incluidos` es la dirección de la
/// página de sombreadores y `tablas`, la de la memoria donde se va a copiar
/// `Compuesto::tablas` (múltiplo de 256).
pub fn componer(cuadro: &Cuadro, chip: Chip, incluidos: u64, tablas: u64) -> Result<Compuesto, Fallo> {
    let mut c = Compositor { ordenes: Vec::new(), tablas: Vec::new(), base: tablas, incluidos, chip, cuadro };
    estado::empezar(&mut c.ordenes, chip);
    estado::destino(&mut c.ordenes, chip.familia(), &cuadro.destino);
    if let Some(p) = &cuadro.profundidad {
        estado::profundidad(&mut c.ordenes, chip, p.direccion, cuadro.destino.ancho, cuadro.destino.alto);
    }
    c.limpiar()?;
    for d in &cuadro.dibujos {
        c.dibujar(d)?;
        if c.ordenes.len() > ORDENES_MAXIMAS || c.tablas.len() * 4 > TABLAS_MAXIMAS {
            return Err(argumento("dibujo: el cuadro es demasiado grande"));
        }
    }
    estado::terminar(&mut c.ordenes);
    Ok(Compuesto { ordenes: c.ordenes, tablas: c.tablas })
}

struct Compositor<'a> {
    ordenes: Vec<u32>,
    tablas: Vec<u32>,
    base: u64,
    incluidos: u64,
    chip: Chip,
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

    fn escribir(&mut self, palabra: usize, valores: &[u32]) {
        for (destino, &valor) in self.tablas.iter_mut().skip(palabra).zip(valores) {
            *destino = valor;
        }
    }

    /// Llena color y profundidad con un triángulo que cubre toda la superficie.
    fn limpiar(&mut self) -> Result<(), Fallo> {
        let cuadro = self.cuadro;
        if cuadro.limpiar.is_none() && cuadro.limpiar_z.is_none() {
            return Ok(());
        }
        let z = match cuadro.limpiar_z {
            Some(_) if cuadro.profundidad.is_none() => {
                return Err(argumento("dibujo: se pide limpiar la profundidad y el cuadro no la tiene"));
            }
            Some(z) if !(0.0..=1.0).contains(&z) => {
                return Err(argumento(format!("dibujo: profundidad de limpieza {z} fuera de 0 a 1")));
            }
            Some(z) => z,
            None => 0.0,
        };
        const INDICES: usize = 3 * LARGO_VERTICE as usize;
        let t = self.apartar(INDICES + 6);
        for (n, (x, y)) in [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)].into_iter().enumerate() {
            let v = Vertice { posicion: [x, y, z, 1.0], color: [1.0; 4], textura: [0.0; 2] };
            self.escribir(t + n * 10, &v.palabras());
        }
        self.escribir(t + INDICES / 4, &[1 << 16, 2]);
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

    fn tabla(
        &mut self,
        d: &Llamada,
        paso: u32,
        textura: Option<&Textura>,
        propios: &[Recurso],
    ) -> Result<u64, Fallo> {
        let familia = self.chip.familia();
        let mut largo = TABLA_PROPIOS;
        let mut valores: Vec<(u32, Vec<u32>)> = Vec::new();
        for r in propios {
            let v = match &r.valor {
                ValorRecurso::Bufer { zona, paso } => recursos::bufer(familia, *zona, *paso)?.to_vec(),
                ValorRecurso::Textura(s) => recursos::textura(s)?.to_vec(),
                ValorRecurso::Muestreador { filtro, borde } => recursos::muestreador(familia, *filtro, *borde).to_vec(),
                ValorRecurso::Direccion(z) => vec![z.direccion as u32, (z.direccion >> 32) as u32],
                ValorRecurso::Constantes(c) if c.len() <= (TABLA_MAXIMA / 4) as usize => c.clone(),
                ValorRecurso::Constantes(_) => return Err(argumento("dibujo: demasiadas constantes")),
            };
            let fin = u64::from(r.desplazamiento) + v.len() as u64 * 4;
            if r.desplazamiento < TABLA_PROPIOS || r.desplazamiento % 4 != 0 || fin > u64::from(TABLA_MAXIMA) {
                return Err(argumento(format!(
                    "dibujo: recurso propio en {:#x} con {} palabras: va alineado a 4 entre {TABLA_PROPIOS:#x} y {TABLA_MAXIMA:#x}",
                    r.desplazamiento,
                    v.len()
                )));
            }
            largo = largo.max(fin as u32);
            valores.push((r.desplazamiento, v));
        }
        let t = self.apartar(largo as usize);
        self.escribir(t + TABLA_VERTICES / 4, &recursos::bufer(familia, d.vertices, paso)?);
        if let Some(x) = textura {
            self.escribir(t + TABLA_MUESTREADOR / 4, &recursos::muestreador(familia, x.filtro, x.borde));
            self.escribir(t + TABLA_TEXTURA / 4, &recursos::textura(&x.superficie)?);
        }
        self.escribir(t + TABLA_MATRIZ / 4, &d.matriz.map(f32::to_bits));
        self.escribir(t + TABLA_COLOR / 4, &d.color.map(f32::to_bits));
        for (byte, v) in &valores {
            self.escribir(t + *byte as usize / 4, v);
        }
        Ok(self.direccion(t))
    }

    fn dibujar(&mut self, d: &Llamada) -> Result<(), Fallo> {
        let Some(recorte) = self.recorte(d) else { return Ok(()) };
        let familia = self.chip.familia();
        let base = self.incluidos;
        let incluido = |i: Incluido| -> Programa { i.programa(familia, base) };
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
        estado::programas(&mut self.ordenes, &vertices, &pixeles, tabla);
        estado::salida(&mut self.ordenes, self.chip, d, pixeles.descarta);
        self.ventana(d)?;
        let o = &mut self.ordenes;
        estado::recorte(o, recorte);
        poner(o, pm4::INDICE_DE_TIPO, &[u32::from(d.ancho_indice == AnchoIndice::Bits32)]);
        let caben = u32::try_from(d.indices.largo / d.ancho_indice.bytes()).unwrap_or(u32::MAX);
        // Los índices los busca el DMA del procesador de vértices.
        let en = d.indices.direccion;
        poner(o, pm4::DIBUJAR_INDICES, &[caben, en as u32, (en >> 32) as u32, d.cuenta, 0]);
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

    fn ventana(&mut self, d: &Llamada) -> Result<(), Fallo> {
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
            return Err(argumento(format!("dibujo: ventana {v:?} fuera de -16384 a 16384 o con profundidad fuera de 0 a 1")));
        }
        estado::ventana(&mut self.ordenes, v);
        Ok(())
    }
}
