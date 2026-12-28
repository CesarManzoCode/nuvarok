//! Grabar: borrar, dar formato, escribir pistas, cerrar y verificar. Las
//! secuencias por tipo de disco son las de MMC (I-104).
//!
//! La simulación (el láser no graba) solo existe en CD-R/RW y DVD-R/RW.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::unidad::{PLAZO_LARGO_MS, fallo_de};
use scsi::{Ejecutor, Traslado, cdb, estado, mmc};

use crate::{Medio, Optica, SECTOR, SECTOR_AUDIO, TANDA};

/// Formatear o borrar un disco entero puede tardar más de una hora.
const PLAZO_FORMATO_MS: u64 = 4 * 3600 * 1000;
pub(crate) const PLAZO_CIERRE_MS: u64 = 30 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoPista {
    Datos,
    /// Audio CD: sectores de 2352 bytes.
    Audio,
}

/// Cómo se graba.
#[derive(Clone, Copy, Debug)]
pub struct Grabacion {
    /// Sin encender el láser de grabación.
    pub simular: bool,
    /// Dejar el disco abierto para otra sesión.
    pub seguir: bool,
    /// En kB/s; `0xffff`, la mayor.
    pub velocidad: u16,
}

impl Default for Grabacion {
    fn default() -> Grabacion {
        Grabacion { simular: false, seguir: false, velocidad: 0xffff }
    }
}

/// Un formato que la unidad ofrece para el disco puesto.
#[derive(Clone, Copy, Debug)]
pub struct Formato {
    pub sectores: u32,
    pub tipo: u8,
    pub parametro: u32,
}

/// Cómo entrega los datos la página de grabación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Escritura {
    /// Pista por pista.
    PorPistas,
    /// Toda la sesión de una vez.
    Entera { tipo_bloque: u8 },
}

pub(crate) fn argumento(texto: &str) -> FalloOrden {
    FalloOrden::nuevo(ClaseFallo::Argumento, texto)
}

impl<E: Ejecutor> Optica<E> {
    /// READ FORMAT CAPACITIES: lo que se le puede hacer al disco.
    pub fn formatos(&mut self) -> Result<Vec<Formato>, FalloOrden> {
        let b = self.preguntar("READ FORMAT CAPACITIES", &mmc::capacidades_formato(12 + 32 * 8), 12 + 32 * 8)?;
        let fin = b.get(3).map_or(0, |l| 4 + usize::from(*l)).min(b.len());
        Ok(b.get(12..fin)
            .unwrap_or(&[])
            .chunks_exact(8)
            .map(|d| Formato {
                sectores: u32::from_be_bytes([d[0], d[1], d[2], d[3]]),
                tipo: d[4] >> 2,
                parametro: u32::from_be_bytes([0, d[5], d[6], d[7]]),
            })
            .collect())
    }

    /// FORMAT UNIT con uno de `formatos`: DVD+RW, DVD-RAM, DVD-RW y BD-R/RE
    /// antes de usarlos. Borra lo que haya.
    pub fn formatear(&mut self, f: &Formato, avance: &mut dyn FnMut(u16)) -> Result<(), FalloOrden> {
        let mut lista = [0u8; 12];
        // Valen las opciones (FOV) y vuelve enseguida (Immed).
        lista[1] = 0x82;
        lista[3] = 8;
        lista[4..8].copy_from_slice(&f.sectores.to_be_bytes());
        lista[8] = f.tipo << 2;
        lista[9..12].copy_from_slice(&f.parametro.to_be_bytes()[1..]);
        // FORMAT UNIT con datos (FmtData, formato de lista 1).
        self.escribir_datos("FORMAT UNIT", &[0x04, 0x11, 0, 0, 0, 0], &lista, PLAZO_LARGO_MS)?;
        self.esperar_lista(PLAZO_FORMATO_MS, avance)
    }

    /// Borra un CD-RW o DVD-RW; `rapido` solo quita el índice.
    pub fn borrar(&mut self, rapido: bool, avance: &mut dyn FnMut(u16)) -> Result<(), FalloOrden> {
        self.ordenar("BLANK", &mmc::borrar(true, rapido), PLAZO_LARGO_MS)?;
        self.esperar_lista(PLAZO_FORMATO_MS, avance)
    }

