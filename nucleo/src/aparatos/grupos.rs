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
use crate::sinc::Candado;

/// Puerto raíz PCIe.
const PUERTO_RAIZ: u8 = 0x4;
/// Puerto de bajada de un conmutador.
const PUERTO_BAJADA: u8 = 0x6;

/// Grupo de aislamiento.
pub struct Grupo {
    /// Número visible (`InfoAparato::grupo`), desde 1.
    pub numero: u32,
    /// Índices de sus funciones.
    pub miembros: Vec<usize>,
    /// Proceso al que está entregado.
    pub(super) dueno: Candado<Dueno>,
}

/// Dueño de un grupo: el proceso y cuántas funciones tiene entregadas.
#[derive(Default)]
pub(super) struct Dueno {
    pub proceso: u64,
    pub entregadas: u32,
}

/// Habilita en cada función los bits de aislamiento de ACS que admite.
pub(super) fn habilitar_acs(funciones: &[Funcion]) {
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

/// Une las funciones según las reglas de aislamiento.
fn unir_todas(funciones: &[Funcion]) -> Result<Union, comun::llamadas::Error> {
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

    Ok(u)
}

/// Funciones que no están aisladas de `i`, ella incluida: para saber en qué
/// grupo entra una que apareció en marcha (los números ya dados no cambian).
pub(super) fn companeras(funciones: &[Funcion], i: usize) -> Result<Vec<usize>, comun::llamadas::Error> {
    if i >= funciones.len() {
        return Err(comun::llamadas::Error::FueraDeRango);
    }
    let mut u = unir_todas(funciones)?;
    let raiz = u.raiz(i);
    let mut v = Vec::new();
    v.try_reserve_exact(funciones.len()).map_err(|_| comun::llamadas::Error::SinMemoria)?;
    v.extend((0..funciones.len()).filter(|&j| u.raiz(j) == raiz));
    Ok(v)
}

/// Calcula los grupos, deja el número en cada función y devuelve los grupos.
/// Si no hay memoria para la tabla de grupos, devuelve un error.
pub(super) fn calcular(funciones: &mut [Funcion]) -> Result<Vec<Grupo>, comun::llamadas::Error> {
    let n = funciones.len();
    let mut u = unir_todas(funciones)?;
    let mut numero_de_raiz: Vec<u32> = Vec::new();
    numero_de_raiz.try_reserve_exact(n).map_err(|_| comun::llamadas::Error::SinMemoria)?;
    numero_de_raiz.resize(n, 0);
    let mut grupos: Vec<Grupo> = Vec::new();
    for i in 0..n {
        let r = u.raiz(i);
        if numero_de_raiz[r] == 0 {
            grupos.try_reserve(1).map_err(|_| comun::llamadas::Error::SinMemoria)?;
            let numero = grupos.len() as u32 + 1;
            numero_de_raiz[r] = numero;
            grupos.push(Grupo { numero, miembros: Vec::new(), dueno: Candado::new(Dueno::default()) });
        }
        let numero = numero_de_raiz[r];
        let grupo = &mut grupos[numero as usize - 1];
        grupo.miembros.try_reserve(1).map_err(|_| comun::llamadas::Error::SinMemoria)?;
        grupo.miembros.push(i);
        funciones[i].grupo = numero;
    }
    Ok(grupos)
}
