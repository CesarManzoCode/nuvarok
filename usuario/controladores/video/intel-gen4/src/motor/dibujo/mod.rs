//! El dibujo con las unidades 3D: mezclar, escalar y convertir de las
//! operaciones 2D, y los cuadros de los programas (`dibujar`).
//!
//! Los sombreadores van en binario para cada generación, con su fuente GLSL y
//! la herramienta que los compila en `sombreadores/`. Cada trabajo escribe su
//! estado (sombreadores incluidos) en una hoja de 64 KiB de su contexto, una
//! por lote.
//!
//! Las operaciones del servicio van en gen 4 y 5 por el contexto del módulo,
//! sobre la GGTT; desde gen 6, en un espacio propio del módulo (`INTERNO`)
//! donde se mapea cada búfer que tocan.

mod estado;
mod gen45;
mod gen6;
mod gen7;
mod gen8;
#[path = "../../../sombreadores/tabla.rs"]
mod tabla;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::cuadro::{
    Borde, Comparacion, Cuadro, Descarte, Filtro, IDENTIDAD, LARGO_VERTICE, Llamada, Mezcla, Rectangulo, Sombreado, Textura,
    Ventana,
};
use controlador::familias::video::tipos::{Formato, INICIO_CLIENTE, Operacion2d, Que2d, Superficie, Zona2d};
use controlador::pci::dma;
use controlador::{Causa, Fallo};

use self::estado::*;
use super::contexto::Contexto;
use super::ordenes::{self, Clase};
use super::{DEL_MODULO, Motores, PLAZO_US};
use crate::chip::Plataforma;
use crate::memoria::{Bufers, PAGINA};
use crate::mmio::Mmio;

/// El espacio del módulo para sus propios dibujos (gen 6 en adelante).
pub const INTERNO: u32 = u32::MAX - 1;
/// Dónde quedan las hojas de estado en un espacio propio.
const HOJAS_EN_CLIENTE: u64 = 0x0200_0000;
/// Una hoja por cada lote que un contexto puede tener a la vez.
const HOJAS: u64 = 4;
const LADO: u32 = 8192;

const COLOR: usize = 0;
const TEXTURA: usize = 1;
const OPACA: usize = 2;
const BT601: usize = 3;
const BT709: usize = 4;

/// Dónde está cada sombreador de un programa en el código de su generación y
/// lo que su estado tiene que decir de él (lo escribe `generar.py`).
#[allow(dead_code)]
pub struct Programa {
    pub vs: u32,
    pub vs_grf: u32,
    pub vs_datos: u32,
    pub vs_lee: u32,
    pub vs_entrada: u32,
    pub vs_constantes: u32,
    pub clip: u32,
    pub clip_grf: u32,
    pub clip_datos: u32,
    pub clip_lee: u32,
    pub clip_entrada: u32,
    pub sf: u32,
    pub sf_grf: u32,
    pub sf_datos: u32,
    pub sf_lee: u32,
    pub sf_entrada: u32,
    pub ps: u32,
    pub ps_grf: u32,
    pub ps_datos: u32,
    pub ps_lee: u32,
}

pub struct Paquete {
    pub codigo: &'static [u8],
    pub programas: [Programa; 5],
}

impl Paquete {
    fn programa(&self, cual: usize) -> Result<&Programa, Fallo> {
        self.programas.get(cual).ok_or_else(|| Fallo::protocolo(format!("no hay programa {}", cual)))
    }
}

fn paquete(p: Plataforma) -> &'static Paquete {
    match p {
        Plataforma::I965 => &tabla::GEN4,
        Plataforma::G4x => &tabla::GEN45,
        Plataforma::Ironlake => &tabla::GEN5,
        Plataforma::SandyBridge => &tabla::GEN6,
        Plataforma::IvyBridge | Plataforma::Valleyview | Plataforma::Haswell => &tabla::GEN7,
        Plataforma::Broadwell | Plataforma::Cherryview => &tabla::GEN8,
    }
}

/// Las hojas de estado de un contexto.
#[derive(Clone, Copy)]
pub(super) struct Hojas {
    bufer: u32,
    cpu: usize,
    /// Dónde las ve el motor.
    direccion: u64,
}

