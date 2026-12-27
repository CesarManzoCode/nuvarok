//! La memoria de video: qué está libre, y la parte que ve el procesador.
//!
//! El BAR 1 queda en identidad: el byte `x` del BAR es el byte `x` de la
//! memoria de video. Así la imagen que dejó el firmware sigue en su lugar para
//! quien ya la tenía mapeada, y un búfer se entrega como una parte del BAR.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::ptr;

use biblioteca as nv;
use controlador::pci::dma::barrera;
use controlador::{Con, Fallo};
use nv::interfaz::{CLON_REBANADA, Cache, mapeo};
use nv::{Error, Memoria};

use crate::mmu::{Clase, Entradas, Permisos, invalidar};
use crate::rm::Rm;

pub const PAGINA: u64 = 0x1000;
pub const GRANDE: u64 = 0x20_0000;

pub struct Video {
    pub rm: Rc<Rm>,
    pub total: u64,
    pub visible: u64,
    base: usize,
    memoria: Memoria,
    /// Tramos libres (inicio, largo), ordenados y sin tocarse.
    libres: RefCell<Vec<(u64, u64)>>,
    reservas: RefCell<Vec<(u64, u64, String)>>,
    raiz_bar1: Cell<u64>,
    tablas_bar1: u64,
}

impl Video {
    /// Reparte las `regiones` que deja el RM, sin `ocupadas`, y pone el BAR 1.
    pub fn nuevo(rm: Rc<Rm>, regiones: &[(u64, u64)], ocupadas: &[(u64, u64, &str)], raiz_bar1: u64) -> Result<Rc<Video>, Fallo> {
        let total = regiones.iter().map(|r| r.0 + r.1).max().unwrap_or(0);
        let visible = total.min(rm.b.bar1_largo) & !(GRANDE - 1);
        if visible < 64 << 20 {
            return Err(Fallo::protocolo(format!("el BAR 1 solo muestra {:#x} bytes de memoria de video", visible)));
        }
        let memoria = rm.b.video.clonar(CLON_REBANADA, 0, visible).con("MemoriaClonar(BAR 1)")?;
        memoria.cache(Cache::CombinarEscrituras).con("MemoriaCache(BAR 1)")?;
        let base = nv::memoria::mapear(&memoria, 0, visible as usize, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear(BAR 1)")?;
        let mut v = Video {
            rm,
            total,
            visible,
            base,
            memoria,
            libres: RefCell::new(Vec::new()),
            reservas: RefCell::new(Vec::new()),
            raiz_bar1: Cell::new(raiz_bar1),
            tablas_bar1: 0,
        };
        for &(desde, largo) in regiones {
            v.devolver(desde, largo);
        }
        for &(desde, largo, motivo) in ocupadas {
            v.apartar(desde, largo, motivo);
        }
        let paginas = v.paginas_bar1();
        v.tablas_bar1 = v.tomar(paginas * PAGINA, PAGINA, false)?;
        v.poner_bar1(raiz_bar1)?;
        Ok(Rc::new(v))
    }

    /// Una tabla por cada 512 MiB, y las de arriba: una por nivel.
    fn paginas_bar1(&self) -> u64 {
        self.visible.div_ceil(1 << 29) + u64::from(self.niveles_arriba())
    }

    /// Niveles entre la raíz y las tablas de 512 MiB.
    fn niveles_arriba(&self) -> u32 {
        if self.rm.b.chip.con_fsp() { 3 } else { 2 }
    }

    /// Escribe las tablas del BAR 1 por la ventana de los registros, que anda
    /// sin él, y las engancha en la raíz del RM, que puede ser otra cada vez que
    /// el GSP arranca.
    pub fn poner_bar1(&self, raiz: u64) -> Result<(), Fallo> {
        self.raiz_bar1.set(raiz);
        let b = &self.rm.b;
        let e = Entradas::de(&b.chip);
        let p64 = |d: u64, v: u64| {
            b.escribir_video32(d, v as u32);
            b.escribir_video32(d + 4, (v >> 32) as u32);
        };
        let paginas = self.paginas_bar1();
        for d in (0..paginas * PAGINA).step_by(8) {
            p64(self.tablas_bar1 + d, 0);
        }
        let arriba = u64::from(self.niveles_arriba());
        // Los niveles de arriba usan solo su primera entrada (hasta 512 GiB).
        for n in 1..arriba {
            p64(self.tablas_bar1 + (n - 1) * PAGINA, e.tabla(self.tablas_bar1 + n * PAGINA));
        }
        let ultima = self.tablas_bar1 + (arriba - 1) * PAGINA;
        let abajo = self.tablas_bar1 + arriba * PAGINA;
        for n in 0..self.visible.div_ceil(1 << 29) {
            p64(ultima + n * 8, e.tabla(abajo + n * PAGINA));
        }
        for n in 0..self.visible / GRANDE {
            p64(abajo + n * 16, e.pagina(n * GRANDE, Clase::Video, Permisos { escribir: true, privado: false }, 0));
        }
        b.asentar_video();
        p64(raiz, e.tabla(self.tablas_bar1));
        b.asentar_video();
        invalidar(b, raiz, true)?;
        self.comprobar_bar1()
    }

    /// Escribe por el BAR 1 y lee por los registros: tiene que ser lo mismo.
    fn comprobar_bar1(&self) -> Result<(), Fallo> {
        let b = &self.rm.b;
        // La propia tabla, si se ve; si no, basta con lo que haya en el último MiB visible.
        let d = if self.tablas_bar1 < self.visible { self.tablas_bar1 } else { self.visible - PAGINA };
        // SEGURIDAD: `d` está dentro del mapeo y alineado.
        let por_bar = unsafe { ptr::read_volatile((self.base + d as usize) as *const u32) };
        let por_registro = b.leer_video32(d);
        if por_bar != por_registro {
            return Err(Fallo::protocolo(format!(
                "el BAR 1 no muestra la memoria de video: en {:#x} da {:#x} y hay {:#x}",
                d, por_bar, por_registro
            )));
        }
        Ok(())
    }

    /// Saca un tramo de lo libre para siempre.
    pub fn apartar(&self, inicio: u64, largo: u64, motivo: &str) {
        if largo == 0 {
            return;
        }
        self.reservas.borrow_mut().push((inicio, largo, String::from(motivo)));
        let fin = inicio.saturating_add(largo).saturating_add(PAGINA - 1) & !(PAGINA - 1);
        let inicio = inicio & !(PAGINA - 1);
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

    /// Un tramo libre: de abajo hacia arriba si lo tiene que ver el procesador,
    /// y de arriba hacia abajo si no, para dejarle a él lo que ve.
    fn tomar(&self, largo: u64, alineacion: u64, visible: bool) -> Result<u64, Fallo> {
        let mut libres = self.libres.borrow_mut();
        let elegido = if visible {
            libres.iter().enumerate().find_map(|(i, &(a, n))| {
                let d = a.checked_next_multiple_of(alineacion)?;
                let fin = d.checked_add(largo)?;
                (fin <= a + n && fin <= self.visible).then_some((i, d))
            })
        } else {
            libres.iter().enumerate().rev().find_map(|(i, &(a, n))| {
                let d = (a + n).checked_sub(largo)? & !(alineacion - 1);
                (d >= a).then_some((i, d))
            })
        };
        let Some((i, d)) = elegido else {
            let libre: u64 = libres.iter().map(|t| t.1).sum();
            let e = Fallo::sistema("la memoria de video", Error::SinMemoria);
            return Err(Fallo::nuevo(e.causa, format!("{}: se piden {} KiB y quedan {} KiB en {} tramos", e.texto, largo >> 10, libre >> 10, libres.len())));
        };
        let (a, n) = libres.remove(i);
        if d + largo < a + n {
            libres.insert(i, (d + largo, a + n - d - largo));
        }
        if d > a {
            libres.insert(i, (a, d - a));
        }
        Ok(d)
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

    /// Memoria visible y en cero.
    pub fn reservar(self: &Rc<Video>, largo: u64, alineacion: u64) -> Result<BuferVideo, Fallo> {
        let largo = largo.max(1).checked_next_multiple_of(PAGINA).ok_or_else(|| Fallo::protocolo("un búfer demasiado grande"))?;
        let inicio = self.tomar(largo, alineacion.max(PAGINA), true)?;
        let b = BuferVideo { video: self.clone(), inicio, largo };
        b.poner_cero();
        Ok(b)
    }

    /// Memoria que solo usa la gráfica: puede quedar fuera de lo visible, y no
    /// se limpia.
    pub fn reservar_oculta(self: &Rc<Video>, largo: u64, alineacion: u64) -> Result<BuferVideo, Fallo> {
        let largo = largo.max(1).checked_next_multiple_of(PAGINA).ok_or_else(|| Fallo::protocolo("un búfer demasiado grande"))?;
        let inicio = self.tomar(largo, alineacion.max(PAGINA), false)?;
        Ok(BuferVideo { video: self.clone(), inicio, largo })
    }

    pub fn memoria(&self) -> &Memoria {
        &self.memoria
    }

    /// Lo escrito por el BAR llega a la memoria antes que lo que se mande después.
    pub fn asentar(&self) {
        barrera();
        // SEGURIDAD: el principio del mapeo siempre existe; leer no tiene efectos.
        let _ = unsafe { ptr::read_volatile(self.base as *const u32) };
    }

    pub fn describir(&self) -> String {
        let mut s = format!(
            "memoria de video: {} MiB, visibles {} MiB, libres {} MiB",
            self.total >> 20,
            self.visible >> 20,
            self.libre() >> 20
        );
        for (inicio, largo, motivo) in self.reservas.borrow().iter() {
            s.push_str(&format!("\n  apartado {:#x}..{:#x}: {}", inicio, inicio + largo, motivo));
        }
        s
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es propio y los búferes, que lo usan, ya no existen.
        let _ = unsafe { nv::memoria::desmapear(self.base, self.visible as usize) };
    }
}

/// Memoria de video entregada; vuelve al reparto al soltarla.
pub struct BuferVideo {
    video: Rc<Video>,
    inicio: u64,
    largo: u64,
}

impl BuferVideo {
    pub fn inicio(&self) -> u64 {
        self.inicio
    }

    pub fn largo(&self) -> u64 {
        self.largo
    }

    pub fn video(&self) -> &Rc<Video> {
        &self.video
    }

    /// `None` si queda fuera de lo que ve el procesador.
    pub fn puntero(&self) -> Option<*mut u8> {
        (self.inicio + self.largo <= self.video.visible).then_some((self.video.base + self.inicio as usize) as *mut u8)
    }

    /// Una parte del BAR 1: lo que se le entrega a quien pidió el búfer.
    pub fn rebanada(&self) -> Result<Memoria, Fallo> {
        self.video.memoria.clonar(CLON_REBANADA, self.inicio, self.largo).con("MemoriaClonar(búfer de video)")
    }

    #[track_caller]
    fn en(&self, d: usize, ancho: usize) -> *mut u8 {
        let p = self.puntero().filter(|_| d.checked_add(ancho).is_some_and(|f| f as u64 <= self.largo) && d % ancho == 0);
        // Quien escribe con el procesador lo pidió visible y conoce su largo.
        let Some(p) = p else { panic!("acceso de {} bytes en {:#x} de un búfer de {:#x}", ancho, d, self.largo) };
        // SEGURIDAD: `d` está dentro del búfer.
        unsafe { p.add(d) }
    }

    #[track_caller]
    pub fn escribir32(&self, d: usize, v: u32) {
        // SEGURIDAD: `en` comprobó límites y alineación.
        unsafe { ptr::write_volatile(self.en(d, 4).cast(), v) }
    }

    #[track_caller]
    pub fn escribir64(&self, d: usize, v: u64) {
        // SEGURIDAD: igual que arriba.
        unsafe { ptr::write_volatile(self.en(d, 8).cast(), v) }
    }

    #[track_caller]
    pub fn leer32(&self, d: usize) -> u32 {
        // SEGURIDAD: igual que arriba.
        unsafe { ptr::read_volatile(self.en(d, 4).cast_const().cast()) }
    }

    #[track_caller]
    pub fn leer64(&self, d: usize) -> u64 {
        // SEGURIDAD: igual que arriba.
        unsafe { ptr::read_volatile(self.en(d, 8).cast_const().cast()) }
    }

    pub fn copiar_a(&self, d: usize, datos: &[u8]) {
        assert!(d as u64 + datos.len() as u64 <= self.largo, "una copia se sale del búfer");
        if let Some(p) = self.puntero() {
            // SEGURIDAD: el tramo está dentro del búfer y el origen es memoria propia.
            unsafe { ptr::copy_nonoverlapping(datos.as_ptr(), p.add(d), datos.len()) }
        }
    }

    pub fn copiar_de(&self, d: usize, destino: &mut [u8]) {
        assert!(d as u64 + destino.len() as u64 <= self.largo, "una copia se sale del búfer");
        if let Some(p) = self.puntero() {
            // SEGURIDAD: igual que en `copiar_a`.
            unsafe { ptr::copy_nonoverlapping(p.add(d).cast_const(), destino.as_mut_ptr(), destino.len()) }
        }
    }

    pub fn poner_cero(&self) {
        if let Some(p) = self.puntero() {
            // SEGURIDAD: es el búfer entero.
            unsafe { ptr::write_bytes(p, 0, self.largo as usize) }
        }
    }
}

impl Drop for BuferVideo {
    fn drop(&mut self) {
        self.video.devolver(self.inicio, self.largo);
    }
}
