//! La tabla global de páginas de la gráfica (GGTT) y los búferes.
//!
//! Los búferes van en memoria del sistema, mapeada en la parte alta de la GGTT
//! sin caché para la gráfica y con combinación de escrituras para el
//! procesador: así nunca hay líneas que vaciar. Lo que el firmware dejó
//! mapeado abajo no se toca.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::Memoria;
use controlador::familias::video::tipos::{BuferCreado, Donde, Forma, Formato, PedidoBufer, PedidoImportar};
use controlador::pci::dma::{self, Fijada};
use controlador::pci::Dma;
use controlador::{Causa, Fallo};
use nv::interfaz::{CLON_REBANADA, Cache, mapeo};

use crate::chip::{Chip, Plataforma};
use crate::mmio::Mmio;

pub const PAGINA: u64 = 4096;
/// Alineación de todo búfer: lo que exige una superficie con mosaico en
/// cualquiera de estas generaciones y el puntero.
const ALINEACION: u64 = 256 * 1024;
/// El paso de una imagen va de 64 en 64 para la pantalla y de 256 para la familia.
const PASO: u32 = 256;
pub const LADO_MAXIMO: u32 = 8192;

const PGTBL_CTL: usize = 0x2020;
const GFX_FLSH_CNTL: usize = 0x10_1008;
const PAT_BAJO: usize = 0x40e0;
const PAT_ALTO: usize = 0x40e4;
/// Registro de control de la GMCH en la configuración PCI (gen 6 en adelante).
const GMCH_CTRL: u32 = 0x50;

/// Cómo se escribe una entrada de la GGTT.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Entrada {
    /// Gen 4 y 5: 32 bits con los bits 35:32 en 7:4.
    Cuatro,
    /// Sandy e Ivy Bridge: bits 39:32 en 11:4.
    Seis,
    /// Valleyview: como gen 6, con bit de escritura.
    Atom7,
    /// Haswell: bits 38:32 en 10:4.
    Haswell,
    /// Gen 8: 64 bits.
    Ocho,
}

pub struct Ggtt {
    entrada: Entrada,
    /// Dónde está la tabla dentro del BAR 0.
    tabla: usize,
    /// Entradas que tiene.
    entradas: u64,
    /// Lo ocupado: comienzo → largo, en bytes.
    ocupado: BTreeMap<u64, u64>,
    /// Lo que había en una entrada sin usar, para dejarlo al soltar.
    relleno: u64,
    pgtbl: u32,
}

impl Ggtt {
    /// `bar`: cuánto mide el BAR 0. `gmch`: el registro GMCH_CTRL.
    pub fn abrir(chip: &Chip, regs: &Mmio, bar: usize, gmch: u16) -> Result<Ggtt, Fallo> {
        let entrada = match chip.plataforma {
            Plataforma::I965 | Plataforma::G4x | Plataforma::Ironlake => Entrada::Cuatro,
            Plataforma::SandyBridge | Plataforma::IvyBridge => Entrada::Seis,
            Plataforma::Valleyview => Entrada::Atom7,
            Plataforma::Haswell => Entrada::Haswell,
            Plataforma::Broadwell | Plataforma::Cherryview => Entrada::Ocho,
        };
        let ancho = if entrada == Entrada::Ocho { 8u64 } else { 4 };
        let pgtbl = if chip.generacion() < 6 { regs.gt_leer(PGTBL_CTL) } else { 0 };
        let (tabla, bytes) = match chip.generacion() {
            4 | 5 => {
                let kib: u64 = match (pgtbl >> 1) & 7 {
                    1 => 256,
                    2 => 128,
                    3 => 1024,
                    4 => 2048,
                    5 => 1536,
                    _ => 512,
                };
                let tabla = if chip.plataforma == Plataforma::I965 { 512 * 1024 } else { 2 * 1024 * 1024 };
                (tabla, kib * 1024)
            }
            6 | 7 => (bar / 2, u64::from(gmch >> 8 & 3) << 20),
            _ => {
                let bytes = if chip.plataforma == Plataforma::Cherryview {
                    let n = gmch >> 8 & 3;
                    if n == 0 { 0 } else { 1u64 << (20 + n) }
                } else {
                    let n = gmch >> 6 & 3;
                    if n == 0 { 0 } else { (1u64 << n) << 20 }
                };
                (bar / 2, bytes)
            }
        };
        // Las superficies se nombran con 32 bits.
        let entradas = (bytes / ancho).min((1u64 << 32) / PAGINA);
        if entradas < 16 * 1024 || tabla as u64 + entradas * ancho > bar as u64 {
            return Err(Fallo::protocolo(format!(
                "GGTT imposible: {} entradas de {} bytes en {:#x} de un BAR de {:#x} (GMCH_CTRL {:#06x}, PGTBL_CTL {:#010x})",
                entradas, ancho, tabla, bar, gmch, pgtbl
            )));
        }
        let mut ggtt = Ggtt { entrada, tabla, entradas, ocupado: BTreeMap::new(), relleno: 0, pgtbl };
        ggtt.relleno = ggtt.leer_entrada(regs, entradas - 1);
        ggtt.poner_pat(chip, regs);
        Ok(ggtt)
    }

