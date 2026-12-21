//! El mapa de bloques clásico de ext2 y ext3 (y de los volúmenes ext4 sin
//! extents): doce bloques directos en el nodo y tres niveles de bloques de
//! punteros de 32 bits (simple, doble y triple).
//!
//! La pieza lo lee y lo escribe completo: asigna los bloques de punteros que
//! falten, los pone en cero al crearlos y los devuelve al volumen cuando un
//! truncamiento los deja vacíos.

use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::extents::Mapeo;
use crate::formato::*;
use crate::volumen::{R, Volumen};

impl<B: AparatoBloques> Volumen<B> {
    fn ind_n(&self) -> u64 {
        (self.tb / 4) as u64
    }

    /// Cuántos bloques lógicos puede mapear este esquema.
    pub(crate) fn ind_maximo(&self) -> u64 {
        let n = self.ind_n();
        12 + n + n * n + n * n * n
    }

    /// La ruta de índices para el bloque lógico `lb`: primero la ranura del
    /// nodo (0 a 14), después un índice por cada nivel de bloque de punteros.
    fn ind_ruta(&self, lb: u64) -> Option<(Vec<usize>, u64)> {
        let n = self.ind_n();
        if lb < 12 {
            return Some((vec![lb as usize], 0));
        }
        let mut r = lb - 12;
        if r < n {
            return Some((vec![12, r as usize], 12));
        }
        r -= n;
        if r < n * n {
            return Some((vec![13, (r / n) as usize, (r % n) as usize], 12 + n));
        }
        r -= n * n;
        if r < n * n * n {
            return Some((vec![14, (r / (n * n)) as usize, ((r / n) % n) as usize, (r % n) as usize], 12 + n + n * n));
        }
        None
    }

    fn ind_ranura(&self, ino: &Inodo, i: usize) -> u64 {
        l32(ino.bloque(), 4 * i) as u64
    }

    fn ind_poner_ranura(&self, ino: &mut Inodo, i: usize, v: u64) {
        e32(ino.bloque_mut(), 4 * i, v as u32);
    }

    /// Qué hay en el bloque lógico `lb`.
    pub(crate) fn ind_mapear(&mut self, ino: &Inodo, lb: u64, max: u64) -> R<Mapeo> {
        let (ruta, base) = match self.ind_ruta(lb) {
            Some(r) => r,
            None => return Ok(Mapeo::Hueco { hasta: u64::MAX }),
        };
        let n = self.ind_n();
        let largo = ruta.len();
        let mut ptr = self.ind_ranura(ino, ruta[0]);
        let mut bloque_actual: Vec<u8> = Vec::new();
        for k in 0..largo {
            if k > 0 {
                // `ptr` es un bloque de punteros: se lee y se toma la ranura.
                self.validar_rango(ptr, 1, "bloque de punteros fuera del volumen o sobre el sistema")?;
                bloque_actual = self.meta(ptr)?;
                ptr = l32(&bloque_actual, 4 * ruta[k]) as u64;
            }
            if ptr == 0 {
                // Un hueco: de qué tamaño.
                if k + 1 == largo {
                    // Puntero de datos en cero: se extiende por los vecinos.
                    let mut hasta = lb + 1;
                    if k == 0 {
                        return Ok(Mapeo::Hueco { hasta });
                    }
                    let mut i = ruta[k] + 1;
                    while i < n as usize && l32(&bloque_actual, 4 * i) == 0 {
                        hasta += 1;
                        i += 1;
                    }
                    return Ok(Mapeo::Hueco { hasta });
                }
                let mut cobertura = 1u64;
                for _ in 0..(largo - 1 - k) {
                    cobertura *= n;
                }
                let rel = lb - base;
                let hasta = base + (rel / cobertura + 1) * cobertura;
                return Ok(Mapeo::Hueco { hasta: hasta.max(lb + 1) });
            }
        }
        // `ptr` es el bloque de datos.
        self.validar_rango(ptr, 1, "bloque de datos fuera del volumen o sobre el sistema")?;
        let mut cantidad = 1u64;
        if largo > 1 {
            let mut i = ruta[largo - 1] + 1;
            while (i as u64) < n && cantidad < max {
                let q = l32(&bloque_actual, 4 * i) as u64;
                if q != ptr + cantidad {
                    break;
                }
                cantidad += 1;
                i += 1;
            }
        } else {
            let mut i = ruta[0] + 1;
            while i < 12 && cantidad < max {
                if self.ind_ranura(ino, i) != ptr + cantidad {
                    break;
                }
                cantidad += 1;
                i += 1;
            }
        }
        self.validar_rango(ptr, cantidad, "bloques de datos fuera del volumen o sobre el sistema")?;
        Ok(Mapeo::Mapeado { fisico: ptr, cantidad, sin_iniciar: false })
    }

