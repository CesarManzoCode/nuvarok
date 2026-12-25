//! Grupos de aislamiento.
//!
//! Dos funciones van al mismo grupo cuando una puede hacer DMA a la otra sin
//! que la IOMMU lo vea, o cuando la IOMMU no las distingue. El núcleo entrega
//! un grupo entero a un solo proceso: mientras una función del grupo está
//! entregada, las demás solo se entregan a ese mismo proceso.
//!
//! Reglas (se aplican todas y se unen los resultados):
//! - Un puerto raíz o de bajada PCIe aísla lo que cuelga de él solo si tiene
//!   ACS con validación de origen, redirección de pedidos y de terminaciones,
//!   y reenvío ascendente habilitados (el núcleo los habilita donde existen).
//!   Un puerto de bajada sin eso deja que lo de abajo llegue a todo lo que
//!   cuelga del mismo conmutador: se une el conmutador entero. Cualquier otro
//!   puente sin eso (puerto raíz, puente PCI convencional, PCIe a PCI) une
//!   todo lo que cuelga de él con él mismo.
//! - Las funciones de un mismo aparato multifunción se unen, salvo que todas
//!   tengan ACS con redirección de pedidos y de terminaciones.
//! - En las dos reglas de arriba, un control que la capacidad ACS de la
//!   función no admite cuenta como habilitado: la especificación PCIe obliga
//!   a implementarlo a quien hace ese tráfico entre pares, así que si no lo
//!   admite ese tráfico no existe. Sin capacidad ACS no se cumple nada.
//! - Las funciones que la IOMMU ve con el mismo identificador (alias de la
//!   IVRS o del puente PCIe a PCI) se unen, y también con la dueña de ese
//!   identificador.

use alloc::vec::Vec;

use super::pci::{Funcion, acs};
use super::registro::Vista;
use crate::sinc::Candado;

/// Puerto raíz PCIe.
const PUERTO_RAIZ: u8 = 0x4;
/// Puerto de bajada de un conmutador.
const PUERTO_BAJADA: u8 = 0x6;

/// Grupo de aislamiento.
pub struct Grupo {
    /// Número visible (`InfoAparato::grupo`), desde 1.
    pub numero: u32,
    /// Proceso al que está entregado.
    pub(super) dueno: Candado<Dueno>,
}

impl Grupo {
    pub(super) fn nuevo(numero: u32) -> Grupo {
        Grupo { numero, dueno: Candado::new(Dueno::default()) }
    }
}

/// Dueño de un grupo: el proceso y cuántas funciones tiene entregadas.
#[derive(Default)]
pub(super) struct Dueno {
    pub proceso: u64,
    pub entregadas: u32,
}

/// Habilita en cada función los bits de aislamiento de ACS que admite.
pub(super) fn habilitar_acs<'a>(funciones: impl IntoIterator<Item = &'a Funcion>) {
    for f in funciones {
        let Some(o) = f.caps.acs else {
            continue;
        };
        let admite = f.leer16(o + 4) & acs::AISLAMIENTO;
        let control = f.leer16(o + 6);
        if control & admite != admite {
            f.escribir16(o + 6, control | admite);
        }
    }
}

/// `true` si la función tiene ACS y cada bit de `bits` que admite está
/// habilitado. Un bit que la capacidad no admite cuenta como cumplido: la
/// especificación PCIe exige implementar cada control a la función que hace
/// ese tráfico entre pares, así que no admitirlo quiere decir que ese camino
/// no existe en ella.
fn acs_habilitado(f: &Funcion, bits: u16) -> bool {
    f.caps.acs.is_some_and(|o| {
        let exigidos = bits & f.leer16(o + 4);
        f.leer16(o + 6) & exigidos == exigidos
    })
}

/// `true` si el puente obliga a todo lo de abajo a pasar por la IOMMU.
fn aisla(f: &Funcion) -> bool {
    f.caps.pcie.is_some()
        && matches!(f.caps.tipo_puerto, PUERTO_RAIZ | PUERTO_BAJADA)
        && acs_habilitado(f, acs::AISLAMIENTO)
}

struct Union {
    padre: Vec<usize>,
}

impl Union {
    fn raiz(&mut self, mut i: usize) -> usize {
        while self.padre[i] != i {
            self.padre[i] = self.padre[self.padre[i]];
            i = self.padre[i];
        }
        i
    }

    fn unir(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.raiz(a), self.raiz(b));
        if ra != rb {
            let (menor, mayor) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.padre[mayor] = menor;
        }
    }
}

/// `true` si `ancestro` está en la cadena de padres de `i` (o es `i`).
fn desciende(funciones: &[Funcion], mut i: usize, ancestro: usize) -> bool {
    loop {
        if i == ancestro {
            return true;
        }
        match funciones[i].padre {
            Some(p) => i = p,
            None => return false,
        }
    }
}

