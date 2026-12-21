//! Las dos libretas de SACK (RFC 2018 y 6675) y la aritmética de números de
//! secuencia.
//!
//! - `Marcador`: lo que el **receptor del otro lado** dice que ya tiene fuera de
//!   orden (los bloques SACK que llegan en los ACK). Con él, el emisor sabe qué
//!   huecos faltan y cuáles retransmitir.
//! - `FueraDeOrden`: lo que **este lado** ha recibido adelantado de `rcv_nxt`,
//!   con los datos, para entregarlo cuando se llene el hueco y para armar los
//!   bloques SACK que se mandan.
//!
//! Los números de secuencia son de 32 bits con vuelta: se comparan con las
//! funciones de este módulo, nunca con `<` directo.

use alloc::vec::Vec;

/// `a` va antes que `b` en la circunferencia de números de secuencia.
#[inline]
pub fn menor(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

#[inline]
pub fn menor_igual(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) <= 0
}

#[inline]
pub fn mayor(a: u32, b: u32) -> bool {
    menor(b, a)
}

#[inline]
pub fn mayor_igual(a: u32, b: u32) -> bool {
    menor_igual(b, a)
}

/// El mayor de dos números de secuencia.
#[inline]
pub fn maximo(a: u32, b: u32) -> u32 {
    if menor(a, b) { b } else { a }
}

/// El menor de dos números de secuencia.
#[inline]
pub fn minimo(a: u32, b: u32) -> u32 {
    if menor(a, b) { a } else { b }
}

/// Cuántos rangos se recuerdan como mucho (más que los 4 de un ACK, porque se
/// acumulan de varios).
pub const MAX_RANGOS: usize = 32;

/// Los rangos `[inicio, fin)` que el otro lado confirmó por SACK, ordenados,
/// sin cruzarse ni tocarse.
#[derive(Clone, Debug, Default)]
pub struct Marcador {
    rangos: Vec<(u32, u32)>,
}

impl Marcador {
    pub fn nuevo() -> Marcador {
        Marcador { rangos: Vec::new() }
    }

    pub fn vacio(&self) -> bool {
        self.rangos.is_empty()
    }

    pub fn limpiar(&mut self) {
        self.rangos.clear();
    }

    pub fn rangos(&self) -> &[(u32, u32)] {
        &self.rangos
    }

    /// Cuántos bytes están marcados.
    pub fn bytes(&self) -> u32 {
        self.rangos.iter().fold(0u32, |a, (i, f)| a.wrapping_add(f.wrapping_sub(*i)))
    }

    /// Tira lo que ya quedó atrás del ACK acumulado `una`.
    pub fn avanzar(&mut self, una: u32) {
        self.rangos.retain(|(_, f)| mayor(*f, una));
        if let Some(primero) = self.rangos.first_mut() {
            if menor(primero.0, una) {
                primero.0 = una;
            }
        }
    }

    /// Marca `[ini, fin)`. Devuelve cuántos bytes se marcaban de nuevo. Los
    /// rangos que no estén entre `una` y `max` (lo más alto enviado) no se
    /// aceptan: el otro lado no puede confirmar lo que no se mandó.
    pub fn agregar(&mut self, ini: u32, fin: u32, una: u32, max: u32) -> u32 {
        let mut ini = ini;
        let mut fin = fin;
        if !menor(ini, fin) || mayor(fin, max) || menor_igual(fin, una) {
            return 0;
        }
        if menor(ini, una) {
            ini = una;
        }
        if mayor(ini, max) {
            return 0;
        }
        let antes = self.bytes();
        let mut nuevos: Vec<(u32, u32)> = Vec::with_capacity(self.rangos.len() + 1);
        let mut puesto = false;
        for &(i, f) in &self.rangos {
            if menor(f, ini) {
                nuevos.push((i, f));
            } else if menor(fin, i) {
                if !puesto {
                    nuevos.push((ini, fin));
                    puesto = true;
                }
                nuevos.push((i, f));
            } else {
                // Se tocan o se cruzan: se juntan.
                ini = minimo(ini, i);
                fin = maximo(fin, f);
            }
        }
        if !puesto {
            nuevos.push((ini, fin));
        }
        if nuevos.len() > MAX_RANGOS {
            // Se olvidan los más altos: los de abajo son los que hacen falta.
            nuevos.truncate(MAX_RANGOS);
        }
        self.rangos = nuevos;
        self.bytes().wrapping_sub(antes)
    }

    /// Si `seq` cae dentro de un rango marcado, dónde termina.
    pub fn contiene(&self, seq: u32) -> Option<u32> {
        self.rangos.iter().find(|(i, f)| mayor_igual(seq, *i) && menor(seq, *f)).map(|(_, f)| *f)
    }

    /// Lo más alto que se marcó.
    pub fn mas_alto(&self) -> Option<u32> {
        self.rangos.last().map(|(_, f)| *f)
    }

    /// Lo marcado a partir de `desde`: bytes y cantidad de rangos.
    pub fn desde(&self, desde: u32) -> (u32, usize) {
        let mut bytes = 0u32;
        let mut rangos = 0;
        for &(i, f) in &self.rangos {
            if mayor_igual(i, desde) {
                bytes = bytes.wrapping_add(f.wrapping_sub(i));
                rangos += 1;
            }
        }
        (bytes, rangos)
    }

