//! La memoria comprimida: por cada ranura del núcleo, una página de un solo
//! valor (8 bytes), una comprimida en la `Reserva`, o una que se descargó a un
//! aparato. Las más antiguas son las frías: nadie las pidió desde que llegaron.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::aparato::{PAGINA, Pagina, Ubicacion};
use crate::lz::{Compresor, descomprimir};
use crate::reserva::{Mudanza, Reserva, Sitio};
use crate::suma::suma;

/// Qué hay en una ranura.
#[derive(Clone, Copy, Debug, Default)]
pub enum Entrada {
    #[default]
    Libre,
    /// Toda la página repite esta palabra.
    Igual(u64),
    /// `largo` = 4096: guardada sin comprimir (vuelve de un aparato que se quita).
    Comprimida { sitio: Sitio, largo: u16, suma: u64, orden: u32, instante_s: u32 },
    /// En el aparato del almacén `almacen`.
    Descargada { almacen: u32, ubicacion: Ubicacion },
    /// Se perdió con el aparato que la tenía: cargarla es un error.
    Perdida,
}

/// La palabra que se repite en toda la página, si es una sola.
pub fn palabra_unica(p: &Pagina) -> Option<u64> {
    let mut partes = p.chunks_exact(8);
    let primera = partes.next()?;
    if partes.all(|x| x == primera) {
        let mut b = [0u8; 8];
        b.copy_from_slice(primera);
        Some(u64::from_le_bytes(b))
    } else {
        None
    }
}

pub struct Comprimida {
    ranuras: u64,
    entradas: Vec<Entrada>,
    pub reserva: Reserva,
    compresor: Compresor,
    semilla: u64,
    /// (ranura, orden) en el orden en que llegaron.
    frias: VecDeque<(u32, u32)>,
    orden: u32,
    /// Límite pedido al agregarlo, en bytes; 0 = el de la política.
    pub limite_propio: u64,
    pub iguales: u64,
    pub comprimidas: u64,
    pub descargadas: u64,
}

impl Comprimida {
    pub fn nueva(ranuras: u64, semilla: u64, limite_propio: u64) -> Comprimida {
        Comprimida {
            ranuras,
            entradas: Vec::new(),
            reserva: Reserva::default(),
            compresor: Compresor::default(),
            semilla,
            frias: VecDeque::new(),
            orden: 0,
            limite_propio,
            iguales: 0,
            comprimidas: 0,
            descargadas: 0,
        }
    }

    pub fn entrada(&self, ranura: u64) -> Entrada {
        usize::try_from(ranura).ok().and_then(|r| self.entradas.get(r)).copied().unwrap_or_default()
    }

    pub fn cuantas_entradas(&self) -> u64 {
        self.entradas.len() as u64
    }

    fn lugar(&mut self, ranura: u64) -> Option<&mut Entrada> {
        if ranura >= self.ranuras {
            return None;
        }
        let r = usize::try_from(ranura).ok()?;
        if r >= self.entradas.len() {
            self.entradas.try_reserve(r + 1 - self.entradas.len()).ok()?;
            self.entradas.resize(r + 1, Entrada::Libre);
        }
        self.entradas.get_mut(r)
    }

    /// Deja la ranura libre. Devuelve la ubicación en un aparato que hay que
    /// soltar, si la tenía.
    pub fn soltar(&mut self, ranura: u64) -> Option<(u32, Ubicacion)> {
        let vieja = self.entrada(ranura);
        if let Some(e) = self.lugar(ranura) {
            *e = Entrada::Libre;
        }
        match vieja {
            Entrada::Igual(_) => self.iguales -= 1,
            Entrada::Comprimida { sitio, .. } => {
                self.comprimidas -= 1;
                self.liberar(sitio);
            }
            Entrada::Descargada { almacen, ubicacion } => {
                self.descargadas -= 1;
                return Some((almacen, ubicacion));
            }
            Entrada::Libre | Entrada::Perdida => {}
        }
        None
    }

    fn liberar(&mut self, sitio: Sitio) {
        let mut mudanzas: Vec<Mudanza> = Vec::new();
        self.reserva.soltar(sitio, &mut mudanzas);
        for (dueno, nuevo) in mudanzas {
            if let Some(Entrada::Comprimida { sitio, .. }) = self.entradas.get_mut(dueno as usize) {
                *sitio = nuevo;
            }
        }
    }

    /// Guarda la palabra única en la ranura (que tiene que estar libre).
    pub fn poner_igual(&mut self, ranura: u64, palabra: u64) -> bool {
        match self.lugar(ranura) {
            Some(e) => {
                *e = Entrada::Igual(palabra);
                self.iguales += 1;
                true
            }
            None => false,
        }
    }

