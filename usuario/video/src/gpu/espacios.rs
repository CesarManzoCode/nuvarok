//! Espacios de direcciones de clientes: un VMID (1 a 15) con sus tablas de
//! cuatro niveles de 512 entradas (48 bits). Las tablas salen de una reserva en
//! memoria de video que solo toca el manejador.

use super::concentrador::{GENERAL, GRAFICO, Vaciado};
use super::gart::{Gart, PAGINA, PTE_DIRECCION, PTE_EJECUTAR, PTE_ESCRIBIR, PTE_ESPIADA, PTE_LEER, PTE_SISTEMA, PTE_VALIDA};
use super::registros::{limpiar, poner64};
use crate::interfaz::{Bufer, Clase, EspacioGpu, Falla, R, Registros};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

/// Reserva para tablas: con todas las hojas llenas alcanza para unos 4 GiB.
pub const RESERVA_TABLAS: usize = 8 << 20;
/// Parte de la reserva que puede gastar un solo espacio.
const TABLAS_POR_ESPACIO: usize = RESERVA_TABLAS / PAGINA as usize / 4;
const ENTRADAS: u64 = 512;
/// La mitad baja de los 48 bits: la alta exige extender el signo.
const LIMITE: u64 = 1 << 47;
const NIVEL_RAIZ: u32 = 3;

/// Lo que comparten todos los espacios y los anillos.
pub struct Espacios {
    regs: Rc<dyn Registros>,
    gart: Rc<Gart>,
    reserva: Box<dyn Bufer>,
    libres: RefCell<Vec<u32>>,
    /// Tabla raíz de cada VMID repartido.
    raices: RefCell<[Option<u32>; 16]>,
}

impl Espacios {
    pub fn nuevo(regs: Rc<dyn Registros>, gart: Rc<Gart>, reserva: Box<dyn Bufer>) -> Rc<Espacios> {
        let n = (reserva.largo() as u64 / PAGINA) as u32;
        Rc::new(Espacios { regs, gart, reserva, libres: RefCell::new((0..n).rev().collect()), raices: RefCell::new([None; 16]) })
    }

    pub fn vivo(&self, vmid: u32) -> bool {
        vmid == 0 || self.raices.borrow().get(vmid as usize).is_some_and(|r| r.is_some())
    }

    /// Reparte un VMID para el que `ocupado` diga que no queda trabajo: si uno
    /// viejo siguiera corriendo, alcanzaría la memoria del dueño nuevo.
    pub fn crear(self: &Rc<Self>, ocupado: impl Fn(u32) -> bool) -> R<Espacio> {
        let Some(vmid) = (1..16).find(|&v| !self.vivo(v) && !ocupado(v)) else {
            return Err(Falla::nueva("espacios de la gráfica: los 15 VMID están repartidos o con trabajo pendiente"));
        };
        let raiz = self.tomar_tabla()?;
        self.raices.borrow_mut()[vmid as usize] = Some(raiz);
        let espacio = Espacio {
            vmid,
            comun: self.clone(),
            raiz: RefCell::new(Tabla { pagina: raiz, hijas: BTreeMap::new() }),
            tablas: Cell::new(1),
        };
        self.fijar(vmid, raiz);
        self.gart.vaciar_vmid(vmid, Vaciado::Completo)?;
        Ok(espacio)
    }

    /// Vuelve a poner las raíces de los espacios vivos (tras una suspensión o
    /// un reinicio del motor gráfico).
    pub fn reponer(&self) -> R<()> {
        for vmid in 1..16 {
            let raiz = self.raices.borrow()[vmid as usize];
            if let Some(r) = raiz {
                self.fijar(vmid, r);
                self.gart.vaciar_vmid(vmid, Vaciado::Ligero)?;
            }
        }
        Ok(())
    }

    pub fn en_uso(&self) -> (usize, usize) {
        let espacios = self.raices.borrow().iter().flatten().count();
        (espacios, self.reserva.largo() / PAGINA as usize - self.libres.borrow().len())
    }

    fn fijar(&self, vmid: u32, raiz: u32) {
        let fisica = self.fisica(raiz);
        GENERAL.fijar_tabla(&*self.regs, vmid, fisica);
        if self.gart.estado_grafico().is_ok() {
            GRAFICO.fijar_tabla(&*self.regs, vmid, fisica);
        }
    }

    fn fisica(&self, tabla: u32) -> u64 {
        self.gart.video().a_fisica(self.reserva.direccion()) + u64::from(tabla) * PAGINA
    }

