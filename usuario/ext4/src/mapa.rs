//! El mapa de un archivo: de bloque lógico a bloque del volumen, sea con
//! extents o con el mapa de bloques clásico, y la asignación y liberación de
//! bloques de archivos.

use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::extents::{Ext, Mapeo};
use crate::formato::*;
use crate::volumen::{R, Volumen};

impl<B: AparatoBloques> Volumen<B> {
    /// Si el nodo mapea con extents.
    pub(crate) fn con_extents(&self, ino: &Inodo) -> bool {
        ino.tiene_bandera(FLAG_EXTENTS)
    }

    /// Qué hay en el bloque lógico `lb`, y hasta `max` bloques seguidos.
    pub(crate) fn mapear(&mut self, ino: &Inodo, lb: u64, max: u64) -> R<Mapeo> {
        if self.con_extents(ino) {
            self.ext_mapear(ino, lb, max)
        } else {
            self.ind_mapear(ino, lb, max)
        }
    }

    /// Los tramos contiguos de los primeros `bloques` bloques de un archivo:
    /// (bloque lógico, bloque del volumen, largo). Los huecos no figuran.
    pub(crate) fn tramos_de_archivo(&mut self, ino: &Inodo, bloques: u64) -> R<Vec<(u32, u64, u32)>> {
        let mut salida: Vec<(u32, u64, u32)> = Vec::new();
        if self.con_extents(ino) {
            for e in self.ext_listar(ino)? {
                if (e.lb as u64) >= bloques {
                    break;
                }
                self.validar_rango(e.pb, e.largo as u64, "tramo del archivo fuera del volumen o sobre el sistema")?;
                let largo = (e.largo as u64).min(bloques - e.lb as u64) as u32;
                salida.push((e.lb, e.pb, largo));
            }
            return Ok(salida);
        }
        let mut lb = 0u64;
        while lb < bloques {
            match self.ind_mapear(ino, lb, bloques - lb)? {
                Mapeo::Hueco { hasta } => lb = hasta.max(lb + 1),
                Mapeo::Mapeado { fisico, cantidad, .. } => {
                    salida.push((lb as u32, fisico, cantidad as u32));
                    lb += cantidad;
                }
            }
        }
        Ok(salida)
    }

    /// El tamaño máximo de un archivo en este volumen.
    pub(crate) fn tamano_maximo(&self) -> u64 {
        let tb = self.tb as u64;
        let por_mapa = if self.r.extents { ((1u64 << 32) - 1).saturating_mul(tb) } else { self.ind_maximo().saturating_mul(tb) };
        let por_bloques = if self.r.enorme { u64::MAX } else { ((1u64 << 32) - 1) * 512 };
        let por_campo = if self.r.archivo_grande { u64::MAX >> 1 } else { (1u64 << 31) - 1 };
        por_mapa.min(por_bloques).min(por_campo)
    }

    /// Dónde conviene asignar el bloque lógico `lb`: justo después de su
    /// vecino anterior, o al comienzo del grupo del nodo.
    fn meta_de_asignacion(&mut self, ino: &Inodo, lb: u64) -> R<u64> {
        if lb > 0 {
            if let Mapeo::Mapeado { fisico, cantidad, .. } = self.mapear(ino, lb - 1, 1)? {
                return Ok(fisico + cantidad);
            }
        }
        let g = (ino.num.max(1) - 1) / self.g.ipg;
        Ok(self.primer_bloque_grupo(g))
    }

    /// Asigna bloques para el hueco que empieza en `lb` (hasta `n` bloques) y
    /// los mapea. Devuelve el primer bloque del volumen y cuántos asignó.
    pub(crate) fn asignar_rango(&mut self, ino: &mut Inodo, lb: u64, n: u64) -> R<(u64, u64)> {
        if lb >= (1u64 << 32) - 1 {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        let meta = self.meta_de_asignacion(ino, lb)?;
        if self.con_extents(ino) {
            let n = n.min(MAX_LARGO_EXTENT as u64).min((1u64 << 32) - 1 - lb);
            let (pb, got) = self.asignar_bloques(meta, n)?;
            self.ajustar_bloques(ino, got as i64);
            let ext = Ext { lb: lb as u32, largo: got as u32, pb, sin_iniciar: false };
            match self.ext_insertar(ino, ext) {
                Ok(()) => Ok((pb, got)),
                Err(ErrorArchivos::SinEspacio) => {
                    // No hubo lugar para el árbol: quien escribe puede quedarse
                    // con lo que ya llevaba, y estos bloques no son de nadie.
                    self.liberar_bloques(pb, got, false)?;
                    self.ajustar_bloques(ino, -(got as i64));
                    Err(ErrorArchivos::SinEspacio)
                }
                Err(e) => Err(e),
            }
        } else {
            if lb >= self.ind_maximo() {
                return Err(ErrorArchivos::ArchivoGrande);
            }
            // `ind_asignar` ya cuenta cada bloque que asigna en `i_blocks`.
            let pb = self.ind_asignar(ino, lb, meta)?;
            Ok((pb, 1))
        }
    }

    /// Libera los bloques del archivo desde el bloque lógico `desde` (hasta
    /// agotar `presupuesto`). Devuelve `true` si terminó.
    pub(crate) fn liberar_desde(&mut self, ino: &mut Inodo, desde: u64, presupuesto: &mut i64) -> R<bool> {
        if self.con_extents(ino) {
            self.ext_truncar(ino, desde, presupuesto)
        } else {
            self.ind_truncar(ino, desde, presupuesto)
        }
    }
}
