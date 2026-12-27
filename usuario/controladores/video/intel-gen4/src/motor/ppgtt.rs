//! El espacio de direcciones propio de cada cliente (PPGTT).
//!
//! | Generación | Niveles | Alcance |
//! |---|---|---|
//! | 6 y 7 | directorio en la GGTT y tablas de 1024 | 2 GiB |
//! | Cherryview | 4 directorios en el contexto y tablas de 512 | 4 GiB |
//! | Broadwell | 4 niveles de 512 | 128 TiB |
//!
//! Lo que no está mapeado apunta a una página de descarte propia: un trabajo
//! que se sale no toca nada de otro.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::pci::dma::{self, Coherente};
use controlador::{Causa, Fallo};

use crate::chip::{Chip, Plataforma};
use crate::memoria::{Bufers, PAGINA};
use crate::mmio::Mmio;

const PRESENTE: u64 = 1;
const ESCRIBIBLE: u64 = 1 << 1;
/// Las dos que eligen la caché de una página en gen 8 (PPAT 3, sin caché).
const SIN_CACHE: u64 = 1 << 3 | 1 << 4;
/// El directorio de gen 6 y 7 ocupa 512 entradas de la GGTT (2 MiB).
const DIRECTORIO_GEN6: u64 = 512 * PAGINA;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Niveles {
    Seis,
    Tres,
    Cuatro,
}

struct Tabla {
    /// `None` en la raíz que no es memoria (el directorio en la GGTT o los
    /// cuatro del contexto).
    pagina: Option<Coherente>,
    hijas: BTreeMap<u32, Box<Tabla>>,
}

pub struct Ppgtt {
    niveles: Niveles,
    raiz: Tabla,
    /// Dónde está en la GGTT el directorio de gen 6 y 7.
    directorio: Option<u64>,
    /// La página de descarte y, por cada nivel intermedio, una tabla que solo
    /// apunta al descarte: `descarte[0]` es la de páginas.
    pagina_descarte: Coherente,
    descarte: Vec<Coherente>,
    mapas: BTreeMap<u64, u64>,
}

/// Cuántos bytes de dirección baja ocupa cada nivel, de la raíz a las páginas.
fn cortes(n: Niveles) -> &'static [u32] {
    match n {
        Niveles::Seis => &[22, 12],
        Niveles::Tres => &[30, 21, 12],
        Niveles::Cuatro => &[39, 30, 21, 12],
    }
}

impl Ppgtt {
    pub fn nuevo(chip: &Chip, regs: &Mmio, bufers: &mut Bufers) -> Result<Ppgtt, Fallo> {
        let niveles = match chip.plataforma {
            Plataforma::Broadwell => Niveles::Cuatro,
            Plataforma::Cherryview => Niveles::Tres,
            _ if chip.generacion() >= 6 => Niveles::Seis,
            _ => return Err(Fallo::no_soportado("un espacio propio para cada programa: esta generación solo tiene la GGTT")),
        };
        let pagina_descarte = bufers.dma().coherente(PAGINA as usize)?;
        let mut p = Ppgtt {
            niveles,
            raiz: Tabla { pagina: None, hijas: BTreeMap::new() },
            directorio: None,
            pagina_descarte,
            descarte: Vec::new(),
            mapas: BTreeMap::new(),
        };
        // La tabla de páginas vacía y, en gen 8, los directorios vacíos.
        let mut abajo = p.entrada_de_tabla(bufers, p.pagina_descarte.bus(), true);
        for _ in 1..cortes(niveles).len() {
            let t = bufers.dma().coherente(PAGINA as usize)?;
            p.llenar(&t, abajo);
            abajo = p.entrada_de_tabla(bufers, t.bus(), false);
            p.descarte.push(t);
        }
        match niveles {
            Niveles::Seis => {
                let base = bufers.ggtt.reservar(DIRECTORIO_GEN6)?;
                let vacia = p.descarte.first().map_or(0, |t| p.entrada_de_tabla(bufers, t.bus(), false));
                bufers.ggtt.escribir_crudas(regs, base, 0, &alloc::vec![vacia; 512]);
                p.directorio = Some(base);
            }
            Niveles::Tres => {
                for i in 0..4 {
                    let t = p.nueva_tabla(bufers, 1)?;
                    p.raiz.hijas.insert(i, Box::new(t));
                }
            }
            Niveles::Cuatro => {
                p.raiz = p.nueva_tabla(bufers, 0)?;
            }
        }
        Ok(p)
    }

