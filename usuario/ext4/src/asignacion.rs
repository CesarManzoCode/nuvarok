//! Asignación de bloques y de nodos: mapas de bits de cada grupo, descriptores
//! de grupo, banderas de grupo sin iniciar (`uninit_bg`) y sumas de los mapas.
//!
//! - Los bloques liberados en la transacción en curso no se reasignan hasta
//!   que se confirma: si se reasignaran y se escribieran datos encima, una
//!   caída antes de confirmar dejaría al archivo viejo con datos ajenos.
//! - Nunca se libera ni se asigna sobre las zonas fijas del sistema
//!   (superbloque, descriptores, mapas y tablas de nodos): un nodo dañado que
//!   apunte ahí es un error del volumen (D-035), no algo que se obedezca.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::formato::*;
use crate::volumen::{Gd, R, Volumen};

pub(crate) fn bit(b: &[u8], i: usize) -> bool {
    b[i >> 3] & (1 << (i & 7)) != 0
}

pub(crate) fn poner_bit(b: &mut [u8], i: usize) {
    b[i >> 3] |= 1 << (i & 7);
}

pub(crate) fn limpiar_bit(b: &mut [u8], i: usize) {
    b[i >> 3] &= !(1 << (i & 7));
}

/// Primer bit en cero de `desde` a `hasta` (sin incluir).
pub(crate) fn buscar_cero(b: &[u8], desde: usize, hasta: usize) -> Option<usize> {
    let mut i = desde;
    while i < hasta {
        if i & 7 == 0 && i + 8 <= hasta && b[i >> 3] == 0xFF {
            i += 8;
            continue;
        }
        if !bit(b, i) {
            return Some(i);
        }
        i += 1;
    }
    None
}

impl<B: AparatoBloques> Volumen<B> {
    // -----------------------------------------------------------------------
    // Zonas fijas
    // -----------------------------------------------------------------------

    /// Arma la lista de zonas fijas del sistema. Se llama al montar.
    pub(crate) fn armar_zonas(&mut self) -> R<()> {
        let mut zonas: Vec<(u64, u64)> = Vec::new();
        for g in 0..self.g.grupos {
            let inicio = self.primer_bloque_grupo(g);
            let n = self.bloques_meta_base(g);
            if n > 0 {
                zonas.push((inicio, inicio + n));
            }
            let d = self.gd_leer(g)?;
            zonas.push((d.bm_bloques, d.bm_bloques + 1));
            zonas.push((d.bm_inodos, d.bm_inodos + 1));
            zonas.push((d.tabla, d.tabla + self.g.itb));
        }
        zonas.sort_unstable();
        let mut unidas: Vec<(u64, u64)> = Vec::with_capacity(zonas.len());
        for z in zonas {
            match unidas.last_mut() {
                Some(u) if z.0 <= u.1 => {
                    if z.1 > u.1 {
                        u.1 = z.1;
                    }
                }
                _ => unidas.push(z),
            }
        }
        self.zonas = unidas;
        Ok(())
    }

    /// Si `[ini, ini+n)` toca una zona fija del sistema.
    pub(crate) fn toca_zona(&self, ini: u64, n: u64) -> bool {
        let fin = ini + n;
        // Búsqueda binaria de la primera zona que termina después de `ini`.
        let (mut a, mut z) = (0usize, self.zonas.len());
        while a < z {
            let m = (a + z) / 2;
            if self.zonas[m].1 <= ini {
                a = m + 1;
            } else {
                z = m;
            }
        }
        a < self.zonas.len() && self.zonas[a].0 < fin
    }

    /// La zona fija donde cae el bloque `b`, si cae en una.
    pub(crate) fn zona_de(&self, b: u64) -> Option<(u64, u64)> {
        let i = self.zonas.partition_point(|z| z.1 <= b);
        self.zonas.get(i).copied().filter(|z| z.0 <= b)
    }

