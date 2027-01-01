//! `fallocate` sobre un tramo (soltarlo, quitarlo o abrir uno) y las banderas
//! del nodo (`lsattr`, `chattr`).
//!
//! El árbol de extents se arma de nuevo con la lista transformada, dentro de
//! una sola operación: o queda entero, o no cambia nada.

use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{CambioTramo, ErrorArchivos};
use comun::bloques::AparatoBloques;

use crate::extents::{Ext, Mapeo};
use crate::formato::*;
use crate::volumen::{R, Volumen};

/// Las banderas que se muestran (`EXT4_FL_USER_VISIBLE`).
const VISIBLES: u32 = 0x725B_DFFF;
/// Las que se pueden poner y quitar, y que heredan los nodos nuevos: solo las
/// que se cumplen.
pub(crate) const CAMBIABLES: u32 = FLAG_NO_VOLCAR | FLAG_SIN_ACCESO;
/// `i_projid` en el nodo.
const DESP_PROYECTO: usize = 0x9C;

impl<B: AparatoBloques> Volumen<B> {
    pub(crate) fn op_cambiar_tramo(&mut self, nodo: u64, cambio: CambioTramo, desde: u64, largo: u64) -> R<()> {
        let n = self.numero_de(nodo)?;
        let ino = self.nodo_vivo(n)?;
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        if ino.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if !ino.es_regular() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        // Sin extents (mapa clásico o datos en línea) no se hace.
        if self.es_en_linea(&ino) || !self.con_extents(&ino) || ino.datos_son_metadatos() {
            return Err(ErrorArchivos::NoSoportado);
        }
        let tb = self.tb as u64;
        let tam = ino.tamano(self.r.dir_grande);
        let mut fin = desde.checked_add(largo).ok_or(ErrorArchivos::ArchivoGrande)?;
        if largo == 0 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        match cambio {
            CambioTramo::Perforar => {
                if desde >= tam {
                    return Ok(());
                }
                if fin >= tam {
                    fin = tam.div_ceil(tb) * tb;
                }
            }
            CambioTramo::Quitar => {
                if desde % tb != 0 || largo % tb != 0 || fin >= tam {
                    return Err(ErrorArchivos::ArgumentoInvalido);
                }
            }
            CambioTramo::Insertar => {
                if desde % tb != 0 || largo % tb != 0 || desde >= tam {
                    return Err(ErrorArchivos::ArgumentoInvalido);
                }
                if tam.checked_add(largo).is_none_or(|t| t > self.tamano_maximo()) {
                    return Err(ErrorArchivos::ArchivoGrande);
                }
            }
        }
        // Con la transacción vacía, lo de esta operación cabe en el diario.
        self.confirmar()?;
        self.atomico(|s| {
            let mut ino = s.nodo_vivo(n)?;
            let (a, b) = match cambio {
                // Solo los bloques que quedan enteros dentro del tramo.
                CambioTramo::Perforar => (desde.div_ceil(tb), (fin / tb).max(desde.div_ceil(tb))),
                _ => (desde / tb, fin / tb),
            };
            s.ext_rehacer(&mut ino, cambio, a, b, largo / tb)?;
            match cambio {
                CambioTramo::Perforar => {
                    // Lo que queda de los bloques de las orillas, en ceros.
                    s.ceros_en_bloque(&ino, desde, fin.min(a * tb))?;
                    let cola = (b * tb).max(desde);
                    if cola >= a * tb {
                        s.ceros_en_bloque(&ino, cola, fin)?;
                    }
                }
                CambioTramo::Quitar => ino.poner_tamano(tam - largo),
                CambioTramo::Insertar => ino.poner_tamano(tam + largo),
            }
            s.marcar_modificado(&mut ino);
            s.escribir_inodo(&ino)
        })
    }

