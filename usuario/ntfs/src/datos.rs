//! Los datos de un atributo: leer (también comprimidos con LZNT1 y dispersos),
//! escribir y cambiar de tamaño, pasando de residente a no residente cuando
//! el valor ya no cabe en el registro y creando huecos en los archivos grandes.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::ejecuciones::{self, Ejecucion};
use crate::fichero::Fichero;
use crate::formato::*;
use crate::lznt1;
use crate::registro::*;
use crate::volumen::{R, Volumen};

/// Unidad de compresión y de huecos de un archivo disperso, en clústeres.
const UNIDAD_DISPERSO: u64 = 16;
/// Cuántos clústeres de hueco hacen falta para volver dispersa una escritura
/// lejos del final.
const UMBRAL_HUECO: u64 = 16;

impl<B: AparatoBloques> Volumen<B> {
    /// Lee hasta `buf.len()` bytes del atributo desde `offset`; devuelve cuántos
    /// leyó (menos solo si el atributo termina antes). Lo que pasa del tamaño
    /// inicializado y los huecos leen ceros.
    pub(crate) fn leer_atributo(&mut self, a: &Atributo, offset: u64, buf: &mut [u8]) -> R<usize> {
        match &a.datos {
            Datos::Res(v) => {
                if offset >= v.len() as u64 {
                    return Ok(0);
                }
                let o = offset as usize;
                let n = buf.len().min(v.len() - o);
                buf[..n].copy_from_slice(&v[o..o + n]);
                Ok(n)
            }
            Datos::No(n) => {
                if offset >= n.real {
                    return Ok(0);
                }
                if a.banderas & ATR_CIFRADO != 0 {
                    return Err(ErrorArchivos::NoSoportado);
                }
                let cuantos = (buf.len() as u64).min(n.real - offset) as usize;
                if a.banderas & ATR_COMPRIMIDO != 0 && n.unidad > 0 {
                    self.leer_comprimido(n, offset, &mut buf[..cuantos])?;
                    return Ok(cuantos);
                }
                let ini = n.inicializado.min(n.real);
                let reales = if offset < ini { ((ini - offset).min(cuantos as u64)) as usize } else { 0 };
                if reales > 0 {
                    let cl = self.g.bytes_cluster as u64;
                    self.dev.leer_runs(&n.runs, cl, offset, &mut buf[..reales])?;
                }
                buf[reales..cuantos].fill(0);
                Ok(cuantos)
            }
        }
    }

    /// Lee de un atributo comprimido: cada unidad de compresión (2^unidad
    /// clústeres) está sin asignar (ceros), entera sin comprimir o comprimida con
    /// LZNT1 en los clústeres asignados al principio de la unidad.
    fn leer_comprimido(&mut self, n: &NoRes, offset: u64, buf: &mut [u8]) -> R<()> {
        if n.unidad == 0 || n.unidad > 16 {
            return Err(ErrorArchivos::NoSoportado);
        }
        let cl = self.g.bytes_cluster as u64;
        let u_cl = 1u64 << n.unidad;
        let u_bytes = u_cl * cl;
        let mut hecho = 0usize;
        while hecho < buf.len() {
            let pos = offset + hecho as u64;
            let k = pos / u_bytes;
            let dentro = (pos % u_bytes) as usize;
            let vcn0 = k * u_cl;
            let mut asignados = 0u64;
            let mut huecos = 0u64;
            for v in vcn0..vcn0 + u_cl {
                match ejecuciones::localizar(&n.runs, v) {
                    Some(i) if n.runs[i].lcn.is_some() => asignados += 1,
                    _ => huecos += 1,
                }
            }
            let mut unidad = vec![0u8; u_bytes as usize];
            if asignados == 0 {
                // Todo ceros.
            } else if huecos == 0 {
                self.dev.leer_runs(&n.runs, cl, vcn0 * cl, &mut unidad)?;
            } else {
                let mut comp = vec![0u8; (asignados * cl) as usize];
                self.dev.leer_runs(&n.runs, cl, vcn0 * cl, &mut comp)?;
                if let Err(t) = lznt1::descomprimir(&comp, &mut unidad) {
                    return Err(self.dano_propio(t, vcn0, 0, 0));
                }
            }
            let cuantos = (buf.len() - hecho).min(unidad.len() - dentro);
            buf[hecho..hecho + cuantos].copy_from_slice(&unidad[dentro..dentro + cuantos]);
            hecho += cuantos;
        }
        Ok(())
    }