    /// Gen 8 elige la caché de cada página con una tabla de 8 modos: la 3 queda
    /// sin caché, que es la que usan los búferes.
    fn poner_pat(&self, chip: &Chip, regs: &Mmio) {
        let pat: [u8; 8] = match chip.plataforma {
            Plataforma::Broadwell => [0x07, 0x09, 0x0a, 0x00, 0x0b, 0x1b, 0x2b, 0x3b],
            // Cherryview solo mira el bit de espionaje (6).
            Plataforma::Cherryview => [0x40, 0, 0, 0, 0x40, 0x40, 0x40, 0x40],
            _ => return,
        };
        regs.gt_escribir(PAT_BAJO, u32::from_le_bytes([pat[0], pat[1], pat[2], pat[3]]));
        regs.gt_escribir(PAT_ALTO, u32::from_le_bytes([pat[4], pat[5], pat[6], pat[7]]));
    }

    pub fn bytes(&self) -> u64 {
        self.entradas * PAGINA
    }

    pub fn libre(&self) -> u64 {
        self.bytes().saturating_sub(self.ocupado.values().sum())
    }

    /// La entrada de la página `bus`, sin caché.
    fn codificar(&self, bus: u64) -> u64 {
        match self.entrada {
            Entrada::Cuatro => (bus & 0xffff_f000) | (bus >> 28 & 0xf0) | 1,
            Entrada::Seis => (bus & 0xffff_f000) | (bus >> 28 & 0xff0) | 1 | 1 << 1,
            Entrada::Atom7 => (bus & 0xffff_f000) | (bus >> 28 & 0xff0) | 1 | 1 << 1,
            Entrada::Haswell => (bus & 0xffff_f000) | (bus >> 28 & 0x7f0) | 1,
            // Presente, escritura y PPAT 3 (PWT y PCD).
            Entrada::Ocho => (bus & !0xfff) | 1 | 1 << 1 | 1 << 3 | 1 << 4,
        }
    }

    /// La dirección de una página tal como va en una entrada, sin banderas
    /// (para las tablas de páginas de los espacios de gen 6 y 7).
    pub fn direccion_codificada(&self, bus: u64) -> u64 {
        match self.entrada {
            Entrada::Cuatro => (bus & 0xffff_f000) | (bus >> 28 & 0xf0),
            Entrada::Seis | Entrada::Atom7 => (bus & 0xffff_f000) | (bus >> 28 & 0xff0),
            Entrada::Haswell => (bus & 0xffff_f000) | (bus >> 28 & 0x7f0),
            Entrada::Ocho => bus & !0xfff,
        }
    }

    /// Una entrada de página de un espacio de gen 6 y 7, sin caché. Solo
    /// Valleyview distingue la lectura sola.
    pub fn pte_de_espacio(&self, bus: u64, escribir: bool) -> u64 {
        let v = self.codificar(bus);
        if self.entrada == Entrada::Atom7 && !escribir { v & !(1 << 1) } else { v }
    }

    /// Aparta `largo` bytes de la GGTT sin mapear nada: sus entradas las
    /// escribe quien los pidió.
    pub fn reservar(&mut self, largo: u64) -> Result<u64, Fallo> {
        let largo = largo.next_multiple_of(PAGINA);
        let base = self
            .buscar(largo, u64::MAX)
            .ok_or_else(|| Fallo::sistema("no queda lugar en la GGTT", nv::Error::SinMemoria))?;
        self.ocupado.insert(base, largo);
        Ok(base)
    }