    fn tomar_tabla(&self) -> R<u32> {
        let Some(t) = self.libres.borrow_mut().pop() else {
            return Err(Falla::nueva(format!("espacios de la gráfica: agotada la reserva de {RESERVA_TABLAS:#x} bytes para tablas")));
        };
        limpiar(&*self.reserva, t as usize * PAGINA as usize, PAGINA as usize);
        Ok(t)
    }

    fn poner(&self, tabla: u32, entrada: u64, valor: u64) {
        poner64(&*self.reserva, tabla as usize * PAGINA as usize + entrada as usize * 8, valor);
    }
}

struct Tabla {
    pagina: u32,
    /// Lo puesto en cada entrada: otra tabla o, en el último nivel, una página.
    hijas: BTreeMap<u64, Hija>,
}

enum Hija {
    Tabla(Tabla),
    Pagina,
}

pub struct Espacio {
    vmid: u32,
    comun: Rc<Espacios>,
    raiz: RefCell<Tabla>,
    tablas: Cell<usize>,
}

fn entrada(direccion: u64, nivel: u32) -> u64 {
    direccion >> (12 + 9 * nivel) & (ENTRADAS - 1)
}

impl Espacio {
    fn comprobar(&self, direccion: u64, largo: u64) -> R<()> {
        if direccion % PAGINA != 0 || largo == 0 || largo % PAGINA != 0 || direccion.checked_add(largo).is_none_or(|f| f > LIMITE) {
            return Err(Falla::nueva(format!(
                "espacio VMID {}: {direccion:#x} (+{largo:#x}) no está alineado a 4096 o pasa de {LIMITE:#x}",
                self.vmid
            )));
        }
        Ok(())
    }

    fn mapeada(&self, direccion: u64) -> bool {
        fn mirar(t: &Tabla, direccion: u64, nivel: u32) -> bool {
            match t.hijas.get(&entrada(direccion, nivel)) {
                Some(Hija::Tabla(h)) => mirar(h, direccion, nivel - 1),
                Some(Hija::Pagina) => true,
                None => false,
            }
        }
        mirar(&self.raiz.borrow(), direccion, NIVEL_RAIZ)
    }

    fn poner(&self, t: &mut Tabla, direccion: u64, nivel: u32, pte: u64) -> R<()> {
        let e = entrada(direccion, nivel);
        if nivel == 0 {
            self.comun.poner(t.pagina, e, pte);
            t.hijas.insert(e, Hija::Pagina);
            return Ok(());
        }
        if !t.hijas.contains_key(&e) {
            if self.tablas.get() >= TABLAS_POR_ESPACIO {
                return Err(Falla::nueva(format!("espacio VMID {}: pasa de {TABLAS_POR_ESPACIO} tablas de páginas", self.vmid)));
            }
            let pagina = self.comun.tomar_tabla()?;
            self.tablas.set(self.tablas.get() + 1);
            self.comun.poner(t.pagina, e, self.comun.fisica(pagina) | PTE_VALIDA);
            t.hijas.insert(e, Hija::Tabla(Tabla { pagina, hijas: BTreeMap::new() }));
        }
        match t.hijas.get_mut(&e) {
            Some(Hija::Tabla(h)) => self.poner(h, direccion, nivel - 1, pte),
            _ => Err(Falla::nueva(format!("espacio VMID {}: tabla de nivel {nivel} incoherente en {direccion:#x}", self.vmid))),
        }
    }

    /// Quita la página y deja en `sueltas` las tablas que quedaron vacías; se
    /// devuelven a la reserva solo después de vaciar la TLB.
    fn quitar(&self, t: &mut Tabla, direccion: u64, nivel: u32, sueltas: &mut Vec<u32>) {
        let e = entrada(direccion, nivel);
        let vacia = match t.hijas.get_mut(&e) {
            Some(Hija::Tabla(h)) => {
                self.quitar(h, direccion, nivel - 1, sueltas);
                if h.hijas.is_empty() {
                    sueltas.push(h.pagina);
                }
                h.hijas.is_empty()
            }
            Some(Hija::Pagina) => true,
            None => false,
        };
        if vacia {
            t.hijas.remove(&e);
            self.comun.poner(t.pagina, e, 0);
        }
    }

