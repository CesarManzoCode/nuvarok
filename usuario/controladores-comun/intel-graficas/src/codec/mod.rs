//! Video comprimido en los motores de video de las gráficas de Intel: cada
//! códec abierto lee las cabeceras de su flujo, arma las órdenes del VDBOX,
//! escribe en cuadros propios en mosaico y la VEBOX deja el resultado lineal en
//! el búfer de quien pide. Al codificar, la VEBOX pasa el origen a mosaico y
//! VDEnc escribe el flujo. Los contextos y el envío (execlists o GuC) son los de
//! `motor.rs`; los búferes van en el espacio del módulo, cada uno en su
//! dirección de la GGTT. Cada trabajo se espera antes de volver. Declaración:
//! `docs/declaraciones/intel-graficas.md`.

mod almacen;
mod av1;
mod av1_codificar;
mod bits;
mod escrito;
mod h264;
mod h264_codificar;
mod hcp;
mod hevc;
mod hevc_codificar;
mod jpeg;
mod lote;
mod mfx;
mod mpeg2;
mod sfc;
mod superficie;
mod tasa;
mod vdenc;
mod vp8;
mod vp9;
mod vp9_codificar;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::video::codec::{CapacidadCodec, Codificado, Codificar, Decodificar, Norma, PedidoCodec, Tasa};
use controlador::familias::video::EstadoTrabajo;
use controlador::familias::video::tipos::{Formato, Operacion2d};

use self::lote::Lote;
use self::superficie::{Forma, Lineal};
use crate::chip::{Chip, Familia};
use crate::contexto::{MI_BATCH_BUFFER_END, MI_NOOP};
use crate::controlador_video::Guardado;
use crate::gt::Clase;
use crate::memoria::{Bufer, Gestor, Vista};
use crate::mmio::Mmio;
use crate::motor::Copias;

/// Los números de trabajo de video llevan este bit: no chocan con los de copias.
const TRABAJO: u64 = 1 << 62;
const CODECS: usize = 32;
/// Lo más que ocupa el flujo de un cuadro.
const FLUJO_MAXIMO: usize = 64 << 20;
/// Los cuadros codificados que un códec guarda sin que los tomen.
const SIN_TOMAR: usize = 8;

/// Cabe el peor cuadro: miles de porciones con sus listas y pesos.
const LOTE: u64 = 1 << 20;

/// Lo que un códec usa para preparar y mandar su trabajo.
pub(crate) struct Mesa<'a> {
    pub mmio: &'a Mmio,
    pub chip: &'a Chip,
    pub gestor: &'a mut Gestor,
    pub motores: &'a mut Copias,
    /// El VDBOX del códec en curso.
    pub motor: usize,
    /// El lote de los trabajos de video, el mismo para todos.
    lote: (&'a Bufer, &'a Vista),
}

impl Mesa<'_> {
    pub fn crear(&mut self, bytes: u64) -> Result<Bufer, Fallo> {
        let b = self.gestor.crear(self.mmio, bytes, true)?;
        if let Err(f) = self.motores.mapear_modulo(self.gestor, &b) {
            self.gestor.soltar(self.mmio, b);
            return Err(f);
        }
        Ok(b)
    }

    pub fn soltar(&mut self, b: Bufer) {
        self.motores.desmapear_modulo(self.gestor, &b);
        self.gestor.soltar(self.mmio, b);
    }

    /// Que `sitio` tenga un búfer de al menos `bytes`; devuelve su dirección.
    pub fn asegurar(&mut self, sitio: &mut Option<Bufer>, bytes: u64) -> Result<u64, Fallo> {
        if let Some(b) = sitio
            && b.bytes >= bytes
        {
            return Ok(b.ggtt);
        }
        if let Some(b) = sitio.take() {
            self.soltar(b);
        }
        let b = self.crear(bytes)?;
        let va = b.ggtt;
        *sitio = Some(b);
        Ok(va)
    }

    /// Manda `ordenes` al motor de video `motor` y espera a que acabe.
    pub fn ejecutar(&mut self, motor: usize, ordenes: &[u32], que: &str) -> Result<(), Fallo> {
        let (bufer, vista) = self.lote;
        let maximo = (LOTE / 4) as usize - 2;
        if ordenes.len() > maximo {
            return Err(Fallo::no_soportado(&format!("{que}: un lote de {} palabras (caben {maximo})", ordenes.len())));
        }
        for (i, &p) in ordenes.iter().chain(&[MI_BATCH_BUFFER_END, MI_NOOP]).enumerate() {
            vista.escribir32(i * 4, p);
        }
        self.motores.ejecutar_video(self.mmio, motor, bufer.ggtt).map_err(|f| f.en(que))
    }
}

