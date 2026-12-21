//! Escritura de archivos comprimidos con LZNT1.
//!
//! Un atributo comprimido se reparte en unidades de compresión de `2^unidad`
//! clústeres (16 en NTFS 3.1). Cada unidad está en una de tres formas: sin
//! asignar (son ceros), entera sin comprimir (todos sus clústeres asignados) o
//! comprimida con LZNT1 en los primeros clústeres y el resto sin asignar. Como
//! el tamaño comprimido de una unidad cambia con lo que se escriba, escribir en
//! un archivo comprimido es: leer cada unidad que se toca, cambiarla en
//! memoria, comprimirla otra vez y dejarla en los clústeres que necesite,
//! devolviendo los viejos.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::ejecuciones::{self, Ejecucion};
use crate::fichero::Fichero;
use crate::formato::*;
use crate::lznt1;
use crate::registro::*;
use crate::volumen::{R, Volumen};

/// Cuántos clústeres de unidades ya asignados hay en `runs`.
fn asignados(runs: &[Ejecucion]) -> u64 {
    ejecuciones::clusteres_asignados(runs)
}

impl<B: AparatoBloques> Volumen<B> {
    /// El contenido (sin comprimir) de la unidad `k` de un atributo comprimido.
    pub(crate) fn leer_unidad(&mut self, n: &NoRes, k: u64) -> R<Vec<u8>> {
        if n.unidad == 0 || n.unidad > 16 {
            return Err(ErrorArchivos::NoSoportado);
        }
        let cl = self.g.bytes_cluster as u64;
        let u_cl = 1u64 << n.unidad;
        let u_bytes = u_cl * cl;
        let vcn0 = k * u_cl;
        let mut con = 0u64;
        let mut huecos = 0u64;
        for v in vcn0..vcn0 + u_cl {
            match ejecuciones::localizar(&n.runs, v) {
                Some(i) if n.runs[i].lcn.is_some() => con += 1,
                _ => huecos += 1,
            }
        }
        let mut unidad = vec![0u8; u_bytes as usize];
        if con == 0 {
            // Todo ceros.
        } else if huecos == 0 {
            self.dev.leer_runs(&n.runs, cl, vcn0 * cl, &mut unidad)?;
        } else {
            let mut comp = vec![0u8; (con * cl) as usize];
            self.dev.leer_runs(&n.runs, cl, vcn0 * cl, &mut comp)?;
            if let Err(t) = lznt1::descomprimir(&comp, &mut unidad) {
                return Err(self.dano_propio(t, vcn0, 0, 0));
            }
        }
        Ok(unidad)
    }

    /// Deja `contenido` (una unidad entera) como la unidad `k`: sin asignar si
    /// es todo ceros, comprimida si gana al menos un clúster, sin comprimir si
    /// no. Devuelve al volumen los clústeres que la unidad tenía.
    fn poner_unidad(&mut self, runs: &mut Vec<Ejecucion>, unidad: u16, k: u64, contenido: &[u8]) -> R<()> {
        let cl = self.g.bytes_cluster as u64;
        let u_cl = 1u64 << unidad;
        let vcn0 = k * u_cl;
        let (bytes, clusteres) = if contenido.iter().all(|&b| b == 0) {
            (Vec::new(), 0)
        } else {
            let comp = lznt1::comprimir(contenido);
            let c = (comp.len() as u64 + cl - 1) / cl;
            if c < u_cl { (comp, c) } else { (contenido.to_vec(), u_cl) }
        };
        let mut tramos: Vec<(u64, u64)> = Vec::new();
        if clusteres > 0 {
            let cerca = runs.iter().rev().find(|r| r.vcn < vcn0).and_then(|r| r.lcn.map(|l| l + r.largo));
            tramos = self.asignar_clusteres(clusteres, cerca)?;
            let mut tmp: Vec<Ejecucion> = Vec::new();
            for &(l, c) in &tramos {
                ejecuciones::agregar(&mut tmp, Some(l), c);
            }
            let mut relleno = bytes;
            relleno.resize((clusteres * cl) as usize, 0);
            if let Err(e) = self.dev.escribir_runs(&tmp, cl, 0, &relleno) {
                for &(l, c) in &tramos {
                    let _ = self.liberar_clusteres(l, c);
                }
                return Err(e);
            }
        }
        let viejos = ejecuciones::poner_rango(runs, vcn0, u_cl, None);
        let mut pos = vcn0;
        for &(l, c) in &tramos {
            ejecuciones::poner_rango(runs, pos, c, Some(l));
            pos += c;
        }
        for (l, c) in viejos {
            self.liberar_clusteres(l, c)?;
        }
        Ok(())
    }

    /// Asegura que `runs` cubra `unidades` unidades enteras (con huecos).
    fn cubrir_unidades(runs: &mut Vec<Ejecucion>, unidad: u16, unidades: u64) {
        let u_cl = 1u64 << unidad;
        let cov = ejecuciones::clusteres(runs);
        let objetivo = unidades * u_cl;
        if objetivo > cov {
            ejecuciones::agregar(runs, None, objetivo - cov);
        }
    }