    /// Si el atributo con `nueva_len` bytes de valor residente cabe en el
    /// registro base junto con todos los demás.
    pub(crate) fn cabe_en_base(&self, f: &Fichero, idx: usize, nueva_len: usize) -> bool {
        let (_, cap) = espacio_atributos(self.g.tam_registro as usize);
        let mut total = 0usize;
        for (i, a) in f.atributos.iter().enumerate() {
            total += if i == idx { tam_residente(a, nueva_len) } else { tam_atributo(a) };
        }
        total <= cap
    }

    /// Pasa un atributo residente a no residente con su mismo contenido.
    pub(crate) fn hacer_no_residente(&mut self, f: &mut Fichero, idx: usize) -> R<()> {
        let cl = self.g.bytes_cluster as u64;
        let v = match f.atributos[idx].valor() {
            Some(v) => v.clone(),
            None => return Ok(()),
        };
        let largo = v.len() as u64;
        let n_cl = (largo + cl - 1) / cl;
        let tramos = if n_cl > 0 { self.asignar_clusteres(n_cl, None)? } else { Vec::new() };
        let mut runs: Vec<Ejecucion> = Vec::new();
        for &(l, c) in &tramos {
            ejecuciones::agregar(&mut runs, Some(l), c);
        }
        if !v.is_empty() {
            if let Err(e) = self.dev.escribir_runs(&runs, cl, 0, &v) {
                for &(l, c) in &tramos {
                    let _ = self.liberar_clusteres(l, c);
                }
                return Err(e);
            }
        }
        f.atributos[idx].datos = Datos::No(NoRes { runs, asignado: n_cl * cl, real: largo, inicializado: largo, comprimido: 0, unidad: 0 });
        Ok(())
    }

    /// Devuelve al volumen los clústeres de un atributo no residente.
    pub(crate) fn liberar_atributo(&mut self, a: &Atributo) -> R<()> {
        if let Datos::No(n) = &a.datos {
            for r in &n.runs {
                if let Some(l) = r.lcn {
                    self.liberar_clusteres(l, r.largo)?;
                }
            }
        }
        Ok(())
    }

    /// Escribe ceros en `[desde, hasta)` del contenido de `runs`, solo donde hay
    /// clústeres asignados (los huecos ya leen ceros).
    fn poner_ceros_reales(&mut self, runs: &[Ejecucion], desde: u64, hasta: u64) -> R<()> {
        if desde >= hasta {
            return Ok(());
        }
        let cl = self.g.bytes_cluster as u64;
        let ceros = vec![0u8; 64 * 1024];
        let mut pos = desde;
        while pos < hasta {
            let vcn = pos / cl;
            let i = match ejecuciones::localizar(runs, vcn) {
                Some(i) => i,
                None => break,
            };
            let r = runs[i];
            let fin_run = r.fin_vcn() * cl;
            let tope = hasta.min(fin_run);
            if r.lcn.is_some() {
                let mut p = pos;
                while p < tope {
                    let n = ((tope - p) as usize).min(ceros.len());
                    self.dev.escribir_runs(runs, cl, p, &ceros[..n])?;
                    p += n as u64;
                }
            }
            pos = tope;
        }
        Ok(())
    }

    /// Hace que el atributo sea disperso (por unidades de 16 clústeres).
    fn volver_disperso(&mut self, f: &mut Fichero, idx: usize) {
        let a = &mut f.atributos[idx];
        a.banderas |= ATR_DISPERSO;
        if let Datos::No(n) = &mut a.datos {
            if n.unidad == 0 {
                n.unidad = 4;
            }
        }
        if a.tipo == TIPO_DATOS && a.nombre.is_empty() {
            let b = f.atributos_archivo();
            f.poner_atributos_archivo(b | ARCH_DISPERSO);
        }
    }

    /// Agrega al final del atributo un hueco para que lo que cubren las
    /// ejecuciones llegue a `vcn` (redondeado a la unidad si es disperso).
    fn cubrir_con_hueco(n: &mut NoRes, disperso: bool, vcn: u64) {
        let cov = ejecuciones::clusteres(&n.runs);
        let objetivo = if disperso { alinear(vcn, UNIDAD_DISPERSO) } else { vcn };
        if objetivo > cov {
            ejecuciones::agregar(&mut n.runs, None, objetivo - cov);
        }
    }

