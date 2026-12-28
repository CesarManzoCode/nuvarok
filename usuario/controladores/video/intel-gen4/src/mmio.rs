//! Los registros del BAR 0: los de pantalla (con su base en Valleyview y
//! Cherryview), los del motor gráfico y la tabla global de páginas.

use controlador::pci::Registros;
use controlador::{Fallo, espera};

pub struct Mmio {
    r: Registros,
    base: usize,
}

impl Mmio {
    pub fn nuevo(r: Registros, base_pantalla: usize) -> Mmio {
        Mmio { r, base: base_pantalla }
    }

    /// El BAR entero, para lo que no es de la pantalla.
    pub fn crudos(&self) -> &Registros {
        &self.r
    }

    /// La base de los registros de pantalla (0 salvo en los Atom).
    pub fn base(&self) -> usize {
        self.base
    }

    // --- Registros de pantalla --------------------------------------------------------------

    pub fn leer(&self, reg: usize) -> u32 {
        self.r.leer32(self.base + reg)
    }

    pub fn escribir(&self, reg: usize, valor: u32) {
        self.r.escribir32(self.base + reg, valor);
    }

    pub fn cambiar(&self, reg: usize, quitar: u32, poner: u32) {
        self.r.cambiar32(self.base + reg, quitar, poner);
    }

    pub fn asentar(&self, reg: usize) {
        self.r.asentar(self.base + reg);
    }

    /// Espera que los bits de `mascara` valgan `valor`.
    pub fn esperar(&self, que: &str, reg: usize, mascara: u32, valor: u32, plazo_us: u64) -> Result<(), Fallo> {
        espera::bits(que, plazo_us, mascara, valor, || self.leer(reg)).map(|_| ())
    }

    // --- Registros del resto de la gráfica (sin base) ---------------------------------------

    pub fn gt_leer(&self, reg: usize) -> u32 {
        self.r.leer32(reg)
    }

    pub fn gt_escribir(&self, reg: usize, valor: u32) {
        self.r.escribir32(reg, valor);
    }

    /// Los registros de energía de Ironlake son de 16 bits.
    pub fn gt_leer16(&self, reg: usize) -> u16 {
        self.r.leer16(reg)
    }

    pub fn gt_escribir16(&self, reg: usize, valor: u16) {
        self.r.escribir16(reg, valor);
    }

    pub fn gt_esperar(&self, que: &str, reg: usize, mascara: u32, valor: u32, plazo_us: u64) -> Result<(), Fallo> {
        espera::bits(que, plazo_us, mascara, valor, || self.gt_leer(reg)).map(|_| ())
    }
}
