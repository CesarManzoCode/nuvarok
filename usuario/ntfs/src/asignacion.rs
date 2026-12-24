//! Asignación de clústeres (`$Bitmap`) y de registros de la MFT (el atributo
//! `$BITMAP` de `$MFT`).

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::ejecuciones;
use crate::formato::*;
use crate::registro::*;
use crate::volumen::{R, Volumen};

const TROZO: usize = 4096;
/// Lo que se lee de una vez al contar los libres de todo el volumen.
const TROZO_CUENTA: usize = 128 * 1024;

impl<B: AparatoBloques> Volumen<B> {
    // ---- Clústeres -------------------------------------------------------

    fn leer_bitmap(&mut self, desde_byte: u64, buf: &mut [u8]) -> R<()> {
        let cl = self.g.bytes_cluster as u64;
        self.dev.leer_runs(&self.bitmap_runs, cl, desde_byte, buf)
    }

    fn escribir_bitmap(&mut self, desde_byte: u64, buf: &[u8]) -> R<()> {
        let cl = self.g.bytes_cluster as u64;
        self.dev.escribir_runs(&self.bitmap_runs, cl, desde_byte, buf)
    }

    /// Busca el primer tramo de clústeres libres en `[desde, hasta)`; devuelve
    /// su inicio y su largo, que no pasa de `max`.
    fn encontrar_tramo(&mut self, desde: u64, hasta: u64, max: u64) -> R<Option<(u64, u64)>> {
        let hasta = hasta.min(self.g.total_clusteres);
        let mut pos = desde;
        let mut ini: Option<u64> = None;
        let mut trozo = vec![0u8; TROZO];
        let mut base = u64::MAX;
        while pos < hasta {
            let byte = pos / 8;
            let b0 = byte / TROZO as u64 * TROZO as u64;
            if b0 != base {
                let n = (self.bitmap_tam.saturating_sub(b0)).min(TROZO as u64) as usize;
                trozo.fill(0xFF);
                if n > 0 {
                    self.leer_bitmap(b0, &mut trozo[..n])?;
                }
                base = b0;
            }
            let b = trozo[(byte - b0) as usize];
            let bit = (pos % 8) as u32;
            if bit == 0 && b == 0xFF && ini.is_none() {
                pos += 8;
                continue;
            }
            if bit == 0 && b == 0x00 && ini.is_some() {
                let ya = ini.unwrap();
                let nuevo = (pos + 8).min(hasta);
                if nuevo - ya >= max {
                    return Ok(Some((ya, max)));
                }
                pos = nuevo;
                continue;
            }
            if (b >> bit) & 1 != 0 {
                if let Some(i) = ini {
                    return Ok(Some((i, (pos - i).min(max))));
                }
            } else {
                match ini {
                    None => ini = Some(pos),
                    Some(i) => {
                        if pos + 1 - i >= max {
                            return Ok(Some((i, max)));
                        }
                    }
                }
            }
            pos += 1;
        }
        Ok(ini.map(|i| (i, (hasta - i).min(max))))
    }

    /// Pone o quita la marca de «en uso» a `largo` clústeres desde `lcn`.
    pub(crate) fn marcar_clusteres(&mut self, lcn: u64, largo: u64, usado: bool) -> R<()> {
        if largo == 0 {
            return Ok(());
        }
        let fin = lcn + largo;
        if fin > self.g.total_clusteres {
            return Err(self.dano_propio("clústeres fuera del volumen", lcn, self.g.total_clusteres, fin));
        }
        let b_ini = lcn / 8;
        let b_fin = (fin + 7) / 8;
        let mut buf = vec![0u8; (b_fin - b_ini) as usize];
        self.leer_bitmap(b_ini, &mut buf)?;
        let mut cambiados = 0u64;
        for c in lcn..fin {
            let i = (c / 8 - b_ini) as usize;
            let m = 1u8 << (c % 8);
            let estaba = buf[i] & m != 0;
            if estaba != usado {
                cambiados += 1;
            }
            if usado { buf[i] |= m } else { buf[i] &= !m }
        }
        self.escribir_bitmap(b_ini, &buf)?;
        if let Some(l) = self.libres.as_mut() {
            if usado { *l = l.saturating_sub(cambiados) } else { *l += cambiados }
        }
        Ok(())
    }

