//! La memoria de la gráfica: el controlador de memoria (dónde queda la de
//! video y la tabla que le muestra la del sistema, GART), el reparto de la
//! memoria de video y los búferes.
//!
//! No se cambia dónde dejó el firmware la memoria de video ni lo que la
//! pantalla está leyendo: solo se agrega el GART y sus cachés.

use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::fallo::{Con, Fallo};
use controlador::pci::{Coherente, Dma, Registros, Tramos, dma};
use controlador::{Causa, Firmware};
use nv::interfaz::CLON_REBANADA;
use nv::{Aparato, Error, Memoria};

use crate::chip::{Chip, Familia};
use crate::microcodigo::Microcodigo;
use crate::mmio::Mmio;
use crate::reg;

const SENAL: u32 = 0x5a3c_96e1;
const PAGINA: u64 = 4096;
/// Lo que ocupa la tabla de la memoria del sistema que ve la gráfica.
const GART_BYTES: u64 = 256 << 20;
/// Al final de la memoria de video quedan cosas del firmware.
const RESERVA_ALTA: u64 = 32 << 20;

/// Páginas que abarca el espacio de un programa (1 TiB).
pub const VM_PAGINAS: u64 = 1 << 28;
/// Entradas de una tabla de páginas de un programa (bloques de 2¹³).
pub const VM_POR_TABLA: u64 = 1 << 13;
/// Contextos de traducción, contando el 0, que es el del módulo.
pub const VM_CONTEXTOS: u32 = 16;
/// `VM_CONTEXT1_CNTL`: encendido, dos niveles, bloques de 2¹³ (9 + 4) y todo
/// fallo (rango, página de relleno, directorio, inválida, lectura, escritura)
/// desviado a la página perdida.
const CONTEXTO1: u32 = 1 | 1 << 1 | 1 << 4 | 1 << 7 | 1 << 10 | 1 << 13 | 1 << 16 | 1 << 19 | 4 << 24;
/// Dónde empieza la memoria de video de una gráfica integrada en la del sistema.
const MC_VM_FB_OFFSET: u32 = 0x081a;

/// Banderas de una entrada de página: válida, del sistema, coherente,
/// ejecutable, legible y escribible.
pub const PTE_VALIDA: u64 = 1;
pub const PTE_SISTEMA: u64 = 1 << 1;
pub const PTE_COHERENTE: u64 = 1 << 2;
pub const PTE_EJECUTABLE: u64 = 1 << 4;
pub const PTE_LEER: u64 = 1 << 5;
pub const PTE_ESCRIBIR: u64 = 1 << 6;

/// Tramos libres de un espacio, ordenados.
#[derive(Debug, Default)]
pub struct Libres {
    tramos: Vec<(u64, u64)>,
}

impl Libres {
    pub fn de(desde: u64, largo: u64) -> Libres {
        Libres { tramos: if largo == 0 { Vec::new() } else { alloc::vec![(desde, largo)] } }
    }

    pub fn total(&self) -> u64 {
        self.tramos.iter().map(|t| t.1).sum()
    }

    /// El primer lugar de `largo` bytes alineado a `alineacion` (potencia de 2).
    pub fn tomar(&mut self, largo: u64, alineacion: u64) -> Option<u64> {
        let (n, inicio) = self.tramos.iter().enumerate().find_map(|(n, &(desde, hay))| {
            let inicio = desde.checked_next_multiple_of(alineacion.max(1))?;
            let fin = inicio.checked_add(largo)?;
            (largo > 0 && fin <= desde.saturating_add(hay)).then_some((n, inicio))
        })?;
        self.quitar_de(n, inicio, largo);
        Some(inicio)
    }

    fn quitar_de(&mut self, n: usize, inicio: u64, largo: u64) {
        let (desde, hay) = self.tramos.remove(n);
        let fin = desde.saturating_add(hay);
        let hasta = inicio.saturating_add(largo);
        if hasta < fin {
            self.tramos.insert(n, (hasta, fin - hasta));
        }
        if desde < inicio {
            self.tramos.insert(n, (desde, inicio - desde));
        }
    }