/// El cuadro en mosaico que las órdenes dejan escrito y la parte que se ve.
pub(crate) struct Salida {
    pub va: u64,
    pub forma: Forma,
    pub ancho: u32,
    pub alto: u32,
}

/// Lo propio de cada norma.
pub(crate) trait Lector: Send {
    /// Lee el cuadro de `c.datos` (copiado ya en `flujo`, en el espacio de los
    /// motores) y añade a `l` las órdenes del VDBOX.
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, c: &Decodificar<'_>, flujo: u64, l: &mut Lote) -> Result<Salida, Fallo>;
    fn soltar(&mut self, mesa: &mut Mesa<'_>);
}

/// Lo propio de codificar cada norma.
pub(crate) trait Escritor: Send {
    /// Codifica `origen` y espera al resultado. `clave` pide un cuadro I.
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, vdbox: usize, vebox: usize, origen: &Lineal, clave: bool) -> Result<Codificado, Fallo>;
    /// La referencia se perdió: el siguiente cuadro es clave.
    fn olvidar(&mut self);
    fn soltar(&mut self, mesa: &mut Mesa<'_>);
}

struct Abierto {
    cliente: u32,
    motor: usize,
    norma: Norma,
    formato: Formato,
    tarea: Tarea,
}

enum Tarea {
    Lee { flujo: Option<Bufer>, lector: Box<dyn Lector> },
    Escribe { codificador: Box<dyn Escritor>, ancho: u32, alto: u32, listos: BTreeMap<u64, Codificado> },
}

impl Abierto {
    fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        match &mut self.tarea {
            Tarea::Lee { flujo, lector } => {
                lector.soltar(mesa);
                if let Some(b) = flujo.take() {
                    mesa.soltar(b);
                }
            }
            Tarea::Escribe { codificador, .. } => codificador.soltar(mesa),
        }
    }
}

fn argumento(que: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, que)
}

pub(crate) struct Video {
    chip: Chip,
    lote: Bufer,
    vista_lote: Vista,
    /// Los motores, como los nombra `motor.rs`.
    vdbox: Vec<usize>,
    /// Dónde empiezan los registros del primero, con el que se codifica.
    registros: u32,
    vebox: usize,
    sfc: sfc::Sfc,
    codecs: BTreeMap<u32, Abierto>,
    ultimo_codec: u32,
    ultimo: u64,
    turno: usize,
    /// Lo que no se pudo poner en marcha.
    pub avisos: Vec<String>,
}

/// El lector de una norma, sin nada decodificado.
fn lector(norma: Norma) -> Option<Box<dyn Lector>> {
    Some(match norma {
        Norma::H264 => Box::new(h264::H264::default()),
        Norma::H265 => Box::new(hevc::Hevc::default()),
        Norma::Vp8 => Box::new(vp8::Vp8::nuevo()),
        Norma::Vp9 => Box::new(vp9::Vp9::nuevo()),
        Norma::Av1 => Box::new(av1::Av1::default()),
        Norma::Jpeg => Box::new(jpeg::Jpeg::nuevo()),
        Norma::Mpeg2 => Box::new(mpeg2::Mpeg2::nuevo()),
        _ => return None,
    })
}