    /// Comprueba que un rango de bloques de datos esté dentro del volumen y no
    /// pise zonas del sistema. Si no, el volumen está dañado.
    pub(crate) fn validar_rango(&mut self, ini: u64, n: u64, quien: &'static str) -> R<()> {
        if n == 0 || ini < self.g.primer_bloque || ini.checked_add(n).is_none_or(|f| f > self.g.bloques) {
            return Err(self.dano(quien, ini, self.g.bloques, ini.saturating_add(n)));
        }
        if self.toca_zona(ini, n) {
            return Err(self.dano(quien, ini, 0, n));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Mapas de bits
    // -----------------------------------------------------------------------

    fn marcar_relleno(&self, bm: &mut [u8], validos: usize) {
        for i in validos..bm.len() * 8 {
            poner_bit(bm, i);
        }
    }

    /// El mapa de bits de bloques de un grupo. Si el grupo no está iniciado en
    /// el disco, se arma como lo dejaría el formato: solo metadatos.
    pub(crate) fn bitmap_bloques(&mut self, g: u32) -> R<Vec<u8>> {
        let gd = self.gd_leer(g)?;
        let tb = self.g.tb;
        let validos = self.bloques_en_grupo(g) as usize;
        if self.usa_banderas_grupo() && gd.banderas & GD_BLOQUES_SIN_INICIAR != 0 {
            let mut bm = vec![0u8; tb];
            let inicio = self.primer_bloque_grupo(g);
            let fin = inicio + self.g.bpg as u64;
            let base = self.bloques_meta_base(g) as usize;
            for i in 0..base.min(validos) {
                poner_bit(&mut bm, i);
            }
            for h in 0..self.g.grupos {
                let dh = self.gd_leer(h)?;
                for (a, z) in [(dh.bm_bloques, dh.bm_bloques + 1), (dh.bm_inodos, dh.bm_inodos + 1), (dh.tabla, dh.tabla + self.g.itb)] {
                    let mut x = a.max(inicio);
                    while x < z.min(fin) {
                        poner_bit(&mut bm, (x - inicio) as usize);
                        x += 1;
                    }
                }
            }
            self.marcar_relleno(&mut bm, validos);
            return Ok(bm);
        }
        if gd.bm_bloques == 0 || gd.bm_bloques >= self.g.bloques {
            return Err(self.dano("mapa de bits de bloques fuera del volumen", gd.bm_bloques, self.g.bloques, g as u64));
        }
        let bm = self.meta(gd.bm_bloques)?;
        if self.r.csum {
            let calc = self.crc_meta(gd.bm_bloques, self.semilla, (self.g.bpg / 8) as usize);
            let (c, h) = self.recortar_csum(calc, gd.csum_bm_bloques);
            if c != h {
                return Err(self.dano("suma del mapa de bits de bloques", gd.bm_bloques, c as u64, h as u64));
            }
        }
        // Los metadatos del propio grupo tienen que figurar ocupados.
        let inicio = self.primer_bloque_grupo(g);
        let fin = inicio + self.bloques_en_grupo(g);
        for (a, z) in [(gd.bm_bloques, gd.bm_bloques + 1), (gd.bm_inodos, gd.bm_inodos + 1), (gd.tabla, gd.tabla + self.g.itb)] {
            let mut x = a.max(inicio);
            while x < z.min(fin) {
                if !bit(&bm, (x - inicio) as usize) {
                    return Err(self.dano("mapa de bits de bloques sin marcar un metadato", x, 1, 0));
                }
                x += 1;
            }
        }
        Ok(bm)
    }

    /// Las sumas de los mapas son de 16 bits si el descriptor no es de 64.
    fn recortar_csum(&self, calculada: u32, guardada: u32) -> (u32, u32) {
        if self.r.es64 && self.g.tam_desc >= 64 { (calculada, guardada) } else { (calculada & 0xFFFF, guardada & 0xFFFF) }
    }

    pub(crate) fn bitmap_inodos(&mut self, g: u32) -> R<Vec<u8>> {
        let gd = self.gd_leer(g)?;
        let tb = self.g.tb;
        if self.usa_banderas_grupo() && gd.banderas & GD_INODOS_SIN_INICIAR != 0 {
            let mut bm = vec![0u8; tb];
            self.marcar_relleno(&mut bm, self.g.ipg as usize);
            return Ok(bm);
        }
        self.traer_mapa_inodos(g, &gd)?;
        Ok(self.ver(gd.bm_inodos).to_vec())
    }

    /// Deja en memoria, comprobado, el mapa de bits de nodos de un grupo ya
    /// iniciado.
    fn traer_mapa_inodos(&mut self, g: u32, gd: &Gd) -> R<()> {
        if gd.bm_inodos == 0 || gd.bm_inodos >= self.g.bloques {
            return Err(self.dano("mapa de bits de nodos fuera del volumen", gd.bm_inodos, self.g.bloques, g as u64));
        }
        self.traer(gd.bm_inodos)?;
        if self.r.csum {
            let calc = self.crc_meta(gd.bm_inodos, self.semilla, (self.g.ipg / 8) as usize);
            let (c, h) = self.recortar_csum(calc, gd.csum_bm_inodos);
            if c != h {
                return Err(self.dano("suma del mapa de bits de nodos", gd.bm_inodos, c as u64, h as u64));
            }
        }
        Ok(())
    }

    fn guardar_bitmap_bloques(&mut self, g: u32, bm: Vec<u8>, gd: &mut Gd) -> R<()> {
        if self.r.csum {
            gd.csum_bm_bloques = crc32c(self.semilla, &bm[..(self.g.bpg / 8) as usize]);
        }
        if self.usa_banderas_grupo() {
            gd.banderas &= !GD_BLOQUES_SIN_INICIAR;
        }
        let b = gd.bm_bloques;
        self.poner_meta(b, bm);
        self.gd_escribir(g, gd)
    }

    fn guardar_bitmap_inodos(&mut self, g: u32, bm: Vec<u8>, gd: &mut Gd) -> R<()> {
        if self.r.csum {
            gd.csum_bm_inodos = crc32c(self.semilla, &bm[..(self.g.ipg / 8) as usize]);
        }
        if self.usa_banderas_grupo() {
            gd.banderas &= !GD_INODOS_SIN_INICIAR;
        }
        let b = gd.bm_inodos;
        self.poner_meta(b, bm);
        self.gd_escribir(g, gd)
    }

    // -----------------------------------------------------------------------
    // Bloques liberados en la transacción
    // -----------------------------------------------------------------------

    fn pendiente_que_cubre(&self, b: u64) -> Option<u64> {
        self.liberados.range(..=b).next_back().and_then(|(&s, &n)| if s + n > b { Some(s + n) } else { None })
    }

    fn primer_pendiente_en(&self, a: u64, z: u64) -> Option<u64> {
        if a >= z {
            return None;
        }
        self.liberados.range(a..z).next().map(|(&s, _)| s)
    }

    /// Los rangos anotados nunca se pisan ni se tocan: `pendiente_que_cubre`
    /// solo mira uno. Lo que liberó una operación deshecha sigue anotado hasta
    /// confirmar, y puede volver a liberarse con otros límites.
    pub(crate) fn anotar_liberados(&mut self, ini: u64, n: u64) {
        let (mut a, mut z) = (ini, ini + n);
        while let Some((&s, &l)) = self.liberados.range(..=z).next_back() {
            if s + l < a {
                break;
            }
            self.liberados.remove(&s);
            a = a.min(s);
            z = z.max(s + l);
        }
        self.liberados.insert(a, z - a);
    }

    // -----------------------------------------------------------------------
    // Bloques
    // -----------------------------------------------------------------------

    /// Asigna hasta `max` bloques contiguos lo más cerca posible de `meta`.
    /// Devuelve el primero y cuántos asignó (al menos 1).
    pub(crate) fn asignar_bloques(&mut self, meta: u64, max: u64) -> R<(u64, u64)> {
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        if self.libres_bloques == 0 {
            return Err(ErrorArchivos::SinEspacio);
        }
        let mut max = max.max(1);
        if !self.puede_usar_reservados() {
            // Sin la credencial del dueño de la máquina ni el usuario o grupo
            // reservado, los bloques reservados no se tocan.
            let reservados = self.reservados_sb();
            if self.libres_bloques <= reservados {
                return Err(ErrorArchivos::SinEspacio);
            }
            max = max.min(self.libres_bloques - reservados);
        }
        let meta = meta.clamp(self.g.primer_bloque, self.g.bloques - 1);
        let g0 = self.grupo_de_bloque(meta);
        let ngr = self.g.grupos;
        for paso in 0..=ngr {
            let g = (g0 + paso) % ngr;
            let mut gd = self.gd_leer(g)?;
            if gd.libres_bloques == 0 {
                continue;
            }
            let inicio = self.primer_bloque_grupo(g);
            let validos = self.bloques_en_grupo(g) as usize;
            let mut desde = if paso == 0 { (meta - inicio) as usize } else { 0 };
            let tope = if paso == ngr { validos } else { validos };
            let mut bm = self.bitmap_bloques(g)?;
            loop {
                let ini = match buscar_cero(&bm, desde, tope) {
                    Some(i) => i,
                    None => break,
                };
                let abs = inicio + ini as u64;
                if let Some(salto) = self.pendiente_que_cubre(abs) {
                    desde = (salto - inicio) as usize;
                    if desde >= tope {
                        break;
                    }
                    continue;
                }
                let mut fin = ini + 1;
                while fin < tope && ((fin - ini) as u64) < max && !bit(&bm, fin) {
                    fin += 1;
                }
                if let Some(p) = self.primer_pendiente_en(abs + 1, inicio + fin as u64) {
                    fin = (p - inicio) as usize;
                }
                let n = (fin - ini) as u64;
                // No se asigna sobre zonas del sistema aunque el mapa diga que están libres.
                if self.toca_zona(abs, n) {
                    return Err(self.dano("mapa de bits con un metadato libre", abs, 1, 0));
                }
                for i in ini..fin {
                    poner_bit(&mut bm, i);
                }
                gd.libres_bloques = gd.libres_bloques.saturating_sub(n as u32);
                self.guardar_bitmap_bloques(g, bm, &mut gd)?;
                self.libres_bloques = self.libres_bloques.saturating_sub(n);
                return Ok((abs, n));
            }
        }
        // Las cuentas dicen que cabe y no se encontró: si algo espera la
        // confirmación, quien llama decide dónde se puede confirmar.
        self.espera_confirmar = !self.liberados.is_empty();
        Err(ErrorArchivos::SinEspacio)
    }

    /// Libera `n` bloques desde `ini`. Si eran de metadatos (`meta`), se
    /// olvidan de la transacción y se revocan en el diario.
    pub(crate) fn liberar_bloques(&mut self, ini: u64, n: u64, meta: bool) -> R<()> {
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        self.validar_rango(ini, n, "bloques por liberar fuera del volumen o sobre el sistema")?;
        let mut b = ini;
        let fin = ini + n;
        while b < fin {
            let g = self.grupo_de_bloque(b);
            let inicio = self.primer_bloque_grupo(g);
            let tope = (inicio + self.bloques_en_grupo(g)).min(fin);
            let mut gd = self.gd_leer(g)?;
            let mut bm = self.bitmap_bloques(g)?;
            if self.usa_banderas_grupo() && gd.banderas & GD_BLOQUES_SIN_INICIAR != 0 {
                return Err(self.dano("bloque liberado en un grupo sin iniciar", b, 1, 0));
            }
            for x in b..tope {
                let i = (x - inicio) as usize;
                if !bit(&bm, i) {
                    return Err(self.dano("bloque liberado dos veces", x, 1, 0));
                }
                limpiar_bit(&mut bm, i);
            }
            let cuenta = tope - b;
            gd.libres_bloques = gd.libres_bloques.saturating_add(cuenta as u32);
            self.guardar_bitmap_bloques(g, bm, &mut gd)?;
            self.libres_bloques += cuenta;
            b = tope;
        }
        if !self.uso_interno {
            // Lo que toma una reproducción es siempre metadato y va al diario
            // en su misma transacción: reusar lo que ella liberó no toca el
            // medio antes de confirmar (ver `reproducir_rapido`).
            self.anotar_liberados(ini, n);
        }
        self.cache.quitar_rango(ini, ini + n);
        if meta {
            for x in ini..ini + n {
                self.olvidar_meta(x);
            }
        } else if !self.sucios.is_empty() {
            let en_rango: Vec<u64> = self.sucios.range(ini..ini + n).map(|(&k, _)| k).collect();
            for x in en_rango {
                self.olvidar_meta(x);
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Nodos
    // -----------------------------------------------------------------------

    fn grupo_para_nodo(&mut self, padre: u32, es_dir: bool) -> R<Option<u32>> {
        let ngr = self.g.grupos;
        let g_padre = (padre.max(1) - 1) / self.g.ipg;
        if es_dir && padre == INODO_RAIZ {
            // Un directorio de primer nivel va al grupo con más holgura.
            let mut mejor: Option<(u32, u64)> = None;
            for g in 0..ngr {
                let d = self.gd_leer(g)?;
                if d.libres_inodos == 0 || d.libres_bloques == 0 {
                    continue;
                }
                let puntos = d.libres_inodos as u64 * 4 + d.libres_bloques as u64 / 16;
                if mejor.is_none_or(|(_, p)| puntos > p) {
                    mejor = Some((g, puntos));
                }
            }
            return Ok(mejor.map(|(g, _)| g));
        }
        for paso in 0..ngr {
            let g = (g_padre + paso) % ngr;
            let d = self.gd_leer(g)?;
            if d.libres_inodos > 0 && (!es_dir || d.libres_bloques > 0) {
                return Ok(Some(g));
            }
        }
        Ok(None)
    }

    /// Reserva un número de nodo cerca del directorio `padre`.
    pub(crate) fn asignar_inodo(&mut self, padre: u32, es_dir: bool) -> R<u32> {
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        if self.libres_inodos == 0 {
            return Err(ErrorArchivos::SinNodos);
        }
        let ngr = self.g.grupos;
        let primer = match self.grupo_para_nodo(padre, es_dir)? {
            Some(g) => g,
            None => return Err(ErrorArchivos::SinNodos),
        };
        for paso in 0..ngr {
            let g = (primer + paso) % ngr;
            let mut gd = self.gd_leer(g)?;
            if gd.libres_inodos == 0 {
                continue;
            }
            let mut bm = self.bitmap_inodos(g)?;
            let ipg = self.g.ipg as usize;
            // En el primer grupo los nodos reservados ya figuran ocupados, pero
            // por si acaso no se entrega ninguno menor que el primero libre.
            let desde = if g == 0 { (self.g.primer_ino as usize).saturating_sub(1) } else { 0 };
            let idx = match buscar_cero(&bm, desde, ipg) {
                Some(i) => i,
                None => continue,
            };
            if self.usa_banderas_grupo()
                && gd.banderas & GD_INODOS_SIN_INICIAR != 0
                && gd.banderas & GD_TABLA_EN_CEROS == 0
            {
                // El grupo sale de «sin iniciar»: su tabla de nodos puede traer
                // basura de antes del formato. Se pone en ceros antes de usarla.
                self.poner_ceros_tabla(&gd)?;
                gd.banderas |= GD_TABLA_EN_CEROS;
            }
            poner_bit(&mut bm, idx);
            gd.libres_inodos = gd.libres_inodos.saturating_sub(1);
            if es_dir {
                gd.dirs += 1;
            }
            if self.usa_banderas_grupo() {
                let sin_usar_max = self.g.ipg - (idx as u32 + 1);
                if gd.banderas & GD_INODOS_SIN_INICIAR != 0 {
                    gd.sin_usar = self.g.ipg;
                }
                if gd.sin_usar > sin_usar_max {
                    gd.sin_usar = sin_usar_max;
                }
            }
            self.guardar_bitmap_inodos(g, bm, &mut gd)?;
            self.libres_inodos = self.libres_inodos.saturating_sub(1);
            return Ok(g * self.g.ipg + idx as u32 + 1);
        }
        Err(ErrorArchivos::SinNodos)
    }

    /// Pone en ceros, directo en el aparato, la tabla de nodos de un grupo que
    /// sale de «sin iniciar» y no está marcada en ceros. Es idempotente: si se
    /// corta la luz a medias, el grupo sigue «sin iniciar» en el disco y la
    /// tabla se vuelve a poner en ceros la próxima vez.
    fn poner_ceros_tabla(&mut self, gd: &Gd) -> R<()> {
        if self.solo_memoria {
            // Reproducción en memoria de un montaje de solo lectura: el medio no se toca.
            return Ok(());
        }
        let fin = gd.tabla.checked_add(self.g.itb);
        if gd.tabla == 0 || fin.is_none_or(|f| f > self.g.bloques) {
            return Err(self.dano("tabla de nodos fuera del volumen", gd.tabla, self.g.bloques, gd.tabla.saturating_add(self.g.itb)));
        }
        let fin = gd.tabla + self.g.itb;
        const TANDA: u64 = 64;
        let ceros = vec![0u8; self.g.tb * TANDA as usize];
        let mut b = gd.tabla;
        while b < fin {
            let n = (fin - b).min(TANDA);
            self.cache.quitar_rango(b, b + n);
            self.io_escribir(b, &ceros[..n as usize * self.g.tb])?;
            self.datos_pendientes = true;
            b += n;
        }
        Ok(())
    }

    /// Marca como usado un nodo concreto (lo que hace falta al reproducir un
    /// commit rápido, que trae los números ya elegidos). Devuelve `true` si
    /// estaba libre y lo tomó.
    pub(crate) fn marcar_inodo_usado(&mut self, n: u32, es_dir: bool) -> R<bool> {
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        if n == 0 || n > self.g.inodos {
            return Err(ErrorArchivos::NodoInvalido);
        }
        let g = (n - 1) / self.g.ipg;
        let idx = ((n - 1) % self.g.ipg) as usize;
        let mut gd = self.gd_leer(g)?;
        let mut bm = self.bitmap_inodos(g)?;
        if bit(&bm, idx) {
            return Ok(false);
        }
        if self.usa_banderas_grupo() && gd.banderas & GD_INODOS_SIN_INICIAR != 0 && gd.banderas & GD_TABLA_EN_CEROS == 0 {
            self.poner_ceros_tabla(&gd)?;
            gd.banderas |= GD_TABLA_EN_CEROS;
        }
        poner_bit(&mut bm, idx);
        gd.libres_inodos = gd.libres_inodos.saturating_sub(1);
        if es_dir {
            gd.dirs += 1;
        }
        if self.usa_banderas_grupo() {
            let sin_usar_max = self.g.ipg - (idx as u32 + 1);
            if gd.banderas & GD_INODOS_SIN_INICIAR != 0 {
                gd.sin_usar = self.g.ipg;
            }
            if gd.sin_usar > sin_usar_max {
                gd.sin_usar = sin_usar_max;
            }
        }
        self.guardar_bitmap_inodos(g, bm, &mut gd)?;
        self.libres_inodos = self.libres_inodos.saturating_sub(1);
        Ok(true)
    }

    /// Marca como usados `n` bloques desde `ini` (los que ya estaban usados no
    /// se vuelven a contar). Comprueba antes que el rango sea de datos.
    pub(crate) fn marcar_bloques_usados(&mut self, ini: u64, n: u64) -> R<()> {
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        self.validar_rango(ini, n, "bloques por marcar fuera del volumen o sobre el sistema")?;
        let fin = ini + n;
        let mut b = ini;
        while b < fin {
            let g = self.grupo_de_bloque(b);
            let inicio = self.primer_bloque_grupo(g);
            let tope = (inicio + self.bloques_en_grupo(g)).min(fin);
            let mut gd = self.gd_leer(g)?;
            let mut bm = self.bitmap_bloques(g)?;
            let mut nuevos = 0u32;
            for x in b..tope {
                let i = (x - inicio) as usize;
                if !bit(&bm, i) {
                    poner_bit(&mut bm, i);
                    nuevos += 1;
                }
            }
            if nuevos > 0 {
                gd.libres_bloques = gd.libres_bloques.saturating_sub(nuevos);
                self.guardar_bitmap_bloques(g, bm, &mut gd)?;
                self.libres_bloques = self.libres_bloques.saturating_sub(nuevos as u64);
            }
            b = tope;
        }
        Ok(())
    }

    /// Devuelve un número de nodo al volumen.
    pub(crate) fn liberar_inodo(&mut self, n: u32, era_dir: bool) -> R<()> {
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        if n == 0 || n > self.g.inodos {
            return Err(ErrorArchivos::NodoInvalido);
        }
        let g = (n - 1) / self.g.ipg;
        let idx = ((n - 1) % self.g.ipg) as usize;
        let mut gd = self.gd_leer(g)?;
        let mut bm = self.bitmap_inodos(g)?;
        if !bit(&bm, idx) {
            return Err(self.dano("nodo liberado dos veces", n as u64, 1, 0));
        }
        limpiar_bit(&mut bm, idx);
        gd.libres_inodos += 1;
        if era_dir {
            gd.dirs = gd.dirs.saturating_sub(1);
        }
        self.guardar_bitmap_inodos(g, bm, &mut gd)?;
        self.libres_inodos += 1;
        Ok(())
    }

    /// Si el nodo está asignado según el mapa de bits.
    pub(crate) fn inodo_asignado(&mut self, n: u32) -> R<bool> {
        if n == 0 || n > self.g.inodos {
            return Ok(false);
        }
        let g = (n - 1) / self.g.ipg;
        let idx = ((n - 1) % self.g.ipg) as usize;
        let gd = self.gd_leer(g)?;
        if self.usa_banderas_grupo() && gd.banderas & GD_INODOS_SIN_INICIAR != 0 {
            return Ok(false);
        }
        self.traer_mapa_inodos(g, &gd)?;
        Ok(bit(self.ver(gd.bm_inodos), idx))
    }
}
