//! Un miembro del conjunto: su aparato, su superbloque, en qué está y sus
//! sectores malos anotados.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::{AparatoBloques, ErrorBloques};

use crate::Version;
use crate::superbloque::{self, Super, escribir_sectores, leer_sectores};

/// Código de `ErrorBloques::Aparato` para un sector anotado como malo.
pub const SECTOR_MALO: u64 = u64::MAX;
/// Largo máximo de una entrada de la lista de malos.
const MALOS_POR_ENTRADA: u64 = 512;

pub struct Miembro<D: AparatoBloques + ?Sized> {
    pub ap: Box<D>,
    pub sb: Super,
    pub version: Version,
    pub numero: u32,
    /// Lugar que ocupa; `None` si es repuesto.
    pub lugar: Option<u32>,
    /// Si se está reconstruyendo, sectores de su área ya hechos.
    pub hasta: Option<u64>,
    /// Si está fuera del conjunto, por qué.
    pub fallido: Option<String>,
    pub super_sector: u64,
    pub datos_desde: u64,
    pub datos_sectores: u64,
    /// Rangos malos: (sector del aparato, cuántos).
    pub malos: Vec<(u64, u64)>,
    /// Cuántos admite quien los anota, si no es la lista de md.
    pub malos_tope: usize,
    pub malos_sucios: bool,
    pub corregidas: u32,
}

impl<D: AparatoBloques + ?Sized> Miembro<D> {
    /// Si ocupa un lugar y sigue en el conjunto (se le escribe).
    pub fn presente(&self) -> bool {
        self.fallido.is_none() && self.lugar.is_some()
    }

    /// Presente y con todos sus datos.
    pub fn al_dia(&self) -> bool {
        self.presente() && self.hasta.is_none()
    }

    fn solapa(&self, desde: u64, cuantos: u64) -> bool {
        self.malos.iter().any(|&(s, n)| desde < s + n && s < desde + cuantos)
    }

    /// Si se puede leer de él el tramo `[en, en + cuantos)` de datos.
    pub fn util(&self, en: u64, cuantos: u64) -> bool {
        self.presente() && self.hasta.is_none_or(|h| en + cuantos <= h) && !self.solapa(self.datos_desde + en, cuantos)
    }

    pub fn leer(&mut self, en: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        if self.solapa(self.datos_desde + en, destino.len() as u64 / 512) {
            return Err(ErrorBloques::Aparato(SECTOR_MALO));
        }
        leer_sectores(&mut *self.ap, self.datos_desde + en, destino)
    }

    /// Escribe datos; lo escrito bien deja de ser malo.
    pub fn escribir(&mut self, en: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        let desde = self.datos_desde + en;
        escribir_sectores(&mut *self.ap, desde, origen)?;
        let fin = desde + origen.len() as u64 / 512;
        if self.solapa(desde, fin - desde) {
            let mut quedan = Vec::new();
            for &(s, n) in &self.malos {
                if s < desde {
                    quedan.push((s, n.min(desde - s)));
                }
                if s + n > fin {
                    let d = s.max(fin);
                    quedan.push((d, s + n - d));
                }
            }
            self.malos = quedan;
            self.malos_sucios = true;
        }
        Ok(())
    }

    fn entradas_malos(&self) -> usize {
        usize::from(self.sb.u16(superbloque::MALOS_SECTORES)) * 512 / 8
    }

    fn sector_lista(&self) -> Option<u64> {
        let desde = self.sb.u32(superbloque::MALOS_DESDE) as i32;
        if desde == 0 || self.sb.u16(superbloque::MALOS_SECTORES) == 0 {
            return None;
        }
        self.super_sector.checked_add_signed(i64::from(desde))
    }

    /// Anota como malo el tramo de datos; `false` si no hay dónde.
    pub fn anotar_malo(&mut self, en: u64, cuantos: u64) -> bool {
        let mut desde = self.datos_desde + en;
        let fin = desde + cuantos;
        let entradas = cuantos.div_ceil(MALOS_POR_ENTRADA) as usize;
        let tope = if self.sector_lista().is_some() { self.entradas_malos() } else { self.malos_tope };
        if self.malos.len() + entradas > tope {
            return false;
        }
        while desde < fin {
            let n = MALOS_POR_ENTRADA.min(fin - desde);
            self.malos.push((desde, n));
            desde += n;
        }
        self.malos.sort_unstable();
        self.malos_sucios = true;
        true
    }

    /// Lee la lista de sectores malos del disco.
    pub fn cargar_malos(&mut self) -> Result<(), ErrorBloques> {
        self.malos.clear();
        let Some(en) = self.sector_lista() else { return Ok(()) };
        let corrimiento = u32::from(self.sb.0[superbloque::MALOS_CORRIMIENTO]).min(32);
        let largo = (usize::from(self.sb.u16(superbloque::MALOS_SECTORES)) * 512).min(64 * 1024);
        let mut lista = vec![0u8; largo.next_multiple_of(self.ap.tamano_bloque())];
        leer_sectores(&mut *self.ap, en, &mut lista)?;
        for e in lista[..largo].chunks_exact(8) {
            let v = u64::from_le_bytes([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7]]);
            if v == u64::MAX {
                break;
            }
            self.malos.push(((v >> 10) << corrimiento, (v & 0x3ff) << corrimiento));
        }
        Ok(())
    }

    pub fn guardar_malos(&mut self) -> Result<(), ErrorBloques> {
        let Some(en) = self.sector_lista() else { return Ok(()) };
        let corrimiento = u32::from(self.sb.0[superbloque::MALOS_CORRIMIENTO]).min(32);
        let mut lista = vec![0xffu8; usize::from(self.sb.u16(superbloque::MALOS_SECTORES)) * 512];
        for (e, &(s, n)) in lista.chunks_exact_mut(8).zip(&self.malos) {
            e.copy_from_slice(&(((s >> corrimiento) << 10) | (n >> corrimiento)).to_le_bytes());
        }
        escribir_sectores(&mut *self.ap, en, &lista)
    }
}
