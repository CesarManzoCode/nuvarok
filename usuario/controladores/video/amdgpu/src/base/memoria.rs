//! El reparto de la memoria de la gráfica. La memoria de video se entrega de la
//! parte que el procesador ve por el BAR 0, sin tocar lo que el firmware está
//! usando (la superficie encendida, la tabla de descubrimiento y lo que el BIOS
//! y el procesador de seguridad se reservan). La del sistema se fija en el
//! dominio de DMA del aparato y la gráfica la ve por la GART.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use nv::interfaz::{CLON_REBANADA, FIJAR_CONTIGUO, mapeo};
use nv::manija::Fijacion;
use nv::{DominioDma, Memoria};

use super::registros::Mmio;
use super::{Con, Mapa, sfence};
use crate::gmc::v9::gart::Gart;
use crate::gpu::generacion::{Generacion, Renoir};
use crate::gpu::registros::Reg;
use crate::interfaz::{Bloque, Bufer, Clase, Falla, MemoriaVideo, R, Registros};

const PAGINA: u64 = 4096;
/// MC_VM_FB_LOCATION_BASE del MMHUB: bits 23:0 = base de la memoria de video
/// en el espacio de la gráfica, en unidades de 16 MiB.
const FB_BASE: u32 = 0x82c;
/// Vaciado del HDP (NBIF, segmento 2), su lectura de vuelta (CONFIG_MEMSIZE) e
/// invalidación de lo que el HDP tenga leído (HDP, segmento 0).
const HDP_VACIAR: u32 = 0xf7;
const HDP_MEMSIZE: u32 = 0xc3;
const HDP_INVALIDAR: u32 = 0xd1;
/// Tabla de la GART: 8 bytes por página; 1 MiB cubre 512 MiB.
const TABLA_GART: usize = 1 << 20;
/// Alineación de la tabla de la GART.
const ALINEACION_GART: usize = 1 << 16;

/// La memoria de video: dónde está, cuánta se ve y qué queda libre.
pub struct Vram {
    /// Base en el espacio de la gráfica (MC).
    pub base: u64,
    pub total: u64,
    /// Lo que se alcanza por el BAR 0.
    pub visible: u64,
    bar0: Rc<Mapa>,
    /// Tramos libres (inicio, largo), ordenados y sin tocarse.
    libres: RefCell<Vec<(u64, u64)>>,
    reservas: RefCell<Vec<(u64, u64, String)>>,
}

impl Vram {
    pub fn nueva(regs: &Mmio, bar0: Rc<Mapa>, total: u64) -> R<Rc<Vram>> {
        let registro = regs.leer(Bloque::Mmhub, 0, FB_BASE);
        if registro == u32::MAX || registro & 0x00ff_ffff == 0 {
            return Err(Falla::nueva(format!("MC_VM_FB_LOCATION_BASE = {:#010x}: la gráfica no dice dónde está su memoria de video", registro)));
        }
        let base = u64::from(registro & 0x00ff_ffff) << 24;
        let visible = total.min(bar0.largo() as u64);
        Ok(Rc::new(Vram {
            base,
            total,
            visible,
            bar0,
            libres: RefCell::new(alloc::vec![(0, visible)]),
            reservas: RefCell::new(Vec::new()),
        }))
    }

    /// Igual que `nueva`, para los MMHUB que guardan la base en otro registro
    /// (con el mismo campo).
    pub fn con_base_en(regs: &Mmio, registro: Reg, bar0: Rc<Mapa>, total: u64) -> R<Rc<Vram>> {
        let valor = registro.leer(regs);
        // En una tarjeta la base puede ser 0: solo «todo unos» es un error.
        if valor == u32::MAX {
            return Err(Falla::nueva(format!("la base de la memoria de video ({:?}) se lee {:#010x}", registro, valor)));
        }
        let visible = total.min(bar0.largo() as u64);
        Ok(Rc::new(Vram {
            base: u64::from(valor & 0x00ff_ffff) << 24,
            total,
            visible,
            bar0,
            libres: RefCell::new(alloc::vec![(0, visible)]),
            reservas: RefCell::new(Vec::new()),
        }))
    }