    /// Escribe entradas tal cual en un rango apartado, desde la número `desde`.
    pub fn escribir_crudas(&self, regs: &Mmio, base: u64, desde: u64, valores: &[u64]) {
        let primera = base / PAGINA + desde;
        for (i, &v) in valores.iter().enumerate() {
            self.escribir_entrada(regs, primera + i as u64, v);
        }
        if !valores.is_empty() {
            self.asentar(regs, primera + valores.len() as u64 - 1);
        }
    }

    fn leer_entrada(&self, regs: &Mmio, n: u64) -> u64 {
        let r = regs.crudos();
        if self.entrada == Entrada::Ocho {
            r.leer64_partido(self.tabla + n as usize * 8)
        } else {
            u64::from(r.leer32(self.tabla + n as usize * 4))
        }
    }

    fn escribir_entrada(&self, regs: &Mmio, n: u64, valor: u64) {
        let r = regs.crudos();
        if self.entrada == Entrada::Ocho {
            r.escribir64(self.tabla + n as usize * 8, valor);
        } else {
            r.escribir32(self.tabla + n as usize * 4, valor as u32);
        }
    }

    /// Hace que la gráfica vea las entradas nuevas.
    fn asentar(&self, regs: &Mmio, ultima: u64) {
        let _ = self.leer_entrada(regs, ultima);
        if self.entrada != Entrada::Cuatro {
            regs.gt_escribir(GFX_FLSH_CNTL, 1);
            let _ = regs.gt_leer(GFX_FLSH_CNTL);
        }
    }

    /// Aparta un rango que ya usa otro (la imagen del firmware).
    pub fn apartar(&mut self, direccion: u64, largo: u64) {
        let inicio = direccion & !(PAGINA - 1);
        let fin = direccion.saturating_add(largo).next_multiple_of(PAGINA).min(self.bytes());
        if fin > inicio {
            let n = self.ocupado.entry(inicio).or_insert(0);
            *n = (*n).max(fin - inicio);
        }
    }

    /// Busca de arriba hacia abajo un hueco de `largo` bytes. La última página
    /// queda libre: la gráfica puede leer de más.
    fn buscar(&self, largo: u64, tope: u64) -> Option<u64> {
        let mut techo = (self.bytes() - PAGINA).min(tope);
        for (&inicio, &n) in self.ocupado.iter().rev() {
            let fin = inicio.saturating_add(n);
            let base = techo.checked_sub(largo)? & !(ALINEACION - 1);
            if base >= fin {
                return Some(base);
            }
            techo = techo.min(inicio);
        }
        let base = techo.checked_sub(largo)? & !(ALINEACION - 1);
        // La primera página nunca se entrega: 0 significa «sin dirección».
        (base >= PAGINA).then_some(base)
    }

    /// Mapea las páginas en un hueco y da su dirección en la gráfica.
    pub fn mapear(&mut self, regs: &Mmio, paginas: &[u64]) -> Result<u64, Fallo> {
        let largo = paginas.len() as u64 * PAGINA;
        let base = self
            .buscar(largo, u64::MAX)
            .ok_or_else(|| Fallo::sistema("no queda lugar en la GGTT", nv::Error::SinMemoria))?;
        self.ocupado.insert(base, largo);
        self.escribir_paginas(regs, base, paginas);
        Ok(base)
    }

    /// Como `mapear`, pero entera por debajo de `tope` si cabe: lo que cae en
    /// la apertura del BAR 2 lo puede dibujar el procesador (y el núcleo).
    pub fn mapear_bajo(&mut self, regs: &Mmio, paginas: &[u64], tope: u64) -> Result<u64, Fallo> {
        let largo = paginas.len() as u64 * PAGINA;
        match self.buscar(largo, tope) {
            Some(base) => {
                self.ocupado.insert(base, largo);
                self.escribir_paginas(regs, base, paginas);
                Ok(base)
            }
            None => self.mapear(regs, paginas),
        }
    }

    pub fn escribir_paginas(&self, regs: &Mmio, base: u64, paginas: &[u64]) {
        let primera = base / PAGINA;
        for (i, &bus) in paginas.iter().enumerate() {
            self.escribir_entrada(regs, primera + i as u64, self.codificar(bus));
        }
        if !paginas.is_empty() {
            self.asentar(regs, primera + paginas.len() as u64 - 1);
        }
    }