    /// Los huecos entre `una` y `max`: lo que no está marcado, como
    /// `[inicio, fin)`.
    pub fn huecos(&self, una: u32, max: u32) -> Vec<(u32, u32)> {
        let mut h = Vec::with_capacity(self.rangos.len() + 1);
        let mut pos = una;
        for &(i, f) in &self.rangos {
            if menor(pos, i) {
                h.push((pos, minimo(i, max)));
            }
            pos = maximo(pos, f);
        }
        if menor(pos, max) {
            h.push((pos, max));
        }
        h
    }
}

/// Lo recibido adelantado del siguiente byte esperado.
#[derive(Clone, Debug, Default)]
pub struct FueraDeOrden {
    /// `(inicio, datos)`: ordenados y sin tocarse.
    trozos: Vec<(u32, Vec<u8>)>,
    /// Inicio del trozo que recibió el segmento más nuevo (va primero en el SACK).
    reciente: Option<u32>,
}

/// Trozos fuera de orden que se guardan como mucho.
pub const MAX_TROZOS: usize = 64;

impl FueraDeOrden {
    pub fn nuevo() -> FueraDeOrden {
        FueraDeOrden::default()
    }

    pub fn vacio(&self) -> bool {
        self.trozos.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.trozos.iter().map(|(_, d)| d.len()).sum()
    }

    pub fn limpiar(&mut self) {
        self.trozos.clear();
        self.reciente = None;
    }

    /// Guarda `datos` que empiezan en `seq` (que ya está adelante de `rcv_nxt`
    /// y dentro de la ventana). Devuelve `false` si no hubo lugar.
    pub fn insertar(&mut self, seq: u32, datos: &[u8]) -> bool {
        if datos.is_empty() {
            return true;
        }
        let mut ini = seq;
        let mut fin = seq.wrapping_add(datos.len() as u32);
        let mut nuevo: Vec<u8> = datos.to_vec();
        let mut nuevos: Vec<(u32, Vec<u8>)> = Vec::with_capacity(self.trozos.len() + 1);
        let mut puesto = false;
        let anteriores = core::mem::take(&mut self.trozos);
        if anteriores.len() >= MAX_TROZOS && !anteriores.iter().any(|(i, d)| {
            let f = i.wrapping_add(d.len() as u32);
            !(menor(f, ini) || menor(fin, *i))
        }) {
            self.trozos = anteriores;
            return false;
        }
        for (i, d) in anteriores {
            let f = i.wrapping_add(d.len() as u32);
            if menor(f, ini) {
                nuevos.push((i, d));
            } else if menor(fin, i) {
                if !puesto {
                    nuevos.push((ini, core::mem::take(&mut nuevo)));
                    puesto = true;
                }
                nuevos.push((i, d));
            } else {
                // Se tocan o se cruzan: se juntan en un solo trozo.
                let nuevo_ini = minimo(ini, i);
                let nuevo_fin = maximo(fin, f);
                let mut junto = alloc::vec![0u8; nuevo_fin.wrapping_sub(nuevo_ini) as usize];
                // Primero lo que ya estaba, encima lo nuevo (son datos del mismo flujo: iguales).
                let desde_viejo = i.wrapping_sub(nuevo_ini) as usize;
                junto[desde_viejo..desde_viejo + d.len()].copy_from_slice(&d);
                let desde_nuevo = ini.wrapping_sub(nuevo_ini) as usize;
                junto[desde_nuevo..desde_nuevo + nuevo.len()].copy_from_slice(&nuevo);
                ini = nuevo_ini;
                fin = nuevo_fin;
                nuevo = junto;
            }
        }
        if !puesto {
            nuevos.push((ini, nuevo));
        }
        self.reciente = Some(ini);
        self.trozos = nuevos;
        true
    }

    /// Saca, si hay, lo que ya empalma con `rcv_nxt`: devuelve los bytes y
    /// avanza `rcv_nxt`.
    pub fn sacar_contiguo(&mut self, rcv_nxt: &mut u32) -> Vec<u8> {
        let mut salida = Vec::new();
        while let Some((i, _)) = self.trozos.first() {
            if mayor(*i, *rcv_nxt) {
                break;
            }
            let (i, d) = self.trozos.remove(0);
            let f = i.wrapping_add(d.len() as u32);
            if mayor(f, *rcv_nxt) {
                let desde = rcv_nxt.wrapping_sub(i) as usize;
                salida.extend_from_slice(&d[desde..]);
                *rcv_nxt = f;
            }
        }
        if self.trozos.is_empty() {
            self.reciente = None;
        }
        salida
    }

    /// Los bloques SACK para el próximo ACK: primero el trozo más reciente
    /// (RFC 2018), después los demás, hasta `max`.
    pub fn bloques(&self, max: usize) -> Vec<(u32, u32)> {
        let mut b: Vec<(u32, u32)> = Vec::with_capacity(max);
        if let Some(r) = self.reciente {
            if let Some((i, d)) = self.trozos.iter().find(|(i, d)| mayor_igual(r, *i) && menor(r, i.wrapping_add(d.len() as u32))) {
                b.push((*i, i.wrapping_add(d.len() as u32)));
            }
        }
        for (i, d) in &self.trozos {
            if b.len() >= max {
                break;
            }
            let blq = (*i, i.wrapping_add(d.len() as u32));
            if !b.contains(&blq) {
                b.push(blq);
            }
        }
        b.truncate(max);
        b
    }
}