    /// Saca `[inicio, inicio + largo)` de lo libre: no se entregará nunca. Lo
    /// que quede fuera de lo visible no hace falta sacarlo.
    pub fn apartar(&self, inicio: u64, largo: u64, motivo: &str) {
        if largo == 0 {
            return;
        }
        self.reservas.borrow_mut().push((inicio, largo, String::from(motivo)));
        let fin = inicio.saturating_add(largo);
        let inicio = inicio & !(PAGINA - 1);
        let fin = fin.saturating_add(PAGINA - 1) & !(PAGINA - 1);
        let mut libres = self.libres.borrow_mut();
        let mut quedan = Vec::with_capacity(libres.len() + 1);
        for &(a, n) in libres.iter() {
            let b = a + n;
            if fin <= a || inicio >= b {
                quedan.push((a, n));
                continue;
            }
            if inicio > a {
                quedan.push((a, inicio - a));
            }
            if fin < b {
                quedan.push((fin, b - fin));
            }
        }
        *libres = quedan;
    }

    fn tomar(&self, largo: u64, alineacion: u64) -> R<u64> {
        let mut libres = self.libres.borrow_mut();
        for i in 0..libres.len() {
            let (a, n) = libres[i];
            // La alineación se pide sobre la dirección de la gráfica.
            let Some(inicio) = (self.base + a).checked_next_multiple_of(alineacion).map(|d| d - self.base) else {
                continue;
            };
            let Some(fin) = inicio.checked_add(largo) else { continue };
            if fin > a + n {
                continue;
            }
            libres.remove(i);
            if fin < a + n {
                libres.insert(i, (fin, a + n - fin));
            }
            if inicio > a {
                libres.insert(i, (a, inicio - a));
            }
            return Ok(inicio);
        }
        let libre: u64 = libres.iter().map(|t| t.1).sum();
        let mayor = libres.iter().map(|t| t.1).max().unwrap_or(0);
        Err(Falla::nueva(format!(
            "memoria de video: no hay {} KiB alineados a {:#x} (libres {} KiB, el mayor tramo {} KiB)",
            largo >> 10,
            alineacion,
            libre >> 10,
            mayor >> 10
        )))
    }

    fn devolver(&self, inicio: u64, largo: u64) {
        let mut libres = self.libres.borrow_mut();
        let i = libres.partition_point(|t| t.0 < inicio);
        libres.insert(i, (inicio, largo));
        if i + 1 < libres.len() && libres[i].0 + libres[i].1 == libres[i + 1].0 {
            libres[i].1 += libres[i + 1].1;
            libres.remove(i + 1);
        }
        if i > 0 && libres[i - 1].0 + libres[i - 1].1 == libres[i].0 {
            libres[i - 1].1 += libres[i].1;
            libres.remove(i);
        }
    }

    pub fn libre(&self) -> u64 {
        self.libres.borrow().iter().map(|t| t.1).sum()
    }

    pub fn informe(&self, salida: &mut String) {
        use core::fmt::Write;
        let _ = writeln!(
            salida,
            "memoria de video: {} MiB en {:#x}, visibles {} MiB por el BAR 0, libres {} MiB",
            self.total >> 20,
            self.base,
            self.visible >> 20,
            self.libre() >> 20
        );
        for (inicio, largo, motivo) in self.reservas.borrow().iter() {
            let _ = writeln!(salida, "  apartado {:#010x}..{:#010x}: {}", inicio, inicio + largo, motivo);
        }
    }

    /// Desplazamiento en el BAR 0 de una dirección de la gráfica, si está en
    /// la parte visible.
    pub fn desplazamiento(&self, direccion: u64) -> Option<u64> {
        direccion.checked_sub(self.base).filter(|d| *d < self.visible)
    }

    /// El objeto de memoria del BAR 0 (para rebanarlo y para `PantallaCambiar`).
    pub fn memoria(&self) -> &Memoria {
        self.bar0.memoria()
    }

    /// Puntero a `[desplazamiento, desplazamiento + largo)` del BAR 0.
    pub fn puntero(&self, desplazamiento: u64, largo: u64) -> *mut u8 {
        self.bar0.en(desplazamiento as usize, largo as usize)
    }
}

/// Memoria de video entregada; vuelve al reparto al soltarla.
pub struct BuferVideo {
    vram: Rc<Vram>,
    inicio: u64,
    largo: u64,
}

impl BuferVideo {
    /// Dónde empieza dentro del BAR 0.
    pub fn desplazamiento(&self) -> u64 {
        self.inicio
    }
}

impl Bufer for BuferVideo {
    fn clase(&self) -> Clase {
        Clase::Video
    }
    fn largo(&self) -> usize {
        self.largo as usize
    }
    fn direccion(&self) -> u64 {
        self.vram.base + self.inicio
    }
    fn direccion_bus(&self) -> Option<u64> {
        None
    }
    fn puntero(&self) -> *mut u8 {
        self.vram.puntero(self.inicio, self.largo)
    }
}

