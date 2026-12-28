//! La traducción de un cuadro (`controlador::familias::video::cuadro`) a
//! paquetes PM4 y tablas de recursos.
//!
//! Cada dibujo tiene su tabla, que los sombreadores leen por `s[0:1]`:
//!
//! | Desde | Qué |
//! |---|---|
//! | 0x00 | descriptor del búfer de vértices (4 palabras) |
//! | 0x10 | en RDNA 3 y 4, descriptor del anillo de atributos (4) |
//! | 0x20 | muestreador (4) |
//! | 0x40 | textura (8) |
//! | 0x80 | matriz por columnas (16 `f32`) |
//! | 0xC0 | color del dibujo (4 `f32`) |
//! | 0x100 | recursos propios, donde diga cada uno |

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use super::estado::{self, SalidaColor};
use super::pm4::{self, Ordenes, alta, baja};
use super::rdna::{self, Rdna};
use super::recursos::{self, LADO_MAXIMO, Textura, Zona};
use super::registros::*;
use super::sombreadores::{Incluido, Programa, ProgramaGfx9 as _};
use crate::interfaz::{Falla, R, Superficie};

pub use controlador::familias::video::cuadro::{
    AnchoIndice, Comparacion, Cuadro, Descarte, IDENTIDAD, LARGO_VERTICE, Llamada, Mezcla, Profundidad, Propios, Rectangulo, Recurso,
    Sombreado, ValorRecurso, Ventana, Vertice,
};

