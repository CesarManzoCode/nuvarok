//! La memoria de la gráfica: la tabla global (GGTT), por la que la pantalla y
//! los motores ven los búferes, y la memoria donde viven: la del sistema en las
//! integradas y la propia (LMEM, por el BAR 2) en las tarjetas.
//!
//! La GGTT ya trae lo que el firmware puso (la imagen que se ve): no se toca.
//! Sus sitios se reservan antes de repartir el resto.

use alloc::format;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::pci::{Dma, Fijada};
use nv::interfaz::{CLON_REBANADA, Cache, mapeo};
use nv::{Aparato, Error, Memoria};

use crate::cache;
use crate::chip::Chip;
use crate::gt::{self, Gt};
use crate::mmio::Mmio;

pub const PAGINA: u64 = 4096;
/// Lo que la pantalla exige a una superficie lineal.
pub const ALINEA_SUPERFICIE: u64 = 256 << 10;
/// Páginas de más que la pantalla puede leer pasado el final de una superficie.
const PAGINAS_DE_GUARDA: u64 = 136;

const PTE_PRESENTE: u64 = 1;
const PTE_LMEM: u64 = 2;
/// Índices PAT de la entrada de la GGTT desde Meteor Lake.
const PTE_PAT0: u64 = 1 << 52;
const PTE_PAT1: u64 = 1 << 53;
const PTE_DIRECCION: u64 = 0x0000_3fff_ffff_f000;

/// La memoria propia desde DG2 se reparte y se mapea de 64 KiB en 64 KiB.
pub const PAGINA_GRANDE: u64 = 64 << 10;
/// El GuC no alcanza la GGTT de aquí en adelante.
const FIN_GUC: u64 = 0xfee0_0000;

/// La copia que el GuC tiene de la GGTT se tira aparte.
const GUC_TLB: u32 = 0xcee8;
const GUC_TLB_XE2: [(u32, u32); 2] = [(0xcf80, 1 << 6), (0xcf7c, 1 << 0)];

const GFX_FLSH_CNTL: u32 = 0x101008;
/// GMCH_CTL en la configuración PCI: cuánto mide la tabla.
const CONFIG_GMCH: u32 = 0x50;
/// Dónde empieza la memoria que el firmware se guardó, dentro de la LMEM.
const DSMBASE: u32 = 0x1080c0;

/// Rangos libres de un espacio, en unidades de página. Primer sitio que entre.
pub struct Rangos {
    /// (inicio, largo), ordenados y sin tocarse.
    libres: Vec<(u64, u64)>,
}

impl Rangos {
    pub fn nuevo(inicio: u64, fin: u64) -> Rangos {
        let mut libres = Vec::new();
        if fin > inicio {
            libres.push((inicio, fin - inicio));
        }
        Rangos { libres }
    }

    /// Saca `[inicio, inicio+largo)` de lo libre, esté o no.
    pub fn reservar(&mut self, inicio: u64, largo: u64) {
        let fin = inicio.saturating_add(largo);
        let mut quedan = Vec::with_capacity(self.libres.len() + 1);
        for &(a, l) in &self.libres {
            let b = a.saturating_add(l);
            if fin <= a || inicio >= b {
                quedan.push((a, l));
                continue;
            }
            if a < inicio {
                quedan.push((a, inicio - a));
            }
            if fin < b {
                quedan.push((fin, b - fin));
            }
        }
        self.libres = quedan;
    }

    pub fn pedir(&mut self, largo: u64, alineacion: u64) -> Option<u64> {
        let alineacion = alineacion.max(1);
        let inicio = self.libres.iter().find_map(|&(a, l)| {
            let ini = a.checked_next_multiple_of(alineacion)?;
            (ini.checked_add(largo)? <= a.saturating_add(l)).then_some(ini)
        })?;
        self.reservar(inicio, largo);
        Some(inicio)
    }