    /// Reserva `cuantos` clústeres, cerca de `cerca` si se da. Devuelve los
    /// tramos `(lcn, largo)`. Si no alcanzan, no deja nada reservado.
    pub(crate) fn asignar_clusteres(&mut self, cuantos: u64, cerca: Option<u64>) -> R<Vec<(u64, u64)>> {
        self.exigir_escritura()?;
        if cuantos == 0 {
            return Ok(Vec::new());
        }
        let total = self.g.total_clusteres;
        let pasadas: Vec<(u64, u64)> = match cerca {
            Some(c) if c < total => vec![(c, total), (0, c)],
            _ => {
                // Sin pista, lo último que se mira es la zona reservada para que
                // crezca la MFT.
                let z = self.zona_mft_fin.min(total);
                let p = self.proximo_cluster.max(z).min(total);
                vec![(p, total), (z, p), (0, z)]
            }
        };
        let mut tramos: Vec<(u64, u64)> = Vec::new();
        let mut falta = cuantos;
        for (desde, hasta) in pasadas {
            let mut pos = desde;
            while pos < hasta && falta > 0 {
                match self.encontrar_tramo(pos, hasta, falta)? {
                    Some((i, l)) => {
                        tramos.push((i, l));
                        falta -= l;
                        pos = i + l;
                    }
                    None => break,
                }
            }
            if falta == 0 {
                break;
            }
        }
        if falta > 0 {
            return Err(ErrorArchivos::SinEspacio);
        }
        for &(i, l) in &tramos {
            self.marcar_clusteres(i, l, true)?;
        }
        if let Some(&(i, l)) = tramos.last() {
            self.proximo_cluster = if i + l < total { i + l } else { 0 };
        }
        Ok(tramos)
    }

    /// Devuelve clústeres al volumen.
    pub(crate) fn liberar_clusteres(&mut self, lcn: u64, largo: u64) -> R<()> {
        self.marcar_clusteres(lcn, largo, false)?;
        if lcn < self.proximo_cluster && lcn >= self.zona_mft_fin {
            self.proximo_cluster = lcn;
        }
        Ok(())
    }

    /// Cuántos clústeres libres tiene el volumen.
    pub(crate) fn clusteres_libres(&mut self) -> R<u64> {
        if let Some(l) = self.libres {
            return Ok(l);
        }
        let total = self.g.total_clusteres;
        let mut libres = 0u64;
        let mut trozo = vec![0u8; TROZO_CUENTA];
        let mut byte = 0u64;
        while byte * 8 < total {
            let n = ((total + 7) / 8 - byte).min(TROZO_CUENTA as u64) as usize;
            self.leer_bitmap(byte, &mut trozo[..n])?;
            for (i, &b) in trozo[..n].iter().enumerate() {
                let base = (byte + i as u64) * 8;
                if base + 8 <= total {
                    libres += b.count_zeros() as u64;
                } else {
                    for bit in 0..(total - base) {
                        if b >> bit & 1 == 0 {
                            libres += 1;
                        }
                    }
                }
            }
            byte += n as u64;
        }
        self.libres = Some(libres);
        Ok(libres)
    }

    // ---- Registros de la MFT --------------------------------------------

    /// Los bytes del `$BITMAP` de `$MFT`.
    fn leer_bitmap_mft(&mut self, f0: &crate::fichero::Fichero) -> R<Vec<u8>> {
        match f0.buscar_sin_nombre(TIPO_MAPA_BITS) {
            Some(i) => {
                let a = f0.atributos[i].clone();
                self.leer_atributo_completo(&a)
            }
            None => Err(self.dano_propio("$MFT no tiene $BITMAP", 0, 1, 0)),
        }
    }

    /// Reserva un registro de la MFT. Devuelve su número y la secuencia que le
    /// toca. Si no queda ninguno, agranda `$MFT`.
    pub(crate) fn asignar_registro(&mut self) -> R<(u64, u16)> {
        self.exigir_escritura()?;
        for intento in 0..2 {
            let mut f0 = self.cargar(REG_MFT)?;
            let bits = self.leer_bitmap_mft(&f0)?;
            let total = self.registros_totales();
            let tope = total.min(bits.len() as u64 * 8);
            let mut elegido: Option<u64> = None;
            let desde = self.proximo_registro.clamp(REG_PRIMER_USUARIO, tope.max(REG_PRIMER_USUARIO));
            for rango in [(desde, tope), (REG_PRIMER_USUARIO, desde.min(tope))] {
                let mut n = rango.0;
                while n < rango.1 {
                    let i = (n / 8) as usize;
                    if bits[i] == 0xFF && n % 8 == 0 {
                        n += 8;
                        continue;
                    }
                    if bits[i] >> (n % 8) & 1 == 0 {
                        elegido = Some(n);
                        break;
                    }
                    n += 1;
                }
                if elegido.is_some() {
                    break;
                }
            }
            if let Some(n) = elegido {
                self.poner_bit_mft(&mut f0, n, true)?;
                self.proximo_registro = n + 1;
                let secuencia = match self.leer_registro_crudo(n) {
                    Ok(b) => {
                        let s = l16(&b, 0x10);
                        if s == 0 { 1 } else { s }
                    }
                    Err(_) => 1,
                };
                return Ok((n, secuencia));
            }
            if intento == 0 {
                self.extender_mft()?;
            }
        }
        Err(ErrorArchivos::SinNodos)
    }

