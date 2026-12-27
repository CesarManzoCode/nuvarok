//! Dominios de DMA y fijaciones.
//!
//! Un `DominioDma` es el espacio de direcciones de bus de un aparato
//! entregado. Con IOMMU, es un dominio de traducción propio: el aparato solo
//! alcanza lo que su dueño fijó en él (más la memoria que el firmware le
//! reserva en la IVRS o la DMAR, mapeada uno a uno). Sin IOMMU que lo cubra, las
//! direcciones de bus son las físicas y el aparato alcanza toda la memoria:
//! el dominio solo sirve para fijar páginas y conocer sus direcciones.
//!
//! Una `FijacionDma` mantiene páginas fijadas (no se mueven ni se recuperan) y
//! mapeadas en el dominio. Al cerrarla se quita el mapeo, se invalida y se
//! espera a la IOMMU; recién entonces se sueltan las páginas. Si la IOMMU no
//! confirma, las páginas y sus direcciones de bus quedan retenidas para
//! siempre: es mejor perder esa memoria que dejar que un aparato escriba en
//! páginas que ya son de otro.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};

use comun::llamadas::{Error, TipoObjeto, derechos};

use super::iommu;
use super::pci::Funcion;
use crate::memoria::{DirFisica, Fijacion, ObjetoMemoria, PAGINA, alinear_arriba};
use crate::objetos::{Objeto, Senales, nuevo_id};
use crate::sinc::Candado;

/// Rangos de bus que nunca se entregan: la página 0, la ventana de
/// interrupciones y la zona reservada de HyperTransport.
const RESERVADOS: [(u64, u64); 3] =
    [(0, PAGINA), (0xFEE0_0000, 0xFEF0_0000), (0xFD_0000_0000, 0x100_0000_0000)];
/// Primero se buscan direcciones bajo 4 GiB (aparatos de 32 bits).
const LIMITE_32: u64 = 1 << 32;
/// Alineación máxima de una fijación contigua.
const ALINEACION_MAXIMA: u64 = 2 << 20;

/// Direcciones de bus en uso de un dominio: `(inicio, fin)` ordenados, sin
/// solaparse, `fin` exclusivo.
struct Asignador {
    usados: Vec<(u64, u64)>,
    /// Primera dirección que el dominio ya no traduce.
    fin: u64,
}

impl Asignador {
    fn insertar(&mut self, inicio: u64, fin: u64) -> Result<(), Error> {
        self.usados.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        let posicion = self.usados.partition_point(|&(i, _)| i < inicio);
        self.usados.insert(posicion, (inicio, fin));
        Ok(())
    }

    /// Busca `largo` bytes alineados a `alineacion` entre `desde` y `hasta`.
    fn buscar(&self, largo: u64, alineacion: u64, desde: u64, hasta: u64) -> Option<u64> {
        let mut candidato = alinear_arriba(desde, alineacion)?;
        for &(i, f) in &self.usados {
            if f <= candidato {
                continue;
            }
            if candidato.checked_add(largo)? <= i {
                break;
            }
            candidato = alinear_arriba(f, alineacion)?;
        }
        (candidato.checked_add(largo)? <= hasta).then_some(candidato)
    }

    fn reservar(&mut self, largo: u64, alineacion: u64) -> Result<u64, Error> {
        let inicio = self
            .buscar(largo, alineacion, 0, LIMITE_32.min(self.fin))
            .or_else(|| self.buscar(largo, alineacion, LIMITE_32, self.fin))
            .ok_or(Error::SinRecursos)?;
        self.insertar(inicio, inicio + largo)?;
        Ok(inicio)
    }

    fn soltar(&mut self, inicio: u64) {
        if let Ok(p) = self.usados.binary_search_by_key(&inicio, |&(i, _)| i) {
            self.usados.remove(p);
        }
    }
}

/// Objeto `DominioDma`.
pub struct DominioDma {
    id: u64,
    senales: Senales,
    /// `None`: ninguna IOMMU traduce (bus = físico).
    traduccion: Option<iommu::Dominio>,
    asignador: Candado<Asignador>,
}

