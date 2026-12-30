//! Espacios de direcciones de clientes: un VMID (1 a 15) con sus tablas de
//! cuatro niveles de 512 entradas (48 bits). Las tablas salen de una reserva en
//! memoria de video que solo toca el manejador.

use super::concentrador::Vaciado;
use super::gart::{Gart, PAGINA, PTE_BLOQUE, PTE_BLOQUE_BITS, PTE_DIRECCION, PTE_EJECUTAR, PTE_ESCRIBIR, PTE_ESPIADA, PTE_LEER, PTE_SISTEMA, PTE_VALIDA};
use crate::gpu::generacion::{Generacion, Parte};
use crate::gpu::registros::{limpiar, poner64, sacar64};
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
    /// Tablas de cada VMID repartido.
    arboles: RefCell<[Option<Rc<Arbol>>; 16]>,
}

impl Espacios {
    pub fn nuevo(regs: Rc<dyn Registros>, gart: Rc<Gart>, reserva: Box<dyn Bufer>) -> Rc<Espacios> {
        let n = (reserva.largo() as u64 / PAGINA) as u32;
        Rc::new(Espacios { regs, gart, reserva, libres: RefCell::new((0..n).rev().collect()), arboles: RefCell::default() })
    }

    pub fn generacion(&self) -> &Rc<dyn Generacion> {
        self.gart.generacion()
    }

    pub fn vivo(&self, vmid: u32) -> bool {
        vmid == 0 || self.arboles.borrow().get(vmid as usize).is_some_and(|a| a.is_some())
    }

    /// Reparte un VMID para el que `ocupado` diga que no queda trabajo: si uno
    /// viejo siguiera corriendo, alcanzaría la memoria del dueño nuevo.
    pub fn crear(self: &Rc<Self>, ocupado: impl Fn(u32) -> bool) -> R<Espacio> {
        let Some(vmid) = (1..16).find(|&v| !self.vivo(v) && !ocupado(v)) else {
            return Err(Falla::nueva("espacios de la gráfica: los 15 VMID están repartidos o con trabajo pendiente"));
        };
        let raiz = self.tomar_tabla(NIVEL_RAIZ)?;
        let arbol = Rc::new(Arbol {
            vmid,
            raiz: RefCell::new(Tabla { pagina: raiz, hijas: BTreeMap::new() }),
            tablas: Cell::new(1),
            descarte: Cell::new(None),
        });
        self.arboles.borrow_mut()[vmid as usize] = Some(arbol.clone());
        let espacio = Espacio { arbol, comun: self.clone() };
        self.fijar(vmid, raiz);
        self.gart.vaciar_vmid(vmid, Vaciado::Completo)?;
        Ok(espacio)
    }

    /// Vuelve a poner las raíces de los espacios vivos (tras una suspensión o
    /// un reinicio del motor gráfico).
    pub fn reponer(&self) -> R<()> {
        for vmid in 1..16 {
            let raiz = self.arboles.borrow()[vmid as usize].as_ref().map(|a| a.raiz.borrow().pagina);
            if let Some(r) = raiz {
                self.fijar(vmid, r);
                self.gart.vaciar_vmid(vmid, Vaciado::Ligero)?;
            }
        }
        Ok(())
    }

    pub fn en_uso(&self) -> (usize, usize) {
        let espacios = self.arboles.borrow().iter().flatten().count();
        (espacios, self.reserva.largo() / PAGINA as usize - self.libres.borrow().len())
    }

    /// Le da página a un acceso que falló, para que el motor que lo repite siga
    /// adelante: la de descarte de su propio espacio, que ningún otro cliente
    /// ve. Una página del cliente sin el permiso pedido queda desviada también, y
    /// su memoria intacta. Es error que no haya a quién o con qué: entonces el
    /// motor queda detenido hasta que se recupere.
    // Zona protegida: aislamiento entre clientes (docs/declaraciones/video-gpu.md).
    pub fn desviar(&self, vmid: u32, direccion: u64, escritura: bool, ejecucion: bool) -> R<()> {
        let arbol = self.arboles.borrow().get(vmid as usize).cloned().flatten();
        let Some(arbol) = arbol else {
            return Err(Falla::nueva(format!("el VMID {vmid} no es de nadie")));
        };
        let direccion = direccion & !(PAGINA - 1);
        let hoja = match arbol.hoja(direccion) {
            // Avisos repetidos de un acceso ya desviado.
            Some(h) if h.desviada => return Ok(()),
            // Aviso viejo: ya hay página y permiso, basta con que se relea.
            Some(h) if (h.escribir || !escritura) && (h.ejecutar || !ejecucion) => {
                return self.gart.vaciar_vmid(vmid, Vaciado::Ligero);
            }
            Some(h) => Hoja { desviada: true, ..h },
            None => Hoja { propia: false, escribir: true, ejecutar: true, desviada: true },
        };
        let pagina = match arbol.descarte.get() {
            Some(p) => p,
            None => {
                let p = self.tomar_pagina()?;
                arbol.descarte.set(Some(p));
                p
            }
        };
        let pte = self.fisica(pagina) | PTE_VALIDA | PTE_LEER | PTE_ESCRIBIR | PTE_EJECUTAR;
        {
            let mut raiz = arbol.raiz.borrow_mut();
            arbol.partir(self, &raiz, direccion);
            arbol.poner(self, &mut raiz, direccion, NIVEL_RAIZ, hoja, pte)?;
        }
        self.gart.vaciar_vmid(vmid, Vaciado::Ligero)
    }