    pub fn soltar(&mut self, inicio: u64, largo: u64) {
        let donde = self.libres.partition_point(|&(a, _)| a < inicio);
        self.libres.insert(donde, (inicio, largo));
        let mut unidos: Vec<(u64, u64)> = Vec::with_capacity(self.libres.len());
        for &(a, l) in &self.libres {
            match unidos.last_mut() {
                Some(u) if u.0.saturating_add(u.1) >= a => u.1 = a.saturating_add(l).saturating_sub(u.0).max(u.1),
                _ => unidos.push((a, l)),
            }
        }
        self.libres = unidos;
    }

    pub fn libre(&self) -> u64 {
        self.libres.iter().map(|&(_, l)| l).sum()
    }
}

enum Origen {
    Sistema {
        _fijada: Fijada,
    },
    /// La memoria es de otro: aquí solo está fijada.
    Ajena {
        _fijada: Fijada,
    },
    Video {
        desde: u64,
        paginas: u64,
    },
}

/// Una página de la gráfica sin sitio en la GGTT: para las tablas de páginas.
pub struct Suelta {
    /// Su dirección, como la pide una entrada de tabla.
    pub fisica: u64,
    pub memoria: Memoria,
    origen: Origen,
}

/// Memoria de la gráfica mapeada en este proceso, para lo que el módulo lee y
/// escribe a menudo: anillos, contextos y tablas. Lo que cae fuera se ignora.
pub struct Vista {
    dir: usize,
    largo: usize,
}

impl Vista {
    pub fn nueva(memoria: &Memoria, largo: u64) -> Result<Vista, Fallo> {
        let largo = usize::try_from(largo).map_err(|_| Fallo::nuevo(Causa::Argumento, format!("un mapeo de {largo} bytes")))?;
        let dir = nv::memoria::mapear(memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear de la memoria de la gráfica")?;
        Ok(Vista { dir, largo })
    }

    fn en(&self, d: usize) -> Option<*mut u32> {
        (d % 4 == 0 && d.checked_add(4).is_some_and(|f| f <= self.largo)).then(|| (self.dir + d) as *mut u32)
    }

    pub fn leer32(&self, d: usize) -> u32 {
        // SEGURIDAD: `en` comprobó límites y alineación del mapeo propio.
        self.en(d).map_or(0, |p| unsafe { core::ptr::read_volatile(p) })
    }

    pub fn escribir32(&self, d: usize, v: u32) {
        if let Some(p) = self.en(d) {
            // SEGURIDAD: `en` comprobó límites y alineación del mapeo propio.
            unsafe { core::ptr::write_volatile(p, v) }
        }
    }

    pub fn escribir64(&self, d: usize, v: u64) {
        self.escribir32(d, v as u32);
        self.escribir32(d + 4, (v >> 32) as u32);
    }

    pub fn leer64(&self, d: usize) -> u64 {
        u64::from(self.leer32(d)) | u64::from(self.leer32(d + 4)) << 32
    }

    pub fn poner_cero(&self) {
        // SEGURIDAD: el mapeo de `largo` bytes es propio.
        unsafe { core::ptr::write_bytes(self.dir as *mut u8, 0, self.largo) };
    }
}

impl Drop for Vista {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo lo hizo `nueva` y nadie más lo usa. Si fallara no
        // hay nada que hacer: se queda mapeado.
        let _ = unsafe { nv::memoria::desmapear(self.dir, self.largo) };
    }
}

/// Un búfer puesto en la GGTT.
pub struct Bufer {
    /// Dirección en la GGTT.
    pub ggtt: u64,
    pub bytes: u64,
    /// La entrada de la GGTT/PPGTT de cada página: dirección física (o dentro
    /// de la LMEM), sin los bits de permisos.
    pub paginas: Vec<u64>,
    pub en_lmem: bool,
    pub memoria: Memoria,
    origen: Origen,
}

