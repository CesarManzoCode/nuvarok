//! El par de controladores 8259A en cascada (esclavo en la IRQ 2), con el
//! registro de nivel/flanco (ELCR).

#[derive(Clone, Copy, Debug)]
struct Chip {
    irr: u8,
    imr: u8,
    isr: u8,
    lineas: u8,
    base: u8,
    /// IRQ de menor prioridad (la siguiente es la mayor).
    menor: u8,
    /// Palabra de inicio que se espera: 0 ninguna, 2 a 4.
    paso: u8,
    pide_icw4: bool,
    solo: bool,
    todo_por_nivel: bool,
    elcr: u8,
    leer_isr: bool,
    mascara_especial: bool,
    fin_automatico: bool,
    rotar_en_automatico: bool,
    sondeo: bool,
}

impl Chip {
    fn nuevo(base: u8) -> Chip {
        Chip {
            irr: 0,
            imr: 0xFF,
            isr: 0,
            lineas: 0,
            base,
            menor: 7,
            paso: 0,
            pide_icw4: false,
            solo: false,
            todo_por_nivel: false,
            elcr: 0,
            leer_isr: false,
            mascara_especial: false,
            fin_automatico: false,
            rotar_en_automatico: false,
            sondeo: false,
        }
    }

    fn por_nivel(&self, irq: u8) -> bool {
        self.todo_por_nivel || self.elcr & (1 << irq) != 0
    }

    fn linea(&mut self, irq: u8, nivel: bool) {
        let bit = 1 << irq;
        let antes = self.lineas & bit != 0;
        self.lineas = (self.lineas & !bit) | if nivel { bit } else { 0 };
        if self.por_nivel(irq) {
            self.irr = (self.irr & !bit) | if nivel { bit } else { 0 };
        } else if nivel && !antes {
            self.irr |= bit;
        }
    }

    /// La IRQ de mayor prioridad que puede interrumpir ahora.
    fn pendiente(&self) -> Option<u8> {
        let pide = self.irr & !self.imr;
        for i in 1..=8u8 {
            let irq = (self.menor + i) % 8;
            let bit = 1 << irq;
            // En modo de máscara especial, una en servicio enmascarada no
            // bloquea a las de menor prioridad.
            if self.isr & bit != 0 && !(self.mascara_especial && self.imr & bit != 0) {
                return None;
            }
            if pide & bit != 0 && self.isr & bit == 0 {
                return Some(irq);
            }
        }
        None
    }

    fn reconocer(&mut self, irq: u8) {
        let bit = 1 << irq;
        if self.fin_automatico {
            if self.rotar_en_automatico {
                self.menor = irq;
            }
        } else {
            self.isr |= bit;
        }
        if !self.por_nivel(irq) {
            self.irr &= !bit;
        }
    }

    fn mayor_en_servicio(&self) -> Option<u8> {
        (1..=8u8)
            .map(|i| (self.menor + i) % 8)
            .find(|irq| self.isr & (1 << irq) != 0 && !(self.mascara_especial && self.imr & (1 << irq) != 0))
    }

    fn comando(&mut self, valor: u8) {
        if valor & 0x10 != 0 {
            // ICW1.
            let elcr = self.elcr;
            let lineas = self.lineas;
            *self = Chip::nuevo(self.base);
            self.elcr = elcr;
            self.lineas = lineas;
            self.imr = 0;
            self.paso = 2;
            self.pide_icw4 = valor & 1 != 0;
            self.solo = valor & 2 != 0;
            self.todo_por_nivel = valor & 8 != 0;
            self.irr = if self.todo_por_nivel { lineas } else { lineas & elcr };
        } else if valor & 0x08 != 0 {
            // OCW3.
            if valor & 0x02 != 0 {
                self.leer_isr = valor & 1 != 0;
            }
            if valor & 0x04 != 0 {
                self.sondeo = true;
            }
            if valor & 0x40 != 0 {
                self.mascara_especial = valor & 0x20 != 0;
            }
        } else {
            // OCW2.
            let irq = valor & 7;
            match valor >> 5 {
                1 | 5 => {
                    if let Some(v) = self.mayor_en_servicio() {
                        self.isr &= !(1 << v);
                        if valor >> 5 == 5 {
                            self.menor = v;
                        }
                    }
                }
                3 => self.isr &= !(1 << irq),
                7 => {
                    self.isr &= !(1 << irq);
                    self.menor = irq;
                }
                6 => self.menor = irq,
                4 => self.rotar_en_automatico = true,
                0 => self.rotar_en_automatico = false,
                _ => {}
            }
        }
    }