    /// Aparta un rango, esté como esté.
    pub fn apartar(&mut self, inicio: u64, largo: u64) {
        let fin = inicio.saturating_add(largo);
        let mut nuevos = Vec::new();
        for &(desde, hay) in &self.tramos {
            let hasta = desde.saturating_add(hay);
            if fin <= desde || inicio >= hasta {
                nuevos.push((desde, hay));
                continue;
            }
            if desde < inicio {
                nuevos.push((desde, inicio - desde));
            }
            if fin < hasta {
                nuevos.push((fin, hasta - fin));
            }
        }
        self.tramos = nuevos;
    }

    pub fn devolver(&mut self, inicio: u64, largo: u64) {
        let n = self.tramos.partition_point(|t| t.0 < inicio);
        self.tramos.insert(n, (inicio, largo));
        // Une los vecinos.
        let mut m = n.saturating_sub(1);
        while m + 1 < self.tramos.len() && m <= n {
            let (a, la) = self.tramos[m];
            let (b, lb) = self.tramos[m + 1];
            if a.saturating_add(la) >= b {
                self.tramos[m] = (a, b.saturating_add(lb).saturating_sub(a).max(la));
                self.tramos.remove(m + 1);
            } else {
                m += 1;
            }
        }
    }
}

/// Dónde está un búfer.
pub enum Almacen {
    Video { desde: u64 },
    Sistema { tramos: Tramos, pagina: u64 },
}

/// Un pedazo de memoria de la gráfica. Se devuelve con `Gmc::soltar`.
pub struct Bloque {
    pub almacen: Almacen,
    /// En el espacio de la gráfica.
    pub direccion: u64,
    pub largo: u64,
}

impl Bloque {
    /// El acceso del procesador a un bloque de memoria del sistema.
    pub fn tramos(&self) -> Option<&Tramos> {
        match &self.almacen {
            Almacen::Sistema { tramos, .. } => Some(tramos),
            Almacen::Video { .. } => None,
        }
    }
}

struct Gart {
    /// Dónde está la tabla, dentro de la memoria de video.
    tabla: u64,
    /// Primera dirección que traduce.
    inicio: u64,
    paginas: Libres,
}

pub struct Gmc {
    pub mmio: Rc<Mmio>,
    /// Dirección de la memoria de video en el espacio de la gráfica.
    pub base_video: u64,
    pub video: u64,
    /// Lo que se alcanza por el BAR 0.
    pub visible: u64,
    bar0: Memoria,
    mapa: Registros,
    libres: Libres,
    gart: Gart,
    /// Página a la que van los accesos fuera de lugar (memoria del sistema).
    perdida: Coherente,
    /// La de video para lo que cae en la apertura del sistema sin dueño.
    rasguno: u64,
    pub dma: Dma,
    pub sistema_tomado: u64,
}

