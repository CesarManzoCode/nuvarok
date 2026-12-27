//! Video comprimido en los motores de video de las gráficas de Intel (gen 9 a
//! Xe, por execlists): cada códec abierto lee las cabeceras de su flujo, arma
//! las órdenes del VDBOX, escribe en cuadros propios en mosaico y la VEBOX deja
//! el resultado lineal en el búfer de quien pide. Cada trabajo se espera antes
//! de volver. Declaración: `docs/declaraciones/intel-graficas.md`.

mod almacen;
mod anillo;
mod bits;
mod h264;
mod hcp;
mod hevc;
mod jpeg;
mod lote;
mod mfx;
mod mpeg2;
mod superficie;
mod vp9;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::video::codec::{CapacidadCodec, Decodificar, Norma, PedidoCodec};
use controlador::familias::video::EstadoTrabajo;
use controlador::familias::video::tipos::Formato;

use self::anillo::{Anillo, CLASE_DECODIFICAR, CLASE_MEJORAR, Sitio};
use self::lote::Lote;
use self::superficie::{Forma, Lineal, Taller};
use crate::chip::{Chip, Familia};
use crate::controlador_video::Guardado;
use crate::memoria::{Bufer, Gestor};
use crate::mmio::Mmio;

/// Los números de trabajo de video llevan este bit: no chocan con los de copias.
const TRABAJO: u64 = 1 << 62;
const CODECS: usize = 32;
/// Lo más que ocupa el flujo de un cuadro.
const FLUJO_MAXIMO: usize = 64 << 20;

/// El fusible que dice qué motores de video faltan, desde gen 11.
const FUSIBLE_MEDIA: u32 = 0x9140;
/// Las gráficas gen 9 (GT3 y GT4) que traen un segundo VDBOX.
const DOS_VDBOX: [u16; 17] = [
    0x1923, 0x1926, 0x1927, 0x192a, 0x192b, 0x192d, 0x1932, 0x193a, 0x193b, 0x193d, 0x5923, 0x5926, 0x5927, 0x3ea5, 0x3ea6,
    0x3ea7, 0x3ea8,
];

/// Lo que un códec usa para preparar su trabajo.
pub(crate) struct Mesa<'a> {
    pub mmio: &'a Mmio,
    pub chip: &'a Chip,
    pub gestor: &'a mut Gestor,
    pub taller: &'a mut Taller,
}