    /// Asigna el bloque de datos del bloque lógico `lb` (que está sin asignar)
    /// y los bloques de punteros que falten. Devuelve el bloque de datos.
    pub(crate) fn ind_asignar(&mut self, ino: &mut Inodo, lb: u64, meta: u64) -> R<u64> {
        let (ruta, _) = match self.ind_ruta(lb) {
            Some(r) => r,
            None => return Err(comun::archivos::ErrorArchivos::ArchivoGrande),
        };
        let largo = ruta.len();
        let mut ptr = self.ind_ranura(ino, ruta[0]);
        // Recorrido nivel por nivel; `actual_bloque` es el bloque de punteros
        // que se está siguiendo (0 = las ranuras del nodo).
        let mut actual_bloque: u64 = 0;
        let mut datos_padre: Vec<u8> = Vec::new();
        for k in 0..largo {
            let idx = ruta[k];
            if k > 0 {
                datos_padre = self.meta(actual_bloque)?;
                ptr = l32(&datos_padre, 4 * idx) as u64;
            }
            let ultimo = k + 1 == largo;
            if ptr == 0 {
                let (nuevo, _) = self.asignar_bloques(meta, 1)?;
                self.ajustar_bloques(ino, 1);
                if !ultimo {
                    // Bloque de punteros nuevo: en ceros.
                    let ceros = vec![0u8; self.tb];
                    self.poner_meta(nuevo, ceros);
                }
                if k == 0 {
                    self.ind_poner_ranura(ino, idx, nuevo);
                } else {
                    e32(&mut datos_padre, 4 * idx, nuevo as u32);
                    self.poner_meta(actual_bloque, datos_padre.clone());
                }
                ptr = nuevo;
                if ultimo {
                    return Ok(nuevo);
                }
            } else if ultimo {
                return Err(self.dano("el bloque lógico ya estaba asignado", ino.num as u64, 0, ptr));
            } else {
                self.validar_rango(ptr, 1, "bloque de punteros fuera del volumen o sobre el sistema")?;
            }
            actual_bloque = ptr;
        }
        Err(self.dano("ruta de bloques indirectos", ino.num as u64, 0, 0))
    }

    /// Libera lo que cuelga de un bloque de punteros de `nivel` (1 = apunta a
    /// datos). Devuelve (quedó vacío, terminó sin agotar el presupuesto).
    fn ind_liberar(
        &mut self,
        ino: &mut Inodo,
        bloque: u64,
        nivel: u32,
        base: u64,
        desde: u64,
        presup: &mut i64,
    ) -> R<(bool, bool)> {
        let n = self.ind_n();
        let mut span = 1u64;
        for _ in 1..nivel {
            span *= n;
        }
        self.validar_rango(bloque, 1, "bloque de punteros fuera del volumen o sobre el sistema")?;
        let mut d = self.meta(bloque)?;
        let mut modificado = false;
        let mut completo = true;
        let mut datos: Vec<u64> = Vec::new();
        for i in (0..n as usize).rev() {
            let base_entrada = base + i as u64 * span;
            if base_entrada + span <= desde {
                break;
            }
            let p = l32(&d, 4 * i) as u64;
            if p == 0 {
                continue;
            }
            if *presup <= 0 {
                completo = false;
                break;
            }
            if nivel == 1 {
                self.validar_rango(p, 1, "bloque de datos por liberar fuera del volumen o sobre el sistema")?;
                datos.push(p);
                e32(&mut d, 4 * i, 0);
                modificado = true;
                *presup -= 1;
            } else {
                let (vacio, comp) = self.ind_liberar(ino, p, nivel - 1, base_entrada, desde, presup)?;
                if vacio {
                    self.liberar_bloques(p, 1, true)?;
                    self.ajustar_bloques(ino, -1);
                    e32(&mut d, 4 * i, 0);
                    modificado = true;
                    *presup -= 1;
                }
                if !comp {
                    completo = false;
                    break;
                }
            }
        }
        if modificado {
            self.poner_meta(bloque, d.clone());
        }
        self.liberar_corridas(ino, &mut datos)?;
        let vacio = (0..n as usize).all(|i| l32(&d, 4 * i) == 0);
        Ok((vacio, completo))
    }

