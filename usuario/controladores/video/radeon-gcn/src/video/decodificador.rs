//! Una sesión de decodificación en UVD: el mensaje que describe cada cuadro,
//! sus búferes (flujo, referencias, contexto) y su entrega.
//!
//! La sesión se crea con el primer cuadro que no depende de otro, y se vuelve a
//! crear si cambia el tamaño o si el motor se reinició: entonces el firmware
//! perdió las referencias y hace falta otro cuadro así.

use alloc::format;

use controlador::{Causa, Con, Fallo};

use super::memoria::Zona;
use super::normas::{Campos, Condiciones, Cuadro, h264, h265, mpeg2, mpeg4, vc1};
use super::uvd::{Tanda, Uvd, es_polaris};
use crate::chip::Chip;
use crate::memoria::Gmc;

const MENSAJE_CREAR: u32 = 0;
const MENSAJE_CUADRO: u32 = 1;
const MENSAJE_CERRAR: u32 = 2;

const PAPEL_MENSAJE: u32 = 0;
const PAPEL_DPB: u32 = 1;
const PAPEL_DESTINO: u32 = 2;
const PAPEL_REPORTE: u32 = 3;
const PAPEL_SESION: u32 = 5;
const PAPEL_FLUJO: u32 = 0x100;
const PAPEL_ESCALADO: u32 = 0x204;
const PAPEL_CONTEXTO: u32 = 0x206;

/// El mensaje mide siempre lo mismo.
const LARGO_MENSAJE: u32 = 0xde4;
/// Dónde empieza la parte propia de la norma en el mensaje de un cuadro, y lo
/// que ocupa.
const EN_NORMA: usize = 56 * 4;
const LARGO_NORMA: usize = 768 * 4;
const EN_REPORTE: u64 = 0x1000;
const LARGO_ESCALADO: u64 = 992;
const LARGO_DE_SESION: u64 = 128 * 1024;
/// El flujo se rellena con ceros hasta un múltiplo de esto.
const ALINEACION_FLUJO: usize = 128;

/// Dónde queda un cuadro decodificado.
pub struct Destino {
    /// El número del búfer: es el que las referencias nombran.
    pub bufer: u32,
    pub direccion: u64,
    pub bytes: u64,
    /// Bytes por fila.
    pub paso: u32,
    pub ancho: u32,
    pub alto: u32,
    pub diez_bits: bool,
}

pub enum Lectura {
    H264(h264::Estado),
    H265(h265::Estado),
    Mpeg2(mpeg2::Estado),
    Mpeg4(mpeg4::Estado),
    Vc1(vc1::Estado),
}

impl Lectura {
    fn olvidar(&mut self) {
        match self {
            Lectura::H264(e) => e.olvidar(),
            Lectura::H265(e) => e.olvidar(),
            Lectura::Mpeg2(e) => e.olvidar(),
            Lectura::Mpeg4(e) => e.olvidar(),
            Lectura::Vc1(e) => e.olvidar(),
        }
    }

    fn cuadro(&mut self, cond: Condiciones, datos: &[u8], destino: u32, referencias: &[u32]) -> Result<Cuadro, Fallo> {
        match self {
            Lectura::H264(e) => e.cuadro(cond, datos, destino, referencias),
            Lectura::H265(e) => e.cuadro(cond, datos, destino, referencias),
            Lectura::Mpeg2(e) => e.cuadro(cond, datos, destino, referencias),
            Lectura::Mpeg4(e) => e.cuadro(cond, datos, destino, referencias),
            Lectura::Vc1(e) => e.cuadro(cond, datos),
        }
    }
}

/// Lo que el firmware tiene abierto.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Creada {
    tipo: u32,
    ancho: u32,
    alto: u32,
}

pub struct Decodificador {
    lectura: Lectura,
    /// Con qué nombre la conoce el firmware.
    flujo: u32,
    cuadros: u32,
    /// Mensaje, reporte y tabla de escalado.
    mensaje: Zona,
    bits: Zona,
    sesion: Option<Zona>,
    referencias: Option<Zona>,
    contexto: Option<Zona>,
    creada: Option<Creada>,
}

fn largo_reporte(chip: Chip) -> u64 {
    if chip == Chip::Tonga { 2048 * 64 } else { 2048 }
}

impl Decodificador {
    /// `ancho` y `alto` son el tamaño mayor que el cliente va a mandar.
    pub fn abrir(
        gmc: &mut Gmc,
        chip: Chip,
        lectura: Lectura,
        flujo: u32,
        ancho: u32,
        alto: u32,
    ) -> Result<Decodificador, Fallo> {
        let mensaje = Zona::nueva(gmc, EN_REPORTE + largo_reporte(chip) + LARGO_ESCALADO, 4096)?;
        let comprimido = (u64::from(ancho) * u64::from(alto) * 2).max(1 << 20).next_multiple_of(4096);
        let bits = match Zona::nueva(gmc, comprimido, 4096) {
            Ok(z) => z,
            Err(f) => {
                mensaje.soltar(gmc)?;
                return Err(f);
            }
        };
        let sesion = if es_polaris(chip) {
            match Zona::nueva(gmc, LARGO_DE_SESION, 4096) {
                Ok(z) => Some(z),
                Err(f) => {
                    mensaje.soltar(gmc)?;
                    bits.soltar(gmc)?;
                    return Err(f);
                }
            }
        } else {
            None
        };
        Ok(Decodificador {
            lectura,
            flujo,
            cuadros: 0,
            mensaje,
            bits,
            sesion,
            referencias: None,
            contexto: None,
            creada: None,
        })
    }

