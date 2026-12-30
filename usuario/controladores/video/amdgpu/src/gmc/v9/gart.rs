//! GART: la tabla de un solo nivel por la que el contexto 0 (el manejador)
//! alcanza la memoria del sistema. La primera dirección de la gráfica es 0; la
//! primera página no se reparte, para que un puntero nulo falle.
//!
//! Las direcciones que entran son de bus: las que da el dominio de DMA del
//! aparato. La gráfica las pide así y la IOMMU las traduce.

use super::concentrador::{Vaciado, Video};
use crate::gpu::generacion::{Generacion, Mapa, Parte, Renoir};
use crate::gpu::registros::{limpiar, poner64, sacar64};
use crate::interfaz::{Bufer, Clase, Falla, R, Registros};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::RefCell;

pub const PAGINA: u64 = 4096;

// Bits de una entrada de página de GFX9.
pub const PTE_VALIDA: u64 = 1;
/// Memoria del sistema: la dirección es de bus, no de la memoria de video.
pub const PTE_SISTEMA: u64 = 1 << 1;
/// Los accesos miran las cachés del procesador.
pub const PTE_ESPIADA: u64 = 1 << 2;
pub const PTE_EJECUTAR: u64 = 1 << 4;
pub const PTE_LEER: u64 = 1 << 5;
pub const PTE_ESCRIBIR: u64 = 1 << 6;
/// En una tabla intermedia: la entrada no lleva a otra tabla, es ya una página.
pub const PTE_HOJA: u64 = 1 << 54;
/// Sin caché en la gráfica (MTYPE 3).
const PTE_SIN_CACHE: u64 = 3 << 57;
pub const PTE_DIRECCION: u64 = 0x0000_ffff_ffff_f000;
/// Cuántas páginas seguidas y alineadas forman un bloque con la misma traducción, en
/// potencias de dos: la TLB lo guarda en una sola entrada.
pub const PTE_BLOQUE: u32 = 7;
pub const PTE_BLOQUE_BITS: u64 = 0x1f << PTE_BLOQUE;

pub const PTE_GART: u64 =
    PTE_VALIDA | PTE_SISTEMA | PTE_ESPIADA | PTE_EJECUTAR | PTE_LEER | PTE_ESCRIBIR | PTE_SIN_CACHE;

pub struct Gart {
    regs: Rc<dyn Registros>,
    generacion: Rc<dyn Generacion>,
    tabla: Box<dyn Bufer>,
    entradas: u64,
    video: Video,
    /// Dirección de bus de la página del sistema que recibe lo que falla.
    descarte: u64,
    /// Tramos libres: primera página y cuántas.
    libres: RefCell<BTreeMap<u64, u64>>,
    /// El concentrador del motor gráfico puede faltar sin que falte la pantalla.
    grafico: RefCell<R<()>>,
}

impl Gart {
    /// Enciende los dos concentradores con `tabla` (memoria de video; 8 bytes
    /// por página más una página final, para lo que cae fuera de las aperturas).
    /// `descarte` es la dirección de bus de una página del sistema que la
    /// gráfica puede escribir mientras viva: ahí va lo que falla al traducirse.
    pub fn iniciar(regs: Rc<dyn Registros>, tabla: Box<dyn Bufer>, descarte: u64) -> R<Gart> {
        Self::iniciar_con(regs, tabla, descarte, Rc::new(Renoir))
    }