    /// Escribe `datos` en el atributo desde `offset`. Devuelve cuántos bytes
    /// escribió (menos si se acaba el espacio). Un atributo residente que ya no
    /// cabe pasa a no residente; escribir lejos del final deja un hueco.
    pub(crate) fn escribir_atributo(&mut self, f: &mut Fichero, idx: usize, offset: u64, datos: &[u8]) -> R<usize> {
        if datos.is_empty() {
            return Ok(0);
        }
        if f.atributos[idx].banderas & (ATR_CIFRADO | ATR_COMPRIMIDO) != 0 {
            return Err(ErrorArchivos::NoSoportado);
        }
        let fin = offset.checked_add(datos.len() as u64).ok_or(ErrorArchivos::ArchivoGrande)?;
        if fin > i64::MAX as u64 / 2 {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        if let Datos::Res(v) = &f.atributos[idx].datos {
            let nueva = (fin as usize).max(v.len());
            if fin < 1 << 30 && self.cabe_en_base(f, idx, nueva) {
                let o = offset as usize;
                let v = f.atributos[idx].valor_mut().unwrap();
                if v.len() < o + datos.len() {
                    v.resize(o + datos.len(), 0);
                }
                v[o..o + datos.len()].copy_from_slice(datos);
                return Ok(datos.len());
            }
            self.hacer_no_residente(f, idx)?;
        }
        let cl = self.g.bytes_cluster as u64;
        let tipo = f.atributos[idx].tipo;
        let a_vcn = offset / cl;
        let mut fin = fin;
        let mut b_vcn = (fin + cl - 1) / cl;
        let cov = ejecuciones::clusteres(&f.atributos[idx].no_res().unwrap().runs);
        let disperso = f.atributos[idx].banderas & ATR_DISPERSO != 0;
        // 1. Cubrir con clústeres lo que se va a escribir.
        if b_vcn > cov {
            let inicio_real = a_vcn.max(cov);
            let hueco = inicio_real - cov;
            let mut desde = cov;
            if hueco > 0 && (disperso || (hueco >= UMBRAL_HUECO && tipo == TIPO_DATOS)) {
                if !disperso {
                    self.volver_disperso(f, idx);
                }
                let n = f.atributos[idx].no_res_mut().unwrap();
                ejecuciones::agregar(&mut n.runs, None, hueco);
                desde = inicio_real;
            }
            let disperso = f.atributos[idx].banderas & ATR_DISPERSO != 0;
            let necesarios = b_vcn - desde;
            let extra = if !disperso && tipo == TIPO_DATOS { (cov / 4).min((1 << 20) / cl) } else { 0 };
            let cerca = f.atributos[idx].no_res().unwrap().runs.iter().rev().find_map(|r| r.lcn.map(|l| l + r.largo));
            let tramos = match self.asignar_clusteres(necesarios + extra, cerca) {
                Ok(t) => t,
                Err(ErrorArchivos::SinEspacio) => {
                    // Lo que se pueda: tantos clústeres como queden libres.
                    let libres = self.clusteres_libres()?;
                    if libres == 0 {
                        return Err(ErrorArchivos::SinEspacio);
                    }
                    let t = self.asignar_clusteres(libres.min(necesarios), cerca)?;
                    let tope = (desde + libres.min(necesarios)) * cl;
                    if tope <= offset {
                        for &(l, c) in &t {
                            let _ = self.liberar_clusteres(l, c);
                        }
                        return Err(ErrorArchivos::SinEspacio);
                    }
                    fin = fin.min(tope);
                    b_vcn = (fin + cl - 1) / cl;
                    t
                }
                Err(e) => return Err(e),
            };
            let n = f.atributos[idx].no_res_mut().unwrap();
            for &(l, c) in &tramos {
                ejecuciones::agregar(&mut n.runs, Some(l), c);
            }
            let cubierto = ejecuciones::clusteres(&n.runs);
            if f.atributos[idx].banderas & ATR_DISPERSO != 0 {
                let n = f.atributos[idx].no_res_mut().unwrap();
                Self::cubrir_con_hueco(n, true, cubierto);
            }
            let n = f.atributos[idx].no_res_mut().unwrap();
            n.asignado = ejecuciones::clusteres(&n.runs) * cl;
        }
        let datos = &datos[..(fin - offset) as usize];
        // 2. Huecos dentro de lo que ya estaba cubierto.
        let cov_ahora = ejecuciones::clusteres(&f.atributos[idx].no_res().unwrap().runs);
        let tope_huecos = b_vcn.min(cov_ahora);
        let mut v = a_vcn;
        while v < tope_huecos {
            let n = f.atributos[idx].no_res().unwrap();
            let i = match ejecuciones::localizar(&n.runs, v) {
                Some(i) => i,
                None => break,
            };
            let r = n.runs[i];
            let hasta = r.fin_vcn().min(tope_huecos);
            if r.lcn.is_none() {
                let largo = hasta - v;
                let tramos = self.asignar_clusteres(largo, None)?;
                let mut pos = v;
                for &(l, c) in &tramos {
                    let n = f.atributos[idx].no_res_mut().unwrap();
                    ejecuciones::poner_rango(&mut n.runs, pos, c, Some(l));
                    let runs = f.atributos[idx].no_res().unwrap().runs.clone();
                    self.poner_ceros_reales(&runs, pos * cl, (pos + c) * cl)?;
                    pos += c;
                }
                let n = f.atributos[idx].no_res_mut().unwrap();
                ejecuciones::normalizar(&mut n.runs, 0);
            }
            v = hasta;
        }
        // 3. Lo que había entre el final inicializado y el principio de la escritura.
        let (init, runs) = {
            let n = f.atributos[idx].no_res().unwrap();
            (n.inicializado, n.runs.clone())
        };
        if offset > init {
            self.poner_ceros_reales(&runs, init, offset)?;
        }
        // 4. Los datos.
        self.dev.escribir_runs(&runs, cl, offset, datos)?;
        let n = f.atributos[idx].no_res_mut().unwrap();
        n.inicializado = n.inicializado.max(fin);
        n.real = n.real.max(fin);
        Ok(datos.len())
    }

    /// Cambia el tamaño real de un atributo. Al crecer, lo nuevo lee ceros (con
    /// `ceros` se escriben de verdad y queda inicializado); al encoger, los
    /// clústeres sobrantes se devuelven.
    pub(crate) fn redimensionar_atributo(&mut self, f: &mut Fichero, idx: usize, nuevo: u64, ceros: bool) -> R<()> {
        let cl = self.g.bytes_cluster as u64;
        if let Datos::Res(v) = &f.atributos[idx].datos {
            let actual = v.len();
            if nuevo <= actual as u64 {
                f.atributos[idx].valor_mut().unwrap().truncate(nuevo as usize);
                return Ok(());
            }
            if nuevo < 1 << 30 && self.cabe_en_base(f, idx, nuevo as usize) {
                f.atributos[idx].valor_mut().unwrap().resize(nuevo as usize, 0);
                return Ok(());
            }
            self.hacer_no_residente(f, idx)?;
        }
        if f.atributos[idx].banderas & (ATR_CIFRADO | ATR_COMPRIMIDO) != 0 {
            return Err(ErrorArchivos::NoSoportado);
        }
        let tipo = f.atributos[idx].tipo;
        let sin_nombre = f.atributos[idx].nombre.is_empty();
        let disperso = f.atributos[idx].banderas & ATR_DISPERSO != 0;
        let real = f.atributos[idx].no_res().unwrap().real;
        if nuevo == real {
            return Ok(());
        }
        if nuevo < real {
            let n_vcn = (nuevo + cl - 1) / cl;
            let n = f.atributos[idx].no_res_mut().unwrap();
            let liberados = ejecuciones::recortar(&mut n.runs, n_vcn);
            if disperso {
                Self::cubrir_con_hueco(n, true, n_vcn);
            }
            n.asignado = ejecuciones::clusteres(&n.runs) * cl;
            n.real = nuevo;
            n.inicializado = n.inicializado.min(nuevo);
            for (l, c) in liberados {
                self.liberar_clusteres(l, c)?;
            }
            if nuevo == 0 && tipo == TIPO_DATOS && sin_nombre && !disperso {
                f.atributos[idx].datos = Datos::Res(Vec::new());
            }
            return Ok(());
        }
        // Crecer.
        let n_vcn = (nuevo + cl - 1) / cl;
        let cov = ejecuciones::clusteres(&f.atributos[idx].no_res().unwrap().runs);
        if n_vcn > cov {
            let falta = n_vcn - cov;
            if disperso || (falta >= UMBRAL_HUECO && tipo == TIPO_DATOS && !ceros) {
                if !disperso {
                    self.volver_disperso(f, idx);
                }
                let n = f.atributos[idx].no_res_mut().unwrap();
                Self::cubrir_con_hueco(n, true, n_vcn);
            } else {
                let cerca = f.atributos[idx].no_res().unwrap().runs.iter().rev().find_map(|r| r.lcn.map(|l| l + r.largo));
                let tramos = self.asignar_clusteres(falta, cerca)?;
                let n = f.atributos[idx].no_res_mut().unwrap();
                for &(l, c) in &tramos {
                    ejecuciones::agregar(&mut n.runs, Some(l), c);
                }
            }
            let n = f.atributos[idx].no_res_mut().unwrap();
            n.asignado = ejecuciones::clusteres(&n.runs) * cl;
        }
        if ceros {
            let (desde, runs) = {
                let n = f.atributos[idx].no_res().unwrap();
                (n.inicializado.min(n.real), n.runs.clone())
            };
            self.poner_ceros_reales(&runs, desde, nuevo)?;
            let n = f.atributos[idx].no_res_mut().unwrap();
            n.inicializado = nuevo;
        }
        let n = f.atributos[idx].no_res_mut().unwrap();
        n.real = nuevo;
        Ok(())
    }
}