    /// El motor se reinició o se apagó: la sesión ya no existe en el firmware.
    pub fn perder(&mut self) {
        self.creada = None;
        self.lectura.olvidar();
    }

    pub fn decodificar(
        &mut self,
        gmc: &mut Gmc,
        uvd: &mut Uvd,
        chip: Chip,
        datos: &[u8],
        destino: &Destino,
        referencias: &[u32],
    ) -> Result<(), Fallo> {
        let cond = Condiciones { chip, generacion: uvd.generacion(), diez_bits: destino.diez_bits };
        let cuadro = self.lectura.cuadro(cond, datos, destino.bufer, referencias)?;
        let resultado = self.entregar(gmc, uvd, chip, &cuadro, destino);
        if resultado.is_err() {
            // Lo anotado de este cuadro ya no vale.
            self.lectura.olvidar();
            self.creada = None;
        }
        resultado
    }

    fn entregar(
        &mut self,
        gmc: &mut Gmc,
        uvd: &mut Uvd,
        chip: Chip,
        cuadro: &Cuadro,
        destino: &Destino,
    ) -> Result<(), Fallo> {
        let alto = cuadro.alto.next_multiple_of(16);
        if destino.ancho < cuadro.ancho || destino.alto < alto {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!(
                    "el cuadro mide {}×{}: el destino tiene que medir al menos {}×{alto}",
                    cuadro.ancho, cuadro.alto, cuadro.ancho
                ),
            ));
        }
        let creada = Creada { tipo: cuadro.tipo, ancho: cuadro.ancho, alto: cuadro.alto };
        if self.creada != Some(creada) {
            if !cuadro.clave {
                return Err(Fallo::nuevo(
                    Causa::Argumento,
                    "hace falta un cuadro que no dependa de otro para empezar (o seguir tras un reinicio)",
                ));
            }
            self.crear(gmc, uvd, creada, cuadro)?;
        }
        let dpb = self.referencias.as_ref().map_or((0, 0), |z| (z.direccion(), z.largo()));
        if cuadro.dpb > dpb.1 || self.contexto.as_ref().map_or(0, Zona::largo) < cuadro.contexto {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                "el flujo pide más referencias de las que anunció su primera cabecera",
            ));
        }

        let comprimido = cuadro.datos.len().next_multiple_of(ALINEACION_FLUJO);
        if comprimido as u64 > self.bits.largo() {
            return Err(Fallo::nuevo(Causa::Argumento, "el cuadro comprimido es mayor de lo que admite su tamaño"));
        }
        let mut bits = cuadro.datos.clone();
        bits.resize(comprimido, 0);
        self.bits.escribir(gmc, 0, &bits)?;
        let reporte = largo_reporte(chip);
        self.mensaje.borrar(gmc, EN_REPORTE, reporte)?;
        self.mensaje.palabras(gmc, EN_REPORTE, &[reporte as u32])?;
        if let Some(tabla) = &cuadro.tabla {
            self.mensaje.escribir(gmc, EN_REPORTE + reporte, tabla)?;
        }

        self.cuadros = self.cuadros.wrapping_add(1);
        let luma = u64::from(destino.paso) * u64::from(destino.alto);
        let pixeles = if destino.diez_bits { destino.paso / 2 } else { destino.paso };
        let ancho_db = cuadro.ancho.next_multiple_of(16);
        // Stoney y posteriores piden además el paso del croma.
        let croma = if chip == Chip::Stoney || es_polaris(chip) { pixeles / 2 } else { 0 };
        let palabras = [
            cuadro.tipo,
            1,
            cuadro.ancho,
            cuadro.alto,
            0,
            dpb.1 as u32,
            0,
            cuadro.contexto as u32,
            0,
            ancho_db,
            0,
            0,
            0,
            0,
            alto,
            0,
            0,
            0,
            comprimido as u32,
            0,
            0,
            0,
            0,
            0,
            pixeles,
            0,
            0,
            0,
            0,
            0,
            luma as u32,
            luma as u32,
            0,
            0,
            croma,
        ];
        let mut m = self.cabecera(MENSAJE_CUADRO);
        for p in palabras {
            m.u32(p);
        }
        if m.0.len() > EN_NORMA || cuadro.cuerpo.len() > LARGO_NORMA {
            return Err(Fallo::protocolo("el mensaje de UVD no cabe en su forma"));
        }
        m.0.resize(EN_NORMA, 0);
        m.bytes(&cuadro.cuerpo);
        m.0.resize(EN_NORMA + LARGO_NORMA, 0);
        // Hay extensión.
        m.0.push(1);
        m.0.resize(LARGO_MENSAJE as usize, 0);
        self.mensaje.escribir(gmc, 0, &m.0)?;

        uvd.comprobar(self.mensaje.direccion(), self.mensaje.largo(), true, "el mensaje")?;
        uvd.comprobar(self.bits.direccion(), comprimido as u64, false, "el flujo")?;
        uvd.comprobar(destino.direccion, destino.bytes, false, "el destino")?;

        let mut t = Tanda::default();
        if let Some(s) = &self.sesion {
            t.bufer(PAPEL_SESION, s.direccion());
        }
        t.bufer(PAPEL_MENSAJE, self.mensaje.direccion());
        t.bufer(PAPEL_DPB, dpb.0);
        if let Some(c) = &self.contexto {
            t.bufer(PAPEL_CONTEXTO, c.direccion());
        }
        t.bufer(PAPEL_FLUJO, self.bits.direccion());
        t.bufer(PAPEL_DESTINO, destino.direccion);
        t.bufer(PAPEL_REPORTE, self.mensaje.direccion() + EN_REPORTE);
        if cuadro.tabla.is_some() {
            t.bufer(PAPEL_ESCALADO, self.mensaje.direccion() + EN_REPORTE + reporte);
        }
        t.arrancar();
        uvd.entregar(gmc, &t)
    }

    fn cabecera(&self, tipo: u32) -> Campos {
        let mut m = Campos::default();
        for p in [LARGO_MENSAJE, tipo, self.flujo, self.cuadros] {
            m.u32(p);
        }
        m
    }

    /// Manda un mensaje sin cuadro.
    fn avisar(&mut self, gmc: &Gmc, uvd: &mut Uvd, mut m: Campos) -> Result<(), Fallo> {
        m.0.resize(LARGO_MENSAJE as usize, 0);
        self.mensaje.escribir(gmc, 0, &m.0)?;
        let mut t = Tanda::default();
        if let Some(s) = &self.sesion {
            t.bufer(PAPEL_SESION, s.direccion());
        }
        t.bufer(PAPEL_MENSAJE, self.mensaje.direccion());
        uvd.entregar(gmc, &t)
    }

    fn crear(&mut self, gmc: &mut Gmc, uvd: &mut Uvd, creada: Creada, cuadro: &Cuadro) -> Result<(), Fallo> {
        if self.creada.take().is_some() {
            let m = self.cabecera(MENSAJE_CERRAR);
            self.avisar(gmc, uvd, m).con("cerrando la sesión anterior de UVD")?;
        }
        if let Some(s) = &self.sesion {
            s.borrar(gmc, 0, s.largo())?;
        }
        renovar(gmc, uvd, &mut self.referencias, cuadro.dpb, "las referencias")?;
        renovar(gmc, uvd, &mut self.contexto, cuadro.contexto, "el contexto")?;
        let mut m = self.cabecera(MENSAJE_CREAR);
        let dpb = self.referencias.as_ref().map_or(0, Zona::largo);
        for p in [creada.tipo, 0, 0, creada.ancho, creada.alto, 0, dpb as u32, 0, 0] {
            m.u32(p);
        }
        self.avisar(gmc, uvd, m).con("creando la sesión de UVD")?;
        self.creada = Some(creada);
        Ok(())
    }

    /// Cierra la sesión en el firmware (si sigue en marcha) y suelta la memoria.
    pub fn cerrar(mut self, gmc: &mut Gmc, uvd: Option<&mut Uvd>) -> Result<(), Fallo> {
        let mut resultado = Ok(());
        if let Some(uvd) = uvd {
            if uvd.en_marcha() && self.creada.is_some() {
                let m = self.cabecera(MENSAJE_CERRAR);
                resultado = self.avisar(gmc, uvd, m);
            }
        }
        for zona in [Some(self.mensaje), Some(self.bits), self.sesion, self.referencias, self.contexto] {
            if let Some(z) = zona {
                let soltada = z.soltar(gmc);
                resultado = resultado.and(soltada);
            }
        }
        resultado
    }
}

/// Deja en `zona` una memoria limpia de al menos `bytes` (o ninguna).
fn renovar(gmc: &mut Gmc, uvd: &Uvd, zona: &mut Option<Zona>, bytes: u64, que: &str) -> Result<(), Fallo> {
    if let Some(z) = zona.take() {
        z.soltar(gmc)?;
    }
    if bytes == 0 {
        return Ok(());
    }
    let bytes = bytes.next_multiple_of(4096);
    let nueva = Zona::nueva(gmc, bytes, 4096)?;
    if let Err(f) = uvd.comprobar(nueva.direccion(), bytes, false, que) {
        nueva.soltar(gmc)?;
        return Err(f);
    }
    *zona = Some(nueva);
    Ok(())
}