impl Video {
    pub fn nuevo(mmio: &Mmio, chip: &Chip, gestor: &mut Gestor, motores: &mut Copias) -> Result<Video, Fallo> {
        let unidades = motores.motores_de_video(mmio)?;
        let mejora = unidades.iter().find(|u| u.clase == Clase::MejoraVideo).copied();
        let mejora = mejora.ok_or_else(|| Fallo::no_soportado("una gráfica sin VEBOX"))?;
        let lote = gestor.crear(mmio, LOTE, true)?;
        let vista_lote = match Vista::nueva(&lote.memoria, LOTE).and_then(|v| motores.mapear_modulo(gestor, &lote).map(|()| v)) {
            Ok(v) => v,
            Err(f) => {
                gestor.soltar(mmio, lote);
                return Err(f);
            }
        };
        let mut avisos = Vec::new();
        let mut vdbox = Vec::new();
        let mut registros = 0;
        let puesto = motores.abrir_video(mmio, gestor, mejora).and_then(|vebox| {
            for u in unidades.into_iter().filter(|u| u.clase == Clase::Video) {
                match motores.abrir_video(mmio, gestor, u) {
                    Ok(n) => {
                        if vdbox.is_empty() {
                            registros = u.base;
                        }
                        vdbox.push(n);
                    }
                    Err(f) => avisos.push(format!("sin uno de los VDBOX: {f}")),
                }
            }
            if vdbox.is_empty() {
                return Err(Fallo::no_soportado("ningún VDBOX en marcha"));
            }
            Ok(vebox)
        });
        match puesto {
            Ok(vebox) => Ok(Video { chip: *chip, lote, vista_lote, vdbox, registros, vebox, sfc: Default::default(), codecs: BTreeMap::new(), ultimo_codec: 0, ultimo: 0, turno: 0, avisos }),
            Err(f) => {
                motores.cerrar_video(mmio, gestor);
                motores.desmapear_modulo(gestor, &lote);
                drop(vista_lote);
                gestor.soltar(mmio, lote);
                Err(avisos.pop().map_or(f.clone(), |a| f.en(&a)))
            }
        }
    }

    pub fn describir(&self) -> String {
        format!("video comprimido: {} VDBOX y VEBOX", self.vdbox.len())
    }

    pub fn capacidades(&self) -> Vec<CapacidadCodec> {
        let lee = |norma, lado, bits| CapacidadCodec { norma, codifica: false, ancho_maximo: lado, alto_maximo: lado, bits };
        let mut v = Vec::from([lee(Norma::H264, 4096, 8), lee(Norma::H265, 4096, 8), lee(Norma::Jpeg, 8192, 8), lee(Norma::Mpeg2, 2048, 8)]);
        if self.chip.familia != Familia::Skylake {
            v.extend([lee(Norma::H265, 4096, 10), lee(Norma::Vp9, 4096, 8)]);
        }
        if !matches!(self.chip.familia, Familia::Skylake | Familia::Broxton) {
            v.push(lee(Norma::Vp9, 4096, 10));
        }
        // DG1, DG2 y los de gen 12 salvo Tiger Lake no traen VP8.
        if self.chip.graficos < 1200 || self.chip.graficos >= 1270 || self.chip.familia == Familia::TigerLake {
            v.push(lee(Norma::Vp8, 4096, 8));
        }
        // AVP llega con gen 12.
        if self.chip.graficos >= 1200 {
            v.extend([lee(Norma::Av1, 8192, 8), lee(Norma::Av1, 8192, 10)]);
        }
        let escribe = |norma, (ancho_maximo, alto_maximo), bits| CapacidadCodec { norma, codifica: true, ancho_maximo, alto_maximo, bits };
        v.push(escribe(Norma::H264, (h264_codificar::ANCHO_MAXIMO, h264_codificar::ALTO_MAXIMO), 8));
        if self.chip.graficos >= hevc_codificar::PRIMERA {
            v.extend([8, 10].map(|bits| escribe(Norma::H265, hevc_codificar::MAXIMO, bits)));
        }
        if vp9_codificar::puede(self.chip.graficos) {
            v.extend([8, 10].map(|bits| escribe(Norma::Vp9, vp9_codificar::MAXIMO, bits)));
        }
        if self.chip.graficos >= av1_codificar::PRIMERA {
            v.extend([8, 10].map(|bits| escribe(Norma::Av1, av1_codificar::MAXIMO, bits)));
        }
        v
    }