    /// Arma de nuevo el árbol: sin los bloques `[a, b)` (soltar y quitar), con
    /// lo de después corrido `n` bloques (quitar e insertar).
    fn ext_rehacer(&mut self, ino: &mut Inodo, cambio: CambioTramo, a: u64, b: u64, n: u64) -> R<()> {
        let insertar = matches!(cambio, CambioTramo::Insertar);
        // Insertar no suelta nada: solo parte en `a`.
        let b = if insertar { a } else { b };
        let mut nueva: Vec<Ext> = Vec::new();
        let mut sueltos: Vec<(u64, u64)> = Vec::new();
        let mut cambia = false;
        for e in self.ext_listar(ino)? {
            self.validar_rango(e.pb, e.largo as u64, "extent fuera del volumen o sobre el sistema")?;
            let (ini, z) = (e.lb as u64, e.fin());
            let parte = |desde: u64, hasta: u64, lb: u64| Ext {
                lb: lb as u32,
                largo: (hasta - desde) as u32,
                pb: e.pb + (desde - ini),
                sin_iniciar: e.sin_iniciar,
            };
            if ini < a {
                nueva.push(parte(ini, z.min(a), ini));
            }
            let (x, y) = (ini.max(a), z.min(b));
            if x < y {
                sueltos.push((e.pb + (x - ini), y - x));
                cambia = true;
            }
            let x = ini.max(b);
            if x < z {
                let lb = match cambio {
                    CambioTramo::Perforar => x,
                    CambioTramo::Quitar => x - n,
                    CambioTramo::Insertar => x + n,
                };
                if lb + (z - x) >= u32::MAX as u64 {
                    return Err(ErrorArchivos::ArchivoGrande);
                }
                cambia |= lb != x;
                nueva.push(parte(x, z, lb));
            }
        }
        if !cambia {
            return Ok(());
        }
        // Lo que ensucia tiene que caber en una transacción.
        let por_hoja = (self.tb - TAM_ENCABEZADO_EXTENT) / TAM_ENTRADA_EXTENT;
        let hojas = nueva.len() / por_hoja + 1;
        let grupos: BTreeSet<_> = sueltos.iter().map(|&(pb, _)| self.grupo_de_bloque(pb)).collect();
        if hojas + hojas / por_hoja + 2 * grupos.len() + 16 > self.umbral {
            return Err(ErrorArchivos::NoSoportado);
        }
        for bloque in self.ext_bloques_arbol(ino)? {
            self.liberar_bloques(bloque, 1, true)?;
            self.ajustar_bloques(ino, -1);
        }
        self.ext_iniciar_raiz(ino);
        for (pb, largo) in sueltos {
            self.liberar_bloques(pb, largo, false)?;
            self.ajustar_bloques(ino, -(largo as i64));
        }
        for e in nueva {
            self.ext_insertar(ino, e)?;
        }
        Ok(())
    }

    /// Ceros en `[desde, hasta)`, que está dentro de un bloque, si tiene datos.
    fn ceros_en_bloque(&mut self, ino: &Inodo, desde: u64, hasta: u64) -> R<()> {
        if desde >= hasta {
            return Ok(());
        }
        let tb = self.tb as u64;
        if let Mapeo::Mapeado { fisico, sin_iniciar: false, .. } = self.mapear(ino, desde / tb, 1)? {
            let mut bloque = vec![0u8; self.tb];
            self.leer_datos(fisico, &mut bloque)?;
            let o = (desde % tb) as usize;
            bloque[o..o + (hasta - desde) as usize].fill(0);
            self.escribir_datos(fisico, &bloque)?;
        }
        Ok(())
    }

    /// Las banderas visibles del nodo y su proyecto.
    pub(crate) fn op_banderas(&mut self, nodo: u64) -> R<(u32, u32)> {
        let n = self.numero_de(nodo)?;
        let ino = self.nodo_vivo(n)?;
        let proyecto = if self.ro_compat() & RO_PROYECTO != 0
            && ino.b.len() >= DESP_PROYECTO + 4
            && 128 + l16(&ino.b, 128) as usize >= DESP_PROYECTO + 4
        {
            l32(&ino.b, DESP_PROYECTO)
        } else {
            0
        };
        Ok((ino.banderas() & VISIBLES, proyecto))
    }

    /// Pone las banderas visibles; solo pueden cambiar las [`CAMBIABLES`].
    pub(crate) fn op_fijar_banderas(&mut self, nodo: u64, nuevas: u32) -> R<()> {
        let n = self.numero_de(nodo)?;
        self.nodo_vivo(n)?;
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        self.atomico(|s| {
            let mut ino = s.nodo_vivo(n)?;
            let cambian = (ino.banderas() & VISIBLES) ^ nuevas;
            if cambian & !CAMBIABLES != 0 {
                return Err(ErrorArchivos::NoSoportado);
            }
            ino.poner_banderas(ino.banderas() ^ cambian);
            let ahora = s.hora;
            ino.poner_cambio(ahora);
            s.escribir_inodo(&ino)
        })
    }
}