/// Los bits de una entrada de la PPGTT que dependen de la generación.
#[derive(Clone, Copy)]
pub struct Entradas {
    /// Los de una página: sin caché.
    pub hoja: u64,
    /// Los de una tabla.
    pub tabla: u64,
    /// La memoria propia va en páginas de 64 KiB.
    pub grandes: bool,
}

pub struct Gestor {
    pte_extra: u64,
    chip: Chip,
    pub entradas: Entradas,
    discreta: bool,
    pub dma: Dma,
    /// Páginas de la GGTT.
    ggtt: Rangos,
    ggtt_paginas: u64,
    /// El BAR 2: la apertura (integradas) o la LMEM (tarjetas).
    bar2: Option<Memoria>,
    bar2_bytes: u64,
    lmem: Rangos,
    /// Las páginas de la LMEM que se reparten: (inicio, fin).
    lmem_toda: (u64, u64),
    /// Lo que se guardó de ella para dormir: (desde qué byte, los datos).
    guardada: Vec<(u64, Vec<u8>)>,
    /// Lo que rellena las páginas de guarda.
    relleno: Vec<u64>,
    _relleno_memoria: Vec<(Memoria, Option<Fijada>)>,
    video_bytes: u64,
    pub sistema_bytes: u64,
}

impl Gestor {
    pub fn nuevo(aparato: &Aparato, mmio: &Mmio, chip: &Chip) -> Result<Gestor, Fallo> {
        let gmch = aparato.config_leer(CONFIG_GMCH, 2).con("leer GMCH_CTL de la configuración PCI")?;
        let ggms = (gmch >> 6) & 3;
        if ggms == 0 {
            return Err(Fallo::protocolo(format!("GMCH_CTL ({gmch:#x}) dice que no hay GGTT")));
        }
        // La tabla mide 2^GGMS MiB; cada entrada de 8 bytes cubre una página.
        let entradas = ((1u64 << ggms) << 20) / 8;
        let entradas = entradas.min(mmio.entradas_ggtt() as u64);
        if entradas == 0 {
            return Err(Fallo::protocolo("el BAR 0 no alcanza la tabla de la GGTT"));
        }
        let pte_extra = if chip.discreta {
            PTE_LMEM
        } else if chip.graficos >= 2000 {
            PTE_PAT0 | PTE_PAT1
        } else if chip.graficos >= 1270 {
            PTE_PAT1
        } else {
            0
        };
        let dma = Dma::nuevo(aparato, if chip.graficos >= 1200 { 46 } else { 39 })?;

        let (bar2, bar2_bytes) = aparato.bar(2).con("AparatoBar(2)")?;
        if chip.discreta && bar2.is_none() {
            return Err(Fallo::protocolo("la tarjeta no muestra su memoria en el BAR 2"));
        }

        // Los primeros 16 MiB de la GGTT se dejan al firmware, y los últimos
        // 16 MiB a lo que el chip aparta arriba (GuC).
        let margen = (16u64 << 20) / PAGINA;
        let mut fin_ggtt = entradas.saturating_sub(margen);
        if chip.graficos >= 1255 {
            fin_ggtt = fin_ggtt.min(FIN_GUC / PAGINA);
        }
        let ggtt = Rangos::nuevo(margen, fin_ggtt);

        let mut lmem_toda = (0, 0);
        let mut video_bytes = 0;
        if chip.discreta {
            let dsm = mmio.leer64(DSMBASE) & !0xf_ffff;
            let fin = if dsm > 0 { bar2_bytes.min(dsm) } else { bar2_bytes.saturating_sub(256 << 20) };
            let fin = if chip.graficos >= 1255 {
                let g = Gt::principal(mmio, chip);
                let compresion = g.despierto(|| Ok(gt::fin_lmem(&g, chip)))?;
                compresion.map_or(fin - fin / 128, |c| fin.min(c)) & !(PAGINA_GRANDE - 1)
            } else {
                fin
            };
            let inicio = 16u64 << 20;
            if fin <= inicio {
                return Err(Fallo::protocolo(format!("LMEM visible de {bar2_bytes:#x} bytes con la reserva en {dsm:#x}")));
            }
            video_bytes = fin - inicio;
            lmem_toda = (inicio / PAGINA, fin / PAGINA);
        }

        let mut gestor = Gestor {
            pte_extra,
            chip: *chip,
            entradas: Entradas {
                hoja: cache::bits_pat(cache::pat_sin_cache(chip), true),
                tabla: if chip.graficos >= 1255 { cache::bits_pat(cache::pat_sin_cache(chip), false) } else { 0 },
                grandes: chip.discreta && chip.graficos >= 1255,
            },
            discreta: chip.discreta,
            dma,
            ggtt,
            ggtt_paginas: entradas,
            bar2,
            bar2_bytes,
            lmem: Rangos::nuevo(lmem_toda.0, lmem_toda.1),
            lmem_toda,
            guardada: Vec::new(),
            relleno: Vec::new(),
            _relleno_memoria: Vec::new(),
            video_bytes,
            sistema_bytes: 0,
        };
        let relleno = gestor.paginas_nuevas(PAGINA, gestor.discreta)?;
        gestor.relleno = relleno.1.clone();
        let fijada = match relleno.2 {
            Origen::Sistema { _fijada } | Origen::Ajena { _fijada } => Some(_fijada),
            Origen::Video { .. } => None,
        };
        gestor._relleno_memoria.push((relleno.0, fijada));
        Ok(gestor)
    }

