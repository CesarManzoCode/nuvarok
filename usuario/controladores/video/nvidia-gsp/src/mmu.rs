//! Las tablas de páginas de la gráfica: el formato 2 (Turing a Ada) y el 3
//! (Blackwell), y los espacios de direcciones de los canales.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;

use controlador::pci::dma::Tramo;
use controlador::{Causa, Fallo, espera};

use crate::base::Base;
use crate::chip::Chip;
use crate::datos::Datos;
use crate::memoria::{BuferVideo, GRANDE, PAGINA, Video};
use crate::rm::{Cliente, Rm};

/// Dónde está lo que se mapea.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Video,
    /// Memoria del sistema que se mantiene igual a las cachés del procesador.
    Sistema,
}

/// Quién puede tocar una página y para qué.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permisos {
    pub escribir: bool,
    /// Solo el propio motor, no las órdenes de los canales.
    pub privado: bool,
}

/// Cómo se escribe una entrada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entradas {
    V2,
    V3,
}

impl Entradas {
    pub fn de(chip: &Chip) -> Entradas {
        if chip.con_fsp() { Entradas::V3 } else { Entradas::V2 }
    }

    /// La que apunta a otra tabla, que está en memoria de video.
    pub fn tabla(self, en: u64) -> u64 {
        match self {
            Entradas::V2 => en >> 4 | 1 << 1,
            // Se puede guardar en caché y no pasa por la traducción del procesador.
            Entradas::V3 => en | 1 << 1 | 2 << 3,
        }
    }

    /// La de una página. `tipo` 0 es memoria lineal.
    pub fn pagina(self, en: u64, clase: Clase, p: Permisos, tipo: u8) -> u64 {
        let sistema = clase == Clase::Sistema;
        let abertura = if sistema { 2u64 } else { 0 };
        match self {
            Entradas::V2 => {
                let permisos = u64::from(sistema) << 3 | u64::from(p.privado) << 5 | u64::from(!p.escribir) << 6;
                en >> 4 | 1 | abertura << 1 | permisos | u64::from(tipo) << 56
            }
            Entradas::V3 => {
                let permisos = 0x10 | u64::from(sistema) | u64::from(p.privado) << 1 | u64::from(!p.escribir) << 2;
                en | 1 | abertura << 1 | permisos << 3 | u64::from(tipo & 0xf) << 8
            }
        }
    }
}

/// El tipo de la memoria repartida en bloques, sin comprimir.
pub const EN_BLOQUES: u8 = 6;

/// Olvida lo traducido con la raíz `raiz`.
pub fn invalidar(b: &Base, raiz: u64, bar: bool) -> Result<(), Fallo> {
    b.r.escribir32(0xb8_30a0, (raiz >> 8) as u32);
    b.r.escribir32(0xb8_30a4, 0);
    // Todas las páginas; las del BAR, además, de todas las raíces del concentrador.
    b.r.escribir32(0xb8_30b0, 0x8000_0000 | 1 | if bar { 6 } else { 0 });
    if b.ausente() {
        return Err(Fallo::ausente("las tablas de páginas"));
    }
    espera::bits("que la gráfica olvide las traducciones viejas", 2_000_000, 0x8000_0000, 0, || b.r.leer32(0xb8_30b0)).map(|_| ())
}

const ESPACIO: u32 = 0x90f1_0000;
const CLASE_ESPACIO: u32 = 0x90f1;

/// Un nivel de tablas: desde qué bit elige, cuántas entradas y de cuántos bytes.
struct Nivel {
    bit: u32,
    entradas: u64,
    ancho: usize,
}