    /// Lo mismo, con los concentradores de otra generación.
    pub fn iniciar_con(
        regs: Rc<dyn Registros>,
        tabla: Box<dyn Bufer>,
        descarte: u64,
        generacion: Rc<dyn Generacion>,
    ) -> R<Gart> {
        let largo = tabla.largo() as u64;
        if tabla.clase() != Clase::Video || tabla.direccion() % PAGINA != 0 || largo % PAGINA != 0 || largo < 2 * PAGINA {
            return Err(Falla::nueva(format!(
                "GART: la tabla debe estar en memoria de video, alineada y tener al menos dos páginas ({:?}, {:#x}, {:#x} bytes)",
                tabla.clase(),
                tabla.direccion(),
                largo
            )));
        }
        let video = generacion.video(&*regs)?;
        if !video.contiene(tabla.direccion()) || !video.contiene(tabla.direccion() + largo - 1) {
            return Err(Falla::nueva(format!(
                "GART: la tabla {:#x} (+{largo:#x}) cae fuera de la memoria de video {:#x}-{:#x}",
                tabla.direccion(),
                video.desde,
                video.hasta
            )));
        }
        let entradas = (largo - PAGINA) / 8;
        if entradas * PAGINA > video.desde {
            return Err(Falla::nueva(format!(
                "GART: {entradas} páginas desde 0 llegan a la memoria de video ({:#x})",
                video.desde
            )));
        }
        if descarte == 0 || descarte & !PTE_DIRECCION != 0 {
            return Err(Falla::nueva(format!("GART: {descarte:#x} no sirve como página de bus para los fallos")));
        }
        let gart = Gart {
            regs,
            generacion,
            tabla,
            entradas,
            video,
            descarte,
            libres: RefCell::new(BTreeMap::from([(1, entradas - 1)])),
            grafico: RefCell::new(Ok(())),
        };
        limpiar(&*gart.tabla, 0, largo as usize);
        gart.encender()?;
        Ok(gart)
    }

    /// Vuelve a programar los concentradores tras una suspensión. Las tablas
    /// están en memoria de video, que se conserva.
    pub fn reanudar(&self) -> R<()> {
        self.encender()
    }

    fn encender(&self) -> R<()> {
        let regs = &*self.regs;
        self.generacion.preparar_bus(regs, &self.video);
        self.generacion.programar(regs, Parte::General, &self.mapa())?;
        // Su fallo queda guardado: la pantalla solo necesita el MMHUB.
        let _ = self.encender_grafico();
        Ok(())
    }

    pub fn generacion(&self) -> &Rc<dyn Generacion> {
        &self.generacion
    }

    fn mapa(&self) -> Mapa {
        let tabla = self.video.a_fisica(self.tabla.direccion());
        // Esta página el aparato la toma por su dirección física en la memoria
        // de video; la de los fallos, por la de bus. Con una de video en las
        // dos, la IOMMU rechazaba lo desviado y el motor se colgaba (E-200).
        Mapa {
            video: self.video,
            gart: (tabla, 0, self.entradas * PAGINA - 1),
            fuera: tabla + self.entradas * 8,
            descarte: self.descarte,
        }
    }

    /// Programa (o vuelve a programar, tras un reinicio) el concentrador del
    /// motor gráfico.
    pub fn encender_grafico(&self) -> R<()> {
        let r = self.generacion.programar(&*self.regs, Parte::Grafico, &self.mapa());
        *self.grafico.borrow_mut() = r.clone();
        r
    }

    /// Si el concentrador del motor gráfico quedó en marcha.
    pub fn estado_grafico(&self) -> R<()> {
        self.grafico.borrow().clone()
    }

    pub fn video(&self) -> Video {
        self.video
    }

    /// Mapea páginas seguidas en la gráfica y devuelve su dirección.
    pub fn mapear(&self, paginas_bus: &[u64]) -> R<u64> {
        let n = paginas_bus.len() as u64;
        if let Some(mala) = paginas_bus.iter().find(|&&p| p & !PTE_DIRECCION != 0) {
            return Err(Falla::nueva(format!("GART: {mala:#x} no es una página de bus de 48 bits")));
        }
        let primera = {
            let mut libres = self.libres.borrow_mut();
            let Some((&desde, &largo)) = libres.iter().find(|&(_, &l)| n != 0 && l >= n) else {
                let suma: u64 = libres.values().sum();
                let mayor = libres.values().max().copied().unwrap_or(0);
                return Err(Falla::nueva(format!(
                    "GART: no hay {n} páginas seguidas (libres {suma}, el mayor tramo {mayor}, total {})",
                    self.entradas
                )));
            };
            libres.remove(&desde);
            if largo > n {
                libres.insert(desde + n, largo - n);
            }
            desde
        };
        let permisos = self.generacion.pte_gart();
        for (i, &p) in paginas_bus.iter().enumerate() {
            poner64(&*self.tabla, (primera as usize + i) * 8, p | permisos);
        }
        if let Err(e) = self.vaciar(Vaciado::Ligero) {
            for i in primera..primera + n {
                poner64(&*self.tabla, i as usize * 8, 0);
            }
            self.devolver(primera, n);
            return Err(e);
        }
        Ok(primera * PAGINA)
    }