impl Drop for BuferVideo {
    fn drop(&mut self) {
        self.vram.devolver(self.inicio, self.largo);
    }
}

/// Lo que hace falta para la memoria del sistema.
struct Sistema {
    /// La página que recibe lo que falla al traducirse. Se suelta antes que el
    /// dominio, y la gráfica la usa mientras haya GART.
    _descarte: (Fijacion, Memoria),
    dominio: DominioDma,
    gart: Rc<Gart>,
    /// Desplazamiento de la tabla de la GART en la memoria de video.
    tabla: u64,
}

/// Memoria del sistema fijada y puesta en la GART.
pub struct BuferSistema {
    memoria: Memoria,
    _fijacion: Fijacion,
    gart: Rc<Gart>,
    /// El mapeo entero en este proceso y lo que se saltó para alinear.
    mapa: usize,
    mapeado: usize,
    salto: usize,
    largo: usize,
    direccion_gart: u64,
    paginas: usize,
    bus: Option<u64>,
}

impl BuferSistema {
    /// El objeto de memoria y dónde empieza el búfer en él.
    pub fn memoria(&self) -> (&Memoria, u64) {
        (&self.memoria, self.salto as u64)
    }
}

impl Bufer for BuferSistema {
    fn clase(&self) -> Clase {
        Clase::Sistema
    }
    fn largo(&self) -> usize {
        self.largo
    }
    fn direccion(&self) -> u64 {
        self.direccion_gart + self.salto as u64
    }
    fn direccion_bus(&self) -> Option<u64> {
        self.bus.map(|b| b + self.salto as u64)
    }
    fn puntero(&self) -> *mut u8 {
        (self.mapa + self.salto) as *mut u8
    }
}

impl Drop for BuferSistema {
    fn drop(&mut self) {
        // Si la GART no puede quitarlo, esas direcciones no se reparten más y
        // la IOMMU deja de dar acceso al soltar la fijación.
        if let Err(e) = self.gart.desmapear(self.direccion_gart, self.paginas) {
            nv::eprintln!("video: {}", e);
        }
        // SEGURIDAD: el mapeo es de este búfer y sus punteros no lo sobreviven.
        let _ = unsafe { nv::memoria::desmapear(self.mapa, self.mapeado) };
    }
}

/// La memoria de la gráfica para todas las partes.
pub struct Memorias {
    pub vram: Rc<Vram>,
    regs: Rc<Mmio>,
    sistema: RefCell<Option<Sistema>>,
    /// El HDP tiene invalidación por registro (desde la 5.2 solo se vacía).
    invalida: bool,
}

impl Memorias {
    pub fn nueva(vram: Rc<Vram>, regs: Rc<Mmio>) -> Memorias {
        Memorias { vram, regs, sistema: RefCell::new(None), invalida: true }
    }

    /// Para un HDP sin registro de invalidación.
    pub fn sin_invalidar(self) -> Memorias {
        Memorias { invalida: false, ..self }
    }

    /// Enciende la GART con su tabla en memoria de video: desde entonces hay
    /// memoria del sistema. `dominio` es el de DMA del aparato.
    pub fn iniciar_gart(&self, dominio: DominioDma) -> R<Rc<Gart>> {
        self.iniciar_gart_con(dominio, Rc::new(Renoir))
    }

    /// Lo mismo, con los concentradores de otra generación.
    pub fn iniciar_gart_con(&self, dominio: DominioDma, generacion: Rc<dyn Generacion>) -> R<Rc<Gart>> {
        let tabla = self.reservar_video(TABLA_GART, ALINEACION_GART)?;
        let desplazamiento = tabla.desplazamiento();
        let regs: Rc<dyn Registros> = self.regs.clone();
        let memoria = Memoria::crear(PAGINA).con("MemoriaCrear(página de descarte)")?;
        let mut bus = [0u64; 1];
        let fijacion = dominio
            .fijar(&memoria, 0, PAGINA, mapeo::LEER | mapeo::ESCRIBIR, 0, &mut bus)
            .con("DominioFijar(página de descarte)")?;
        let gart = Rc::new(Gart::iniciar_con(regs, Box::new(tabla), bus[0], generacion)?);
        *self.sistema.borrow_mut() = Some(Sistema { _descarte: (fijacion, memoria), dominio, gart: gart.clone(), tabla: desplazamiento });
        Ok(gart)
    }

