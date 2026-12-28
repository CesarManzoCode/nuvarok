//! Los cuadros que un códec guarda, por el búfer de quien pide donde queda
//! cada uno: su superficie en mosaico, lo que la norma anota al lado (vectores
//! de movimiento) y lo que leyó de su cabecera.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use controlador::fallo::Fallo;

use super::Mesa;
use super::superficie::Forma;
use crate::memoria::Bufer;

pub(crate) struct Cuadro<I> {
    pub superficie: Bufer,
    /// El búfer propio de la norma que acompaña al cuadro.
    pub anexo: Option<Bufer>,
    pub info: I,
}

pub(crate) struct Almacen<I> {
    forma: Forma,
    pub cuadros: BTreeMap<u32, Cuadro<I>>,
    libres: Vec<(Bufer, Option<Bufer>)>,
}

/// Los libres que se guardan para no pedir memoria en cada cuadro.
const LIBRES: usize = 2;

impl<I: Default> Almacen<I> {
    pub fn nuevo() -> Almacen<I> {
        Almacen { forma: Forma { ancho: 0, alto: 0, bytes: 1 }, cuadros: BTreeMap::new(), libres: Vec::new() }
    }

    pub fn forma(&self) -> Forma {
        self.forma
    }

    /// Si el flujo cambia de tamaño, lo guardado no sirve.
    pub fn cambiar_forma(&mut self, mesa: &mut Mesa<'_>, forma: Forma) {
        if self.forma != forma {
            self.vaciar(mesa);
            self.forma = forma;
        }
    }

    /// Quedan el destino y los que quien pide dice que aún pueden ser
    /// referencia; los demás ya se pueden pisar.
    pub fn podar(&mut self, mesa: &mut Mesa<'_>, destino: u32, referencias: &[u32]) {
        let sobran: Vec<u32> = self.cuadros.keys().copied().filter(|id| *id != destino && !referencias.contains(id)).collect();
        for id in sobran {
            if let Some(c) = self.cuadros.remove(&id) {
                if self.libres.len() < LIBRES {
                    self.libres.push((c.superficie, c.anexo));
                } else {
                    mesa.soltar(c.superficie);
                    if let Some(a) = c.anexo {
                        mesa.soltar(a);
                    }
                }
            }
        }
    }

    /// El cuadro del búfer `id`, listo para escribirse, con un anexo de
    /// `anexo` bytes si no son cero. Su información empieza de nuevo.
    pub fn tomar(&mut self, mesa: &mut Mesa<'_>, id: u32, anexo: u64) -> Result<&mut Cuadro<I>, Fallo> {
        let (superficie, mut al_lado) = match self.cuadros.remove(&id) {
            Some(c) => (c.superficie, c.anexo),
            None => match self.libres.pop() {
                Some(l) => l,
                None => (mesa.crear(self.forma.largo())?, None),
            },
        };
        if anexo > 0 {
            if let Err(f) = mesa.asegurar(&mut al_lado, anexo) {
                mesa.soltar(superficie);
                return Err(f);
            }
        }
        Ok(self.cuadros.entry(id).or_insert(Cuadro { superficie, anexo: al_lado, info: I::default() }))
    }

    pub fn vaciar(&mut self, mesa: &mut Mesa<'_>) {
        let cuadros = core::mem::take(&mut self.cuadros).into_values().map(|c| (c.superficie, c.anexo));
        for (s, a) in cuadros.chain(core::mem::take(&mut self.libres)) {
            mesa.soltar(s);
            if let Some(a) = a {
                mesa.soltar(a);
            }
        }
    }
}