impl Gmc {
    /// Lee cómo dejó el firmware la memoria y prepara el reparto. No toca nada.
    /// `ocupado` son los rangos (dirección en el espacio de la gráfica y largo)
    /// que ya muestra una pantalla: nada se reserva encima de ellos.
    pub fn abrir(aparato: &Aparato, mmio: Rc<Mmio>, ocupado: &[(u64, u64)]) -> Result<Gmc, Fallo> {
        let base_video = u64::from(mmio.leer(reg::MC_VM_FB_LOCATION) & 0xffff) << 24;
        let megas = mmio.leer(reg::CONFIG_MEMSIZE);
        if megas == 0 || megas == u32::MAX {
            return Err(Fallo::protocolo(format!("CONFIG_MEMSIZE = {megas:#010x}: no se sabe cuánta memoria de video hay")));
        }
        let video = u64::from(megas) << 20;
        let (bar0, tamano) = aparato.bar(0).con("AparatoBar(0)")?;
        let bar0 = bar0.ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, "el BAR 0 es de puertos de E/S"))?;
        let visible = tamano.min(video);
        let largo = usize::try_from(visible).map_err(|_| Fallo::protocolo("el BAR 0 no cabe en el espacio"))?;
        if visible < 16 << 20 {
            return Err(Fallo::protocolo(format!("el BAR 0 deja ver {visible} bytes de la memoria de video")));
        }
        let ventana = bar0.clonar(CLON_REBANADA, 0, visible).con("MemoriaClonar(BAR 0)")?;
        let mapa = Registros::de(ventana, largo)?;
        let mut libres = Libres::de(0, visible);
        if visible == video {
            libres.apartar(visible.saturating_sub(RESERVA_ALTA.min(visible / 4)), RESERVA_ALTA);
        }
        // El modo VGA de la placa usa el principio de la memoria.
        libres.apartar(0, 256 << 10);
        for &(direccion, largo) in ocupado {
            if let Some(desde) = direccion.checked_sub(base_video) {
                libres.apartar(desde & !(PAGINA - 1), largo.saturating_add(2 * PAGINA - 1) & !(PAGINA - 1));
            }
        }
        let dma = Dma::nuevo(aparato, 40)?;
        aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        let perdida = dma.coherente(PAGINA as usize)?;
        // El GART va detrás de la memoria de video, o al principio si no cabe
        // en los 40 bits del controlador de memoria.
        let detras = base_video.saturating_add(video).next_multiple_of(1 << 32);
        let inicio = if detras.saturating_add(GART_BYTES) <= 1 << 40 { detras } else { 0 };
        if inicio == 0 && base_video < GART_BYTES {
            return Err(Fallo::protocolo(format!("no queda dónde poner el GART: la memoria de video empieza en {base_video:#x}")));
        }
        let paginas = GART_BYTES / PAGINA;
        let tabla = libres.tomar(paginas * 8, PAGINA).ok_or_else(|| sin_memoria("la tabla del GART", paginas * 8))?;
        let rasguno = libres.tomar(PAGINA, PAGINA).ok_or_else(|| sin_memoria("la página de rasguño", PAGINA))?;
        Ok(Gmc {
            mmio,
            base_video,
            video,
            visible,
            bar0,
            mapa,
            libres,
            gart: Gart { tabla, inicio, paginas: Libres::de(0, paginas) },
            perdida,
            rasguno,
            dma,
            sistema_tomado: 0,
        })
    }

    /// Carga el microcódigo del controlador de memoria si el firmware no lo
    /// hizo. En Polaris lo pone siempre el BIOS de video.
    pub fn cargar_microcodigo(&self, firmware: &Firmware, chip: Chip) -> Result<(), Fallo> {
        let de_placa = matches!(chip, Chip::Bonaire | Chip::Hawaii | Chip::Tonga) || chip.familia() == Familia::Si;
        if !de_placa || self.mmio.leer(reg::MC_SEQ_SUP_CNTL) & 1 != 0 {
            return Ok(());
        }
        // Algunas memorias de Southern Islands piden su propio microcódigo.
        const MC_SEQ_MISC0: u32 = 0x0a80;
        let m = if chip.familia() == Familia::Si && self.mmio.leer(MC_SEQ_MISC0) >> 24 == 0x58 {
            Microcodigo::leer_archivo(firmware, "amdgpu/si58_mc.bin")?
        } else {
            Microcodigo::leer(firmware, chip, "mc")?
        };
        let (largo, en) = (m.u32_en(32)? as usize, m.u32_en(36)? as usize);
        let mmio = &self.mmio;
        mmio.escribir(reg::MC_SEQ_SUP_CNTL, 0x08);
        mmio.escribir(reg::MC_SEQ_SUP_CNTL, 0x10);
        let mut pares = m.tramo(en, largo);
        while let (Some(indice), Some(dato)) = (pares.next(), pares.next()) {
            mmio.escribir(reg::MC_SEQ_IO_DEBUG_INDEX, indice);
            mmio.escribir(reg::MC_SEQ_IO_DEBUG_DATA, dato);
        }
        for palabra in m.palabras() {
            mmio.escribir(reg::MC_SEQ_SUP_PGM, palabra);
        }
        mmio.escribir(reg::MC_SEQ_SUP_CNTL, 0x08);
        mmio.escribir(reg::MC_SEQ_SUP_CNTL, 0x04);
        mmio.escribir(reg::MC_SEQ_SUP_CNTL, 0x01);
        for bit in [reg::TRAIN_DONE_D0, reg::TRAIN_DONE_D1] {
            mmio.esperar("el entrenamiento de la memoria", reg::MC_SEQ_TRAIN_WAKEUP_CNTL, bit, bit, 100_000)?;
        }
        Ok(())
    }

    /// Enciende la traducción: cachés, aperturas y el GART (contexto 0). La
    /// tabla se pone entera a cero la primera vez y después se conserva.
    pub fn encender(&mut self, vaciar: bool) -> Result<(), Fallo> {
        if vaciar {
            let entradas = GART_BYTES / PAGINA;
            for n in 0..entradas {
                self.poner64(self.gart.tabla + 8 * n, 0);
            }
        }
        let m = &self.mmio;
        let paginas = |d: u64| (d >> 12) as u32;
        m.escribir(reg::BIF_FB_EN, 3);
        m.escribir(reg::MC_VM_SYSTEM_APERTURE_LOW_ADDR, paginas(self.base_video));
        m.escribir(reg::MC_VM_SYSTEM_APERTURE_HIGH_ADDR, paginas(self.base_video + self.video - 1));
        m.escribir(reg::MC_VM_SYSTEM_APERTURE_DEFAULT_ADDR, paginas(self.base_video + self.rasguno));
        // TLB de primer nivel: encendido, fragmentos, lo de fuera de la apertura
        // por las tablas, y modo de controlador avanzado.
        m.cambiar(reg::MC_VM_MX_L1_TLB_CNTL, 1 << 5, 1 | 1 << 1 | 3 << 3 | 1 << 6);
        // Caché de segundo nivel.
        m.cambiar(reg::VM_L2_CNTL, 7 << 15 | 3 << 19, 1 | 1 << 1 | 1 << 9 | 1 << 10 | 7 << 15 | 1 << 19);
        m.cambiar(reg::VM_L2_CNTL2, 0, 1 | 1 << 1);
        m.cambiar(reg::VM_L2_CNTL3, 0x3f | 0x1f << 15, 4 | 1 << 20 | 4 << 15);
        m.escribir(reg::VM_CONTEXT0_PAGE_TABLE_START_ADDR, paginas(self.gart.inicio));
        m.escribir(reg::VM_CONTEXT0_PAGE_TABLE_END_ADDR, paginas(self.gart.inicio + GART_BYTES - 1));
        m.escribir(reg::VM_CONTEXT0_PAGE_TABLE_BASE_ADDR, paginas(self.base_video + self.gart.tabla));
        m.escribir(reg::VM_CONTEXT0_PROTECTION_FAULT_DEFAULT_ADDR, paginas(self.perdida.bus()));
        m.escribir(reg::VM_CONTEXT0_CNTL2, 0);
        // Contexto 0 con tabla de un nivel; un fallo va a la página perdida.
        m.escribir(reg::VM_CONTEXT0_CNTL, 1 | 1 << 4);
        // Los contextos 1 a 15 son de los programas. Hasta que uno tenga dueño
        // su directorio es la tabla del GART.
        m.escribir(reg::VM_CONTEXT1_PAGE_TABLE_START_ADDR, 0);
        m.escribir(reg::VM_CONTEXT1_PAGE_TABLE_END_ADDR, (VM_PAGINAS - 1) as u32);
        for vmid in 1..VM_CONTEXTOS {
            self.directorio_de(vmid, self.sin_directorio());
        }
        m.escribir(reg::VM_CONTEXT1_PROTECTION_FAULT_DEFAULT_ADDR, paginas(self.perdida.bus()));
        m.escribir(reg::VM_CONTEXT1_CNTL2, 4);
        m.escribir(reg::VM_CONTEXT1_CNTL, CONTEXTO1);
        self.actualizar_tablas()
    }

    /// Pone el directorio de páginas de un contexto de programa.
    pub fn directorio_de(&self, vmid: u32, direccion: u64) {
        if !(1..VM_CONTEXTOS).contains(&vmid) {
            return;
        }
        let registro = if vmid < 8 {
            reg::VM_CONTEXT0_PAGE_TABLE_BASE_ADDR + vmid
        } else {
            reg::VM_CONTEXT8_PAGE_TABLE_BASE_ADDR + vmid - 8
        };
        self.mmio.escribir(registro, (direccion >> 12) as u32);
    }

    /// Lo que tiene de directorio un contexto sin dueño.
    pub fn sin_directorio(&self) -> u64 {
        self.base_video + self.gart.tabla
    }

    /// La dirección que va en una entrada de página para el principio de la
    /// memoria de video.
    pub fn fisica_video(&self, integrada: bool) -> u64 {
        if integrada { u64::from(self.mmio.leer(MC_VM_FB_OFFSET)) << 22 } else { 0 }
    }

    /// El último fallo de traducción de un programa (contexto, dirección y
    /// estado), que queda borrado.
    pub fn fallo_de_programa(&self) -> Option<(u32, u64, u32)> {
        let estado = self.mmio.leer(reg::VM_CONTEXT1_PROTECTION_FAULT_STATUS);
        if estado == 0 || estado == u32::MAX {
            return None;
        }
        let direccion = u64::from(self.mmio.leer(reg::VM_CONTEXT1_PROTECTION_FAULT_ADDR)) << 12;
        self.mmio.cambiar(reg::VM_CONTEXT1_CNTL2, 0, 1);
        Some((estado >> 25 & 0xf, direccion, estado))
    }

    /// Hace que la gráfica vea lo último escrito en las tablas.
    pub fn actualizar_tablas(&self) -> Result<(), Fallo> {
        dma::publicar();
        self.vaciar_hdp();
        self.mmio.escribir(reg::VM_INVALIDATE_REQUEST, 0xffff);
        let _ = self.mmio.leer(reg::VM_INVALIDATE_RESPONSE);
        Ok(())
    }

    /// Lo que escribió el procesador en la memoria de video, a la vista.
    pub fn vaciar_hdp(&self) {
        self.mmio.escribir(reg::HDP_MEM_COHERENCY_FLUSH_CNTL, 1);
        let _ = self.mmio.leer(reg::HDP_MEM_COHERENCY_FLUSH_CNTL);
    }

    /// Lo que escribió la gráfica en la memoria de video, visible al leer.
    pub fn invalidar_hdp(&self) {
        self.mmio.escribir(reg::HDP_DEBUG0, 1);
        let _ = self.mmio.leer(reg::HDP_DEBUG0);
    }

    pub fn escribir32(&self, desde: u64, valor: u32) {
        if desde.saturating_add(4) <= self.visible {
            self.mapa.escribir32(desde as usize, valor);
        }
    }

    pub fn leer32(&self, desde: u64) -> u32 {
        if desde.saturating_add(4) <= self.visible { self.mapa.leer32(desde as usize) } else { 0 }
    }

    pub fn poner64(&self, desde: u64, valor: u64) {
        self.escribir32(desde, valor as u32);
        self.escribir32(desde.wrapping_add(4), (valor >> 32) as u32);
    }

    /// Aparta memoria de video que ya usa otro (la imagen del firmware).
    pub fn apartar(&mut self, direccion: u64, largo: u64) {
        if let Some(desde) = direccion.checked_sub(self.base_video) {
            self.libres.apartar(desde & !(PAGINA - 1), largo.saturating_add(PAGINA - 1) & !(PAGINA - 1));
        }
    }

    pub fn video_libre(&self) -> u64 {
        self.libres.total()
    }

    /// Memoria de video en cero.
    pub fn reservar_video(&mut self, bytes: u64, alineacion: u64) -> Result<Bloque, Fallo> {
        let largo = paginado(bytes)?;
        let desde = self.libres.tomar(largo, alineacion.max(PAGINA)).ok_or_else(|| sin_memoria("memoria de video", largo))?;
        self.poner_cero(desde, largo);
        Ok(Bloque { almacen: Almacen::Video { desde }, direccion: self.base_video + desde, largo })
    }

    pub fn poner_cero(&self, desde: u64, largo: u64) {
        if desde.saturating_add(largo) <= self.visible {
            const CEROS: [u8; 4096] = [0; 4096];
            let mut hecho = 0;
            while hecho < largo {
                let ahora = (largo - hecho).min(4096);
                self.mapa.copiar_a((desde + hecho) as usize, &CEROS[..ahora as usize]);
                hecho += ahora;
            }
        }
    }

    /// Escribe bytes en la memoria de video (de a 4, desde una dirección
    /// múltiplo de 4).
    pub fn escribir_video(&self, desde: u64, datos: &[u8]) {
        if desde % 4 == 0 && desde.saturating_add(datos.len().next_multiple_of(4) as u64) <= self.visible {
            self.mapa.copiar_a(desde as usize, datos);
        }
    }

    /// La dirección de bus de la página a la que van los accesos perdidos.
    pub fn perdida_bus(&self) -> u64 {
        self.perdida.bus()
    }

    /// Copia la tabla del GART a la memoria del procesador, antes de dormir.
    pub fn guardar_tabla(&self) -> Vec<u8> {
        let mut copia = alloc::vec![0u8; (GART_BYTES / PAGINA * 8) as usize];
        self.invalidar_hdp();
        self.mapa.copiar_de(self.gart.tabla as usize, &mut copia);
        copia
    }

    pub fn reponer_tabla(&self, copia: &[u8]) {
        let largo = copia.len().min((GART_BYTES / PAGINA * 8) as usize);
        self.mapa.copiar_a(self.gart.tabla as usize, &copia[..largo]);
    }

    /// Deja una señal en la memoria de video; si al volver sigue ahí, no se
    /// perdió nada.
    pub fn marcar(&self) {
        self.escribir32(self.rasguno, SENAL);
        self.vaciar_hdp();
    }

    pub fn conserva(&self) -> bool {
        self.invalidar_hdp();
        self.leer32(self.rasguno) == SENAL
    }

    /// Memoria del sistema en cero, puesta en el GART.
    pub fn reservar_sistema(&mut self, bytes: u64) -> Result<Bloque, Fallo> {
        let largo = paginado(bytes)?;
        let cuantas = usize::try_from(largo).map_err(|_| sin_memoria("memoria del sistema", largo))?;
        let tramos = self.dma.tramos(cuantas)?;
        let pagina = self.gart.paginas.tomar(largo / PAGINA, 1).ok_or_else(|| sin_memoria("el GART", largo))?;
        for n in 0..largo / PAGINA {
            let Some(bus) = tramos.bus_en((n * PAGINA) as usize) else {
                self.gart.paginas.devolver(pagina, largo / PAGINA);
                return Err(Fallo::protocolo(format!("la memoria DMA no tiene la página {n}")));
            };
            let entrada = bus & !(PAGINA - 1)
                | PTE_VALIDA
                | PTE_SISTEMA
                | PTE_COHERENTE
                | PTE_EJECUTABLE
                | PTE_LEER
                | PTE_ESCRIBIR;
            self.poner64(self.gart.tabla + 8 * (pagina + n), entrada);
        }
        self.sistema_tomado = self.sistema_tomado.saturating_add(largo);
        self.actualizar_tablas()?;
        Ok(Bloque { almacen: Almacen::Sistema { tramos, pagina }, direccion: self.gart.inicio + pagina * PAGINA, largo })
    }

    /// Lleva el GART al principio del espacio, para que sus direcciones quepan
    /// en 32 bits (lo pide el codificador de Southern Islands). Solo si la
    /// memoria de video no empieza ahí, y antes de la primera reserva.
    pub fn gart_al_principio(&mut self) {
        if self.base_video >= GART_BYTES && self.sistema_tomado == 0 {
            self.gart.inicio = 0;
        }
    }

    /// Muestra además por el GART un trozo de memoria de video de una gráfica
    /// dedicada. Devuelve la primera página tomada y la dirección nueva.
    pub fn reflejar(&mut self, bloque: &Bloque) -> Result<(u64, u64), Fallo> {
        let Almacen::Video { desde } = bloque.almacen else {
            return Err(Fallo::protocolo("solo se refleja memoria de video"));
        };
        let cuantas = bloque.largo / PAGINA;
        let pagina = self.gart.paginas.tomar(cuantas, 1).ok_or_else(|| sin_memoria("el GART", bloque.largo))?;
        for n in 0..cuantas {
            let entrada = desde + n * PAGINA | PTE_VALIDA | PTE_LEER | PTE_ESCRIBIR;
            self.poner64(self.gart.tabla + 8 * (pagina + n), entrada);
        }
        self.actualizar_tablas()?;
        Ok((pagina, self.gart.inicio + pagina * PAGINA))
    }

    /// Quita un reflejo de `largo` bytes.
    pub fn soltar_reflejo(&mut self, pagina: u64, largo: u64) -> Result<(), Fallo> {
        for n in 0..largo / PAGINA {
            self.poner64(self.gart.tabla + 8 * (pagina + n), 0);
        }
        self.actualizar_tablas()?;
        self.gart.paginas.devolver(pagina, largo / PAGINA);
        Ok(())
    }

    pub fn soltar(&mut self, bloque: Bloque) -> Result<(), Fallo> {
        match bloque.almacen {
            Almacen::Video { desde } => self.libres.devolver(desde, bloque.largo),
            Almacen::Sistema { tramos, pagina } => {
                for n in 0..bloque.largo / PAGINA {
                    self.poner64(self.gart.tabla + 8 * (pagina + n), 0);
                }
                self.actualizar_tablas()?;
                drop(tramos);
                self.gart.paginas.devolver(pagina, bloque.largo / PAGINA);
                self.sistema_tomado = self.sistema_tomado.saturating_sub(bloque.largo);
            }
        }
        Ok(())
    }

    /// Solo la parte del búfer, para entregársela a quien lo pidió.
    pub fn rebanada(&self, b: &Bloque) -> Result<Memoria, Fallo> {
        match &b.almacen {
            Almacen::Video { desde } => self.bar0.clonar(CLON_REBANADA, *desde, b.largo),
            Almacen::Sistema { tramos, .. } => tramos.memoria().clonar(CLON_REBANADA, 0, b.largo),
        }
        .con("MemoriaClonar del búfer")
    }

    /// La memoria de video entera que ve el procesador.
    pub fn bar0(&self) -> &Memoria {
        &self.bar0
    }

    /// Lee bytes de la memoria de video.
    pub fn leer_video(&self, desde: u64, destino: &mut [u8]) -> Result<(), Fallo> {
        if desde.saturating_add(destino.len() as u64) > self.visible {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{desde:#x} no está a la vista")));
        }
        self.invalidar_hdp();
        self.mapa.copiar_de(desde as usize, destino);
        Ok(())
    }

}

fn paginado(bytes: u64) -> Result<u64, Fallo> {
    match bytes.max(1).checked_next_multiple_of(PAGINA) {
        Some(largo) if largo <= 1 << 30 => Ok(largo),
        _ => Err(Fallo::nuevo(Causa::Argumento, format!("un búfer de {bytes} bytes: van de 1 byte a 1 GiB"))),
    }
}

fn sin_memoria(que: &str, bytes: u64) -> Fallo {
    Fallo::sistema(&format!("{que}: no hay {bytes} bytes libres"), Error::SinMemoria)
}