    fn fijar(&self, vmid: u32, raiz: u32) {
        let fisica = self.fisica(raiz);
        self.generacion().fijar_tabla(&*self.regs, Parte::General, vmid, fisica);
        if self.gart.estado_grafico().is_ok() {
            self.generacion().fijar_tabla(&*self.regs, Parte::Grafico, vmid, fisica);
        }
    }

    fn fisica(&self, tabla: u32) -> u64 {
        self.gart.video().a_fisica(self.reserva.direccion()) + u64::from(tabla) * PAGINA
    }

    /// Una tabla de `nivel` sin nada puesto.
    fn tomar_tabla(&self, nivel: u32) -> R<u32> {
        let t = self.tomar_pagina()?;
        for e in 0..ENTRADAS {
            self.poner(t, e, self.generacion().pte_vacia(nivel));
        }
        Ok(t)
    }

    /// Una página de la reserva, en cero.
    fn tomar_pagina(&self) -> R<u32> {
        let Some(t) = self.libres.borrow_mut().pop() else {
            return Err(Falla::nueva(format!("espacios de la gráfica: agotada la reserva de {RESERVA_TABLAS:#x} bytes para tablas")));
        };
        limpiar(&*self.reserva, t as usize * PAGINA as usize, PAGINA as usize);
        Ok(t)
    }

    fn poner(&self, tabla: u32, entrada: u64, valor: u64) {
        poner64(&*self.reserva, tabla as usize * PAGINA as usize + entrada as usize * 8, valor);
    }

    fn sacar(&self, tabla: u32, entrada: u64) -> u64 {
        sacar64(&*self.reserva, tabla as usize * PAGINA as usize + entrada as usize * 8)
    }
}

struct Tabla {
    pagina: u32,
    /// Lo puesto en cada entrada: otra tabla o, en el último nivel, una página.
    hijas: BTreeMap<u64, Hija>,
}

enum Hija {
    Tabla(Tabla),
    Pagina(Hoja),
}

/// Lo que hay en una dirección.
#[derive(Clone, Copy)]
struct Hoja {
    /// La mapeó el cliente; si no, solo recibe lo que falló.
    propia: bool,
    escribir: bool,
    ejecutar: bool,
    /// Va a la página de descarte.
    desviada: bool,
}

/// Las tablas de un VMID.
struct Arbol {
    vmid: u32,
    raiz: RefCell<Tabla>,
    tablas: Cell<usize>,
    /// Página de la reserva que recibe lo que falla. En cero al tomarla.
    descarte: Cell<Option<u32>>,
}

pub struct Espacio {
    arbol: Rc<Arbol>,
    comun: Rc<Espacios>,
}

fn entrada(direccion: u64, nivel: u32) -> u64 {
    direccion >> (12 + 9 * nivel) & (ENTRADAS - 1)
}

/// Dice en cada entrada de qué bloque es: el mayor con la dirección y la memoria
/// alineadas y seguidas, sin salir de una tabla. Todas llevan los mismos permisos.
fn en_bloques(direccion: u64, entradas: &mut [u64]) {
    let paginas = |pte: u64| (pte & PTE_DIRECCION) / PAGINA;
    let mut i = 0;
    while i < entradas.len() {
        let seguidas = 1 + entradas[i..].windows(2).take_while(|p| paginas(p[1]) == paginas(p[0]) + 1).count();
        let fin = i + seguidas;
        while i < fin {
            let alineada = (direccion / PAGINA + i as u64 | paginas(entradas[i])).trailing_zeros();
            let bloque = alineada.min((fin - i).ilog2()).min(ENTRADAS.ilog2());
            for e in &mut entradas[i..i + (1 << bloque)] {
                *e |= u64::from(bloque) << PTE_BLOQUE;
            }
            i += 1 << bloque;
        }
    }
}