impl DominioDma {
    /// Dominio nuevo para la función `f`: traducido si la IOMMU la cubre,
    /// con la memoria del firmware ya mapeada; directo si no.
    pub(super) fn para(f: &Funcion) -> Result<Arc<DominioDma>, Error> {
        DominioDma::nuevo(Some(f))
    }

    /// Dominio de un aparato al que ninguna IOMMU traduce: bus = físico.
    pub(super) fn directo() -> Result<Arc<DominioDma>, Error> {
        DominioDma::nuevo(None)
    }

    fn nuevo(f: Option<&Funcion>) -> Result<Arc<DominioDma>, Error> {
        let mut asignador = Asignador { usados: Vec::new(), fin: LIMITE_32 };
        for &(i, fin) in &RESERVADOS {
            asignador.insertar(i, fin)?;
        }
        let traduccion = if let Some(f) = f.filter(|f| iommu::cubre(f)) {
            let d = iommu::Dominio::para(f)?;
            asignador.fin = 1 << d.bits_bus();
            for r in iommu::rangos_firmware(f) {
                iommu::mapear_identidad(&d, &r)?;
                let inicio = r.inicio & !(PAGINA - 1);
                let fin = alinear_arriba(r.inicio.saturating_add(r.largo), PAGINA).ok_or(Error::FueraDeRango)?;
                if asignador.usados.iter().all(|&(a, b)| fin <= a || b <= inicio) {
                    asignador.insertar(inicio, fin)?;
                }
            }
            Some(d)
        } else {
            None
        };
        Ok(Arc::new(DominioDma {
            id: nuevo_id(),
            senales: Senales::new(0),
            traduccion,
            asignador: Candado::new(asignador),
        }))
    }

    /// Un dominio sin traducción, que no es de ninguna función: la dirección de
    /// bus es la física. Solo para lo que un anfitrión de máquina virtual lee por
    /// dirección física, sin pasar por una IOMMU (`anfitriones`).
    pub(crate) fn directo() -> Result<Arc<DominioDma>, Error> {
        let mut asignador = Asignador { usados: Vec::new(), fin: LIMITE_32 };
        for &(i, fin) in &RESERVADOS {
            asignador.insertar(i, fin)?;
        }
        Ok(Arc::new(DominioDma {
            id: nuevo_id(),
            senales: Senales::new(0),
            traduccion: None,
            asignador: Candado::new(asignador),
        }))
    }

    /// Dominio de la IOMMU.
    pub(super) fn traduccion(&self) -> Option<&iommu::Dominio> {
        self.traduccion.as_ref()
    }