const NIVELES_V2: &[Nivel] = &[
    Nivel { bit: 47, entradas: 4, ancho: 8 },
    Nivel { bit: 38, entradas: 512, ancho: 8 },
    Nivel { bit: 29, entradas: 512, ancho: 8 },
    Nivel { bit: 21, entradas: 256, ancho: 16 },
    Nivel { bit: 12, entradas: 512, ancho: 8 },
];
const NIVELES_V3: &[Nivel] = &[
    Nivel { bit: 56, entradas: 2, ancho: 8 },
    Nivel { bit: 47, entradas: 512, ancho: 8 },
    Nivel { bit: 38, entradas: 512, ancho: 8 },
    Nivel { bit: 29, entradas: 512, ancho: 8 },
    Nivel { bit: 21, entradas: 256, ancho: 16 },
    Nivel { bit: 12, entradas: 512, ancho: 8 },
];

/// Un espacio de direcciones con su cliente del RM. Sus tablas las escribe el
/// módulo: el RM solo sabe dónde está la raíz.
pub struct Espacio {
    video: Rc<Video>,
    entradas: Entradas,
    niveles: &'static [Nivel],
    /// Por nivel y número de tabla dentro del nivel.
    tablas: BTreeMap<(usize, u64), BuferVideo>,
    pub cliente: Rc<Cliente>,
}

impl Espacio {
    pub fn nuevo(rm: &Rc<Rm>, video: &Rc<Video>) -> Result<Espacio, Fallo> {
        let cliente = Rc::new(rm.cliente()?);
        let entradas = Entradas::de(&rm.b.chip);
        let niveles = if entradas == Entradas::V3 { NIVELES_V3 } else { NIVELES_V2 };
        let raiz = video.reservar(PAGINA, PAGINA)?;
        video.asentar();
        // 8: las tablas son de quien lo crea.
        cliente.crear(Cliente::APARATO, ESPACIO, CLASE_ESPACIO, &Datos::nuevos(0x30).con(&[(4, 8)]))?;
        let mut p = Datos::nuevos(0x20);
        p.p64(0, raiz.inicio());
        p.p32(8, niveles[0].entradas as u32);
        p.p32(0x10, ESPACIO);
        cliente.control(Cliente::APARATO, 0x80_1813, &p).map_err(|f| f.en("entregar las tablas al RM"))?;
        let mut tablas = BTreeMap::new();
        tablas.insert((0, 0), raiz);
        Ok(Espacio { video: video.clone(), entradas, niveles, tablas, cliente })
    }

    pub const OBJETO: u32 = ESPACIO;

    fn raiz(&self) -> u64 {
        self.tablas.get(&(0, 0)).map_or(0, BuferVideo::inicio)
    }

    /// La tabla del nivel `hasta` que traduce `va`, creando las que falten.
    fn tabla(&mut self, va: u64, hasta: usize) -> Result<&BuferVideo, Fallo> {
        for n in 1..=hasta {
            // El número de tabla del nivel son los bits de arriba del anterior.
            let clave = (n, va >> self.niveles[n - 1].bit);
            if self.tablas.contains_key(&clave) {
                continue;
            }
            let nueva = self.video.reservar(PAGINA, PAGINA)?;
            let arriba = &self.niveles[n - 1];
            let padre = (n - 1, if n == 1 { 0 } else { va >> self.niveles[n - 2].bit });
            let indice = (va >> arriba.bit) & (arriba.entradas - 1);
            // Las dobles llevan en la segunda mitad la tabla de páginas chicas.
            let d = indice as usize * arriba.ancho + if arriba.ancho == 16 { 8 } else { 0 };
            let entrada = self.entradas.tabla(nueva.inicio());
            self.tablas.get(&padre).ok_or_else(|| Fallo::protocolo("falta una tabla de páginas"))?.escribir64(d, entrada);
            self.tablas.insert(clave, nueva);
        }
        let clave = (hasta, if hasta == 0 { 0 } else { va >> self.niveles[hasta - 1].bit });
        self.tablas.get(&clave).ok_or_else(|| Fallo::protocolo("falta una tabla de páginas"))
    }