impl Mesa<'_> {
    pub fn crear(&mut self, bytes: u64) -> Result<Bufer, Fallo> {
        self.taller.crear(self.mmio, self.gestor, bytes)
    }

    pub fn soltar(&mut self, b: Bufer) {
        self.taller.soltar(self.mmio, self.gestor, b);
    }

    pub fn asegurar(&mut self, sitio: &mut Option<Bufer>, bytes: u64) -> Result<u64, Fallo> {
        self.taller.asegurar(self.mmio, self.gestor, sitio, bytes)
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
pub(crate) trait Lector {
    /// Lee el cuadro de `c.datos` (copiado ya en `flujo`, en el espacio de los
    /// motores) y añade a `l` las órdenes del VDBOX.
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, c: &Decodificar<'_>, flujo: u64, l: &mut Lote) -> Result<Salida, Fallo>;
    fn soltar(&mut self, mesa: &mut Mesa<'_>);
}

struct Abierto {
    cliente: u32,
    motor: usize,
    formato: Formato,
    flujo: Option<Bufer>,
    lector: Box<dyn Lector>,
}

pub(crate) struct Video {
    chip: Chip,
    taller: Taller,
    vdbox: Vec<Anillo>,
    vebox: Anillo,
    codecs: BTreeMap<u32, Abierto>,
    ultimo_codec: u32,
    ultimo: u64,
    turno: usize,
    /// Lo que no se pudo poner en marcha.
    pub avisos: Vec<String>,
}

/// Dónde están los motores de video que tiene esta gráfica.
fn sitios(mmio: &Mmio, chip: &Chip, aparato: u16) -> Result<(Vec<Sitio>, Option<Sitio>), Fallo> {
    let sitio = |base: u32, clase: u32, instancia: u32, grdom: u32, despertar: (u32, u32)| Sitio { base, clase, instancia, grdom, despertar };
    if chip.graficos < 1100 {
        let medios = (0xa270, 0x0d88);
        let mut vdbox = Vec::new();
        vdbox.push(sitio(0x12000, CLASE_DECODIFICAR, 0, 1 << 2, medios));
        if DOS_VDBOX.contains(&aparato) {
            vdbox.push(sitio(0x1c000, CLASE_DECODIFICAR, 1, 1 << 7, medios));
        }
        return Ok((vdbox, Some(sitio(0x1a000, CLASE_MEJORAR, 0, 1 << 4, medios))));
    }
    let fusible = mmio.despierto(|| Ok(!mmio.leer(FUSIBLE_MEDIA)))?;
    let vdbox = [0x1c_0000, 0x1c_4000, 0x1d_0000, 0x1d_4000]
        .into_iter()
        .zip(0u32..)
        .filter(|&(_, n)| fusible & (1 << n) != 0)
        .map(|(base, n)| sitio(base, CLASE_DECODIFICAR, n, 1 << (5 + n), (0xa540 + 4 * n, 0xd50 + 4 * n)))
        .collect();
    let vebox = [0x1c_8000, 0x1d_8000]
        .into_iter()
        .zip(0u32..)
        .find(|&(_, n)| fusible & (1 << (16 + n)) != 0)
        .map(|(base, n)| sitio(base, CLASE_MEJORAR, n, 1 << (13 + n), (0xa560 + 4 * n, 0xd70 + 4 * n)));
    Ok((vdbox, vebox))
}

impl Video {
    pub fn nuevo(mmio: &Mmio, chip: &Chip, gestor: &mut Gestor, aparato: u16) -> Result<Video, Fallo> {
        let (vdbox, vebox) = sitios(mmio, chip, aparato)?;
        let vebox = vebox.ok_or_else(|| Fallo::no_soportado("una gráfica sin VEBOX"))?;
        if vdbox.is_empty() {
            return Err(Fallo::no_soportado("una gráfica sin VDBOX"));
        }
        let mut taller = Taller::nuevo(gestor)?;
        let mejora = Anillo::nuevo(mmio, chip, gestor, &mut taller.espacio, vebox)?;
        let mut video = Video { chip: *chip, taller, vdbox: Vec::new(), vebox: mejora, codecs: BTreeMap::new(), ultimo_codec: 0, ultimo: 0, turno: 0, avisos: Vec::new() };
        for s in vdbox {
            match Anillo::nuevo(mmio, chip, gestor, &mut video.taller.espacio, s) {
                Ok(a) => video.vdbox.push(a),
                Err(f) if video.vdbox.is_empty() => {
                    video.soltar(mmio, gestor);
                    return Err(f);
                }
                Err(f) => video.avisos.push(format!("sin uno de los VDBOX: {f}")),
            }
        }
        if let Err(f) = video.habilitar(mmio) {
            video.parar(mmio).con("al parar los motores de video")?;
            video.soltar(mmio, gestor);
            return Err(f);
        }
        Ok(video)
    }

    fn soltar(self, mmio: &Mmio, gestor: &mut Gestor) {
        let Video { mut taller, vdbox, vebox, .. } = self;
        for a in vdbox.into_iter().chain([vebox]) {
            a.soltar(mmio, gestor, &mut taller.espacio);
        }
        taller.espacio.soltar(gestor);
    }

    fn habilitar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        self.vdbox.iter().chain([&self.vebox]).try_for_each(|a| a.habilitar(mmio, &self.chip))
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
        v
    }

    pub fn abrir(&mut self, cliente: u32, p: &PedidoCodec) -> Result<u32, Fallo> {
        if p.codifica {
            return Err(Fallo::no_soportado("codificar video"));
        }
        let c = self
            .capacidades()
            .into_iter()
            .find(|c| c.norma == p.norma && c.bits == p.formato.bits())
            .ok_or_else(|| Fallo::no_soportado(&format!("decodificar {:?} a {:?}", p.norma, p.formato)))?;
        if !matches!(p.formato, Formato::Nv12 | Formato::P010) {
            return Err(Fallo::no_soportado(&format!("decodificar a {:?}", p.formato)));
        }
        if p.ancho == 0 || p.alto == 0 || p.ancho > c.ancho_maximo || p.alto > c.alto_maximo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un video de {}×{}: hasta {}×{}", p.ancho, p.alto, c.ancho_maximo, c.alto_maximo)));
        }
        if self.codecs.len() >= CODECS {
            return Err(Fallo::nuevo(Causa::Lleno, format!("ya hay {CODECS} códecs abiertos")));
        }
        let lector: Box<dyn Lector> = match p.norma {
            Norma::H264 => Box::new(h264::H264::default()),
            Norma::H265 => Box::new(hevc::Hevc::default()),
            Norma::Vp9 => Box::new(vp9::Vp9::nuevo()),
            Norma::Jpeg => Box::new(jpeg::Jpeg::nuevo()),
            Norma::Mpeg2 => Box::new(mpeg2::Mpeg2::nuevo()),
            _ => return Err(Fallo::no_soportado(&format!("decodificar {:?}", p.norma))),
        };
        // En gen 9 solo el primer VDBOX lleva HCP.
        let motor = if matches!(p.norma, Norma::H265 | Norma::Vp9) { 0 } else { self.turno % self.vdbox.len().max(1) };
        self.turno = self.turno.wrapping_add(1);
        self.ultimo_codec = self.ultimo_codec.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de códec"))?;
        self.codecs.insert(self.ultimo_codec, Abierto { cliente, motor, formato: p.formato, flujo: None, lector });
        Ok(self.ultimo_codec)
    }

    pub fn cerrar(&mut self, mmio: &Mmio, gestor: &mut Gestor, id: u32) {
        let Some(mut a) = self.codecs.remove(&id) else {
            return;
        };
        let mut mesa = Mesa { mmio, chip: &self.chip, gestor, taller: &mut self.taller };
        a.lector.soltar(&mut mesa);
        if let Some(b) = a.flujo {
            mesa.soltar(b);
        }
    }

    pub fn cerrar_cliente(&mut self, mmio: &Mmio, gestor: &mut Gestor, cliente: u32) {
        let suyos: Vec<u32> = self.codecs.iter().filter(|(_, a)| a.cliente == cliente).map(|(&id, _)| id).collect();
        for id in suyos {
            self.cerrar(mmio, gestor, id);
        }
    }

    pub fn decodificar(
        &mut self,
        mmio: &Mmio,
        gestor: &mut Gestor,
        id: u32,
        c: &Decodificar<'_>,
        bufers: &BTreeMap<u32, Guardado>,
    ) -> Result<u64, Fallo> {
        let a = self.codecs.get_mut(&id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay un códec {id}")))?;
        let destino = bufers.get(&c.destino).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay un búfer {}", c.destino)))?;
        let forma = destino
            .forma
            .filter(|f| f.formato == a.formato)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("el búfer {} no tiene la forma {:?} del códec", c.destino, a.formato)))?;
        if c.datos.is_empty() || c.datos.len() > FLUJO_MAXIMO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un cuadro de {} bytes", c.datos.len())));
        }
        let mut mesa = Mesa { mmio, chip: &self.chip, gestor, taller: &mut self.taller };

        // El flujo, con ceros detrás: el motor lee un poco de más.
        let largo = c.datos.len() as u64;
        let flujo = mesa.asegurar(&mut a.flujo, (largo + 4096).next_multiple_of(1 << 20))?;
        if let Some(b) = &a.flujo {
            b.memoria.escribir(0, c.datos).con("escribir el flujo")?;
            b.memoria.escribir(largo, &[0; 256]).con("escribir el final del flujo")?;
        }

        let mut l = Lote::default();
        let salida = a.lector.cuadro(&mut mesa, c, flujo, &mut l)?;
        let motor = self.vdbox.get_mut(a.motor).ok_or_else(|| Fallo::protocolo("el códec quedó sin motor"))?;
        motor.ejecutar(mmio, &self.chip, &mesa.taller.espacio, &l.palabras, "decodificar un cuadro")?;

        // El flujo dice su profundidad; el búfer de quien pide ha de ser la misma.
        if salida.forma.bytes != if a.formato == Formato::Nv12 { 1 } else { 2 } {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un video de {} bits no sale en {:?}", 2 + 6 * salida.forma.bytes, a.formato)));
        }
        let va = mesa.taller.ajeno(mesa.gestor, c.destino, &destino.b)?;
        // La crominancia a la mitad pide un alto par.
        let alto = salida.alto.next_multiple_of(2).min(forma.alto & !1);
        let lineal = Lineal { va, paso: destino.paso, ancho: salida.ancho.min(forma.ancho), alto, filas: forma.alto };
        superficie::convertir(mmio, &self.chip, mesa.taller, &mut self.vebox, (salida.va, salida.forma), &lineal, true)?;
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

    /// Antes de soltar un búfer de quien pide.
    pub fn olvidar(&mut self, gestor: &mut Gestor, bufer: u32) {
        self.taller.olvidar(gestor, bufer);
    }

    /// Para los motores: ni ejecutan ni tocan memoria.
    pub fn parar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        self.vdbox.iter().chain([&self.vebox]).try_for_each(|a| a.parar(mmio))
    }

    pub fn reiniciar(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        let (chip, espacio) = (&self.chip, &self.taller.espacio);
        self.vdbox.iter_mut().chain([&mut self.vebox]).try_for_each(|a| a.reiniciar(mmio, chip, espacio))
    }

    pub fn reanudar(&mut self, mmio: &Mmio, gestor: &mut Gestor) -> Result<(), Fallo> {
        let (chip, espacio) = (&self.chip, &self.taller.espacio);
        self.vdbox.iter_mut().chain([&mut self.vebox]).try_for_each(|a| a.reanudar(mmio, chip, gestor, espacio))
    }
}
