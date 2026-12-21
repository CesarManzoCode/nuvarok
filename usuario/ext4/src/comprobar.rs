//! Comprobación de las cuentas del volumen: quién usa cada bloque contra lo que
//! dicen los mapas de bits, y los contadores de los descriptores de grupo.
//!
//! No es un `fsck`: no mira los directorios ni repara nada. Sirve para que la
//! prueba de la pieza demuestre que escribir, borrar, truncar y renombrar no
//! pierden bloques (marcados en uso sin dueño), no los comparten entre dos
//! dueños y no dejan la cuenta de libres distinta de la real.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::asignacion::{bit, poner_bit};
use crate::formato::*;
use crate::volumen::{R, Volumen};

/// Resultado de la comprobación.
#[derive(Clone, Debug, Default)]
pub struct Comprobacion {
    pub bloques_usados: u64,
    pub nodos_usados: u32,
    /// Bloques marcados en uso que ningún nodo ni estructura reclama.
    pub bloques_perdidos: u64,
    /// Bloques que un nodo usa y el mapa de bits dice libres.
    pub bloques_sin_marcar: u64,
    /// Bloques reclamados por dos dueños.
    pub bloques_compartidos: u64,
    /// Contadores (libres, directorios) que no coinciden con lo contado.
    pub cuentas_mal: u32,
    /// Nodos en uso con algo mal (sin tipo, sin enlaces fuera de los huérfanos…).
    pub nodos_mal: u32,
    /// Los primeros hallazgos, con detalle.
    pub ejemplos: Vec<String>,
}

impl Comprobacion {
    pub fn sana(&self) -> bool {
        self.bloques_perdidos == 0
            && self.bloques_sin_marcar == 0
            && self.bloques_compartidos == 0
            && self.cuentas_mal == 0
            && self.nodos_mal == 0
    }

    fn anotar(&mut self, texto: String) {
        if self.ejemplos.len() < 12 {
            self.ejemplos.push(texto);
        }
    }
}