fn argumento(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

fn dentro(z: &Zona2d, ancho: u32, alto: u32) -> Result<(), Fallo> {
    let cabe = z.x.checked_add(z.ancho).is_some_and(|f| f <= ancho) && z.y.checked_add(z.alto).is_some_and(|f| f <= alto);
    if cabe {
        Ok(())
    } else {
        Err(argumento(format!("la zona {}×{} en ({}, {}) se sale de la superficie de {}×{}", z.ancho, z.alto, z.x, z.y, ancho, alto)))
    }
}

/// El formato con el que se escribe o se lee una imagen RGB y si trae alfa.
fn rgb(f: Formato) -> Result<(u32, bool), Fallo> {
    Ok(match f {
        Formato::Xrgb8888 => (B8G8R8A8, false),
        Formato::Argb8888 => (B8G8R8A8, true),
        Formato::Xbgr8888 => (R8G8B8A8, false),
        Formato::Abgr8888 => (R8G8B8A8, true),
        Formato::Xrgb2101010 => (B10G10R10A2, false),
        Formato::Argb2101010 => (B10G10R10A2, true),
        Formato::Xbgr2101010 => (R10G10B10A2, false),
        Formato::Abgr2101010 => (R10G10B10A2, true),
        Formato::Rgb565 => (B5G6R5, false),
        otro => return Err(Fallo::no_soportado(&format!("dibujar con imágenes {:?}", otro))),
    })
}

/// Un vértice de los sombreadores incluidos, con color blanco.
fn vertice(x: f32, y: f32, u: f32, v: f32) -> [f32; 10] {
    [x, y, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, u, v]
}

fn constantes(matriz: &[f32; 16], tinte: [f32; 4]) -> [u32; 24] {
    let mut c = [0; 24];
    for (a, b) in c.iter_mut().zip(matriz.iter().chain(&tinte)) {
        *a = b.to_bits();
    }
    c
}

/// Los códigos de `3D_Compare_Function`, que no siguen el orden del servicio.
fn comparacion(c: Comparacion) -> u32 {
    match c {
        Comparacion::Siempre => 0,
        Comparacion::Nunca => 1,
        Comparacion::Menor => 2,
        Comparacion::Igual => 3,
        Comparacion::MenorIgual => 4,
        Comparacion::Mayor => 5,
        Comparacion::Distinto => 6,
        Comparacion::MayorIgual => 7,
    }
}

/// Los bytes que toca una superficie de un cuadro.
fn tramo(s: &Superficie) -> (u64, u64) {
    (s.direccion, s.direccion.saturating_add(u64::from(s.paso) * u64::from(s.alto)))
}

fn cruzan(a: (u64, u64), b: (u64, u64)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Una superficie de un cuadro, comprobada.
fn de_cuadro(s: &Superficie, alcance: u64) -> Result<(Imagen, bool), Fallo> {
    if s.ancho == 0 || s.alto == 0 || s.ancho > LADO || s.alto > LADO || s.paso < s.ancho * 4 || s.paso % 64 != 0 {
        return Err(argumento(format!("dibujo: superficie de {}×{} con paso {}", s.ancho, s.alto, s.paso)));
    }
    if s.direccion % 64 != 0 || tramo(s).1 > alcance {
        return Err(argumento(format!("dibujo: superficie en {:#x}, fuera del espacio o sin alinear", s.direccion)));
    }
    let (formato, alfa) = rgb(Formato::from(s.formato))?;
    Ok((Imagen { direccion: s.direccion, ancho: s.ancho, alto: s.alto, paso: s.paso, formato }, alfa))
}

/// Toda la superficie como encuadre y recorte.
fn entero(i: &Imagen) -> (Encuadre, Recorte) {
    (
        Encuadre { x: 0.0, y: 0.0, ancho: i.ancho as f32, alto: i.alto as f32, z_cerca: 0.0, z_lejos: 1.0 },
        Recorte { x0: 0, y0: 0, x1: i.ancho.saturating_sub(1), y1: i.alto.saturating_sub(1) },
    )
}

fn encuadre(v: &Option<Ventana>, todo: Encuadre) -> Result<Option<Encuadre>, Fallo> {
    let Some(v) = v else { return Ok(Some(todo)) };
    let lados = [v.x, v.y, v.x + v.ancho, v.y + v.alto];
    let en_rango = lados.iter().all(|l| l.is_finite() && (-16384.0..=16384.0).contains(l));
    let z = (0.0..=1.0).contains(&v.z_cerca) && (0.0..=1.0).contains(&v.z_lejos);
    if !en_rango || !z {
        return Err(argumento(format!("dibujo: ventana fuera de rango: {:?}", v)));
    }
    Ok((v.ancho > 0.0 && v.alto > 0.0).then_some(Encuadre {
        x: v.x,
        y: v.y,
        ancho: v.ancho,
        alto: v.alto,
        z_cerca: v.z_cerca,
        z_lejos: v.z_lejos,
    }))
}

fn recorte(r: &Option<Rectangulo>, todo: Recorte) -> Option<Recorte> {
    let Some(r) = r else { return Some(todo) };
    if r.ancho == 0 || r.alto == 0 || r.x > todo.x1 || r.y > todo.y1 {
        return None;
    }
    Some(Recorte {
        x0: r.x,
        y0: r.y,
        x1: r.x.saturating_add(r.ancho - 1).min(todo.x1),
        y1: r.y.saturating_add(r.alto - 1).min(todo.y1),
    })
}

/// El dibujo que limpia el destino y la profundidad: un triángulo que cubre
/// toda la superficie.
fn limpieza(destino: &Imagen, color: Option<[f32; 4]>, z: Option<f32>) -> Dibujado {
    let c = color.unwrap_or([0.0; 4]);
    let z_valor = z.unwrap_or(0.0).clamp(0.0, 1.0);
    let punto = |x: f32, y: f32| [x, y, z_valor, 1.0, c[0], c[1], c[2], c[3], 0.0, 0.0];
    let (todo, completo) = entero(destino);
    Dibujado {
        programa: COLOR,
        texturas: Vec::new(),
        bilineal: false,
        borde: ESTIRAR,
        vertices: Vertices::Propios(alloc::vec![punto(-1.0, -1.0), punto(3.0, -1.0), punto(-1.0, 3.0)]),
        indices: None,
        cuenta: 3,
        constantes: constantes(&IDENTIDAD, [1.0; 4]),
        mezcla: Mezcla::Ninguna,
        profundidad: z.map(|_| (comparacion(Comparacion::Siempre), true)),
        color: color.is_some(),
        descarte: SIN_DESCARTE,
        encuadre: todo,
        recorte: completo,
    }
}

/// Un dibujo de un cuadro, comprobado y resuelto. `None` si no toca nada.
fn de_llamada(
    n: usize,
    d: &Llamada,
    destino: &Imagen,
    escritas: &[(u64, u64)],
    con_z: bool,
    alcance: u64,
) -> Result<Option<Dibujado>, Fallo> {
    let falla = |que: String| argumento(format!("dibujo {} del cuadro: {}", n, que));
    if d.cuenta == 0 || d.cuenta % 3 != 0 {
        return Err(falla(format!("{} índices no son triángulos enteros", d.cuenta)));
    }
    let ancho_indice = d.ancho_indice.bytes();
    if d.indices.direccion % ancho_indice != 0 || u64::from(d.cuenta) * ancho_indice > d.indices.largo {
        return Err(falla(format!("{} índices de {} bytes no caben alineados", d.cuenta, ancho_indice)));
    }
    if d.vertices.largo < u64::from(LARGO_VERTICE) {
        return Err(falla(String::from("no hay ni un vértice")));
    }
    if d.vertices.fin().is_none_or(|f| f > alcance) || d.indices.fin().is_none_or(|f| f > alcance) {
        return Err(falla(String::from("vértices o índices fuera del espacio")));
    }
    if (d.prueba.is_some() || d.escribir_z) && !con_z {
        return Err(falla(String::from("usa profundidad y el cuadro no la tiene")));
    }
    let textura = |t: &Textura| -> Result<(Imagen, bool), Fallo> {
        let tramo_leido = tramo(&t.superficie);
        if escritas.iter().any(|&e| cruzan(e, tramo_leido)) {
            return Err(falla(String::from("la textura se cruza con lo que el cuadro escribe")));
        }
        de_cuadro(&t.superficie, alcance)
    };
    let (programa, texturas, filtro, borde) = match &d.sombreado {
        Sombreado::Color => (COLOR, Vec::new(), Filtro::Vecino, Borde::Estirar),
        Sombreado::Textura(t) => {
            let (i, _) = textura(t)?;
            (OPACA, alloc::vec![i], t.filtro, t.borde)
        }
        Sombreado::TexturaAlfa(t) => {
            // Sin canal alfa en la textura, su alfa es 1.
            let (i, alfa) = textura(t)?;
            (if alfa { TEXTURA } else { OPACA }, alloc::vec![i], t.filtro, t.borde)
        }
        Sombreado::Propios(_) => {
            return Err(Fallo::no_soportado("sombreadores propios: el contrato del servicio es para otra clase de gráfica"));
        }
    };
    let (todo, completo) = entero(destino);
    let (Some(encuadre), Some(recorte)) = (encuadre(&d.ventana, todo)?, recorte(&d.recorte, completo)) else {
        return Ok(None);
    };
    let profundidad = match d.prueba {
        Some(c) => Some((comparacion(c), d.escribir_z)),
        None => d.escribir_z.then_some((comparacion(Comparacion::Siempre), true)),
    };
    Ok(Some(Dibujado {
        programa,
        texturas,
        bilineal: filtro == Filtro::Bilineal,
        borde: match borde {
            Borde::Repetir => REPETIR,
            Borde::Espejo => ESPEJO,
            Borde::Estirar => ESTIRAR,
        },
        vertices: Vertices::Ajenos { direccion: d.vertices.direccion, largo: d.vertices.largo },
        indices: Some(Indices { direccion: d.indices.direccion, ancho: ancho_indice as u32 }),
        cuenta: d.cuenta,
        constantes: constantes(&d.matriz, d.color),
        mezcla: d.mezcla,
        profundidad,
        color: d.escribir_color,
        descarte: match d.descarte {
            Descarte::Ninguno => SIN_DESCARTE,
            Descarte::Frontales => DESCARTAR_FRONTALES,
            Descarte::Traseras => DESCARTAR_TRASERAS,
        },
        encuadre,
        recorte,
    }))
}

impl Motores {
    /// Las hojas de un contexto, creándolas la primera vez.
    fn hojas(&mut self, regs: &Mmio, bufers: &mut Bufers, contexto: u32) -> Result<Hojas, Fallo> {
        if let Some(h) = self.hojas.get(&contexto) {
            return Ok(*h);
        }
        if contexto == INTERNO && !self.contextos.contains_key(&INTERNO) {
            let c = Contexto::de_cliente(&self.chip, regs, bufers, INTERNO)?;
            self.contextos.insert(INTERNO, c);
        }
        let (bufer, ggtt) = bufers.interno(regs, HOJAS * u64::from(BYTES_HOJA))?;
        let preparar = (|| -> Result<u64, Fallo> {
            if self.chip.generacion() < 6 {
                return Ok(ggtt);
            }
            let paginas = bufers.dar(bufer)?.paginas.clone();
            self.espacio(contexto)?.mapear(regs, bufers, HOJAS_EN_CLIENTE, &paginas, true)?;
            Ok(HOJAS_EN_CLIENTE)
        })();
        let r = preparar.and_then(|direccion| Ok(Hojas { bufer, cpu: bufers.dar_mut(bufer)?.cpu()?, direccion }));
        match r {
            Ok(h) => {
                self.hojas.insert(contexto, h);
                Ok(h)
            }
            Err(f) => {
                let _ = bufers.destruir(regs, bufer);
                Err(f)
            }
        }
    }

    /// Las hojas de un cliente que se cerró.
    pub(super) fn soltar_hojas(&mut self, regs: &Mmio, bufers: &mut Bufers, contexto: u32) {
        if let Some(h) = self.hojas.remove(&contexto) {
            let _ = bufers.destruir(regs, h.bufer);
        }
    }

    /// Escribe el estado de un trabajo en su hoja, arma el lote y lo manda.
    fn mandar_dibujo(&mut self, regs: &Mmio, bufers: &mut Bufers, contexto: u32, t: &Trabajo) -> Result<u64, Fallo> {
        let hojas = self.hojas(regs, bufers, contexto)?;
        let i = self.indice(Clase::Dibujo)?;
        // La hoja es la del lote que toca: nadie puede estar leyéndola.
        let hueco = self.hueco(contexto)?;
        if let Some(anterior) = hueco.ocupado {
            self.esperar_hueco(regs, anterior)?;
        }
        let desde = hueco.indice as u64 * u64::from(BYTES_HOJA);
        let mut hoja = Hoja::nueva(hojas.cpu + desde as usize, hojas.direccion + desde);
        let plataforma = self.chip.plataforma;
        let paquete = paquete(plataforma);
        hoja.codigo(paquete.codigo)?;
        let mut c = Vec::new();
        match self.chip.generacion() {
            4 | 5 => gen45::emitir(&mut c, &mut hoja, plataforma, paquete, t)?,
            6 => gen6::emitir(&mut c, &mut hoja, paquete, t)?,
            7 => gen7::emitir(&mut c, &mut hoja, plataforma, paquete, t)?,
            _ => gen8::emitir(&mut c, &mut hoja, paquete, t)?,
        }
        dma::barrera();
        self.enviar(regs, bufers, i, contexto, &c)
    }

    /// Espera lo último que `contexto` mandó a los motores de `clase`.
    pub(super) fn esperar_motor(&mut self, regs: &Mmio, clase: Clase, contexto: u32) -> Result<(), Fallo> {
        let ultimo = self
            .motores
            .iter()
            .filter(|m| m.clase == clase)
            .find_map(|m| m.pendientes.iter().rev().find(|p| p.contexto == contexto).map(|p| p.trabajo));
        match ultimo {
            Some(t) => self.esperar(regs, t, PLAZO_US),
            None => Ok(()),
        }
    }

    /// Dónde ve un búfer un dibujo del módulo: en la GGTT (gen 4 y 5) o en el
    /// espacio `INTERNO`, donde se mapea la primera vez. `None` si ya no queda
    /// hueco en ese espacio.
    fn mapear_interno(&mut self, regs: &Mmio, bufers: &mut Bufers, bufer: u32) -> Result<Option<u64>, Fallo> {
        if self.chip.generacion() < 6 {
            return Ok(Some(bufers.dar(bufer)?.direccion));
        }
        if let Some((&d, _)) = self.internos.iter().find(|(_, v)| v.0 == bufer) {
            return Ok(Some(d));
        }
        self.hojas(regs, bufers, INTERNO)?;
        let paginas = bufers.dar(bufer)?.paginas.clone();
        let largo = paginas.len() as u64 * PAGINA;
        let alcance = self.espacio(INTERNO)?.alcance();
        let mut direccion = INICIO_CLIENTE;
        for (&d, &(_, n)) in &self.internos {
            if direccion.saturating_add(largo) <= d {
                break;
            }
            direccion = d.saturating_add(n);
        }
        if direccion.saturating_add(largo) > alcance {
            return Ok(None);
        }
        self.espacio(INTERNO)?.mapear(regs, bufers, direccion, &paginas, true)?;
        self.internos.insert(direccion, (bufer, largo));
        Ok(Some(direccion))
    }

    /// Las direcciones de los dos búferes de un dibujo del módulo. Si el espacio
    /// se llenó, se vacía entero y se mapean los dos de nuevo.
    fn direcciones_internas(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        uno: u32,
        otro: u32,
    ) -> Result<(u64, u64), Fallo> {
        for _ in 0..2 {
            let a = self.mapear_interno(regs, bufers, uno)?;
            let b = self.mapear_interno(regs, bufers, otro)?;
            if let (Some(a), Some(b)) = (a, b) {
                return Ok((a, b));
            }
            self.esperar_motor(regs, Clase::Dibujo, INTERNO)?;
            for d in core::mem::take(&mut self.internos).into_keys() {
                self.espacio(INTERNO)?.desmapear(regs, bufers, d)?;
            }
        }
        Err(Fallo::nuevo(Causa::Lleno, "las dos imágenes no caben en el espacio de dibujo"))
    }

    /// Antes de destruir un búfer: se quita del espacio del módulo.
    pub fn olvidar_bufer(&mut self, regs: &Mmio, bufers: &Bufers, bufer: u32) -> Result<(), Fallo> {
        let suyas: Vec<u64> = self.internos.iter().filter(|(_, v)| v.0 == bufer).map(|(&d, _)| d).collect();
        if suyas.is_empty() {
            return Ok(());
        }
        // Si falla, el motor ya se reinició y nada lo está leyendo.
        let _ = self.esperar_motor(regs, Clase::Dibujo, INTERNO);
        for d in suyas {
            self.internos.remove(&d);
            self.espacio(INTERNO)?.desmapear(regs, bufers, d)?;
        }
        Ok(())
    }

    /// Mezclar, escalar y convertir de las operaciones 2D del servicio.
    pub(super) fn operar_dibujo(&mut self, regs: &Mmio, bufers: &mut Bufers, o: &Operacion2d) -> Result<u64, Fallo> {
        let (destino, _, paso_destino) = bufers.forma(o.destino)?;
        let (origen, _, paso_origen) = bufers.forma(o.origen)?;
        let (formato_destino, _) = rgb(destino.formato)?;
        dentro(&o.hasta, destino.ancho, destino.alto)?;
        dentro(&o.desde, origen.ancho, origen.alto)?;
        let mut desde = o.desde;
        let mut hasta = o.hasta;
        if !matches!(o.que, Que2d::Escalar { .. }) {
            // Sin escalar: lo que quepa en las dos zonas.
            desde.ancho = desde.ancho.min(hasta.ancho);
            desde.alto = desde.alto.min(hasta.alto);
            hasta.ancho = desde.ancho;
            hasta.alto = desde.alto;
        }
        if hasta.ancho == 0 || hasta.alto == 0 || desde.ancho == 0 || desde.alto == 0 {
            let i = self.indice_copias()?;
            return self.enviar(regs, bufers, i, DEL_MODULO, &[ordenes::NADA]);
        }
        // Lo que el motor de copia tenga pendiente va antes.
        self.esperar_motor(regs, Clase::Copias, DEL_MODULO)?;

        let croma = origen.formato.con_croma();
        let mut bufer_origen = o.origen;
        let (mut ancho_origen, mut alto_origen, mut paso) = (origen.ancho, origen.alto, paso_origen);
        if o.origen == o.destino {
            // El motor de dibujo no puede leer lo que está escribiendo: la zona
            // de origen se saca antes a otro búfer.
            let paso_medio = (desde.ancho * origen.formato.bytes()).next_multiple_of(256);
            let (medio, direccion) = self.bufer_de_paso(regs, bufers, u64::from(paso_medio) * u64::from(desde.alto))?;
            let (_, direccion_origen, _) = bufers.forma(o.origen)?;
            let bytes = origen.formato.bytes();
            let de = ordenes::Plana { direccion: direccion_origen, paso: paso_origen, bytes };
            let a = ordenes::Plana { direccion, paso: paso_medio, bytes };
            let mut c = Vec::new();
            ordenes::copiar(
                &mut c,
                self.chip.generacion() >= 8,
                &a,
                (0, 0),
                &de,
                (desde.x, desde.y),
                (desde.ancho, desde.alto),
                ordenes::ESCRIBIR_RGB | ordenes::ESCRIBIR_ALFA,
            )?;
            let i = self.indice_copias()?;
            let t = self.enviar(regs, bufers, i, DEL_MODULO, &c)?;
            self.esperar(regs, t, PLAZO_US)?;
            bufer_origen = medio;
            (ancho_origen, alto_origen, paso) = (desde.ancho, desde.alto, paso_medio);
            (desde.x, desde.y) = (0, 0);
        }

        let (direccion_destino, direccion_origen) = self.direcciones_internas(regs, bufers, o.destino, bufer_origen)?;
        let imagen = |direccion: u64, ancho: u32, alto: u32, formato: u32| Imagen { direccion, ancho, alto, paso, formato };
        let (programa, texturas) = if croma {
            let (luma, color) = if origen.formato == Formato::Nv12 { (R8, R8G8) } else { (R16, R16G16) };
            // La crominancia va detrás de la luminancia, a la mitad.
            let segunda = direccion_origen + u64::from(paso) * u64::from(alto_origen);
            // BT.601 en definición estándar y BT.709 desde 720 líneas.
            let programa = if alto_origen < 720 { BT601 } else { BT709 };
            let planos = alloc::vec![
                imagen(direccion_origen, ancho_origen, alto_origen, luma),
                imagen(segunda, ancho_origen.div_ceil(2), alto_origen.div_ceil(2), color),
            ];
            (programa, planos)
        } else {
            let (formato, alfa) = rgb(origen.formato)?;
            let programa = if alfa { TEXTURA } else { OPACA };
            (programa, alloc::vec![imagen(direccion_origen, ancho_origen, alto_origen, formato)])
        };
        let (bilineal, alfa, mezcla) = match o.que {
            Que2d::Escalar { bilineal } => (bilineal, 1.0, Mezcla::Ninguna),
            // Mezclar con alfa premultiplicado: la opacidad global multiplica
            // los cuatro canales.
            Que2d::Mezclar { alfa } => (croma, f32::from(alfa) / 255.0, Mezcla::Premultiplicada),
            _ => (croma, 1.0, Mezcla::Ninguna),
        };
        let u0 = desde.x as f32 / ancho_origen as f32;
        let v0 = desde.y as f32 / alto_origen as f32;
        let u1 = (desde.x + desde.ancho) as f32 / ancho_origen as f32;
        let v1 = (desde.y + desde.alto) as f32 / alto_origen as f32;
        let vertices = alloc::vec![
            vertice(-1.0, -1.0, u0, v0),
            vertice(1.0, -1.0, u1, v0),
            vertice(-1.0, 1.0, u0, v1),
            vertice(-1.0, 1.0, u0, v1),
            vertice(1.0, -1.0, u1, v0),
            vertice(1.0, 1.0, u1, v1),
        ];
        let t = Trabajo {
            destino: Imagen {
                direccion: direccion_destino,
                ancho: destino.ancho,
                alto: destino.alto,
                paso: paso_destino,
                formato: formato_destino,
            },
            profundidad: None,
            dibujos: alloc::vec![Dibujado {
                programa,
                texturas,
                bilineal,
                borde: ESTIRAR,
                vertices: Vertices::Propios(vertices),
                indices: None,
                cuenta: 6,
                constantes: constantes(&IDENTIDAD, [alfa; 4]),
                mezcla,
                profundidad: None,
                color: true,
                descarte: SIN_DESCARTE,
                encuadre: Encuadre {
                    x: hasta.x as f32,
                    y: hasta.y as f32,
                    ancho: hasta.ancho as f32,
                    alto: hasta.alto as f32,
                    z_cerca: 0.0,
                    z_lejos: 1.0,
                },
                recorte: Recorte {
                    x0: hasta.x,
                    y0: hasta.y,
                    x1: hasta.x + hasta.ancho - 1,
                    y1: hasta.y + hasta.alto - 1,
                },
            }],
        };
        let contexto = if self.chip.generacion() >= 6 { INTERNO } else { DEL_MODULO };
        self.mandar_dibujo(regs, bufers, contexto, &t)
    }

    /// Un cuadro de un programa, en su espacio.
    pub fn dibujar(&mut self, regs: &Mmio, bufers: &mut Bufers, cliente: u32, q: &Cuadro) -> Result<u64, Fallo> {
        if cliente == INTERNO {
            return Err(argumento(format!("no hay cliente {}", cliente)));
        }
        let alcance = self.espacio(cliente)?.alcance();
        let (destino, _) = de_cuadro(&q.destino, alcance)?;
        let mut escritas = alloc::vec![tramo(&q.destino)];
        let profundidad = match &q.profundidad {
            Some(p) => {
                let paso = u64::from(destino.ancho.next_multiple_of(32)) * 4;
                let largo = paso * u64::from(destino.alto.next_multiple_of(32));
                let zona = (p.direccion, p.direccion.saturating_add(largo));
                if p.direccion % 0x1_0000 != 0 || zona.1 > alcance || escritas.iter().any(|&e| cruzan(e, zona)) {
                    return Err(argumento(format!("dibujo: la profundidad en {:#x} no sirve para este destino", p.direccion)));
                }
                escritas.push(zona);
                Some(p.direccion)
            }
            None => None,
        };
        if q.limpiar_z.is_some() && profundidad.is_none() {
            return Err(argumento(String::from("dibujo: se limpia una profundidad que el cuadro no tiene")));
        }
        let mut dibujos = Vec::new();
        if q.limpiar.is_some() || q.limpiar_z.is_some() {
            dibujos.push(limpieza(&destino, q.limpiar, q.limpiar_z));
        }
        for (n, d) in q.dibujos.iter().enumerate() {
            if let Some(d) = de_llamada(n, d, &destino, &escritas, profundidad.is_some(), alcance)? {
                dibujos.push(d);
            }
        }
        let mut valla = None;
        // Un cuadro con muchos dibujos va en varios trabajos seguidos.
        for tanda in dibujos.chunks(DIBUJOS_POR_TRABAJO) {
            let t = Trabajo { destino, profundidad, dibujos: tanda.to_vec() };
            valla = Some(self.mandar_dibujo(regs, bufers, cliente, &t)?);
        }
        match valla {
            Some(v) => Ok(v),
            None => {
                let i = self.indice(Clase::Dibujo)?;
                self.enviar(regs, bufers, i, cliente, &[ordenes::NADA])
            }
        }
    }

    /// Copia una imagen con las unidades de dibujo y mira con el procesador que
    /// haya llegado.
    pub fn probar_dibujo(&mut self, regs: &Mmio, bufers: &mut Bufers) -> Result<String, Fallo> {
        let (uno, _) = bufers.interno(regs, 64 * 256)?;
        let (otro, _) = match bufers.interno(regs, 64 * 256) {
            Ok(v) => v,
            Err(f) => {
                bufers.destruir(regs, uno)?;
                return Err(f);
            }
        };
        let r = self.dibujar_de_prueba(regs, bufers, uno, otro);
        let a = self.olvidar_bufer(regs, bufers, uno).and_then(|()| bufers.destruir(regs, uno));
        let b = self.olvidar_bufer(regs, bufers, otro).and_then(|()| bufers.destruir(regs, otro));
        let texto = r?;
        a.and(b)?;
        Ok(texto)
    }

    fn dibujar_de_prueba(&mut self, regs: &Mmio, bufers: &mut Bufers, uno: u32, otro: u32) -> Result<String, Fallo> {
        const PINTADO: u32 = 0xff33_6699;
        let origen = bufers.dar_mut(uno)?.cpu()?;
        let destino = bufers.dar_mut(otro)?.cpu()?;
        for i in 0..64 * 64usize {
            // SEGURIDAD: 64 filas de 256 bytes son los búferes enteros.
            unsafe {
                core::ptr::write_volatile((origen + i * 4) as *mut u32, PINTADO);
                core::ptr::write_volatile((destino + i * 4) as *mut u32, 0);
            }
        }
        dma::barrera();
        let imagen = |direccion: u64| Imagen { direccion, ancho: 64, alto: 64, paso: 256, formato: B8G8R8A8 };
        let (a, b) = self.direcciones_internas(regs, bufers, uno, otro)?;
        let (a, b) = (imagen(a), imagen(b));
        let (todo, completo) = entero(&b);
        let vertices = alloc::vec![
            vertice(-1.0, -1.0, 0.0, 0.0),
            vertice(1.0, -1.0, 1.0, 0.0),
            vertice(-1.0, 1.0, 0.0, 1.0),
            vertice(-1.0, 1.0, 0.0, 1.0),
            vertice(1.0, -1.0, 1.0, 0.0),
            vertice(1.0, 1.0, 1.0, 1.0),
        ];
        let t = Trabajo {
            destino: b,
            profundidad: None,
            dibujos: alloc::vec![Dibujado {
                programa: TEXTURA,
                texturas: alloc::vec![a],
                bilineal: false,
                borde: ESTIRAR,
                vertices: Vertices::Propios(vertices),
                indices: None,
                cuenta: 6,
                constantes: constantes(&IDENTIDAD, [1.0; 4]),
                mezcla: Mezcla::Ninguna,
                profundidad: None,
                color: true,
                descarte: SIN_DESCARTE,
                encuadre: todo,
                recorte: completo,
            }],
        };
        let contexto = if self.chip.generacion() >= 6 { INTERNO } else { DEL_MODULO };
        let trabajo = self.mandar_dibujo(regs, bufers, contexto, &t)?;
        self.esperar(regs, trabajo, PLAZO_US)?;
        for y in 0..64usize {
            for x in 0..64usize {
                // SEGURIDAD: dentro de las 64 filas de 256 bytes.
                let v = unsafe { core::ptr::read_volatile((destino + y * 256 + x * 4) as *const u32) };
                if v != PINTADO {
                    return Err(Fallo::protocolo(format!("en ({}, {}) quedó {:#010x} en vez de {:#010x}", x, y, v, PINTADO)));
                }
            }
        }
        Ok(String::from("una imagen dibujada con las unidades 3D llega igual"))
    }
}