    /// La GART en marcha.
    pub fn gart(&self) -> Option<Rc<Gart>> {
        self.sistema.borrow().as_ref().map(|s| s.gart.clone())
    }

    /// La tabla de la GART, para guardarla antes de dormir: si al volver se
    /// perdió la memoria de video, sin ella los búferes del sistema ya
    /// repartidos dejarían de verse desde la gráfica.
    pub fn copiar_gart(&self) -> Option<Vec<u8>> {
        let desde = self.sistema.borrow().as_ref()?.tabla;
        let origen = self.vram.puntero(desde, TABLA_GART as u64);
        self.vaciar();
        let mut copia = alloc::vec![0u8; TABLA_GART];
        // SEGURIDAD: el tramo es el de la tabla, entero dentro del mapeo.
        unsafe { core::ptr::copy_nonoverlapping(origen, copia.as_mut_ptr(), TABLA_GART) };
        Some(copia)
    }

    /// Escribe otra vez la tabla guardada y programa la GART.
    pub fn reponer_gart(&self, copia: &[u8]) -> R<()> {
        let (desde, gart) = match self.sistema.borrow().as_ref() {
            Some(s) => (s.tabla, s.gart.clone()),
            None => return Err(Falla::nueva("la GART nunca se encendió")),
        };
        if copia.len() != TABLA_GART {
            return Err(Falla::nueva(format!("la copia de la GART mide {} bytes", copia.len())));
        }
        let destino = self.vram.puntero(desde, TABLA_GART as u64);
        // SEGURIDAD: igual que en `copiar_gart`; la tabla sigue siendo de la GART.
        unsafe { core::ptr::copy_nonoverlapping(copia.as_ptr(), destino, TABLA_GART) };
        self.vaciar();
        gart.reanudar()
    }

    pub fn hay_sistema(&self) -> bool {
        self.sistema.borrow().is_some()
    }

    pub fn reservar_video(&self, largo: usize, alineacion: usize) -> R<BuferVideo> {
        let (largo, alineacion) = medidas(largo, alineacion)?;
        let inicio = self.vram.tomar(largo, alineacion)?;
        let b = BuferVideo { vram: self.vram.clone(), inicio, largo };
        // SEGURIDAD: el tramo es solo de este búfer y está mapeado para escribir.
        unsafe { core::ptr::write_bytes(b.puntero(), 0, largo as usize) };
        sfence();
        Ok(b)
    }