/// Bytes que ocupa la profundidad de una superficie de `ancho` por `alto`.
pub fn largo_profundidad(ancho: u32, alto: u32) -> u64 {
    u64::from(ancho.div_ceil(estado::CASILLA)) * u64::from(alto.div_ceil(estado::CASILLA)) * estado::LARGO_CASILLA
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
const TABLA_ANILLO: usize = 0x10;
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
        let zona = Zona::nueva(p.direccion, largo_profundidad(cuadro.destino.ancho, cuadro.destino.alto));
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
/// `tablas`, la de la memoria donde se va a copiar `Compuesto::tablas`; `anillos`,
/// la de los anillos de RDNA, si los lleva.
pub fn componer(cuadro: &Cuadro, forma: estado::Forma, incluidos: u64, tablas: u64, anillos: u64) -> R<Compuesto> {
    let mut c = Compositor { ordenes: Ordenes::nueva(), tablas: Vec::new(), base: tablas, incluidos, anillos, forma, cuadro };
    estado::limpiar_graficos(&mut c.ordenes, forma, anillos);
    estado::destino(&mut c.ordenes, forma, &cuadro.destino);
    if let Some(p) = &cuadro.profundidad {
        let zona = Zona::nueva(p.direccion, 0);
        estado::profundidad(&mut c.ordenes, forma, zona, cuadro.destino.ancho, cuadro.destino.alto);
    }
    c.limpiar()?;
    for d in &cuadro.dibujos {
        c.dibujar(d)?;
    }
    estado::cerrar_graficos(&mut c.ordenes, forma);
    Ok(Compuesto { ordenes: c.ordenes.palabras, tablas: c.tablas })
}

struct Compositor<'a> {
    ordenes: Ordenes,
    tablas: Vec<u32>,
    base: u64,
    incluidos: u64,
    anillos: u64,
    forma: estado::Forma,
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

    /// `parametros`: los que exporta el programa de vértices.
    fn tabla(&mut self, d: &Llamada, paso: u32, textura: Option<&Textura>, propios: &[Recurso], parametros: u8) -> R<u64> {
        let forma = self.forma;
        let mut largo = TABLA_PROPIOS;
        let mut valores: Vec<(u32, Vec<u32>)> = Vec::new();
        for r in propios {
            let v = match &r.valor {
                ValorRecurso::Bufer { zona, paso } => recursos::bufer(forma, *zona, *paso)?.to_vec(),
                ValorRecurso::Textura(s) => recursos::textura(forma, s)?.to_vec(),
                ValorRecurso::Muestreador { filtro, borde } => recursos::muestreador(forma, *filtro, *borde).to_vec(),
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
        let anillos = self.anillos;
        let tabla = &mut self.tablas[t..];
        let mut poner = |byte: usize, v: &[u32]| tabla[byte / 4..][..v.len()].copy_from_slice(v);
        poner(TABLA_VERTICES, &recursos::bufer(forma, d.vertices, paso)?);
        if let Some(r) = forma.rdna.as_ref().filter(|r| r.con_anillos()) {
            poner(TABLA_ANILLO, &rdna::recursos::anillo(r, anillos, parametros));
        }
        if let Some(x) = textura {
            poner(TABLA_MUESTREADOR, &recursos::muestreador(forma, x.filtro, x.borde));
            poner(TABLA_TEXTURA, &recursos::textura(forma, &x.superficie)?);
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
        let incluido = |i: Incluido| i.programa(self.forma, self.incluidos);
        let (vertices, pixeles, tabla) = match &d.sombreado {
            Sombreado::Color => {
                let p = (incluido(Incluido::Vertices), incluido(Incluido::Color));
                (p.0, p.1, self.tabla(d, LARGO_VERTICE, None, &[], p.0.parametros)?)
            }
            Sombreado::Textura(t) => {
                let p = (incluido(Incluido::Vertices), incluido(Incluido::Textura));
                (p.0, p.1, self.tabla(d, LARGO_VERTICE, Some(t), &[], p.0.parametros)?)
            }
            Sombreado::TexturaAlfa(t) => {
                let p = (incluido(Incluido::Vertices), incluido(Incluido::TexturaAlfa));
                (p.0, p.1, self.tabla(d, LARGO_VERTICE, Some(t), &[], p.0.parametros)?)
            }
            Sombreado::Propios(p) => {
                let tabla = self.tabla(d, p.paso_vertices, p.textura.as_ref(), &p.recursos, p.vertices.parametros)?;
                (p.vertices, p.pixeles, tabla)
            }
        };
        let rdna = self.forma.rdna;
        match &rdna {
            Some(r) => rdna::estado::programas(&mut self.ordenes, r, &vertices, &pixeles, tabla),
            None => self.programas(&vertices, &pixeles, tabla),
        }
        self.salida(d, pixeles.descarta);
        self.ventana(d)?;
        let o = &mut self.ordenes;
        const SIN_DESPLAZAR: u32 = 1 << 31;
        let r = recorte;
        match &rdna {
            Some(k) => rdna::estado::recorte(o, k, r.x, r.y, r.ancho, r.alto),
            None => o.contexto(SC_RECORTE0, &[r.x | r.y << 16 | SIN_DESPLAZAR, (r.x + r.ancho) | (r.y + r.alto) << 16]),
        }

        let tipo_indice = rdna.map_or(VGT_TIPO_INDICE, |k: Rdna| k.tabla.lugar.vgt_tipo_indice);
        o.usuario_indice(tipo_indice, 2, if d.ancho_indice == AnchoIndice::Bits16 { 0 } else { 1 });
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
        let mascara = if d.escribir_color { 0xF } else { 0 };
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
        let caras = match d.descarte {
            Descarte::Ninguno => 0,
            Descarte::Frontales => 1,
            Descarte::Traseras => 2,
        };
        let salida = SalidaColor {
            mezcla: m,
            mascara,
            control_color: SIN_CUADROS_DOBLES | MODO_NORMAL | COPIAR,
            profundidad: z,
            control_sombreador: Z_TEMPRANA_LUEGO_TARDIA | u32::from(descarta) << 6 | DB_SIN_CUADROS_DOBLES,
            // Frontal: sentido del reloj. Los dos lados se rellenan como triángulos.
            caras: caras | 1 << 2 | 2 << 5 | 2 << 8,
        };
        let o = &mut self.ordenes;
        if let Some(r) = &self.forma.rdna {
            return rdna::estado::salida(o, r, &salida);
        }
        o.contexto(CB_MEZCLA0, &[salida.mezcla]);
        o.contexto(CB_MASCARA_DESTINO, &[salida.mascara, 0xF]);
        o.contexto(DB_CONTROL_PROFUNDIDAD, &[salida.profundidad, 1 << 16, salida.control_color, salida.control_sombreador]);
        debug_assert!(DB_CONTROL_SOMBREADOR == DB_CONTROL_PROFUNDIDAD + 3);
        o.contexto(SU_MODO, &[salida.caras]);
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
        let escalas = [sx, tx, sy, ty, v.z_lejos - v.z_cerca, v.z_cerca].map(f32::to_bits);
        // Banda de guarda: hasta dónde se pinta fuera de la ventana sin partir el
        // triángulo, dentro de los 16 bits que tiene una posición con signo.
        const POSICION_MAXIMA: f32 = 32767.0;
        let banda = |t: f32, s: f32| {
            let t = if t < 0.0 { -t } else { t };
            (POSICION_MAXIMA - t) / s
        };
        let bandas = [banda(ty, sy), 1.0, banda(tx, sx), 1.0].map(f32::to_bits);
        let o = &mut self.ordenes;
        if let Some(r) = &self.forma.rdna {
            let (menor, mayor) = if v.z_cerca <= v.z_lejos { (v.z_cerca, v.z_lejos) } else { (v.z_lejos, v.z_cerca) };
            rdna::estado::ventana(o, r, escalas, [menor, mayor].map(f32::to_bits), bandas);
            return Ok(());
        }
        o.contexto(CL_VENTANA, &escalas);
        // Centro de píxel en el medio, redondeo al par, 8 bits de fracción.
        let vertice = 1 | 2 << 1 | 5 << 3;
        o.contexto(SU_VERTICE, &[vertice, bandas[0], bandas[1], bandas[2], bandas[3]]);
        Ok(())
    }
}