    /// Cuánto mide el espacio.
    pub fn alcance(&self) -> u64 {
        match self.niveles {
            Niveles::Seis => 1 << 31,
            Niveles::Tres => 1 << 32,
            Niveles::Cuatro => 1 << 47,
        }
    }

    /// Lo que va en `PP_DIR_BASE` (gen 6 y 7).
    pub fn base_directorio(&self) -> u32 {
        self.directorio.unwrap_or(0) as u32
    }

    /// Las direcciones de bus que van en el contexto de gen 8: en 3 niveles
    /// las de los cuatro directorios; en 4, la de la raíz (en la primera).
    pub fn raices(&self) -> [u64; 4] {
        let mut r = [0u64; 4];
        match self.niveles {
            Niveles::Tres => {
                for (i, v) in r.iter_mut().enumerate() {
                    *v = self.raiz.hijas.get(&(i as u32)).and_then(|t| t.pagina.as_ref()).map_or(0, Coherente::bus);
                }
            }
            Niveles::Cuatro => r[0] = self.raiz.pagina.as_ref().map_or(0, Coherente::bus),
            Niveles::Seis => {}
        }
        r
    }

    pub fn cuatro_niveles(&self) -> bool {
        self.niveles == Niveles::Cuatro
    }

    fn ancho(&self) -> usize {
        if self.niveles == Niveles::Seis { 4 } else { 8 }
    }

    /// Entradas de una tabla de memoria.
    fn entradas(&self) -> usize {
        PAGINA as usize / self.ancho()
    }

    /// La entrada que apunta a `bus`: una página de datos u otra tabla.
    fn entrada_de_tabla(&self, bufers: &Bufers, bus: u64, hoja: bool) -> u64 {
        match self.niveles {
            Niveles::Seis if hoja => bufers.ggtt.pte_de_espacio(bus, true),
            Niveles::Seis => bufers.ggtt.direccion_codificada(bus) | PRESENTE,
            _ if hoja => bus | PRESENTE | ESCRIBIBLE | SIN_CACHE,
            _ => bus | PRESENTE | ESCRIBIBLE,
        }
    }

    fn escribir(&self, pagina: &Coherente, i: usize, valor: u64) {
        let d = i * self.ancho();
        if self.ancho() == 8 {
            pagina.escribir(d, valor);
        } else {
            pagina.escribir(d, valor as u32);
        }
        pagina.vaciar_cache(d, self.ancho());
    }

    fn llenar(&self, pagina: &Coherente, valor: u64) {
        for i in 0..self.entradas() {
            let d = i * self.ancho();
            if self.ancho() == 8 {
                pagina.escribir(d, valor);
            } else {
                pagina.escribir(d, valor as u32);
            }
        }
        pagina.vaciar_cache(0, PAGINA as usize);
    }

    /// Una tabla del nivel `nivel` (índice en `cortes`), llena de descarte.
    fn nueva_tabla(&self, bufers: &Bufers, nivel: usize) -> Result<Tabla, Fallo> {
        let pagina = bufers.dma().coherente(PAGINA as usize)?;
        let ultimo = cortes(self.niveles).len() - 1;
        let relleno = if nivel == ultimo {
            self.entrada_de_tabla(bufers, self.pagina_descarte.bus(), true)
        } else {
            let abajo = self.descarte.get(ultimo - nivel - 1).map_or(0, Coherente::bus);
            self.entrada_de_tabla(bufers, abajo, false)
        };
        self.llenar(&pagina, relleno);
        Ok(Tabla { pagina: Some(pagina), hijas: BTreeMap::new() })
    }