    /// Quita `paginas` desde `direccion`. Al volver con éxito, la gráfica ya no
    /// alcanza esa memoria; si falla, esas
    /// direcciones no se reparten más.
    pub fn desmapear(&self, direccion: u64, paginas: usize) -> R<()> {
        let (primera, n) = (direccion / PAGINA, paginas as u64);
        let dentro = direccion % PAGINA == 0 && primera != 0 && primera.checked_add(n).is_some_and(|f| f <= self.entradas);
        if n == 0 || !dentro || (primera..primera + n).any(|i| self.entrada(i) & PTE_VALIDA == 0) {
            return Err(Falla::nueva(format!("GART: {direccion:#x} (+{n} páginas) no está mapeado entero")));
        }
        for i in primera..primera + n {
            poner64(&*self.tabla, i as usize * 8, 0);
        }
        self.vaciar(Vaciado::Completo)?;
        self.devolver(primera, n);
        Ok(())
    }

    /// Dirección de bus de la página de sistema mapeada en `direccion`.
    pub fn bus(&self, direccion: u64) -> Option<u64> {
        let i = direccion / PAGINA;
        if i >= self.entradas {
            return None;
        }
        let e = self.entrada(i);
        (e & PTE_VALIDA != 0).then_some(e & PTE_DIRECCION)
    }

    fn entrada(&self, i: u64) -> u64 {
        sacar64(&*self.tabla, i as usize * 8)
    }

    fn devolver(&self, mut desde: u64, mut largo: u64) {
        let mut libres = self.libres.borrow_mut();
        if let Some((&d, &l)) = libres.range(..desde).next_back() {
            if d + l == desde {
                libres.remove(&d);
                desde = d;
                largo += l;
            }
        }
        if let Some(l) = libres.remove(&(desde + largo)) {
            largo += l;
        }
        libres.insert(desde, largo);
    }

    fn vaciar(&self, modo: Vaciado) -> R<()> {
        self.vaciar_vmid(0, modo)
    }

    /// Vacía la TLB de `vmid` en los dos concentradores, después de llevar las
    /// tablas a la memoria.
    pub fn vaciar_vmid(&self, vmid: u32, modo: Vaciado) -> R<()> {
        self.generacion.vaciar_hdp(&*self.regs);
        self.generacion.vaciar(&*self.regs, Parte::General, vmid, modo)?;
        if self.grafico.borrow().is_ok() {
            if let Err(e) = self.generacion.vaciar(&*self.regs, Parte::Grafico, vmid, modo) {
                // Un motor gráfico muerto no puede dejar a la pantalla sin
                // memoria: se aparta hasta que se reinicie.
                *self.grafico.borrow_mut() = Err(e.clone());
                if modo == Vaciado::Completo {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn informe(&self) -> String {
        let libres: u64 = self.libres.borrow().values().sum();
        let grafico = match &*self.grafico.borrow() {
            Ok(()) => self.generacion.informe(&*self.regs, Parte::Grafico),
            Err(e) => format!("GFXHUB sin iniciar: {e}"),
        };
        format!(
            "GART: {} de {} páginas en uso; memoria de video {:#x}-{:#x}, física {:#x}\n{}\n{grafico}",
            self.entradas - 1 - libres,
            self.entradas,
            self.video.desde,
            self.video.hasta,
            self.video.fisica,
            self.generacion.informe(&*self.regs, Parte::General)
        )
    }
}