    pub fn reservar_sistema(&self, largo: usize, alineacion: usize) -> R<BuferSistema> {
        let (largo, alineacion) = medidas(largo, alineacion)?;
        let sistema = self.sistema.borrow();
        let s = sistema
            .as_ref()
            .ok_or_else(|| Falla::nueva("memoria del sistema para la gráfica: la GART no está encendida"))?;
        // Las páginas se mapean alineadas a 4 KiB: para más, se pide de sobra
        // y se salta lo que falte.
        let sobra = alineacion - PAGINA;
        let total = largo + sobra;
        let paginas = (total / PAGINA) as usize;
        // Contigua si el núcleo la consigue: así tiene dirección de bus propia.
        let (memoria, contigua) = match Memoria::contigua(&s.dominio, total, 0) {
            Ok(m) => (m, true),
            Err(_) => (Memoria::crear(total).con("MemoriaCrear")?, false),
        };
        let mut bus = alloc::vec![0u64; if contigua { 1 } else { paginas }];
        let opciones = if contigua { FIJAR_CONTIGUO } else { 0 };
        let fijacion = s
            .dominio
            .fijar(&memoria, 0, total, mapeo::LEER | mapeo::ESCRIBIR, opciones, &mut bus)
            .con("DominioFijar")?;
        if contigua {
            let primera = bus[0];
            bus = (0..paginas as u64).map(|i| primera + i * PAGINA).collect();
        }
        let mapa = nv::memoria::mapear(&memoria, 0, total as usize, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear(memoria de la gráfica)")?;
        let direccion_gart = match s.gart.mapear(&bus) {
            Ok(d) => d,
            Err(e) => {
                // SEGURIDAD: el mapeo es nuevo y nadie más lo conoce.
                let _ = unsafe { nv::memoria::desmapear(mapa, total as usize) };
                return Err(e);
            }
        };
        let salto = (direccion_gart.next_multiple_of(alineacion) - direccion_gart) as usize;
        Ok(BuferSistema {
            memoria,
            _fijacion: fijacion,
            gart: s.gart.clone(),
            mapa,
            mapeado: total as usize,
            salto,
            largo: largo as usize,
            direccion_gart,
            paginas,
            bus: contigua.then(|| bus[0]),
        })
    }

    /// Fija para DMA los primeros `largo` bytes (páginas enteras) de una memoria
    /// ajena, sin ponerla en la GART, y da la dirección de bus de cada página.
    pub fn fijar_ajena(&self, ajena: &Memoria, largo: u64, bus: &mut [u64]) -> R<Fijacion> {
        let sistema = self.sistema.borrow();
        let s = sistema.as_ref().ok_or_else(|| Falla::nueva("usar memoria ajena: la GART no está encendida"))?;
        s.dominio.fijar(ajena, 0, largo, mapeo::LEER | mapeo::ESCRIBIR, 0, bus).con("DominioFijar(memoria ajena)")
    }

    /// Pone al alcance de la gráfica memoria que ya existe: la de otra gráfica
    /// o la de un programa. `desde` y `largo` van en páginas enteras.
    pub fn importar(&self, ajena: &Memoria, desde: u64, largo: u64) -> R<BuferSistema> {
        let sistema = self.sistema.borrow();
        let s = sistema.as_ref().ok_or_else(|| Falla::nueva("usar memoria ajena: la GART no está encendida"))?;
        if largo == 0 || desde % PAGINA != 0 || largo % PAGINA != 0 {
            return Err(Falla::nueva(format!("memoria ajena desde {desde:#x} con {largo:#x} bytes: no son páginas enteras")));
        }
        let memoria = ajena.clonar(CLON_REBANADA, desde, largo).con("MemoriaClonar(memoria ajena)")?;
        let paginas = (largo / PAGINA) as usize;
        let mut bus = alloc::vec![0u64; paginas];
        let permisos = mapeo::LEER | mapeo::ESCRIBIR;
        let fijacion = s.dominio.fijar(&memoria, 0, largo, permisos, 0, &mut bus).con("DominioFijar(memoria ajena)")?;
        let mapa = nv::memoria::mapear(&memoria, 0, largo as usize, permisos).con("EspacioMapear(memoria ajena)")?;
        let direccion_gart = match s.gart.mapear(&bus) {
            Ok(d) => d,
            Err(e) => {
                // SEGURIDAD: el mapeo es nuevo y nadie más lo conoce.
                let _ = unsafe { nv::memoria::desmapear(mapa, largo as usize) };
                return Err(e);
            }
        };
        Ok(BuferSistema {
            memoria,
            _fijacion: fijacion,
            gart: s.gart.clone(),
            mapa,
            mapeado: largo as usize,
            salto: 0,
            largo: largo as usize,
            direccion_gart,
            paginas,
            bus: None,
        })
    }

    /// En los dos sentidos: hace llegar a la memoria lo escrito por el BAR 0 y
    /// descarta lo que la gráfica haya leído antes; y deja que el procesador
    /// lea lo que ella escribió.
    fn vaciar(&self) {
        sfence();
        self.regs.escribir(Bloque::Nbif, 2, HDP_VACIAR, 0);
        let _ = self.regs.leer(Bloque::Nbif, 2, HDP_MEMSIZE);
        if self.invalida {
            self.regs.escribir(Bloque::Hdp, 0, HDP_INVALIDAR, 1);
            let _ = self.regs.leer(Bloque::Hdp, 0, HDP_INVALIDAR);
        }
    }
}

/// Largo en páginas enteras y alineación de al menos una página.
fn medidas(largo: usize, alineacion: usize) -> R<(u64, u64)> {
    let alineacion = (alineacion as u64).max(PAGINA);
    if largo == 0 || !alineacion.is_power_of_two() {
        return Err(Falla::nueva(format!("reserva de {} bytes alineada a {:#x}: medidas inválidas", largo, alineacion)));
    }
    let largo = (largo as u64).checked_next_multiple_of(PAGINA).ok_or_else(|| Falla::nueva("reserva demasiado grande"))?;
    Ok((largo, alineacion))
}

impl MemoriaVideo for Memorias {
    fn reservar(&self, clase: Clase, largo: usize, alineacion: usize) -> R<Box<dyn Bufer>> {
        Ok(match clase {
            Clase::Video => Box::new(self.reservar_video(largo, alineacion)?),
            Clase::Sistema => Box::new(self.reservar_sistema(largo, alineacion)?),
        })
    }

    fn vaciar_hdp(&self) {
        self.vaciar();
    }

    fn rango_video(&self) -> (u64, u64) {
        (self.vram.base, self.vram.total)
    }
}