    /// `DominioFijar`: fija `[desplazamiento, desplazamiento + largo)` de
    /// `memoria` y la mapea con `permisos` (`iommu::LEER | iommu::ESCRIBIR`).
    /// Devuelve la fijación y las direcciones de bus: una por página, o una
    /// sola si `contiguo`.
    pub fn fijar(
        self: &Arc<Self>,
        memoria: &Arc<ObjetoMemoria>,
        desplazamiento: u64,
        largo: u64,
        permisos: u64,
        contiguo: bool,
    ) -> Result<(Arc<FijacionDma>, Vec<u64>), Error> {
        if largo == 0 || desplazamiento % PAGINA != 0 || permisos & (iommu::LEER | iommu::ESCRIBIR) == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let largo = alinear_arriba(largo, PAGINA).ok_or(Error::FueraDeRango)?;
        let fijacion = memoria.fijar(desplazamiento, largo)?;
        let paginas = fijacion.paginas();
        let mut direcciones: Vec<u64> = Vec::new();
        direcciones.try_reserve_exact(if contiguo { 1 } else { paginas.len() }).map_err(|_| Error::SinMemoria)?;
        let bus = match &self.traduccion {
            Some(d) => {
                let alineacion = if contiguo { largo.next_power_of_two().min(ALINEACION_MAXIMA) } else { PAGINA };
                let inicio = self.asignador.lock().reservar(largo, alineacion)?;
                if let Err(e) = d.mapear(inicio, paginas, permisos) {
                    if e == Error::Hardware {
                        // La IOMMU no confirmó: lo mapeado puede seguir
                        // alcanzable. Las páginas y la zona quedan retenidas.
                        crate::error!(
                            "aparatos: la IOMMU no confirmó el mapeo en el dominio {}; {:#x}..{:#x} queda retenido",
                            d.numero(),
                            inicio,
                            inicio + largo
                        );
                        core::mem::forget(fijacion);
                    } else {
                        self.asignador.lock().soltar(inicio);
                    }
                    return Err(e);
                }
                if contiguo {
                    direcciones.push(inicio);
                } else {
                    direcciones.extend((0..paginas.len() as u64).map(|i| inicio + i * PAGINA));
                }
                Some((inicio, largo))
            }
            None => {
                if contiguo {
                    let seguidas = paginas.windows(2).all(|p| p[1].0 == p[0].0 + PAGINA);
                    if !seguidas {
                        // Sin IOMMU, contiguo en el bus es contiguo en la RAM:
                        // hace falta memoria de `MemoriaContigua`.
                        return Err(Error::ArgumentoInvalido);
                    }
                    direcciones.push(paginas.first().map_or(0, |p: &DirFisica| p.0));
                } else {
                    direcciones.extend(paginas.iter().map(|p| p.0));
                }
                None
            }
        };
        let f = Arc::new(FijacionDma {
            id: nuevo_id(),
            senales: Senales::new(0),
            dominio: self.clone(),
            bus,
            estado: AtomicU8::new(MAPEADA),
            fijacion: Candado::new(Some(fijacion)),
        });
        Ok((f, direcciones))
    }
}

impl Objeto for DominioDma {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::DominioDma
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR | derechos::TRANSFERIR | derechos::ESCRIBIR | derechos::LEER_PROPIEDADES
    }
}

const MAPEADA: u8 = 0;
const DESMAPEADA: u8 = 1;
/// La IOMMU no confirmó el desmapeo: las páginas no se sueltan nunca.
const RETENIDA: u8 = 2;

/// Objeto `Fijacion`.
pub struct FijacionDma {
    id: u64,
    senales: Senales,
    dominio: Arc<DominioDma>,
    /// Rango de bus en el dominio traducido.
    bus: Option<(u64, u64)>,
    estado: AtomicU8,
    fijacion: Candado<Option<Fijacion>>,
}

impl FijacionDma {
    /// Quita el mapeo de la IOMMU (una sola vez). No duerme.
    fn desmapear(&self) {
        if self.estado.compare_exchange(MAPEADA, DESMAPEADA, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        let (Some((inicio, largo)), Some(d)) = (self.bus, self.dominio.traduccion.as_ref()) else {
            return;
        };
        match d.desmapear(inicio, largo) {
            Ok(()) => self.dominio.asignador.lock().soltar(inicio),
            Err(e) => {
                self.estado.store(RETENIDA, Ordering::Release);
                crate::error!(
                    "aparatos: la IOMMU no confirmó el desmapeo de {:#x}..{:#x} del dominio {} ({:?}); esas páginas quedan retenidas",
                    inicio,
                    inicio + largo,
                    d.numero(),
                    e
                );
            }
        }
    }
}

impl Objeto for FijacionDma {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Fijacion
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn al_cerrar_ultima_manija(&self) {
        self.desmapear();
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR | derechos::TRANSFERIR | derechos::LEER_PROPIEDADES
    }
}

impl Drop for FijacionDma {
    /// Corre en un hilo (al soltar la última referencia): soltar la
    /// `Fijacion` toma el cerrojo del objeto de memoria.
    fn drop(&mut self) {
        self.desmapear();
        let fijacion = self.fijacion.lock().take();
        if self.estado.load(Ordering::Acquire) == RETENIDA {
            core::mem::forget(fijacion);
        } else {
            drop(fijacion);
        }
    }
}