impl Arbol {
    /// Deshace el bloque de una página antes de cambiar o quitar solo parte de él.
    fn partir(&self, comun: &Espacios, raiz: &Tabla, direccion: u64) {
        let mut t = raiz;
        for nivel in (1..=NIVEL_RAIZ).rev() {
            match t.hijas.get(&entrada(direccion, nivel)) {
                Some(Hija::Tabla(h)) => t = h,
                _ => return,
            }
        }
        let e = entrada(direccion, 0);
        if !t.hijas.contains_key(&e) {
            return;
        }
        let bloque = (comun.sacar(t.pagina, e) & PTE_BLOQUE_BITS) >> PTE_BLOQUE;
        if bloque == 0 || bloque > u64::from(ENTRADAS.ilog2()) {
            return;
        }
        let desde = e & !((1 << bloque) - 1);
        for e in desde..desde + (1 << bloque) {
            comun.poner(t.pagina, e, comun.sacar(t.pagina, e) & !PTE_BLOQUE_BITS);
        }
    }

    fn hoja(&self, direccion: u64) -> Option<Hoja> {
        fn mirar(t: &Tabla, direccion: u64, nivel: u32) -> Option<Hoja> {
            match t.hijas.get(&entrada(direccion, nivel))? {
                Hija::Tabla(h) => mirar(h, direccion, nivel - 1),
                Hija::Pagina(h) => Some(*h),
            }
        }
        mirar(&self.raiz.borrow(), direccion, NIVEL_RAIZ)
    }

    /// Si el cliente tiene algo mapeado ahí.
    fn mapeada(&self, direccion: u64) -> bool {
        self.hoja(direccion).is_some_and(|h| h.propia)
    }

    fn poner(&self, comun: &Espacios, t: &mut Tabla, direccion: u64, nivel: u32, hoja: Hoja, pte: u64) -> R<()> {
        let e = entrada(direccion, nivel);
        if nivel == 0 {
            comun.poner(t.pagina, e, comun.generacion().pte(pte));
            t.hijas.insert(e, Hija::Pagina(hoja));
            return Ok(());
        }
        if !t.hijas.contains_key(&e) {
            if self.tablas.get() >= TABLAS_POR_ESPACIO {
                return Err(Falla::nueva(format!("espacio VMID {}: pasa de {TABLAS_POR_ESPACIO} tablas de páginas", self.vmid)));
            }
            let pagina = comun.tomar_tabla(nivel - 1)?;
            self.tablas.set(self.tablas.get() + 1);
            comun.poner(t.pagina, e, comun.fisica(pagina) | PTE_VALIDA);
            t.hijas.insert(e, Hija::Tabla(Tabla { pagina, hijas: BTreeMap::new() }));
        }
        match t.hijas.get_mut(&e) {
            Some(Hija::Tabla(h)) => self.poner(comun, h, direccion, nivel - 1, hoja, pte),
            _ => Err(Falla::nueva(format!("espacio VMID {}: tabla de nivel {nivel} incoherente en {direccion:#x}", self.vmid))),
        }
    }

    /// Quita la página y deja en `sueltas` las tablas que quedaron vacías; se
    /// devuelven a la reserva solo después de vaciar la TLB.
    fn quitar(&self, comun: &Espacios, t: &mut Tabla, direccion: u64, nivel: u32, sueltas: &mut Vec<u32>) {
        let e = entrada(direccion, nivel);
        let quedo_vacia = match t.hijas.get_mut(&e) {
            Some(Hija::Tabla(h)) => {
                self.quitar(comun, h, direccion, nivel - 1, sueltas);
                if h.hijas.is_empty() {
                    sueltas.push(h.pagina);
                }
                h.hijas.is_empty()
            }
            Some(Hija::Pagina(_)) => true,
            None => false,
        };
        if quedo_vacia {
            t.hijas.remove(&e);
            comun.poner(t.pagina, e, comun.generacion().pte_vacia(nivel));
        }
    }
}

impl Espacio {
    fn comprobar(&self, direccion: u64, largo: u64) -> R<()> {
        if direccion % PAGINA != 0 || largo == 0 || largo % PAGINA != 0 || direccion.checked_add(largo).is_none_or(|f| f > LIMITE) {
            return Err(Falla::nueva(format!(
                "espacio VMID {}: {direccion:#x} (+{largo:#x}) no está alineado a 4096 o pasa de {LIMITE:#x}",
                self.arbol.vmid
            )));
        }
        Ok(())
    }

