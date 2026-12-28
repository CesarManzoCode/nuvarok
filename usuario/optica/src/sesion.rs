//! Grabar una sesión entera de una vez (SAO en CD, DAO en DVD-R/RW): la unidad
//! recibe antes el plano completo, y entre pistas no quedan cortes. Es la única
//! manera de grabar el texto del disco. Ver I-129.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::unidad::PLAZO_LARGO_MS;
use scsi::{Ejecutor, cdb, mmc};

use crate::grabar::{Escritura, PLAZO_CIERRE_MS, TipoPista, argumento};
use crate::texto::PAQUETE;
use crate::{Grabacion, Optica, SECTOR, SECTOR_AUDIO, TANDA};

/// Sectores de pausa antes de la primera pista: dos segundos.
const PAUSA: u32 = 150;
/// Lo menos que mide una pista de CD: cuatro segundos.
pub const MIN_PISTA: u32 = 300;
/// Un DVD se graba en bloques de 16 sectores.
const BLOQUE_DVD: u32 = 16;

#[derive(Clone, Debug, Default)]
pub struct PistaEntera {
    /// Todo lo que mide, con su pausa.
    pub sectores: u32,
    /// Lo que va antes de donde empieza a sonar (índice 1).
    pub pausa: u32,
    /// Los índices 2 en adelante, contados desde el 1.
    pub indices: Vec<u32>,
    /// Marcas del subcanal: 0x10 preénfasis, 0x20 se puede copiar, 0x80 cuatro
    /// canales.
    pub marcas: u8,
    pub isrc: Option<[u8; 12]>,
}

#[derive(Clone, Debug)]
pub struct SesionEntera {
    pub tipo: TipoPista,
    /// Número de la primera pista; las demás siguen.
    pub primera: u8,
    pub pistas: Vec<PistaEntera>,
    pub catalogo: Option<[u8; 13]>,
    /// Los paquetes de `TextosDisco::codificar`; solo con audio.
    pub textos: Vec<u8>,
}

impl SesionEntera {
    pub fn sectores(&self) -> u64 {
        self.pistas.iter().map(|p| u64::from(p.sectores)).sum()
    }

    /// El plano que pide SEND CUE SHEET: renglones de 8 bytes. `entrada`: dónde
    /// se dice que empieza la entrada del disco.
    fn plano(&self, entrada: [u8; 3]) -> Vec<u8> {
        let datos = self.tipo == TipoPista::Datos;
        let (base, forma, forma_pausa) = if datos { (0x40, 0x10, 0x14) } else { (0, 0, 0x01) };
        let mut v: Vec<[u8; 8]> = Vec::new();
        if let Some(c) = &self.catalogo {
            let mut r = [[base | 2, 0, 0, 0, 0, 0, 0, 0]; 2];
            r[0][1..8].copy_from_slice(&c[..7]);
            r[1][1..7].copy_from_slice(&c[7..]);
            v.extend(r);
        }
        let con_texto = if self.textos.is_empty() { 0 } else { 0x40 };
        v.push([base | 1, 0, 0, forma_pausa | con_texto, 0, entrada[0], entrada[1], entrada[2]]);
        let mut lba = 0u32;
        for (i, p) in self.pistas.iter().enumerate() {
            let numero = self.primera.saturating_add(i as u8);
            let ctl = base | if datos { p.marcas & 0x20 } else { p.marcas & 0xb0 };
            if let Some(c) = &p.isrc {
                for parte in c.chunks_exact(6) {
                    let mut r = [ctl | 3, numero, 0, 0, 0, 0, 0, 0];
                    r[2..].copy_from_slice(parte);
                    v.push(r);
                }
            }
            let mut marca = |indice: u8, en: u32| {
                let [m, s, f] = minutos(en);
                v.push([ctl | 1, numero, indice, forma, 0, m, s, f]);
            };
            if i == 0 {
                marca(0, 0);
            } else if p.pausa != 0 {
                marca(0, lba.saturating_add(PAUSA));
            }
            let uno = lba.saturating_add(p.pausa).saturating_add(PAUSA);
            marca(1, uno);
            for (k, x) in p.indices.iter().enumerate() {
                marca((k + 2).min(99) as u8, uno.saturating_add(*x));
            }
            lba = lba.saturating_add(p.sectores);
        }
        let [m, s, f] = minutos(lba.saturating_add(PAUSA));
        v.push([base | 1, 0xaa, 1, forma_pausa, 0, m, s, f]);
        v.concat()
    }
}