    pub fn abrir(&mut self, cliente: u32, p: &PedidoCodec) -> Result<u32, Fallo> {
        let que = if p.codifica { "codificar" } else { "decodificar" };
        let c = self
            .capacidades()
            .into_iter()
            .find(|c| c.norma == p.norma && c.codifica == p.codifica && c.bits == p.formato.bits())
            .ok_or_else(|| Fallo::no_soportado(&format!("{que} {:?} a {:?}", p.norma, p.formato)))?;
        if !matches!(p.formato, Formato::Nv12 | Formato::P010) {
            return Err(Fallo::no_soportado(&format!("{que} en {:?}", p.formato)));
        }
        if p.ancho == 0 || p.alto == 0 || p.ancho > c.ancho_maximo || p.alto > c.alto_maximo {
            return Err(argumento(format!("un video de {}×{}: hasta {}×{}", p.ancho, p.alto, c.ancho_maximo, c.alto_maximo)));
        }
        if self.codecs.len() >= CODECS {
            return Err(Fallo::nuevo(Causa::Lleno, format!("ya hay {CODECS} códecs abiertos")));
        }
        let (motor, tarea) = if p.codifica {
            // VDEnc está en el primer VDBOX.
            (0, self.escritor(p)?)
        } else {
            let lector = lector(p.norma).ok_or_else(|| Fallo::no_soportado(&format!("decodificar {:?}", p.norma)))?;
            // En gen 9 solo el primer VDBOX lleva HCP.
            let motor = if matches!(p.norma, Norma::H265 | Norma::Vp9 | Norma::Av1) { 0 } else { self.turno % self.vdbox.len().max(1) };
            self.turno = self.turno.wrapping_add(1);
            (motor, Tarea::Lee { flujo: None, lector })
        };
        self.ultimo_codec = self.ultimo_codec.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de códec"))?;
        self.codecs.insert(self.ultimo_codec, Abierto { cliente, motor, norma: p.norma, formato: p.formato, tarea });
        Ok(self.ultimo_codec)
    }

    fn escritor(&self, p: &PedidoCodec) -> Result<Tarea, Fallo> {
        let (ancho_minimo, alto_minimo) = match p.norma {
            Norma::H265 => hevc_codificar::MINIMO,
            Norma::Vp9 => vp9_codificar::MINIMO,
            Norma::Av1 => av1_codificar::MINIMO,
            _ => (h264_codificar::ANCHO_MINIMO, h264_codificar::ALTO_MINIMO),
        };
        if p.ancho < ancho_minimo || p.alto < alto_minimo || p.ancho % 2 != 0 || p.alto % 2 != 0 {
            return Err(argumento(format!("codificar {}×{}: lados pares desde {ancho_minimo}×{alto_minimo}", p.ancho, p.alto)));
        }
        if matches!(p.tasa, Some(Tasa::Constante { bits_por_segundo: 0 } | Tasa::Variable { bits_por_segundo: 0, .. })) {
            return Err(argumento(String::from("una tasa de cero bits por segundo")));
        }
        let codificador: Box<dyn Escritor> = match p.norma {
            Norma::H264 => Box::new(h264_codificar::Codificador::nuevo(self.chip.graficos, self.registros, p.ancho, p.alto, p.tasa)),
            Norma::H265 => Box::new(hevc_codificar::Codificador::nuevo(self.registros, (p.ancho, p.alto), p.formato == Formato::P010, p.tasa)),
            Norma::Vp9 => Box::new(vp9_codificar::Codificador::nuevo(self.registros, (p.ancho, p.alto), p.formato == Formato::P010, p.tasa)),
            Norma::Av1 => Box::new(av1_codificar::Codificador::nuevo(self.registros, (p.ancho, p.alto), p.formato == Formato::P010, p.tasa)),
            _ => return Err(Fallo::no_soportado(&format!("codificar {:?}", p.norma))),
        };
        Ok(Tarea::Escribe { codificador, ancho: p.ancho, alto: p.alto, listos: BTreeMap::new() })
    }