    fn poner(&mut self, va: u64, tramos: &[Tramo], clase: Clase, permisos: Permisos, tipo: u8) -> Result<(), Fallo> {
        let (chicas, grandes) = (self.niveles.len() - 1, self.niveles.len() - 2);
        let entradas = self.entradas;
        let mut va = va;
        for t in tramos {
            let (mut en, mut queda) = (t.bus, t.largo as u64);
            while queda != 0 {
                let grande = clase == Clase::Video && queda >= GRANDE && en % GRANDE == 0 && va % GRANDE == 0;
                // Una zona que ya usó páginas chicas sigue con ellas.
                let grande = grande && !self.tablas.contains_key(&(chicas, va >> 21));
                let paso = if grande { GRANDE } else { PAGINA };
                let entrada = entradas.pagina(en, clase, permisos, tipo);
                if grande {
                    let t = self.tabla(va, grandes)?;
                    t.escribir64(((va >> 21) & 0xff) as usize * 16, entrada);
                } else {
                    let t = self.tabla(va, chicas)?;
                    t.escribir64(((va >> 12) & 0x1ff) as usize * 8, entrada);
                }
                (va, en) = (va + paso, en + paso);
                queda = queda.saturating_sub(paso);
            }
        }
        Ok(())
    }

    /// Pone `tramos` seguidos desde `va`. Todo va en páginas enteras.
    pub fn mapear(&mut self, va: u64, tramos: &[Tramo], clase: Clase, permisos: Permisos) -> Result<(), Fallo> {
        self.mapear_tipo(va, tramos, clase, permisos, 0)
    }

    /// Igual, con el tipo de memoria que llevan las páginas.
    pub fn mapear_tipo(&mut self, va: u64, tramos: &[Tramo], clase: Clase, permisos: Permisos, tipo: u8) -> Result<(), Fallo> {
        let largo: u64 = tramos.iter().map(|t| t.largo as u64).sum();
        let bien = va % PAGINA == 0 && va.checked_add(largo).is_some_and(|f| f <= 1 << 47) && tramos.iter().all(|t| t.bus % PAGINA == 0 && t.largo as u64 % PAGINA == 0);
        if !bien {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no se pueden mapear {:#x} bytes en {:#x}", largo, va)));
        }
        if let Err(f) = self.poner(va, tramos, clase, permisos, tipo) {
            // Lo que llegó a ponerse se quita: la memoria puede no quedar tomada.
            let _ = self.desmapear(va, largo);
            return Err(f);
        }
        self.video.asentar();
        invalidar(&self.video.rm.b, self.raiz(), false)
    }

    pub fn mapear_video(&mut self, va: u64, b: &BuferVideo, permisos: Permisos) -> Result<(), Fallo> {
        self.mapear(va, &[Tramo { bus: b.inicio(), largo: b.largo() as usize }], Clase::Video, permisos)
    }

    pub fn desmapear(&mut self, va: u64, largo: u64) -> Result<(), Fallo> {
        let (chicas, grandes) = (self.niveles.len() - 1, self.niveles.len() - 2);
        let fin = va.saturating_add(largo);
        let mut en = va;
        while en < fin {
            if let Some(t) = self.tablas.get(&(chicas, en >> 21)) {
                t.escribir64(((en >> 12) & 0x1ff) as usize * 8, 0);
                en += PAGINA;
                continue;
            }
            if let Some(t) = self.tablas.get(&(grandes, en >> 29)) {
                t.escribir64(((en >> 21) & 0xff) as usize * 16, 0);
            }
            en = (en | (GRANDE - 1)) + 1;
        }
        self.video.asentar();
        invalidar(&self.video.rm.b, self.raiz(), false)
    }

    /// Cuánta memoria de video usan sus tablas.
    pub fn tablas(&self) -> Vec<(u64, u64)> {
        self.tablas.values().map(|t| (t.inicio(), t.largo())).collect()
    }
}

impl Drop for Espacio {
    fn drop(&mut self) {
        if !self.cliente.rm.muerto() {
            // El RM no puede seguir usando tablas que se van a soltar.
            let _ = self.cliente.control(Cliente::APARATO, 0x80_1814, &Datos::nuevos(8).con(&[(0, ESPACIO)]));
        }
    }
}