    pub fn desmapear(&mut self, regs: &Mmio, base: u64) {
        let Some(largo) = self.ocupado.remove(&base) else { return };
        let primera = base / PAGINA;
        for i in 0..largo / PAGINA {
            self.escribir_entrada(regs, primera + i, self.relleno);
        }
        self.asentar(regs, primera + largo / PAGINA - 1);
    }

    /// Tras un sueño, lo que el aparato pudo perder.
    pub fn reanudar(&self, chip: &Chip, regs: &Mmio) {
        if chip.generacion() < 6 {
            regs.gt_escribir(PGTBL_CTL, self.pgtbl);
        }
        self.poner_pat(chip, regs);
    }
}

/// Un búfer: su memoria, sus páginas y dónde está en la GGTT.
pub struct Bufer {
    pub direccion: u64,
    pub bytes: u64,
    pub paso: u32,
    pub forma: Option<Forma>,
    pub paginas: Vec<u64>,
    pub memoria: Memoria,
    /// Las páginas siguen fijadas mientras el búfer viva.
    _fijada: Fijada,
    propio: bool,
    mapa: Option<usize>,
}

impl Bufer {
    /// La dirección en este proceso, mapeándola la primera vez.
    pub fn cpu(&mut self) -> Result<usize, Fallo> {
        if let Some(d) = self.mapa {
            return Ok(d);
        }
        let d = nv::memoria::mapear(&self.memoria, 0, self.bytes as usize, mapeo::LEER | mapeo::ESCRIBIR)
            .map_err(|e| Fallo::sistema("EspacioMapear de un búfer", e))?;
        self.mapa = Some(d);
        Ok(d)
    }
}

impl Drop for Bufer {
    fn drop(&mut self) {
        if let Some(d) = self.mapa.take() {
            // SEGURIDAD: el mapeo es propio y nadie más tiene su dirección.
            let _ = unsafe { nv::memoria::desmapear(d, self.bytes as usize) };
        }
    }
}

pub struct Bufers {
    pub ggtt: Ggtt,
    /// Cuánto de la GGTT ve el procesador por el BAR 2.
    apertura: u64,
    dma: Dma,
    mapa: BTreeMap<u32, Bufer>,
    siguiente: u32,
}

fn argumento(que: alloc::string::String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, que)
}

impl Bufers {
    pub fn nuevos(ggtt: Ggtt, dma: Dma, apertura: u64) -> Bufers {
        Bufers { ggtt, apertura, dma, mapa: BTreeMap::new(), siguiente: 1 }
    }

    pub fn dma(&self) -> &Dma {
        &self.dma
    }

    pub fn dar(&self, id: u32) -> Result<&Bufer, Fallo> {
        self.mapa.get(&id).ok_or_else(|| argumento(format!("no hay búfer {}", id)))
    }

    pub fn dar_mut(&mut self, id: u32) -> Result<&mut Bufer, Fallo> {
        self.mapa.get_mut(&id).ok_or_else(|| argumento(format!("no hay búfer {}", id)))
    }

    pub fn crear(&mut self, regs: &Mmio, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        let (paso, bytes) = match &pedido.forma {
            Some(f) => {
                if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO {
                    return Err(argumento(format!("superficie de {}×{}: cada lado va de 1 a {}", f.ancho, f.alto, LADO_MAXIMO)));
                }
                let paso = (f.ancho * f.formato.bytes()).next_multiple_of(PASO);
                // La crominancia va detrás, a la mitad de alto y con el mismo paso.
                let lineas = if f.formato.con_croma() { f.alto + f.alto.div_ceil(2) } else { f.alto };
                (paso, u64::from(paso) * u64::from(lineas))
            }
            None => {
                if pedido.bytes == 0 || pedido.bytes > 1 << 30 {
                    return Err(argumento(format!("búfer de {} bytes: va de 1 byte a 1 GiB", pedido.bytes)));
                }
                (0, pedido.bytes)
            }
        };
        let bytes = bytes.next_multiple_of(PAGINA);
        let memoria = Memoria::crear(bytes).map_err(|e| Fallo::sistema("MemoriaCrear de un búfer", e))?;
        memoria.cache(Cache::CombinarEscrituras).map_err(|e| Fallo::sistema("MemoriaCache(combinar)", e))?;
        let rebanada = memoria.clonar(CLON_REBANADA, 0, bytes).map_err(|e| Fallo::sistema("MemoriaClonar", e))?;
        let (id, direccion) = self.meter(regs, memoria, 0, bytes, paso, pedido.forma, true)?;
        Ok(BuferCreado { id, paso, bytes, direccion, memoria: rebanada })
    }