    /// Marca un registro como usado o libre en el `$BITMAP` de `$MFT`.
    fn poner_bit_mft(&mut self, f0: &mut crate::fichero::Fichero, n: u64, usado: bool) -> R<()> {
        let i = match f0.buscar_sin_nombre(TIPO_MAPA_BITS) {
            Some(i) => i,
            None => return Err(self.dano_propio("$MFT no tiene $BITMAP", 0, 1, 0)),
        };
        let byte = n / 8;
        let m = 1u8 << (n % 8);
        match &mut f0.atributos[i].datos {
            Datos::Res(v) => {
                if byte as usize >= v.len() {
                    return Err(self.dano_propio("el $BITMAP de $MFT es más chico que los registros", n, v.len() as u64 * 8, n));
                }
                if usado { v[byte as usize] |= m } else { v[byte as usize] &= !m }
                self.guardar(f0)
            }
            Datos::No(_) => {
                let mut b = [0u8; 1];
                let a = f0.atributos[i].clone();
                self.leer_atributo(&a, byte, &mut b)?;
                if usado { b[0] |= m } else { b[0] &= !m }
                let antes = f0.atributos[i].no_res().map(|x| x.inicializado).unwrap_or(0);
                self.escribir_atributo(f0, i, byte, &b)?;
                if f0.atributos[i].no_res().map(|x| x.inicializado).unwrap_or(0) != antes {
                    self.guardar(f0)?;
                }
                Ok(())
            }
        }
    }

    /// Libera un registro de la MFT: lo deja sin la marca de en uso, con la
    /// secuencia siguiente, y quita su bit.
    pub(crate) fn liberar_registro(&mut self, n: u64) -> R<()> {
        self.exigir_escritura()?;
        let secuencia = match self.leer_registro_crudo(n) {
            Ok(b) => {
                let s = l16(&b, 0x10).wrapping_add(1);
                if s == 0 { 1 } else { s }
            }
            Err(_) => 1,
        };
        let libre = registro_libre(self.g.tam_registro as usize, n, secuencia);
        self.escribir_registro_crudo(n, &libre)?;
        let mut f0 = self.cargar(REG_MFT)?;
        self.poner_bit_mft(&mut f0, n, false)?;
        if n < self.proximo_registro {
            self.proximo_registro = n.max(REG_PRIMER_USUARIO);
        }
        Ok(())
    }

    /// Agrega registros al final de `$MFT`.
    fn extender_mft(&mut self) -> R<()> {
        let cl = self.g.bytes_cluster as u64;
        let rec = self.g.tam_registro as u64;
        let mut f0 = self.cargar(REG_MFT)?;
        let idat = f0.buscar_sin_nombre(TIPO_DATOS).ok_or(ErrorArchivos::NodoInvalido)?;
        let (viejo_real, viejo_runs) = match f0.atributos[idat].no_res() {
            Some(n) => (n.real, n.runs.clone()),
            None => return Err(self.dano_propio("$MFT: $DATA residente", 0, 1, 0)),
        };
        // Al menos 64 registros, redondeado a clústeres.
        let bytes_nuevos = crate::bytes::alinear((64 * rec).max(cl), cl);
        let n_cl = bytes_nuevos / cl;
        let cerca = viejo_runs.last().and_then(|r| r.lcn.map(|l| l + r.largo));
        let tramos = self.asignar_clusteres(n_cl, cerca)?;
        {
            let n = f0.atributos[idat].no_res_mut().unwrap();
            for &(l, c) in &tramos {
                ejecuciones::agregar(&mut n.runs, Some(l), c);
            }
            n.asignado += bytes_nuevos;
            n.real += bytes_nuevos;
            n.inicializado += bytes_nuevos;
        }
        // Los registros nuevos salen como libres, con la firma puesta.
        let nuevos_runs = f0.atributos[idat].no_res().map(|n| n.runs.clone()).unwrap_or_default();
        let primero = viejo_real / rec;
        let cantidad = bytes_nuevos / rec;
        let mut imagen = Vec::with_capacity(bytes_nuevos as usize);
        for k in 0..cantidad {
            imagen.extend_from_slice(&registro_libre(rec as usize, primero + k, 1));
        }
        self.dev.escribir_runs(&nuevos_runs, cl, viejo_real, &imagen)?;
        // El mapa de bits de `$MFT` tiene que cubrir los registros nuevos.
        let ibit = f0.buscar_sin_nombre(TIPO_MAPA_BITS).ok_or(ErrorArchivos::NodoInvalido)?;
        let total = (viejo_real + bytes_nuevos) / rec;
        let bytes_bits = alinear((total + 7) / 8, 8);
        if bytes_bits > f0.atributos[ibit].tam() {
            self.redimensionar_atributo(&mut f0, ibit, bytes_bits, true)?;
        }
        self.guardar(&mut f0)?;
        self.mft_runs = nuevos_runs;
        self.mft_tam = viejo_real + bytes_nuevos;
        Ok(())
    }

    /// Cuántos registros de la MFT están libres.
    pub(crate) fn registros_libres(&mut self) -> R<u64> {
        let f0 = self.cargar(REG_MFT)?;
        let bits = self.leer_bitmap_mft(&f0)?;
        let total = self.registros_totales().min(bits.len() as u64 * 8);
        let mut libres = 0;
        for n in 0..total {
            if bits[(n / 8) as usize] >> (n % 8) & 1 == 0 {
                libres += 1;
            }
        }
        Ok(libres + self.registros_totales().saturating_sub(total))
    }
}