    pub fn codificar(
        &mut self,
        mmio: &Mmio,
        gestor: &mut Gestor,
        motores: &mut Copias,
        id: u32,
        c: &Codificar,
        bufers: &BTreeMap<u32, Guardado>,
    ) -> Result<u64, Fallo> {
        let a = self.codecs.get_mut(&id).ok_or_else(|| argumento(format!("no hay un códec {id}")))?;
        let Tarea::Escribe { codificador, ancho, alto, listos } = &mut a.tarea else {
            return Err(argumento(format!("el códec {id} no es de codificar")));
        };
        let origen = bufers.get(&c.origen).ok_or_else(|| argumento(format!("no hay un búfer {}", c.origen)))?;
        let forma = origen
            .forma
            .filter(|f| f.formato == a.formato && f.ancho >= *ancho && f.alto >= *alto)
            .ok_or_else(|| argumento(format!("el búfer {} no tiene un cuadro {:?} de {ancho}×{alto}", c.origen, a.formato)))?;
        let z = c.zona;
        if (z.x, z.y, z.ancho, z.alto) != (0, 0, *ancho, *alto) {
            return Err(Fallo::no_soportado("codificar una zona distinta de la del códec"));
        }
        if listos.len() >= SIN_TOMAR {
            return Err(Fallo::nuevo(Causa::Lleno, format!("hay {SIN_TOMAR} cuadros codificados sin tomar")));
        }
        let lineal = Lineal { va: origen.b.ggtt, paso: origen.paso, ancho: *ancho, alto: *alto, filas: forma.alto };
        let motor = *self.vdbox.get(a.motor).ok_or_else(|| Fallo::protocolo("el códec quedó sin motor"))?;
        let mut mesa = Mesa { mmio, chip: &self.chip, gestor, motores, motor, lote: (&self.lote, &self.vista_lote) };
        let hecho = codificador.cuadro(&mut mesa, motor, self.vebox, &lineal, c.clave)?;
        self.ultimo += 1;
        listos.insert(TRABAJO | self.ultimo, hecho);
        Ok(TRABAJO | self.ultimo)
    }

    /// El resultado de un `codificar`, una sola vez.
    pub fn tomar(&mut self, id: u32, trabajo: u64) -> Result<Codificado, Fallo> {
        let a = self.codecs.get_mut(&id).ok_or_else(|| argumento(format!("no hay un códec {id}")))?;
        match &mut a.tarea {
            Tarea::Escribe { listos, .. } => listos.remove(&trabajo).ok_or_else(|| argumento(format!("el trabajo {trabajo:#x} no tiene un cuadro por tomar"))),
            Tarea::Lee { .. } => Err(argumento(format!("el códec {id} no es de codificar"))),
        }
    }

    pub fn cerrar(&mut self, mmio: &Mmio, gestor: &mut Gestor, motores: &mut Copias, id: u32) {
        let Some(mut a) = self.codecs.remove(&id) else {
            return;
        };
        let mut mesa = Mesa { mmio, chip: &self.chip, gestor, motores, motor: 0, lote: (&self.lote, &self.vista_lote) };
        a.soltar(&mut mesa);
    }

    pub fn cerrar_cliente(&mut self, mmio: &Mmio, gestor: &mut Gestor, motores: &mut Copias, cliente: u32) {
        let suyos: Vec<u32> = self.codecs.iter().filter(|(_, a)| a.cliente == cliente).map(|(&id, _)| id).collect();
        for id in suyos {
            self.cerrar(mmio, gestor, motores, id);
        }
    }