    /// Memoria en cero con la lista de sus páginas.
    fn paginas_nuevas(&mut self, bytes: u64, en_lmem: bool) -> Result<(Memoria, Vec<u64>, Origen), Fallo> {
        let largo = usize::try_from(bytes).map_err(|_| Fallo::nuevo(Causa::Argumento, format!("un búfer de {bytes} bytes")))?;
        if en_lmem {
            let paginas = bytes / PAGINA;
            let desde = self.lmem.pedir(paginas, 16).ok_or_else(|| Fallo::sistema("memoria de video", Error::SinMemoria))?;
            let bar2 = self.bar2.as_ref().ok_or_else(|| Fallo::protocolo("no hay BAR 2"))?;
            let memoria = match bar2.clonar(CLON_REBANADA, desde * PAGINA, bytes) {
                Ok(m) => m,
                Err(e) => {
                    self.lmem.soltar(desde, paginas);
                    return Err(Fallo::sistema("MemoriaClonar de la LMEM", e));
                }
            };
            let ceros = poner_ceros(&memoria, largo);
            if let Err(e) = ceros {
                self.lmem.soltar(desde, paginas);
                return Err(e);
            }
            let lista = (0..paginas).map(|n| (desde + n) * PAGINA).collect();
            Ok((memoria, lista, Origen::Video { desde, paginas }))
        } else {
            let memoria = Memoria::crear(bytes).con(&format!("MemoriaCrear({bytes} bytes)"))?;
            // La pantalla no mira la caché del procesador.
            memoria.cache(Cache::CombinarEscrituras).con("MemoriaCache")?;
            let fijada = self.dma.fijar(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
            let mut lista = Vec::new();
            lista.try_reserve_exact(largo / PAGINA as usize).map_err(|_| Fallo::sistema("la lista de páginas", Error::SinMemoria))?;
            for t in fijada.tramos() {
                for n in 0..(t.largo as u64 / PAGINA) {
                    lista.push(t.bus + n * PAGINA);
                }
            }
            Ok((memoria, lista, Origen::Sistema { _fijada: fijada }))
        }
    }

    /// Un búfer nuevo en la GGTT. `video`: en la memoria propia si la hay.
    pub fn crear(&mut self, mmio: &Mmio, bytes: u64, video: bool) -> Result<Bufer, Fallo> {
        let bytes = bytes.checked_next_multiple_of(PAGINA).filter(|&b| b > 0 && b <= 1 << 31).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("un búfer de {bytes} bytes")))?;
        let en_lmem = video && self.discreta;
        let bytes = if en_lmem && self.entradas.grandes { bytes.next_multiple_of(PAGINA_GRANDE) } else { bytes };
        let partes = self.paginas_nuevas(bytes, en_lmem)?;
        let b = self.poner_en_ggtt(mmio, bytes, en_lmem, partes)?;
        if !en_lmem {
            self.sistema_bytes = self.sistema_bytes.saturating_add(bytes);
        }
        Ok(b)
    }

    /// Un búfer sobre memoria de otra gráfica o de otro programa. Sigue siendo
    /// de quien la dio; mientras el búfer exista queda fijada.
    pub fn importar(&mut self, mmio: &Mmio, memoria: &Memoria, desde: u64, bytes: u64) -> Result<Bufer, Fallo> {
        let bytes = bytes.checked_next_multiple_of(PAGINA).filter(|&b| b > 0 && b <= 1 << 31).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("importar {bytes} bytes")))?;
        let propia = memoria.clonar(CLON_REBANADA, desde, bytes).con("MemoriaClonar de lo importado")?;
        let fijada = self.dma.fijar(memoria, desde, bytes as usize, mapeo::LEER | mapeo::ESCRIBIR)?;
        let mut lista = Vec::new();
        lista.try_reserve_exact((bytes / PAGINA) as usize).map_err(|_| Fallo::sistema("la lista de páginas", Error::SinMemoria))?;
        for t in fijada.tramos() {
            lista.extend((0..t.largo as u64 / PAGINA).map(|n| t.bus + n * PAGINA));
        }
        self.poner_en_ggtt(mmio, bytes, false, (propia, lista, Origen::Ajena { _fijada: fijada }))
    }

    /// Un búfer de páginas físicas seguidas, para lo que el hardware alcanza sin
    /// pasar por ninguna tabla.
    pub fn crear_contigua(&mut self, mmio: &Mmio, bytes: u64) -> Result<Bufer, Fallo> {
        if self.discreta {
            // La memoria propia siempre se reparte seguida.
            return self.crear(mmio, bytes, true);
        }
        let bytes = bytes.next_multiple_of(PAGINA);
        let memoria = Memoria::contigua(self.dma.dominio(), bytes, 0).con(&format!("MemoriaContigua({bytes} bytes)"))?;
        memoria.cache(Cache::CombinarEscrituras).con("MemoriaCache")?;
        self.importar(mmio, &memoria, 0, bytes)
    }

    /// Da sitio en la GGTT a unas páginas. Si no lo hay, las devuelve.
    fn poner_en_ggtt(&mut self, mmio: &Mmio, bytes: u64, en_lmem: bool, (memoria, paginas, origen): (Memoria, Vec<u64>, Origen)) -> Result<Bufer, Fallo> {
        let n = bytes / PAGINA;
        let Some(inicio) = self.ggtt.pedir(n + PAGINAS_DE_GUARDA, ALINEA_SUPERFICIE / PAGINA) else {
            if let Origen::Video { desde, paginas } = origen {
                self.lmem.soltar(desde, paginas);
            }
            return Err(Fallo::sistema("sitio en la GGTT", Error::SinMemoria));
        };
        let extra = self.extra_pte(en_lmem);
        for (i, &fis) in paginas.iter().enumerate() {
            mmio.escribir_pte((inicio + i as u64) as usize, (fis & PTE_DIRECCION) | PTE_PRESENTE | extra);
        }
        let guarda = self.relleno.first().copied().unwrap_or(0);
        for i in 0..PAGINAS_DE_GUARDA {
            mmio.escribir_pte((inicio + n + i) as usize, (guarda & PTE_DIRECCION) | PTE_PRESENTE | self.extra_pte(self.discreta));
        }
        self.invalidar(mmio);
        Ok(Bufer { ggtt: inicio * PAGINA, bytes, paginas, en_lmem, memoria, origen })
    }

    /// Una página en cero: en la memoria propia si la hay.
    pub fn pagina_suelta(&mut self) -> Result<Suelta, Fallo> {
        let (memoria, paginas, origen) = self.paginas_nuevas(PAGINA, self.discreta)?;
        let Some(&fisica) = paginas.first() else {
            return Err(Fallo::protocolo("una página sin dirección"));
        };
        Ok(Suelta { fisica, memoria, origen })
    }

    pub fn devolver(&mut self, s: Suelta) {
        if let Origen::Video { desde, paginas } = s.origen {
            self.lmem.soltar(desde, paginas);
        }
    }

    fn extra_pte(&self, en_lmem: bool) -> u64 {
        // En una tarjeta, lo que está en la memoria del sistema va sin el bit
        // de LMEM.
        if self.discreta && !en_lmem { 0 } else { self.pte_extra }
    }

    /// Quita el búfer de la GGTT y suelta su memoria. Nada puede estar leyéndolo.
    pub fn soltar(&mut self, mmio: &Mmio, b: Bufer) {
        let inicio = b.ggtt / PAGINA;
        let n = b.bytes / PAGINA;
        for i in 0..n + PAGINAS_DE_GUARDA {
            mmio.escribir_pte((inicio + i) as usize, 0);
        }
        self.invalidar(mmio);
        self.ggtt.soltar(inicio, n + PAGINAS_DE_GUARDA);
        match b.origen {
            Origen::Video { desde, paginas } => self.lmem.soltar(desde, paginas),
            Origen::Ajena { .. } => {}
            Origen::Sistema { .. } => self.sistema_bytes = self.sistema_bytes.saturating_sub(b.bytes),
        }
    }

    /// Lo que se puso en la GGTT vuelve a escribirse tras dormir: la tabla vive
    /// en memoria que no se conserva.
    pub fn reponer(&mut self, mmio: &Mmio, b: &Bufer) {
        let inicio = b.ggtt / PAGINA;
        let extra = self.extra_pte(b.en_lmem);
        for (i, &fis) in b.paginas.iter().enumerate() {
            mmio.escribir_pte((inicio + i as u64) as usize, (fis & PTE_DIRECCION) | PTE_PRESENTE | extra);
        }
        let guarda = self.relleno.first().copied().unwrap_or(0);
        for i in 0..PAGINAS_DE_GUARDA {
            mmio.escribir_pte((inicio + b.bytes / PAGINA + i) as usize, (guarda & PTE_DIRECCION) | PTE_PRESENTE | self.extra_pte(self.discreta));
        }
        self.invalidar(mmio);
    }

    /// Guarda la memoria propia que está en uso, menos la de `salvo`: al dormir
    /// se queda sin corriente. La lee el procesador, despacio.
    pub fn guardar_propia(&mut self, salvo: &[&Bufer]) -> Result<(), Fallo> {
        const TROZO: u64 = 1 << 20;
        self.guardada.clear();
        let Some(bar2) = self.bar2.as_ref().filter(|_| self.discreta) else {
            return Ok(());
        };
        let mut usada = Rangos::nuevo(self.lmem_toda.0, self.lmem_toda.1);
        for &(desde, largo) in &self.lmem.libres {
            usada.reservar(desde, largo);
        }
        for b in salvo.iter().filter(|b| b.en_lmem) {
            if let Some(&fisica) = b.paginas.first() {
                usada.reservar(fisica / PAGINA, b.bytes / PAGINA);
            }
        }
        for &(desde, largo) in &usada.libres {
            let (mut d, fin) = (desde * PAGINA, (desde + largo) * PAGINA);
            while d < fin {
                let n = (fin - d).min(TROZO) as usize;
                let mut datos = Vec::new();
                datos.try_reserve_exact(n).map_err(|_| Fallo::sistema("guardar la memoria de la tarjeta", Error::SinMemoria))?;
                datos.resize(n, 0);
                bar2.leer(d, &mut datos).con("MemoriaLeer de la LMEM")?;
                self.guardada.push((d, datos));
                d += n as u64;
            }
        }
        Ok(())
    }

    /// Devuelve a su sitio lo que guardó `guardar_propia`.
    pub fn devolver_propia(&mut self) -> Result<(), Fallo> {
        let guardada = core::mem::take(&mut self.guardada);
        let Some(bar2) = self.bar2.as_ref().filter(|_| self.discreta) else {
            return Ok(());
        };
        for (d, datos) in &guardada {
            bar2.escribir(*d, datos).con("MemoriaEscribir en la LMEM")?;
        }
        Ok(())
    }

    pub fn invalidar(&self, mmio: &Mmio) {
        mmio.escribir(GFX_FLSH_CNTL, 1);
        mmio.asentar(GFX_FLSH_CNTL);
        if self.chip.graficos < 1255 {
            return;
        }
        for g in [Some(Gt::principal(mmio, &self.chip)), Gt::de_medios(mmio, &self.chip)].into_iter().flatten() {
            // Un GT que no despierta tampoco tiene un GuC que la mire.
            let _ = g.despierto(|| {
                if self.chip.graficos >= 2000 {
                    for (r, v) in GUC_TLB_XE2 {
                        g.escribir(r, v);
                    }
                } else {
                    g.escribir(GUC_TLB, 1);
                }
                Ok(())
            });
        }
    }

    /// Saca del reparto lo que usa una superficie que ya se está mostrando, y la
    /// memoria de video que hay detrás.
    pub fn reservar_encendida(&mut self, mmio: &Mmio, ggtt: u64, bytes: u64) {
        let inicio = ggtt / PAGINA;
        let n = bytes.div_ceil(PAGINA).saturating_add(PAGINAS_DE_GUARDA).min(self.ggtt_paginas.saturating_sub(inicio));
        self.ggtt.reservar(inicio, n);
        if self.discreta {
            for i in 0..bytes.div_ceil(PAGINA).min(n) {
                let pte = mmio.leer_pte((inicio + i) as usize);
                if pte & (PTE_PRESENTE | PTE_LMEM) == PTE_PRESENTE | PTE_LMEM {
                    self.lmem.reservar((pte & PTE_DIRECCION) / PAGINA, 1);
                }
            }
        }
    }

    /// Dónde ve el núcleo un búfer, por el BAR 2, si cae dentro.
    pub fn en_apertura<'a>(&'a self, b: &Bufer) -> Option<(&'a Memoria, u64)> {
        let bar2 = self.bar2.as_ref()?;
        let desde = if self.discreta {
            if !b.en_lmem {
                return None;
            }
            *b.paginas.first()?
        } else {
            b.ggtt
        };
        (desde.saturating_add(b.bytes) <= self.bar2_bytes).then_some((bar2, desde))
    }

    /// (memoria de video total, visible, libre).
    pub fn video(&self) -> (u64, u64, u64) {
        (self.video_bytes, self.video_bytes, self.lmem.libre().saturating_mul(PAGINA))
    }
}

/// Deja `largo` bytes de `memoria` en cero.
fn poner_ceros(memoria: &Memoria, largo: usize) -> Result<(), Fallo> {
    let dir = nv::memoria::mapear(memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear para limpiar la LMEM")?;
    // SEGURIDAD: el mapeo de `largo` bytes es propio y no lo usa nadie más.
    unsafe { core::ptr::write_bytes(dir as *mut u8, 0, largo) };
    // SEGURIDAD: se deshace el mapeo recién hecho.
    unsafe { nv::memoria::desmapear(dir, largo) }.con("EspacioDesmapear")
}