/// Calcula los grupos del arranque y deja el número en cada función. Devuelve
/// cuántos grupos hay (numerados desde 1).
pub(super) fn calcular(funciones: &mut [Funcion]) -> Result<u32, comun::llamadas::Error> {
    let n = funciones.len();
    let mut padre = Vec::new();
    padre.try_reserve_exact(n).map_err(|_| comun::llamadas::Error::SinMemoria)?;
    padre.extend(0..n);
    let mut u = Union { padre };

    // Puentes que no aíslan.
    for b in 0..n {
        let f = &funciones[b];
        if !f.es_puente() || aisla(f) {
            continue;
        }
        let tope = match (f.caps.pcie.is_some() && f.caps.tipo_puerto == PUERTO_BAJADA, f.padre) {
            (true, Some(subida)) => subida,
            _ => b,
        };
        for i in 0..n {
            if desciende(funciones, i, tope) {
                u.unir(i, tope);
            }
        }
    }

    // Aparatos multifunción sin ACS en todas sus funciones.
    for i in 0..n {
        let d = funciones[i].direccion;
        let mut todas_aisladas = acs_habilitado(&funciones[i], acs::RR | acs::CR);
        let mut hermanas: Vec<usize> = Vec::new();
        for j in (i + 1)..n {
            let e = funciones[j].direccion;
            if e.segmento == d.segmento && e.bus == d.bus && e.dispositivo == d.dispositivo {
                todas_aisladas &= acs_habilitado(&funciones[j], acs::RR | acs::CR);
                if hermanas.try_reserve(1).is_ok() {
                    hermanas.push(j);
                }
            }
        }
        if !todas_aisladas {
            for j in hermanas {
                u.unir(i, j);
            }
        }
    }

    // Alias ante la IOMMU.
    for i in 0..n {
        let segmento = funciones[i].direccion.segmento;
        let solicitante = funciones[i].id_solicitante;
        for j in 0..n {
            if j == i || funciones[j].direccion.segmento != segmento {
                continue;
            }
            if funciones[j].id_solicitante == solicitante || funciones[j].direccion.id_aparato() == solicitante {
                u.unir(i, j);
            }
        }
    }

    let mut numero_de_raiz: Vec<u32> = Vec::new();
    numero_de_raiz.try_reserve_exact(n).map_err(|_| comun::llamadas::Error::SinMemoria)?;
    numero_de_raiz.resize(n, 0);
    let mut grupos = 0u32;
    for i in 0..n {
        let r = u.raiz(i);
        if numero_de_raiz[r] == 0 {
            grupos += 1;
            numero_de_raiz[r] = grupos;
        }
        funciones[i].grupo = numero_de_raiz[r];
    }
    Ok(grupos)
}

/// Grupo de la función `i`, que llegó después del arranque, con las mismas
/// reglas; `None` si le toca uno propio. Los ancestros y las anteriores de la
/// vista ya tienen el suyo.
pub(super) fn grupo_tardio(v: Vista<'_>, i: usize) -> Option<u32> {
    let f = v.obtener(i)?;
    // Puentes que no aíslan, del más cercano a la raíz.
    let mut actual = f.padre;
    while let Some(p) = actual {
        let puente = v.obtener(p)?;
        let de_bajada = |b: &Funcion| b.caps.pcie.is_some() && b.caps.tipo_puerto == PUERTO_BAJADA && b.padre.is_some();
        let abre = puente.es_puente() && !aisla(puente);
        if (abre && !de_bajada(puente)) || v.hijas(Some(p)).any(|h| h.es_puente() && de_bajada(h) && !aisla(h)) {
            return Some(puente.grupo);
        }
        actual = puente.padre;
    }
    // Funciones del mismo aparato (y la física de una virtual).
    let bits = acs::RR | acs::CR;
    let propia = acs_habilitado(f, bits);
    let d = f.direccion;
    let hermana = v.todas().find(|h| {
        if h.indice == i || h.ida() || h.grupo == 0 {
            return false;
        }
        let e = h.direccion;
        let mismo = (e.segmento, e.bus, e.dispositivo) == (d.segmento, d.bus, d.dispositivo)
            || f.virtual_de == Some(h.indice)
            || (f.virtual_de.is_some() && f.virtual_de == h.virtual_de);
        mismo && !(propia && acs_habilitado(h, bits))
    });
    if let Some(h) = hermana {
        return Some(h.grupo);
    }
    // Alias ante la IOMMU.
    v.todas()
        .find(|h| {
            h.indice != i
                && !h.ida()
                && h.grupo != 0
                && h.direccion.segmento == d.segmento
                && (h.id_solicitante == f.id_solicitante
                    || h.direccion.id_aparato() == f.id_solicitante
                    || h.id_solicitante == d.id_aparato())
        })
        .map(|h| h.grupo)
}
