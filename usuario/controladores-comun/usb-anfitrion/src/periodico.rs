//! El tiempo periódico: cuánto hay tomado en cada ranura de tiempo, cómo se
//! enlazan las listas y las cuentas sobre contadores que dan la vuelta.

use alloc::vec::Vec;

use controlador::familias::usb::{TipoPunto, Velocidad};

use crate::chip::DatosPunto;

/// Cada cuántas microtramas se atiende un punto periódico.
pub fn intervalo_uf(d: &DatosPunto) -> u32 {
    let b = u32::from(d.punto.intervalo);
    match (d.velocidad, d.punto.tipo) {
        (Velocidad::Alta, _) => 1 << (b.clamp(1, 16) - 1),
        (_, TipoPunto::Isocrono) => 8 << (b.clamp(1, 16) - 1),
        _ => 8 * potencia_abajo(b.max(1)),
    }
}

/// La mayor potencia de dos que no pasa de `n` (al menos 1).
pub fn potencia_abajo(n: u32) -> u32 {
    1 << (31 - n.max(1).leading_zeros())
}

/// Cuánto falta de `desde` a `hasta` en un contador que da la vuelta en `vuelta`
/// (potencia de dos): negativo si `hasta` ya pasó.
pub fn distancia(desde: u32, hasta: u32, vuelta: u32) -> i32 {
    let d = hasta.wrapping_sub(desde) & (vuelta - 1);
    if d >= vuelta / 2 { d as i32 - vuelta as i32 } else { d as i32 }
}

/// Carga en nanosegundos de cada ranura de tiempo (microtramas o tramas).
pub struct Reparto {
    carga: Vec<u32>,
}

impl Reparto {
    /// `ranuras`: potencia de dos.
    pub fn nuevo(ranuras: usize) -> Reparto {
        Reparto { carga: alloc::vec![0; ranuras.next_power_of_two()] }
    }

    /// El periodo que cabe en la tabla: uno más largo se atiende más seguido.
    pub fn periodo(&self, pedido: u32) -> u32 {
        potencia_abajo(pedido).min(self.carga.len() as u32)
    }

    /// La ranura más cargada de las que toca esa fase.
    pub fn carga_de(&self, periodo: u32, fase: u32) -> u32 {
        self.carga.iter().skip(fase as usize).step_by(periodo.max(1) as usize).copied().max().unwrap_or(0)
    }

    /// La fase menos cargada donde `costo` más no pasa de `limite`.
    pub fn elegir(&self, periodo: u32, costo: u32, limite: u32) -> Option<u32> {
        (0..periodo)
            .map(|f| (self.carga_de(periodo, f), f))
            .min()
            .filter(|&(carga, _)| carga.saturating_add(costo) <= limite)
            .map(|(_, f)| f)
    }

    pub fn sumar(&mut self, periodo: u32, fase: u32, costo: u32) {
        for c in self.carga.iter_mut().skip(fase as usize).step_by(periodo.max(1) as usize) {
            *c = c.saturating_add(costo);
        }
    }

    pub fn restar(&mut self, periodo: u32, fase: u32, costo: u32) {
        for c in self.carga.iter_mut().skip(fase as usize).step_by(periodo.max(1) as usize) {
            *c = c.saturating_sub(costo);
        }
    }

    pub fn maximo(&self) -> u32 {
        self.carga.iter().copied().max().unwrap_or(0)
    }
}

/// Cómo se enlazan unas listas periódicas que comparten sus colas.
pub struct Arbol {
    /// Los nodos, del primero que visita el controlador al último.
    pub orden: Vec<usize>,
    /// El que sigue a cada nodo.
    pub siguiente: Vec<Option<usize>>,
    /// El primero de cada trama.
    pub cabezas: Vec<Option<usize>>,
}

/// Arma las listas de `nodos` (periodo en tramas, fase, va al final) sobre
/// `tramas` entradas. Los de periodo largo van delante: así lo que sigue a un
/// nodo es igual en todas las tramas en que está y alcanza con un enlace.
pub fn arbol(nodos: &[(u32, u32, bool)], tramas: usize) -> Arbol {
    let mut orden: Vec<usize> = (0..nodos.len()).collect();
    orden.sort_by_key(|&i| (core::cmp::Reverse(nodos[i].0), nodos[i].2));
    let toca = |i: usize, f: u32| f % nodos[i].0.max(1) == nodos[i].1;
    let mut siguiente = alloc::vec![None; nodos.len()];
    for (n, &i) in orden.iter().enumerate() {
        siguiente[i] = orden[n + 1..].iter().copied().find(|&j| toca(j, nodos[i].1));
    }
    let cabezas = (0..tramas as u32).map(|f| orden.iter().copied().find(|&i| toca(i, f))).collect();
    Arbol { orden, siguiente, cabezas }
}