/// Minuto, segundo y cuadro (75 por segundo).
fn minutos(cuadros: u32) -> [u8; 3] {
    [(cuadros / 4500).min(99) as u8, (cuadros / 75 % 60) as u8, (cuadros % 75) as u8]
}

/// Cada tres bytes de un paquete, en cuatro de seis bits: así van en el subcanal.
fn en_seis_bits(paquetes: &[u8]) -> Vec<u8> {
    paquetes
        .chunks_exact(3)
        .flat_map(|t| [t[0] >> 2, (t[0] & 3) << 4 | t[1] >> 4, (t[1] & 0xf) << 2 | t[2] >> 6, t[2] & 0x3f])
        .collect()
}

impl<E: Ejecutor> Optica<E> {
    /// Graba y cierra una sesión entera en un disco en blanco. `fuente` llena el
    /// búfer que recibe con lo que sigue y devuelve cuántos bytes puso; lo que
    /// falte cuando dé 0 se completa con ceros. Los datos quedan desde el LBA 0.
    pub fn grabar_sesion(
        &mut self,
        g: &Grabacion,
        s: &SesionEntera,
        fuente: &mut dyn FnMut(&mut [u8]) -> Result<usize, FalloOrden>,
    ) -> Result<(), FalloOrden> {
        let m = self.medio()?;
        let dvd = matches!(m.perfil, 0x11 | 0x14 | 0x15);
        if !dvd && !matches!(m.perfil, 0x09 | 0x0a) {
            return Err(argumento("de una vez solo se graban los CD y los DVD-R/RW sin formato"));
        }
        if m.disco.as_ref().is_none_or(|d| d.estado != 0) {
            return Err(argumento("para grabar de una vez el disco tiene que estar en blanco"));
        }
        let cuantas = s.pistas.len();
        if cuantas == 0 || s.primera == 0 || usize::from(s.primera) + cuantas > 100 {
            return Err(argumento("las pistas van de la 1 a la 99"));
        }
        let total = u32::try_from(s.sectores()).ok().filter(|t| *t < i32::MAX as u32).ok_or_else(|| argumento("la sesión no cabe"))?;
        if dvd {
            if cuantas != 1 || s.tipo != TipoPista::Datos || g.seguir {
                return Err(argumento("un DVD de una vez lleva una sola pista de datos y queda cerrado"));
            }
        } else if let Some(i) = s.pistas.iter().position(|p| p.sectores.saturating_sub(p.pausa) < MIN_PISTA) {
            return Err(argumento(&format!("la pista {} dura menos de cuatro segundos", usize::from(s.primera) + i)));
        }
        if !s.textos.is_empty() && (s.tipo != TipoPista::Audio || s.textos.len() % PAQUETE != 0) {
            return Err(argumento("el texto del disco va con audio y en paquetes de 18 bytes"));
        }
        // No todas las unidades dejan elegirla en todo disco.
        let _ = self.velocidad(0xffff, g.velocidad);
        if dvd {
            let total = total.checked_next_multiple_of(BLOQUE_DVD).ok_or_else(|| argumento("la sesión no cabe"))?;
            self.parametros(&m, s.tipo, g, Escritura::Entera { tipo_bloque: 8 })?;
            let _ = self.ordenar("SEND OPC", &mmc::ajustar_potencia(), PLAZO_LARGO_MS);
            self.ordenar("RESERVE TRACK", &mmc::reservar_pista(total), PLAZO_LARGO_MS)?;
            self.mandar(0, total, SECTOR, fuente)?;
        } else {
            let entrada = if s.textos.is_empty() { None } else { Some(self.entrada_del_disco()?) };
            self.presentar(&m, g, s, entrada)?;
            if let Some((lba, _)) = entrada {
                self.escribir_textos(lba, &en_seis_bits(&s.textos))?;
            }
            let sector = if s.tipo == TipoPista::Audio { SECTOR_AUDIO } else { SECTOR };
            self.mandar(-(PAUSA as i32), PAUSA, sector, &mut |_| Ok(0))?;
            self.mandar(0, total, sector, fuente)?;
        }
        self.ordenar("vaciando la caché de la unidad", &cdb::vaciar(), PLAZO_LARGO_MS)?;
        // El plano ya dijo dónde termina: la unidad cierra sola.
        self.esperar_lista(PLAZO_CIERRE_MS, &mut |_| {})
    }