    /// La página de modo 5 (parámetros de grabación), que solo usan CD y DVD-R/RW.
    pub(crate) fn parametros(&mut self, m: &Medio, tipo: TipoPista, g: &Grabacion, como: Escritura) -> Result<(), FalloOrden> {
        let b = self.preguntar("parámetros de grabación", &cdb::modo10(0x05, 0, cdb::Valores::Actuales, true, 128), 128)?;
        let descriptores = b.get(6..8).map_or(0, |l| usize::from(u16::from_be_bytes([l[0], l[1]])));
        let pagina = b
            .get(8 + descriptores..)
            .filter(|p| p.len() >= 16 && p[0] & 0x3f == 0x05)
            .ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "la unidad no dio la página de grabación"))?;
        let largo = (2 + usize::from(pagina[1])).min(pagina.len());
        let mut lista = vec![0u8; 8];
        lista.extend_from_slice(&pagina[..largo]);
        let p = &mut lista[8..];
        if p.len() < 16 {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "la página de grabación vino corta"));
        }
        p[0] = 0x05;
        // Protección contra quedarse sin datos (BUFE) y simulación.
        let comun = 1 << 6 | u8::from(g.simular) << 4;
        let sesion = if g.seguir { 3 << 6 } else { 0 };
        match m.perfil {
            // DVD-R/RW de una vez: queda cerrado.
            0x11 | 0x14 | 0x15 if como != Escritura::PorPistas => {
                p[2] = comun | 2;
                p[3] = 5;
                p[4] = 8;
                p[5] = 0;
                p[13] = 0;
            }
            // DVD-RW de sobrescritura: paquetes fijos.
            0x13 => {
                p[2] = 1 << 6;
                p[3] = 1 << 5 | 5;
                p[4] = 8;
                p[5] = 0;
            }
            // DVD-R/RW secuencial: incremental.
            0x11 | 0x14 | 0x15 => {
                p[2] = comun | 1 << 5;
                p[3] = sesion | 1 << 5 | 5;
                p[4] = 8;
                p[5] = 16;
                p[13] = 16;
            }
            _ => {
                // CD: una pista por vez (TAO) o la sesión entera (SAO).
                p[2] = comun | if como == Escritura::PorPistas { 1 } else { 2 };
                p[3] = sesion | if tipo == TipoPista::Datos && como == Escritura::PorPistas { 4 } else { 0 };
                p[4] = match como {
                    Escritura::Entera { tipo_bloque } => tipo_bloque,
                    Escritura::PorPistas if tipo == TipoPista::Datos => 8,
                    Escritura::PorPistas => 0,
                };
                p[14] = 0;
                p[15] = 150;
            }
        }
        self.escribir_datos("fijando los parámetros de grabación", &cdb::fijar_modo10(false, lista.len() as u16), &lista, PLAZO_LARGO_MS)
    }

    /// Graba una pista y la cierra. `fuente` llena el búfer que recibe con lo
    /// que sigue y devuelve cuántos bytes puso; 0 termina. El último sector se
    /// completa con ceros. Devuelve el LBA donde empezó.
    pub fn grabar_pista(
        &mut self,
        tipo: TipoPista,
        g: &Grabacion,
        fuente: &mut dyn FnMut(&mut [u8]) -> Result<usize, FalloOrden>,
    ) -> Result<u32, FalloOrden> {
        let m = self.medio()?;
        let cd = m.es_cd();
        if tipo == TipoPista::Audio && !cd {
            return Err(argumento("el audio CD solo se graba en CD"));
        }
        let secuencial = matches!(m.perfil, 0x09 | 0x0a | 0x11 | 0x14 | 0x15 | 0x1b | 0x2b | 0x41);
        let aleatorio = matches!(m.perfil, 0x12 | 0x13 | 0x1a | 0x2a | 0x42 | 0x43);
        if !secuencial && !aleatorio {
            return Err(argumento("el disco puesto no se puede grabar"));
        }
        if g.simular && !matches!(m.perfil, 0x09 | 0x0a | 0x11 | 0x14 | 0x15) {
            return Err(argumento("este tipo de disco no permite simular la grabación"));
        }
        if matches!(m.perfil, 0x09 | 0x0a | 0x11 | 0x13 | 0x14 | 0x15) {
            self.parametros(&m, tipo, g, Escritura::PorPistas)?;
        }
        // No todas las unidades dejan elegirla en todo disco.
        let _ = self.velocidad(0xffff, g.velocidad);
        // Calibrar el láser: la unidad que no lo necesita lo rechaza.
        let _ = self.ordenar("SEND OPC", &mmc::ajustar_potencia(), PLAZO_LARGO_MS);
        // 0xff es la pista que todavía no se cerró.
        let (comienzo, pista) = if secuencial {
            let b = self.preguntar("READ TRACK INFORMATION", &mmc::informacion_pista(0xff, 36), 36)?;
            let d = mmc::detalle_pista(&b).ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "la pista abierta vino corta"))?;
            let siguiente = d.siguiente.ok_or_else(|| FalloOrden::nuevo(ClaseFallo::SoloLectura, "el disco no tiene dónde seguir grabando"))?;
            let pista = u16::from(b.get(2).copied().unwrap_or(1)) | u16::from(b.get(32).copied().unwrap_or(0)) << 8;
            (siguiente, pista)
        } else {
            (0, 0)
        };
        let sector = if tipo == TipoPista::Audio { SECTOR_AUDIO } else { SECTOR };
        let mut b = vec![0u8; TANDA / sector * sector];
        let mut lba = comienzo;
        loop {
            let mut lleno = 0;
            while lleno < b.len() {
                let n = fuente(&mut b[lleno..])?;
                if n == 0 {
                    break;
                }
                lleno = lleno.saturating_add(n).min(b.len());
            }
            if lleno == 0 {
                break;
            }
            let sectores = lleno.div_ceil(sector);
            b[lleno..sectores * sector].fill(0);
            self.escribir_sectores(lba, &b[..sectores * sector], sectores as u32)?;
            lba = lba.checked_add(sectores as u32).ok_or_else(|| argumento("la pista no cabe"))?;
            if lleno < b.len() {
                break;
            }
        }
        self.ordenar("vaciando la caché de la unidad", &cdb::vaciar(), PLAZO_LARGO_MS)?;
        if secuencial && !g.simular {
            self.cerrar(1, pista)?;
        }
        Ok(comienzo)
    }

    /// Escribe; con el búfer de la unidad lleno contesta «en curso» y se repite.
    pub(crate) fn escribir_sectores(&mut self, lba: u32, datos: &[u8], sectores: u32) -> Result<(), FalloOrden> {
        let c = cdb::escribir(u64::from(lba), sectores, false, false);
        for _ in 0..600 {
            let r = self.ej.ejecutar(&c, Traslado::Escribir(datos), PLAZO_LARGO_MS)?;
            if r.estado == estado::BIEN {
                return Ok(());
            }
            // 04h/08h: escritura larga en curso.
            let espera_bufer = scsi::sentido::Sentido::leer(&r.sentido).is_some_and(|s| s.asc == 0x04 && s.ascq == 0x08);
            if !espera_bufer {
                return Err(fallo_de(&format!("grabando el sector {}", lba), &r));
            }
            controlador::espera::pausa_ms(100);
        }
        Err(FalloOrden::nuevo(ClaseFallo::Plazo, format!("la unidad no aceptó el sector {} en un minuto", lba)))
    }

    fn cerrar(&mut self, funcion: u8, pista: u16) -> Result<(), FalloOrden> {
        self.ordenar("CLOSE TRACK/SESSION", &mmc::cerrar(true, funcion, pista), PLAZO_LARGO_MS)?;
        self.esperar_lista(PLAZO_CIERRE_MS, &mut |_| {})
    }

    /// Termina la sesión tras grabar sus pistas. Sin `seguir`, en DVD+R y BD-R
    /// deja el disco cerrado para siempre.
    pub fn cerrar_sesion(&mut self, g: &Grabacion) -> Result<(), FalloOrden> {
        if g.simular {
            return Ok(());
        }
        let perfil = self.medio()?.perfil;
        match perfil {
            // CD y DVD-R/RW: la página 5 dijo si queda abierto.
            0x09 | 0x0a | 0x11 | 0x13 | 0x14 | 0x15 => self.cerrar(2, 0),
            // DVD+R: cerrar la sesión (2) o finalizar (5).
            0x1b | 0x2b => self.cerrar(if g.seguir { 2 } else { 5 }, 0),
            // BD-R secuencial: cerrar la sesión (2) o finalizar (6).
            0x41 => self.cerrar(if g.seguir { 2 } else { 6 }, 0),
            // Los de escritura al azar no tienen sesiones.
            _ => Ok(()),
        }
    }

    /// Relee lo grabado desde `lba` y lo compara con lo que entrega `fuente`
    /// (la misma que se grabó, desde el principio). Devuelve los bytes iguales;
    /// falla en el primer sector distinto.
    pub fn verificar(&mut self, lba: u32, fuente: &mut dyn FnMut(&mut [u8]) -> Result<usize, FalloOrden>) -> Result<u64, FalloOrden> {
        let mut esperado = vec![0u8; TANDA];
        let mut leido = vec![0u8; TANDA];
        let (mut lba, mut total) = (lba, 0u64);
        loop {
            let mut lleno = 0;
            while lleno < esperado.len() {
                let n = fuente(&mut esperado[lleno..])?;
                if n == 0 {
                    break;
                }
                lleno = lleno.saturating_add(n).min(esperado.len());
            }
            if lleno == 0 {
                return Ok(total);
            }
            let sectores = lleno.div_ceil(SECTOR);
            self.leer(lba, &mut leido[..sectores * SECTOR])?;
            if let Some(i) = esperado[..lleno].iter().zip(&leido).position(|(a, b)| a != b) {
                let malo = lba.saturating_add((i / SECTOR) as u32);
                return Err(FalloOrden::nuevo(ClaseFallo::Medio, "lo grabado no coincide").en_lba(Some(u64::from(malo))));
            }
            total = total.saturating_add(lleno as u64);
            lba = lba.saturating_add(sectores as u32);
            if lleno < esperado.len() {
                return Ok(total);
            }
        }
    }
}