    pub fn decodificar(
        &mut self,
        mmio: &Mmio,
        gestor: &mut Gestor,
        motores: &mut Copias,
        id: u32,
        c: &Decodificar<'_>,
        bufers: &BTreeMap<u32, Guardado>,
    ) -> Result<u64, Fallo> {
        let a = self.codecs.get_mut(&id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay un códec {id}")))?;
        let Tarea::Lee { flujo: propio, lector } = &mut a.tarea else {
            return Err(argumento(format!("el códec {id} no es de decodificar")));
        };
        let destino = bufers.get(&c.destino).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay un búfer {}", c.destino)))?;
        let forma = destino
            .forma
            .filter(|f| f.formato == a.formato)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("el búfer {} no tiene la forma {:?} del códec", c.destino, a.formato)))?;
        if c.datos.is_empty() || c.datos.len() > FLUJO_MAXIMO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un cuadro de {} bytes", c.datos.len())));
        }
        let motor = *self.vdbox.get(a.motor).ok_or_else(|| Fallo::protocolo("el códec quedó sin motor"))?;
        let mut mesa = Mesa { mmio, chip: &self.chip, gestor, motores, motor, lote: (&self.lote, &self.vista_lote) };

        // El flujo, con ceros detrás: el motor lee un poco de más.
        let largo = c.datos.len() as u64;
        let flujo = mesa.asegurar(propio, (largo + 4096).next_multiple_of(1 << 20))?;
        if let Some(b) = propio {
            b.memoria.escribir(0, c.datos).con("escribir el flujo")?;
            b.memoria.escribir(largo, &[0; 256]).con("escribir el final del flujo")?;
        }

        let mut l = Lote::default();
        let salida = lector.cuadro(&mut mesa, c, flujo, &mut l)?;
        mesa.ejecutar(motor, &l.palabras, "decodificar un cuadro")?;

        // El flujo dice su profundidad; el búfer de quien pide ha de ser la misma.
        if salida.forma.bytes != if a.formato == Formato::Nv12 { 1 } else { 2 } {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un video de {} bits no sale en {:?}", 2 + 6 * salida.forma.bytes, a.formato)));
        }
        // La crominancia a la mitad pide un alto par.
        let alto = salida.alto.next_multiple_of(2).min(forma.alto & !1);
        let lineal = Lineal { va: destino.b.ggtt, paso: destino.paso, ancho: salida.ancho.min(forma.ancho), alto, filas: forma.alto };
        superficie::convertir(&mut mesa, self.vebox, (salida.va, salida.forma), &lineal, true)?;
        self.ultimo += 1;
        Ok(TRABAJO | self.ultimo)
    }

    /// `operar` de un cuadro 4:2:0 a una superficie RGB, en la VEBOX y el SFC.
    pub fn presentar(
        &mut self,
        mmio: &Mmio,
        gestor: &mut Gestor,
        motores: &mut Copias,
        op: &Operacion2d,
        bufers: &BTreeMap<u32, Guardado>,
    ) -> Result<u64, Fallo> {
        let mut mesa = Mesa { mmio, chip: &self.chip, gestor, motores, motor: 0, lote: (&self.lote, &self.vista_lote) };
        self.sfc.presentar(&mut mesa, self.vebox, op, bufers)?;
        self.ultimo += 1;
        Ok(TRABAJO | self.ultimo)
    }

    /// Si el número es de un trabajo de video.
    pub fn es_suyo(trabajo: u64) -> bool {
        trabajo & TRABAJO != 0
    }

    /// Cada trabajo se esperó antes de dar su número.
    pub fn estado(&self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        let n = trabajo & !TRABAJO;
        if n == 0 || n > self.ultimo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el trabajo {trabajo:#x} no se mandó")));
        }
        Ok(EstadoTrabajo::Terminado)
    }

    /// Tras dormir: en una tarjeta, los cuadros de referencia que estaban en su
    /// memoria se perdieron; cada códec empieza de nuevo en su cuadro clave.
    pub fn reanudar(&mut self, mmio: &Mmio, gestor: &mut Gestor, motores: &mut Copias) {
        gestor.reponer(mmio, &self.lote);
        for a in self.codecs.values_mut() {
            if let Tarea::Escribe { codificador, .. } = &mut a.tarea {
                codificador.olvidar();
            }
        }
        // Sus búferes se vuelven a crear en la siguiente conversión.
        let mut mesa = Mesa { mmio, chip: &self.chip, gestor, motores, motor: 0, lote: (&self.lote, &self.vista_lote) };
        self.sfc.soltar(&mut mesa);
        if !self.chip.discreta {
            return;
        }
        for a in self.codecs.values_mut() {
            if let Tarea::Lee { lector: actual, .. } = &mut a.tarea
                && let Some(nuevo) = lector(a.norma)
            {
                let mut viejo = core::mem::replace(actual, nuevo);
                viejo.soltar(&mut mesa);
            }
        }
    }
}