    fn datos(&mut self, valor: u8) {
        match self.paso {
            2 => {
                self.base = valor & 0xF8;
                self.paso = if !self.solo { 3 } else if self.pide_icw4 { 4 } else { 0 };
            }
            3 => self.paso = if self.pide_icw4 { 4 } else { 0 },
            4 => {
                self.fin_automatico = valor & 2 != 0;
                self.paso = 0;
            }
            _ => self.imr = valor,
        }
    }

    fn leer(&mut self, datos: bool) -> u8 {
        if self.sondeo {
            self.sondeo = false;
            return match self.pendiente() {
                Some(irq) => {
                    self.reconocer(irq);
                    0x80 | irq
                }
                None => 0,
            };
        }
        if datos {
            self.imr
        } else if self.leer_isr {
            self.isr
        } else {
            self.irr
        }
    }
}

pub struct Pic {
    maestro: Chip,
    esclavo: Chip,
}

impl Pic {
    pub fn nuevo() -> Pic {
        Pic { maestro: Chip::nuevo(0x08), esclavo: Chip::nuevo(0x70) }
    }

    fn cascada(&mut self) {
        let pide = self.esclavo.pendiente().is_some();
        self.maestro.linea(2, pide);
        // La petición del esclavo sigue a su salida: se retira si la deja y
        // vuelve tras el EOI del maestro si la mantiene.
        if !pide {
            self.maestro.irr &= !4;
        } else if self.maestro.isr & 4 == 0 {
            self.maestro.irr |= 4;
        }
    }

    pub fn linea(&mut self, irq: u8, nivel: bool) {
        match irq {
            0..=1 | 3..=7 => self.maestro.linea(irq, nivel),
            8..=15 => self.esclavo.linea(irq - 8, nivel),
            _ => {}
        }
        self.cascada();
    }

    /// La salida INTR.
    pub fn hay(&self) -> bool {
        self.maestro.pendiente().is_some()
    }

    /// El ciclo INTA: el vector que toma el procesador.
    pub fn reconocer(&mut self) -> u8 {
        let vector = match self.maestro.pendiente() {
            None => self.maestro.base + 7,
            Some(2) => {
                self.maestro.reconocer(2);
                match self.esclavo.pendiente() {
                    Some(irq) => {
                        self.esclavo.reconocer(irq);
                        self.esclavo.base + irq
                    }
                    None => self.esclavo.base + 7,
                }
            }
            Some(irq) => {
                self.maestro.reconocer(irq);
                self.maestro.base + irq
            }
        };
        self.cascada();
        vector
    }

    pub fn leer(&mut self, puerto: u16) -> u8 {
        let v = match puerto {
            0x20 | 0x21 => self.maestro.leer(puerto & 1 != 0),
            0xA0 | 0xA1 => self.esclavo.leer(puerto & 1 != 0),
            0x4D0 => self.maestro.elcr,
            0x4D1 => self.esclavo.elcr,
            _ => 0xFF,
        };
        self.cascada();
        v
    }

    pub fn escribir(&mut self, puerto: u16, valor: u8) {
        match puerto {
            0x20 => self.maestro.comando(valor),
            0x21 => self.maestro.datos(valor),
            0xA0 => self.esclavo.comando(valor),
            0xA1 => self.esclavo.datos(valor),
            // Las IRQ 0, 1, 2, 8 y 13 son siempre por flanco.
            0x4D0 => self.maestro.elcr = valor & 0xF8,
            0x4D1 => self.esclavo.elcr = valor & 0xDE,
            _ => {}
        }
        self.cascada();
    }

    pub fn resumen(&self) -> alloc::string::String {
        let c = |n: &str, c: &Chip| {
            alloc::format!("{} base {:#x} irr {:#04x} imr {:#04x} isr {:#04x} lineas {:#04x}", n, c.base, c.irr, c.imr, c.isr, c.lineas)
        };
        alloc::format!("pic: {} | {}", c("maestro", &self.maestro), c("esclavo", &self.esclavo))
    }
}

impl Default for Pic {
    fn default() -> Pic {
        Pic::nuevo()
    }
}
