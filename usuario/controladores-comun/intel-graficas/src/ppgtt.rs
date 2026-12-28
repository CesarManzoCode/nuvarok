//! El espacio de direcciones propio de un contexto (PPGTT de 48 bits): tablas
//! de cuatro niveles. Lo que no se mapeó no está: el motor falla al tocarlo.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;

use controlador::fallo::{Causa, Fallo};

use crate::memoria::{Gestor, PAGINA, PAGINA_GRANDE, Suelta, Vista};

const PRESENTE: u64 = 1 << 0;
const ESCRIBIBLE: u64 = 1 << 1;
/// Esta entrada es parte de una página de 64 KiB.
const DE_64K: u64 = 1 << 8;
/// La página está en la memoria propia de la tarjeta (gen12).
const EN_LMEM: u64 = 1 << 11;
/// Donde acaba lo que alcanzan cuatro niveles sin extender el signo.
const FIN: u64 = 1 << 47;

struct Tabla {
    pagina: Suelta,
    vista: Vista,
    hijas: BTreeMap<usize, Box<Tabla>>,
    /// Entradas puestas.
    puestas: u32,
}

impl Tabla {
    fn nueva(gestor: &mut Gestor) -> Result<Tabla, Fallo> {
        let pagina = gestor.pagina_suelta()?;
        match Vista::nueva(&pagina.memoria, PAGINA) {
            Ok(vista) => {
                vista.poner_cero();
                Ok(Tabla { pagina, vista, hijas: BTreeMap::new(), puestas: 0 })
            }
            Err(f) => {
                gestor.devolver(pagina);
                Err(f)
            }
        }
    }

    fn soltar(mut self, gestor: &mut Gestor) {
        for (_, h) in core::mem::take(&mut self.hijas) {
            h.soltar(gestor);
        }
        drop(self.vista);
        gestor.devolver(self.pagina);
    }

    fn indice(va: u64, nivel: u32) -> usize {
        ((va >> (12 + 9 * nivel)) & 511) as usize
    }

    fn poner(&mut self, gestor: &mut Gestor, nivel: u32, va: u64, entrada: u64) -> Result<(), Fallo> {
        let i = Tabla::indice(va, nivel);
        if nivel == 0 {
            if self.vista.leer64(i * 8) & PRESENTE != 0 {
                return Err(Fallo::nuevo(Causa::Argumento, format!("en la dirección {va:#x} ya hay algo mapeado")));
            }
            self.vista.escribir64(i * 8, entrada);
            self.puestas += 1;
            return Ok(());
        }
        if !self.hijas.contains_key(&i) {
            let hija = Tabla::nueva(gestor)?;
            self.vista.escribir64(i * 8, hija.pagina.fisica | PRESENTE | ESCRIBIBLE | gestor.entradas.tabla);
            self.hijas.insert(i, Box::new(hija));
            self.puestas += 1;
        }
        let r = match self.hijas.get_mut(&i) {
            Some(h) => h.poner(gestor, nivel - 1, va, entrada),
            None => Ok(()),
        };
        if r.is_err() {
            self.podar(gestor, i);
        }
        r
    }

    /// Quita la hija `i` si ya no tiene nada.
    fn podar(&mut self, gestor: &mut Gestor, i: usize) {
        if self.hijas.get(&i).is_some_and(|h| h.puestas == 0)
            && let Some(h) = self.hijas.remove(&i)
        {
            self.vista.escribir64(i * 8, 0);
            self.puestas = self.puestas.saturating_sub(1);
            h.soltar(gestor);
        }
    }

    fn quitar(&mut self, gestor: &mut Gestor, nivel: u32, va: u64) {
        let i = Tabla::indice(va, nivel);
        if nivel == 0 {
            if self.vista.leer64(i * 8) & PRESENTE != 0 {
                self.vista.escribir64(i * 8, 0);
                self.puestas = self.puestas.saturating_sub(1);
            }
            return;
        }
        if let Some(h) = self.hijas.get_mut(&i) {
            h.quitar(gestor, nivel - 1, va);
        }
        self.podar(gestor, i);
    }
}

pub struct Espacio {
    raiz: Tabla,
    /// Bits de una entrada que apunta a una tabla.
    bits: u64,
}

impl Espacio {
    pub fn nuevo(gestor: &mut Gestor) -> Result<Espacio, Fallo> {
        Ok(Espacio { raiz: Tabla::nueva(gestor)?, bits: gestor.entradas.tabla })
    }

    /// La dirección del primer nivel, como la pide el contexto: desde DG2, con
    /// los bits de una entrada.
    pub fn raiz(&self) -> u64 {
        match self.bits {
            0 => self.raiz.pagina.fisica,
            bits => self.raiz.pagina.fisica | PRESENTE | ESCRIBIBLE | bits,
        }
    }

    /// Pone las `paginas` seguidas desde `va`. Si alguna no se puede, no queda
    /// ninguna.
    pub fn mapear(&mut self, gestor: &mut Gestor, va: u64, paginas: &[u64], en_lmem: bool, escribir: bool) -> Result<(), Fallo> {
        let largo = (paginas.len() as u64).saturating_mul(PAGINA);
        if va % PAGINA != 0 || largo == 0 || va.checked_add(largo).is_none_or(|f| f > FIN) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no se puede mapear {largo} bytes en {va:#x}")));
        }
        let grandes = gestor.entradas.grandes && en_lmem;
        if grandes && (va % PAGINA_GRANDE != 0 || largo % PAGINA_GRANDE != 0) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la memoria de esta gráfica se mapea de 64 KiB en 64 KiB, no {largo} bytes en {va:#x}")));
        }
        let bits = PRESENTE | gestor.entradas.hoja | if grandes { DE_64K } else { 0 } | if escribir { ESCRIBIBLE } else { 0 } | if en_lmem { EN_LMEM } else { 0 };
        for (n, &fisica) in paginas.iter().enumerate() {
            if let Err(f) = self.raiz.poner(gestor, 3, va + n as u64 * PAGINA, fisica | bits) {
                self.desmapear(gestor, va, n as u64 * PAGINA);
                return Err(f);
            }
        }
        Ok(())
    }

    pub fn desmapear(&mut self, gestor: &mut Gestor, va: u64, largo: u64) {
        for n in 0..largo / PAGINA {
            self.raiz.quitar(gestor, 3, va + n * PAGINA);
        }
    }

    pub fn soltar(self, gestor: &mut Gestor) {
        self.raiz.soltar(gestor);
    }
}