    /// Usa memoria ajena: se fija y se mapea, sin copiarla.
    pub fn importar(&mut self, regs: &Mmio, p: &PedidoImportar<'_>) -> Result<BuferCreado, Fallo> {
        let f = p.forma;
        let minimo = u64::from(p.paso) * u64::from(f.alto);
        if p.desde % PAGINA != 0 || p.paso % 64 != 0 || p.paso < f.ancho.saturating_mul(f.formato.bytes()) || p.bytes < minimo {
            return Err(argumento(format!(
                "no se puede usar esa memoria: desde {:#x}, paso {}, {} bytes para {}×{}",
                p.desde, p.paso, p.bytes, f.ancho, f.alto
            )));
        }
        let bytes = p.bytes.next_multiple_of(PAGINA);
        let memoria = p.memoria.clonar(CLON_REBANADA, p.desde, bytes).map_err(|e| Fallo::sistema("MemoriaClonar", e))?;
        let rebanada = memoria.clonar(CLON_REBANADA, 0, bytes).map_err(|e| Fallo::sistema("MemoriaClonar", e))?;
        let (id, direccion) = self.meter(regs, memoria, 0, bytes, p.paso, Some(f), false)?;
        Ok(BuferCreado { id, paso: p.paso, bytes, direccion, memoria: rebanada })
    }

    fn meter(
        &mut self,
        regs: &Mmio,
        memoria: Memoria,
        desde: u64,
        bytes: u64,
        paso: u32,
        forma: Option<Forma>,
        propio: bool,
    ) -> Result<(u32, u64), Fallo> {
        let id = self.siguiente;
        let fijada = self.dma.fijar(&memoria, desde, bytes as usize, mapeo::LEER | mapeo::ESCRIBIR)?;
        let mut paginas = Vec::new();
        for t in fijada.tramos() {
            for i in 0..(t.largo as u64 / PAGINA) {
                paginas.push(t.bus + i * PAGINA);
            }
        }
        dma::publicar();
        // Las imágenes, a la vista del procesador; lo del módulo, arriba.
        let direccion = match forma {
            Some(_) => self.ggtt.mapear_bajo(regs, &paginas, self.apertura)?,
            None => self.ggtt.mapear(regs, &paginas)?,
        };
        self.siguiente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        let bufer =
            Bufer { direccion, bytes, paso, forma, paginas, memoria, _fijada: fijada, propio, mapa: None };
        self.mapa.insert(id, bufer);
        Ok((id, direccion))
    }

    /// Un búfer del módulo (anillos, contextos, punteros): su número y dirección.
    pub fn interno(&mut self, regs: &Mmio, bytes: u64) -> Result<(u32, u64), Fallo> {
        let pedido = PedidoBufer { donde: Donde::Sistema, forma: None, bytes };
        let b = self.crear(regs, &pedido)?;
        Ok((b.id, b.direccion))
    }

    pub fn destruir(&mut self, regs: &Mmio, id: u32) -> Result<(), Fallo> {
        let b = self.mapa.remove(&id).ok_or_else(|| argumento(format!("no hay búfer {}", id)))?;
        self.ggtt.desmapear(regs, b.direccion);
        Ok(())
    }

    /// Memoria del sistema tomada por los búferes propios.
    pub fn sistema(&self) -> u64 {
        self.mapa.values().filter(|b| b.propio).map(|b| b.bytes).sum()
    }

    /// Vuelve a escribir las entradas de todos.
    pub fn reanudar(&mut self, chip: &Chip, regs: &Mmio) {
        self.ggtt.reanudar(chip, regs);
        for b in self.mapa.values() {
            self.ggtt.escribir_paginas(regs, b.direccion, &b.paginas);
        }
    }

    /// El formato de un búfer con forma.
    pub fn forma(&self, id: u32) -> Result<(Forma, u64, u32), Fallo> {
        let b = self.dar(id)?;
        let forma = b.forma.ok_or_else(|| argumento(format!("el búfer {} no es una imagen", id)))?;
        Ok((forma, b.direccion, b.paso))
    }
}

/// Los formatos que muestra el plano principal en todas estas generaciones.
pub const FORMATOS: [Formato; 5] =
    [Formato::Xrgb8888, Formato::Argb8888, Formato::Rgb565, Formato::Xrgb2101010, Formato::Xbgr8888];