    /// Parámetros y plano. Con texto, las unidades no se ponen de acuerdo en el
    /// tipo de bloque ni en si la entrada lleva su hora: se prueba cada forma, y
    /// hasta que una se acepte no se grabó nada.
    fn presentar(&mut self, m: &crate::Medio, g: &Grabacion, s: &SesionEntera, entrada: Option<(i32, [u8; 3])>) -> Result<(), FalloOrden> {
        let formas: Vec<(u8, [u8; 3])> = match entrada {
            None => vec![(0, [0; 3])],
            Some((_, hora)) => vec![(0, [0; 3]), (3, hora), (3, [0; 3])],
        };
        let mut fallo = None;
        for (tipo_bloque, hora) in formas {
            let r = self.parametros(m, s.tipo, g, Escritura::Entera { tipo_bloque }).and_then(|()| {
                // Calibrar el láser: la unidad que no lo necesita lo rechaza.
                let _ = self.ordenar("SEND OPC", &mmc::ajustar_potencia(), PLAZO_LARGO_MS);
                let plano = s.plano(hora);
                self.escribir_datos("SEND CUE SHEET", &mmc::mandar_plano(plano.len() as u32), &plano, PLAZO_LARGO_MS)
            });
            match r {
                Ok(()) => return Ok(()),
                Err(f) => fallo = Some(f),
            }
        }
        Err(fallo.unwrap_or_else(|| argumento("la unidad no graba sesiones enteras")))
    }

    /// Dónde empieza la entrada del disco, como sector (negativo) y como hora.
    fn entrada_del_disco(&mut self) -> Result<(i32, [u8; 3]), FalloOrden> {
        let b = self.preguntar("READ TOC (ATIP)", &mmc::leer_atip(28), 28)?;
        let hora: [u8; 3] = b.get(8..11).and_then(|h| h.try_into().ok()).ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "el ATIP vino corto"))?;
        let [m, s, f] = hora.map(i32::from);
        // Los minutos de 90 en adelante cuentan hacia el cero del disco.
        let lba = (m * 60 + s) * 75 + f - 450_150;
        if !(90..100).contains(&m) || lba >= -(PAUSA as i32) {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("el disco dice que su entrada empieza en {:02}:{:02}:{:02}, que no vale", m, s, f)));
        }
        Ok((lba, hora))
    }

    /// El texto, repetido hasta llenar la entrada: cuatro paquetes por sector.
    fn escribir_textos(&mut self, desde: i32, seis: &[u8]) -> Result<(), FalloOrden> {
        const SUBCANAL: usize = 96;
        let mut ciclo = seis.iter().copied().cycle();
        let mut lba = desde;
        let fin = -(PAUSA as i32);
        while lba < fin {
            let n = (fin - lba).min((TANDA / SUBCANAL) as i32);
            let b: Vec<u8> = ciclo.by_ref().take(n as usize * SUBCANAL).collect();
            self.escribir_sectores(lba as u32, &b, n as u32)?;
            lba += n;
        }
        Ok(())
    }

    /// `sectores` seguidos desde `desde`, que en la pausa es negativo.
    fn mandar(&mut self, desde: i32, sectores: u32, sector: usize, fuente: &mut dyn FnMut(&mut [u8]) -> Result<usize, FalloOrden>) -> Result<(), FalloOrden> {
        // Un DVD quiere bloques enteros; en 32 KiB caben justo uno de 16.
        let mut b = vec![0u8; TANDA / sector * sector];
        let (mut hecho, mut acabo) = (0u32, false);
        while hecho < sectores {
            let n = (sectores - hecho).min((b.len() / sector) as u32);
            let trozo = &mut b[..n as usize * sector];
            let mut lleno = 0;
            while lleno < trozo.len() && !acabo {
                let k = fuente(&mut trozo[lleno..])?;
                acabo = k == 0;
                lleno = lleno.saturating_add(k).min(trozo.len());
            }
            trozo[lleno..].fill(0);
            // `total` se comprobó contra i32: no da la vuelta.
            self.escribir_sectores(desde.wrapping_add(hecho as i32) as u32, trozo, n)?;
            hecho += n;
        }
        Ok(())
    }
}