    fn quitar_tramo(&self, direccion: u64, largo: u64) -> R<()> {
        let mut sueltas = Vec::new();
        {
            let mut raiz = self.arbol.raiz.borrow_mut();
            // Solo los de las orillas pueden seguir fuera de lo que se quita.
            self.arbol.partir(&self.comun, &raiz, direccion);
            self.arbol.partir(&self.comun, &raiz, direccion + largo - PAGINA);
            for d in (direccion..direccion + largo).step_by(PAGINA as usize) {
                self.arbol.quitar(&self.comun, &mut raiz, d, NIVEL_RAIZ, &mut sueltas);
            }
        }
        // Si no se confirma el vaciado, las tablas sueltas no se reutilizan.
        self.comun.gart.vaciar_vmid(self.arbol.vmid, Vaciado::Completo)?;
        self.arbol.tablas.set(self.arbol.tablas.get() - sueltas.len());
        self.comun.libres.borrow_mut().extend(sueltas);
        Ok(())
    }
}

impl EspacioGpu for Espacio {
    fn vmid(&self) -> u32 {
        self.arbol.vmid
    }

    // Zona protegida: aislamiento entre clientes (docs/declaraciones/video-gpu.md).
    fn mapear(&self, direccion: u64, bufer: &dyn Bufer, escribir: bool, ejecutar: bool) -> R<()> {
        let largo = (bufer.largo() as u64).next_multiple_of(PAGINA);
        self.comprobar(direccion, largo)?;
        let video = self.comun.gart.video();
        let origen = bufer.direccion();
        if origen % PAGINA != 0 {
            return Err(Falla::nueva(format!("espacio VMID {}: el búfer {origen:#x} no está alineado a 4096", self.arbol.vmid)));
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
        let hoja = Hoja { propia: true, escribir, ejecutar, desviada: false };
        // Donde antes falló un acceso hay una página que la TLB puede recordar.
        let mut vaciado = Vaciado::Ligero;
        for d in (0..largo).step_by(PAGINA as usize) {
            if self.arbol.mapeada(direccion + d) {
                return Err(Falla::nueva(format!("espacio VMID {}: {:#x} ya está mapeada", self.arbol.vmid, direccion + d)));
            }
            if self.arbol.hoja(direccion + d).is_some() {
                vaciado = Vaciado::Completo;
            }
            entradas.push(match bufer.clase() {
                Clase::Video if video.contiene(origen + d) => video.a_fisica(origen + d) & PTE_DIRECCION | permisos,
                Clase::Video => {
                    return Err(Falla::nueva(format!("espacio VMID {}: {:#x} no es memoria de video", self.arbol.vmid, origen + d)));
                }
                Clase::Sistema => {
                    let bus = self.comun.gart.bus(origen + d).ok_or_else(|| {
                        Falla::nueva(format!("espacio VMID {}: {:#x} no está en la GART", self.arbol.vmid, origen + d))
                    })?;
                    bus | PTE_SISTEMA | PTE_ESPIADA | permisos
                }
            });
        }
        en_bloques(direccion, &mut entradas);
        let puestas = {
            let mut raiz = self.arbol.raiz.borrow_mut();
            let pasos = (direccion..).step_by(PAGINA as usize);
            entradas.iter().zip(pasos).try_for_each(|(&pte, d)| self.arbol.poner(&self.comun, &mut raiz, d, NIVEL_RAIZ, hoja, pte))
        };
        let r = puestas.and_then(|()| self.comun.gart.vaciar_vmid(self.arbol.vmid, vaciado));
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
            if !self.arbol.mapeada(d) {
                return Err(Falla::nueva(format!("espacio VMID {}: {d:#x} no está mapeada", self.arbol.vmid)));
            }
        }
        self.quitar_tramo(direccion, largo)
    }
}

impl Drop for Espacio {
    fn drop(&mut self) {
        self.comun.generacion().quitar_tabla(&*self.comun.regs, Parte::General, self.arbol.vmid);
        if self.comun.gart.estado_grafico().is_ok() {
            self.comun.generacion().quitar_tabla(&*self.comun.regs, Parte::Grafico, self.arbol.vmid);
        }
        // Sin confirmación, el VMID y sus tablas no se vuelven a repartir.
        if self.comun.gart.vaciar_vmid(self.arbol.vmid, Vaciado::Completo).is_err() {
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
        juntar(&self.arbol.raiz.borrow(), &mut self.comun.libres.borrow_mut());
        self.comun.libres.borrow_mut().extend(self.arbol.descarte.take());
        self.comun.arboles.borrow_mut()[self.arbol.vmid as usize] = None;
    }
}