    /// Pone al día los tamaños de un atributo comprimido a partir de sus
    /// ejecuciones y su tamaño real.
    fn cuadrar_tamanos(&self, n: &mut NoRes) {
        let cl = self.g.bytes_cluster as u64;
        let ub = (1u64 << n.unidad) * cl;
        let unidades = (n.real + ub - 1) / ub;
        let u_cl = 1u64 << n.unidad;
        if ejecuciones::clusteres(&n.runs) > unidades * u_cl {
            // Solo puede sobrar cobertura de huecos.
            ejecuciones::recortar(&mut n.runs, unidades * u_cl);
        }
        n.asignado = unidades * ub;
        n.inicializado = n.real;
        n.comprimido = asignados(&n.runs) * cl;
    }

    /// Escribe `datos` en un atributo comprimido desde `offset`. Devuelve
    /// cuántos bytes escribió (menos si se acaba el espacio).
    pub(crate) fn escribir_comprimido(&mut self, f: &mut Fichero, idx: usize, offset: u64, datos: &[u8]) -> R<usize> {
        let cl = self.g.bytes_cluster as u64;
        let mut n = match f.atributos[idx].no_res() {
            Some(n) => n.clone(),
            None => return Err(ErrorArchivos::NoSoportado),
        };
        if n.unidad == 0 || n.unidad > 16 {
            return Err(ErrorArchivos::NoSoportado);
        }
        let ub = (1u64 << n.unidad) * cl;
        let fin = offset.checked_add(datos.len() as u64).ok_or(ErrorArchivos::ArchivoGrande)?;
        Self::cubrir_unidades(&mut n.runs, n.unidad, (n.real.max(fin) + ub - 1) / ub);
        let mut hecho = 0usize;
        let mut fallo: Option<ErrorArchivos> = None;
        while hecho < datos.len() {
            let pos = offset + hecho as u64;
            let k = pos / ub;
            let dentro = (pos % ub) as usize;
            let t = (datos.len() - hecho).min(ub as usize - dentro);
            let mut unidad = if dentro == 0 && t as u64 == ub { vec![0u8; ub as usize] } else {
                match self.leer_unidad(&n, k) {
                    Ok(u) => u,
                    Err(e) => {
                        fallo = Some(e);
                        break;
                    }
                }
            };
            unidad[dentro..dentro + t].copy_from_slice(&datos[hecho..hecho + t]);
            if let Err(e) = self.poner_unidad(&mut n.runs, n.unidad, k, &unidad) {
                fallo = Some(e);
                break;
            }
            hecho += t;
        }
        if hecho > 0 {
            n.real = n.real.max(offset + hecho as u64);
        }
        self.cuadrar_tamanos(&mut n);
        f.atributos[idx].datos = Datos::No(n);
        match fallo {
            Some(e) if hecho == 0 => Err(e),
            _ => Ok(hecho),
        }
    }

    /// Cambia el tamaño de un atributo comprimido. Al crecer, lo nuevo lee
    /// ceros (unidades sin asignar); al encoger se devuelven las unidades que
    /// sobran y se ponen en cero los bytes que quedan después del final en la
    /// última unidad.
    pub(crate) fn redimensionar_comprimido(&mut self, f: &mut Fichero, idx: usize, nuevo: u64) -> R<()> {
        let cl = self.g.bytes_cluster as u64;
        let mut n = match f.atributos[idx].no_res() {
            Some(n) => n.clone(),
            None => return Err(ErrorArchivos::NoSoportado),
        };
        if n.unidad == 0 || n.unidad > 16 {
            return Err(ErrorArchivos::NoSoportado);
        }
        if nuevo == n.real {
            return Ok(());
        }
        let u_cl = 1u64 << n.unidad;
        let ub = u_cl * cl;
        if nuevo == 0 {
            // Un archivo vacío vuelve a ser residente.
            let liberados = ejecuciones::recortar(&mut n.runs, 0);
            for (l, c) in liberados {
                self.liberar_clusteres(l, c)?;
            }
            let a = &mut f.atributos[idx];
            a.banderas &= !ATR_COMPRIMIDO;
            a.datos = Datos::Res(Vec::new());
            return Ok(());
        }
        let unidades = (nuevo + ub - 1) / ub;
        if nuevo < n.real {
            let liberados = ejecuciones::recortar(&mut n.runs, unidades * u_cl);
            for (l, c) in liberados {
                self.liberar_clusteres(l, c)?;
            }
            if nuevo % ub != 0 {
                let k = nuevo / ub;
                let mut unidad = self.leer_unidad(&n, k)?;
                unidad[(nuevo % ub) as usize..].fill(0);
                self.poner_unidad(&mut n.runs, n.unidad, k, &unidad)?;
            }
        } else {
            Self::cubrir_unidades(&mut n.runs, n.unidad, unidades);
        }
        n.real = nuevo;
        self.cuadrar_tamanos(&mut n);
        f.atributos[idx].datos = Datos::No(n);
        Ok(())
    }
}