    /// Escribe la entrada de la página de `direccion`, creando las tablas que falten.
    fn poner(&mut self, regs: &Mmio, bufers: &Bufers, direccion: u64, valor: u64) -> Result<(), Fallo> {
        let cortes = cortes(self.niveles);
        let mut raiz = core::mem::replace(&mut self.raiz, Tabla { pagina: None, hijas: BTreeMap::new() });
        let r = self.bajar(regs, bufers, &mut raiz, 0, cortes, direccion, valor);
        self.raiz = raiz;
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn bajar(
        &self,
        regs: &Mmio,
        bufers: &Bufers,
        tabla: &mut Tabla,
        nivel: usize,
        cortes: &[u32],
        direccion: u64,
        valor: u64,
    ) -> Result<(), Fallo> {
        let Some(&corte) = cortes.get(nivel) else { return Ok(()) };
        let mascara = (self.entradas() - 1) as u64;
        let i = if nivel == 0 && self.niveles != Niveles::Cuatro { direccion >> corte } else { direccion >> corte & mascara };
        let i = i as u32;
        if nivel == cortes.len() - 1 {
            if let Some(p) = &tabla.pagina {
                self.escribir(p, i as usize, valor);
            }
            return Ok(());
        }
        if !tabla.hijas.contains_key(&i) {
            let hija = self.nueva_tabla(bufers, nivel + 1)?;
            let bus = hija.pagina.as_ref().map_or(0, Coherente::bus);
            let entrada = self.entrada_de_tabla(bufers, bus, false);
            match (&tabla.pagina, self.directorio) {
                (Some(p), _) => self.escribir(p, i as usize, entrada),
                (None, Some(base)) => bufers.ggtt.escribir_crudas(regs, base, u64::from(i), &[entrada]),
                (None, None) => return Err(Fallo::protocolo(format!("el espacio no llega a {:#x}", direccion))),
            }
            tabla.hijas.insert(i, Box::new(hija));
        }
        match tabla.hijas.get_mut(&i) {
            Some(h) => self.bajar(regs, bufers, h, nivel + 1, cortes, direccion, valor),
            None => Ok(()),
        }
    }

    /// Mapea las páginas desde `direccion`. No deja pisar lo ya mapeado.
    pub fn mapear(&mut self, regs: &Mmio, bufers: &Bufers, direccion: u64, paginas: &[u64], escribir: bool) -> Result<(), Fallo> {
        let largo = paginas.len() as u64 * PAGINA;
        let fin = direccion.checked_add(largo).filter(|&f| f <= self.alcance());
        let Some(fin) = fin.filter(|_| direccion % PAGINA == 0 && largo > 0) else {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("{:#x} bytes en {:#x} no caben en el espacio de {:#x}", largo, direccion, self.alcance()),
            ));
        };
        if self.mapas.range(..fin).next_back().is_some_and(|(&d, &n)| d + n > direccion) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("en {:#x} ya hay algo mapeado", direccion)));
        }
        self.mapas.insert(direccion, largo);
        for (i, &bus) in paginas.iter().enumerate() {
            let valor = match self.niveles {
                Niveles::Seis => bufers.ggtt.pte_de_espacio(bus, escribir),
                _ => bus | PRESENTE | SIN_CACHE | if escribir { ESCRIBIBLE } else { 0 },
            };
            if let Err(f) = self.poner(regs, bufers, direccion + i as u64 * PAGINA, valor) {
                let _ = self.desmapear(regs, bufers, direccion);
                return Err(f);
            }
        }
        dma::publicar();
        Ok(())
    }

    pub fn desmapear(&mut self, regs: &Mmio, bufers: &Bufers, direccion: u64) -> Result<(), Fallo> {
        let largo = self
            .mapas
            .remove(&direccion)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay nada mapeado en {:#x}", direccion)))?;
        let vacia = self.entrada_de_tabla(bufers, self.pagina_descarte.bus(), true);
        for i in 0..largo / PAGINA {
            self.poner(regs, bufers, direccion + i * PAGINA, vacia)?;
        }
        dma::publicar();
        Ok(())
    }

    /// Suelta el directorio de la GGTT. La gráfica ya no puede estar usándolo.
    pub fn soltar(&mut self, regs: &Mmio, bufers: &mut Bufers) {
        if let Some(base) = self.directorio.take() {
            bufers.ggtt.desmapear(regs, base);
        }
    }

    /// Tras un sueño, el directorio de la GGTT hay que escribirlo otra vez.
    pub fn reanudar(&self, regs: &Mmio, bufers: &Bufers) {
        let Some(base) = self.directorio else { return };
        let vacia = self.descarte.first().map_or(0, |t| self.entrada_de_tabla(bufers, t.bus(), false));
        let mut entradas = alloc::vec![vacia; 512];
        for (&i, t) in &self.raiz.hijas {
            if let (Some(e), Some(p)) = (entradas.get_mut(i as usize), &t.pagina) {
                *e = self.entrada_de_tabla(bufers, p.bus(), false);
            }
        }
        bufers.ggtt.escribir_crudas(regs, base, 0, &entradas);
    }
}