    /// Libera una lista de bloques de datos agrupándolos en corridas.
    fn liberar_corridas(&mut self, ino: &mut Inodo, bloques: &mut Vec<u64>) -> R<()> {
        if bloques.is_empty() {
            return Ok(());
        }
        bloques.sort_unstable();
        let total = bloques.len() as i64;
        let meta = ino.datos_son_metadatos();
        let mut ini = bloques[0];
        let mut n = 1u64;
        for &b in &bloques[1..] {
            if b == ini + n {
                n += 1;
            } else {
                self.liberar_bloques(ini, n, meta)?;
                ini = b;
                n = 1;
            }
        }
        self.liberar_bloques(ini, n, meta)?;
        self.ajustar_bloques(ino, -total);
        bloques.clear();
        Ok(())
    }

    /// Libera todo desde el bloque lógico `desde` en adelante, hasta agotar el
    /// presupuesto. Devuelve `true` si terminó.
    pub(crate) fn ind_truncar(&mut self, ino: &mut Inodo, desde: u64, presup: &mut i64) -> R<bool> {
        let n = self.ind_n();
        let regiones: [(usize, u32, u64); 3] = [(14, 3, 12 + n + n * n), (13, 2, 12 + n), (12, 1, 12)];
        for (ranura, nivel, base) in regiones {
            let p = self.ind_ranura(ino, ranura);
            if p == 0 {
                continue;
            }
            let mut tam = 1u64;
            for _ in 0..nivel {
                tam *= n;
            }
            if base + tam <= desde {
                continue;
            }
            if *presup <= 0 {
                return Ok(false);
            }
            let (vacio, completo) = self.ind_liberar(ino, p, nivel, base, desde, presup)?;
            if vacio {
                self.liberar_bloques(p, 1, true)?;
                self.ajustar_bloques(ino, -1);
                self.ind_poner_ranura(ino, ranura, 0);
                *presup -= 1;
            }
            if !completo {
                return Ok(false);
            }
        }
        let mut datos: Vec<u64> = Vec::new();
        for i in (0..12usize).rev() {
            if (i as u64) < desde {
                break;
            }
            let p = self.ind_ranura(ino, i);
            if p == 0 {
                continue;
            }
            self.validar_rango(p, 1, "bloque directo por liberar fuera del volumen o sobre el sistema")?;
            datos.push(p);
            self.ind_poner_ranura(ino, i, 0);
        }
        self.liberar_corridas(ino, &mut datos)?;
        Ok(true)
    }

    /// Todos los bloques que ocupa el mapa: los de punteros y los de datos.
    pub(crate) fn ind_todos_los_bloques(&mut self, ino: &Inodo) -> R<Vec<u64>> {
        let mut salida = Vec::new();
        let n = self.ind_n() as usize;
        for ranura in 0..15usize {
            let p = self.ind_ranura(ino, ranura);
            if p == 0 {
                continue;
            }
            let nivel = if ranura < 12 { 0 } else { ranura - 11 };
            let mut pila: Vec<(u64, usize)> = vec![(p, nivel)];
            while let Some((b, niv)) = pila.pop() {
                self.validar_rango(b, 1, "bloque del mapa fuera del volumen o sobre el sistema")?;
                salida.push(b);
                if niv == 0 {
                    continue;
                }
                let d = self.meta(b)?;
                for k in 0..n {
                    let q = l32(&d, 4 * k) as u64;
                    if q != 0 {
                        pila.push((q, niv - 1));
                    }
                }
            }
        }
        Ok(salida)
    }
}