    fn quitar_tramo(&self, direccion: u64, largo: u64) -> R<()> {
        let mut sueltas = Vec::new();
        {
            let mut raiz = self.raiz.borrow_mut();
            for d in (direccion..direccion + largo).step_by(PAGINA as usize) {
                self.quitar(&mut raiz, d, NIVEL_RAIZ, &mut sueltas);
            }
        }
        // Si no se confirma el vaciado, las tablas sueltas no se reutilizan.
        self.comun.gart.vaciar_vmid(self.vmid, Vaciado::Completo)?;
        self.tablas.set(self.tablas.get() - sueltas.len());
        self.comun.libres.borrow_mut().extend(sueltas);
        Ok(())
    }
}

impl EspacioGpu for Espacio {
    fn vmid(&self) -> u32 {
        self.vmid
    }

    // Zona protegida: aislamiento entre clientes (docs/declaraciones/video-gpu.md).
    fn mapear(&self, direccion: u64, bufer: &dyn Bufer, escribir: bool, ejecutar: bool) -> R<()> {
        let largo = (bufer.largo() as u64).next_multiple_of(PAGINA);
        self.comprobar(direccion, largo)?;
        let video = self.comun.gart.video();
        let origen = bufer.direccion();
        if origen % PAGINA != 0 {
            return Err(Falla::nueva(format!("espacio VMID {}: el búfer {origen:#x} no está alineado a 4096", self.vmid)));
        }
        let mut permisos = PTE_VALIDA | PTE_LEER;
        if escribir {
            permisos |= PTE_ESCRIBIR;
        }
        if ejecutar {
            permisos |= PTE_EJECUTAR;
        }
        // Todas las páginas se resuelven antes de tocar una tabla.
        let mut entradas = Vec::with_capacity((largo / PAGINA) as usize);
        for d in (0..largo).step_by(PAGINA as usize) {
            if self.mapeada(direccion + d) {
                return Err(Falla::nueva(format!("espacio VMID {}: {:#x} ya está mapeada", self.vmid, direccion + d)));
            }
            entradas.push(match bufer.clase() {
                Clase::Video if video.contiene(origen + d) => video.a_fisica(origen + d) & PTE_DIRECCION | permisos,
                Clase::Video => {
                    return Err(Falla::nueva(format!("espacio VMID {}: {:#x} no es memoria de video", self.vmid, origen + d)));
                }
                Clase::Sistema => {
                    let bus = self.comun.gart.bus(origen + d).ok_or_else(|| {
                        Falla::nueva(format!("espacio VMID {}: {:#x} no está en la GART", self.vmid, origen + d))
                    })?;
                    bus | PTE_SISTEMA | PTE_ESPIADA | permisos
                }
            });
        }
        let puestas = {
            let mut raiz = self.raiz.borrow_mut();
            let pasos = (direccion..).step_by(PAGINA as usize);
            entradas.iter().zip(pasos).try_for_each(|(&pte, d)| self.poner(&mut raiz, d, NIVEL_RAIZ, pte))
        };
        let r = puestas.and_then(|()| self.comun.gart.vaciar_vmid(self.vmid, Vaciado::Ligero));
        if let Err(e) = r {
            // Nada a medias: se quita lo que alcanzó a ponerse.
            return Err(match self.quitar_tramo(direccion, largo) {
                Ok(()) => e,
                Err(q) => Falla::nueva(format!("{e}; y al deshacerlo, {q}")),
            });
        }
        Ok(())
    }

    fn desmapear(&self, direccion: u64, largo: u64) -> R<()> {
        self.comprobar(direccion, largo)?;
        for d in (direccion..direccion + largo).step_by(PAGINA as usize) {
            if !self.mapeada(d) {
                return Err(Falla::nueva(format!("espacio VMID {}: {d:#x} no está mapeada", self.vmid)));
            }
        }
        self.quitar_tramo(direccion, largo)
    }
}

impl Drop for Espacio {
    fn drop(&mut self) {
        GENERAL.quitar_tabla(&*self.comun.regs, self.vmid);
        if self.comun.gart.estado_grafico().is_ok() {
            GRAFICO.quitar_tabla(&*self.comun.regs, self.vmid);
        }
        // Sin confirmación, el VMID y sus tablas no se vuelven a repartir.
        if self.comun.gart.vaciar_vmid(self.vmid, Vaciado::Completo).is_err() {
            return;
        }
        fn juntar(t: &Tabla, v: &mut Vec<u32>) {
            v.push(t.pagina);
            for h in t.hijas.values() {
                if let Hija::Tabla(h) = h {
                    juntar(h, v);
                }
            }
        }
        juntar(&self.raiz.borrow(), &mut self.comun.libres.borrow_mut());
        self.comun.raices.borrow_mut()[self.vmid as usize] = None;
    }
}