impl<B: AparatoBloques> Volumen<B> {
    /// Cuenta los bloques de cada dueño y los compara con los mapas de bits.
    pub fn comprobar(&mut self) -> R<Comprobacion> {
        let total = self.g.bloques;
        if total > (1 << 27) {
            return Err(ErrorArchivos::NoSoportado);
        }
        let mut c = Comprobacion::default();
        let mut visto = vec![0u8; total.div_ceil(8) as usize + 1];
        let mut xattr: BTreeSet<u64> = BTreeSet::new();

        // Estructuras fijas de cada grupo.
        let zonas: Vec<(u64, u64)> = {
            let mut z = Vec::new();
            for g in 0..self.g.grupos {
                let inicio = self.primer_bloque_grupo(g);
                z.push((inicio, inicio + self.bloques_meta_base(g)));
                let d = self.gd_leer(g)?;
                z.push((d.bm_bloques, d.bm_bloques + 1));
                z.push((d.bm_inodos, d.bm_inodos + 1));
                z.push((d.tabla, d.tabla + self.g.itb));
            }
            z
        };
        for (a, z) in zonas {
            for b in a..z {
                if b < total && !bit(&visto, b as usize) {
                    poner_bit(&mut visto, b as usize);
                }
            }
        }

        let orfanos = l32(&self.sb, sb::ORFANOS_INODO);
        let mut dirs_por_grupo = vec![0u32; self.g.grupos as usize];
        for g in 0..self.g.grupos {
            let bm = self.bitmap_inodos(g)?;
            let gd = self.gd_leer(g)?;
            let mut libres = 0u32;
            for idx in 0..self.g.ipg as usize {
                if !bit(&bm, idx) {
                    libres += 1;
                    continue;
                }
                let n = g * self.g.ipg + idx as u32 + 1;
                c.nodos_usados += 1;
                if n < self.g.primer_ino && n != INODO_RAIZ {
                    let ino = self.leer_inodo_crudo(n)?;
                    if n == 7 {
                        let dind = l32(ino.bloque(), 4 * 13) as u64;
                        if dind != 0 {
                            self.marcar_bloques(&mut visto, &mut c, dind, 1, n);
                        }
                    } else if n == l32(&self.sb, sb::DIARIO_INODO) && ino.modo() != 0 {
                        self.contar_nodo(&ino, &mut visto, &mut xattr, &mut c)?;
                    }
                    continue;
                }
                let ino = match self.leer_inodo_crudo(n) {
                    Ok(i) => i,
                    Err(e) => {
                        c.nodos_mal += 1;
                        c.anotar(format!("nodo {}: {}", n, e));
                        continue;
                    }
                };
                if ino.modo() == 0 || ino.tipo().is_none() {
                    c.nodos_mal += 1;
                    c.anotar(format!("nodo {} marcado en uso con modo {:#o}", n, ino.modo()));
                    continue;
                }
                if ino.enlaces() == 0 && !self.huerfanos.en_lista.contains(&n) && n != orfanos {
                    c.nodos_mal += 1;
                    c.anotar(format!("nodo {} sin enlaces y fuera de la lista de huérfanos", n));
                }
                if ino.es_directorio() {
                    dirs_por_grupo[g as usize] += 1;
                }
                self.contar_nodo(&ino, &mut visto, &mut xattr, &mut c)?;
            }
            if libres != gd.libres_inodos {
                c.cuentas_mal += 1;
                c.anotar(format!("grupo {}: {} nodos libres contados y {} en el descriptor", g, libres, gd.libres_inodos));
            }
            if dirs_por_grupo[g as usize] != gd.dirs {
                c.cuentas_mal += 1;
                c.anotar(format!("grupo {}: {} directorios contados y {} en el descriptor", g, dirs_por_grupo[g as usize], gd.dirs));
            }
        }

        // Contra los mapas de bits de bloques.
        let mut libres_total = 0u64;
        for g in 0..self.g.grupos {
            let bm = self.bitmap_bloques(g)?;
            let gd = self.gd_leer(g)?;
            let inicio = self.primer_bloque_grupo(g);
            let mut libres = 0u32;
            for i in 0..self.bloques_en_grupo(g) as usize {
                let b = inicio + i as u64;
                let marcado = bit(&bm, i);
                let reclamado = bit(&visto, b as usize);
                if !marcado {
                    libres += 1;
                }
                if marcado && !reclamado {
                    c.bloques_perdidos += 1;
                    c.anotar(format!("bloque {} en uso sin dueño", b));
                }
                if !marcado && reclamado {
                    c.bloques_sin_marcar += 1;
                    c.anotar(format!("bloque {} usado pero libre en el mapa", b));
                }
                if marcado {
                    c.bloques_usados += 1;
                }
            }
            if libres != gd.libres_bloques {
                c.cuentas_mal += 1;
                c.anotar(format!("grupo {}: {} bloques libres contados y {} en el descriptor", g, libres, gd.libres_bloques));
            }
            libres_total += libres as u64;
        }
        if libres_total != self.libres_bloques {
            c.cuentas_mal += 1;
            c.anotar(format!("{} bloques libres contados y {} en la cuenta del volumen", libres_total, self.libres_bloques));
        }
        Ok(c)
    }

    fn marcar_bloques(&mut self, visto: &mut [u8], c: &mut Comprobacion, ini: u64, n: u64, dueno: u32) {
        for b in ini..ini + n {
            if b >= self.g.bloques {
                c.bloques_sin_marcar += 1;
                c.anotar(format!("nodo {}: bloque {} fuera del volumen", dueno, b));
                continue;
            }
            if bit(visto, b as usize) {
                c.bloques_compartidos += 1;
                c.anotar(format!("nodo {}: bloque {} ya tenía dueño", dueno, b));
            } else {
                poner_bit(visto, b as usize);
            }
        }
    }

    fn contar_nodo(&mut self, ino: &Inodo, visto: &mut [u8], xattr: &mut BTreeSet<u64>, c: &mut Comprobacion) -> R<()> {
        let n = ino.num;
        if self.tiene_mapa(ino) {
            if self.con_extents(ino) {
                for e in self.ext_listar(ino)? {
                    self.marcar_bloques(visto, c, e.pb, e.largo as u64, n);
                }
                for b in self.ext_bloques_arbol(ino)? {
                    self.marcar_bloques(visto, c, b, 1, n);
                }
            } else {
                for b in self.ind_todos_los_bloques(ino)? {
                    self.marcar_bloques(visto, c, b, 1, n);
                }
            }
        }
        let a = ino.acl(self.r.es64);
        if a != 0 && xattr.insert(a) {
            self.marcar_bloques(visto, c, a, 1, n);
        }
        Ok(())
    }
}