    /// Comprime la página en `trabajo`; el largo si baja de `maximo`.
    pub fn comprimir(&mut self, pagina: &Pagina, maximo: usize, trabajo: &mut Pagina) -> Option<usize> {
        self.compresor.comprimir(pagina, &mut trabajo[..maximo.min(PAGINA)])
    }

    /// Guarda en la reserva los `datos` de `pagina` (comprimidos, o la página
    /// entera) en la ranura, que tiene que estar libre.
    pub fn poner(&mut self, ranura: u64, pagina: &Pagina, datos: &[u8], ahora_s: u32, alterar: bool) -> bool {
        let Ok(dueno) = u32::try_from(ranura) else { return false };
        if self.lugar(ranura).is_none() {
            return false;
        }
        let Ok(sitio) = self.reserva.guardar(datos, dueno) else { return false };
        self.orden = self.orden.wrapping_add(1);
        let mut s = suma(self.semilla, pagina);
        if alterar {
            s ^= 1;
        }
        let nueva = Entrada::Comprimida { sitio, largo: datos.len() as u16, suma: s, orden: self.orden, instante_s: ahora_s };
        if let Some(e) = self.lugar(ranura) {
            *e = nueva;
        }
        self.comprimidas += 1;
        self.frias.push_back((dueno, self.orden));
        true
    }

    /// Anota que la ranura (libre) quedó en un aparato.
    pub fn poner_descargada(&mut self, ranura: u64, almacen: u32, ubicacion: Ubicacion) -> bool {
        match self.lugar(ranura) {
            Some(e) => {
                *e = Entrada::Descargada { almacen, ubicacion };
                self.descargadas += 1;
                true
            }
            None => false,
        }
    }

    pub fn marcar_perdida(&mut self, ranura: u64) {
        self.soltar(ranura);
        if let Some(e) = self.lugar(ranura) {
            *e = Entrada::Perdida;
        }
    }

    /// Escribe en `destino` la página de una ranura que está en memoria.
    /// `Err` con (suma esperada, obtenida) si no vuelve como se guardó.
    pub fn leer(&self, ranura: u64, destino: &mut [u8]) -> Result<(), (u64, u64)> {
        match self.entrada(ranura) {
            Entrada::Igual(palabra) => {
                for d in destino.chunks_exact_mut(8) {
                    d.copy_from_slice(&palabra.to_le_bytes());
                }
                Ok(())
            }
            Entrada::Comprimida { sitio, largo, suma: esperada, .. } => {
                let ok = match self.reserva.leer(sitio, usize::from(largo)) {
                    Some(d) if d.len() == PAGINA => {
                        destino.copy_from_slice(d);
                        true
                    }
                    Some(d) => descomprimir(d, destino),
                    None => false,
                };
                let obtenida = suma(self.semilla, destino);
                if ok && obtenida == esperada {
                    Ok(())
                } else {
                    destino.fill(0);
                    Err((esperada, obtenida))
                }
            }
            _ => Err((0, 0)),
        }
    }

    /// Hasta `maximo` ranuras frías, de la más antigua a la más nueva; con
    /// `antes_de_s`, solo las que llegaron antes. Quien no las descargue las
    /// devuelve con `devolver_frias`.
    pub fn frias(&mut self, maximo: usize, antes_de_s: Option<u32>) -> Vec<(u32, u32)> {
        let mut v = Vec::new();
        while v.len() < maximo {
            let Some(&(ranura, orden)) = self.frias.front() else { break };
            match self.entrada(u64::from(ranura)) {
                Entrada::Comprimida { orden: o, instante_s, .. } if o == orden => {
                    if antes_de_s.is_some_and(|s| instante_s >= s) {
                        break;
                    }
                    v.push((ranura, orden));
                }
                // La ranura ya se soltó o se volvió a usar.
                _ => {}
            }
            self.frias.pop_front();
        }
        v
    }

    pub fn devolver_frias(&mut self, v: &[(u32, u32)]) {
        for &par in v.iter().rev() {
            self.frias.push_front(par);
        }
    }

    /// Ranuras descargadas en el almacén `almacen`.
    pub fn descargadas_en(&self, almacen: u32) -> Vec<(u64, Ubicacion)> {
        self.entradas
            .iter()
            .enumerate()
            .filter_map(|(r, e)| match e {
                Entrada::Descargada { almacen: a, ubicacion } if *a == almacen => Some((r as u64, *ubicacion)),
                _ => None,
            })
            .collect()
    }
}
