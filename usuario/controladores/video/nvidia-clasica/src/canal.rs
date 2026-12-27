//! Los canales de órdenes de la pantalla: EVO (Kepler a Pascal) y NVDisplay
//! (Volta).
//!
//! Cada canal de DMA lee sus órdenes de un anillo de 4 KiB en la VRAM; el
//! puntero de los EVO se mueve escribiendo registros (PIO). Los búferes de los
//! que la pantalla lee se le nombran con objetos DMA que viven en la memoria de
//! instancia, detrás de una tabla hash (RAMHT). Registros y formatos: I-091.

use alloc::format;

use controlador::Fallo;
use controlador::espera;
use controlador::pci::mmio::Registros;

use crate::chip::Chip;
use crate::mem::{self, Vram};

/// Tamaño de la memoria de instancia de la pantalla.
const INSTANCIA: u64 = 0x1_0000;
/// Palabras de cada anillo de órdenes.
const PALABRAS: u32 = 0x400;

/// Los nombres con los que las órdenes piden un objeto DMA.
pub mod asa {
    /// Los avisos de terminado.
    pub const AVISOS: u32 = 0x1001;
    /// Toda la VRAM, para las imágenes.
    pub const IMAGEN: u32 = 0x1002;
    /// Toda la VRAM, para el puntero y la tabla de color.
    pub const DATOS: u32 = 0x1003;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    /// El canal que arma los modos.
    Nucleo,
    /// La ventana `n` de NVDisplay (la imagen).
    Ventana(u8),
    /// La posición de la ventana `n` de NVDisplay.
    Posicion(u8),
    /// El puntero de la cabeza `n`.
    Cursor(u8),
    /// El plano superpuesto de la cabeza `n` en EVO (clase 917E).
    Superpuesto(u8),
    /// La posición de ese plano (clase 917B).
    PosicionSuperpuesto(u8),
}

/// La numeración de canales de cada generación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generacion {
    /// GF119: Kepler, Maxwell.
    Evo,
    /// GP102 a GP108: cambian los registros del anillo y los del puntero.
    EvoPascal,
    /// GV100.
    NvDisplay,
}

impl Generacion {
    pub fn de(chip: &Chip) -> Generacion {
        match chip.conjunto {
            0x140 => Generacion::NvDisplay,
            0x132..=0x138 => Generacion::EvoPascal,
            _ => Generacion::Evo,
        }
    }

    /// (índice de control, índice del área de usuario) de un canal.
    fn indices(self, clase: Clase) -> (usize, usize) {
        match (self, clase) {
            (_, Clase::Nucleo) => (0, 0),
            (Generacion::NvDisplay, Clase::Ventana(i)) => (1 + usize::from(i), 1 + usize::from(i)),
            (Generacion::NvDisplay, Clase::Posicion(i)) => (33 + usize::from(i), 33 + usize::from(i)),
            (Generacion::NvDisplay, Clase::Cursor(c)) => (73 + usize::from(c), 73 + usize::from(c)),
            (Generacion::EvoPascal, Clase::Cursor(c)) => (13 + usize::from(c), 17 + usize::from(c)),
            (_, Clase::Cursor(c)) => (13 + usize::from(c), 13 + usize::from(c)),
            (_, Clase::Superpuesto(c)) => (5 + usize::from(c), 5 + usize::from(c)),
            (Generacion::EvoPascal, Clase::PosicionSuperpuesto(c)) => (9 + usize::from(c), 13 + usize::from(c)),
            (_, Clase::PosicionSuperpuesto(c)) => (9 + usize::from(c), 9 + usize::from(c)),
            // Las capas base de EVO; el módulo no las usa.
            (_, Clase::Ventana(i) | Clase::Posicion(i)) => (1 + usize::from(i), 1 + usize::from(i)),
        }
    }

    /// Dónde está en el BAR0 el área de registros del canal.
    fn area(self, clase: Clase) -> usize {
        let (_, usuario) = self.indices(clase);
        match (self, usuario) {
            (Generacion::NvDisplay, 0) => 0x68_0000,
            (Generacion::NvDisplay, n) => 0x69_0000 + (n - 1) * 0x1000,
            (_, n) => 0x64_0000 + n * 0x1000,
        }
    }
}

/// La memoria de instancia de la pantalla: RAMHT y objetos DMA.
pub struct Instancia {
    pub direccion: u64,
    generacion: Generacion,
    /// Bits del índice de la RAMHT.
    bits: u32,
    /// Desplazamiento del próximo objeto.
    libre: u64,
}

impl Instancia {
    pub fn nueva(regs: &Registros, vram: &mut Vram, generacion: Generacion) -> Result<Instancia, Fallo> {
        let direccion = vram.reservar(INSTANCIA, INSTANCIA)?;
        mem::rellenar(regs, direccion, INSTANCIA, 0);
        let (bits, libre) = match generacion {
            Generacion::NvDisplay => (10, 0x2000),
            _ => (9, 0x1000),
        };
        Ok(Instancia { direccion, generacion, bits, libre })
    }

    /// La vacía: después de perder la VRAM.
    pub fn reiniciar(&mut self, regs: &Registros) {
        mem::rellenar(regs, self.direccion, INSTANCIA, 0);
        self.libre = match self.generacion {
            Generacion::NvDisplay => 0x2000,
            _ => 0x1000,
        };
    }

    /// Un objeto DMA sobre la VRAM `inicio..=fin`, y su desplazamiento. Las
    /// imágenes van con `grandes`; lo demás, con páginas chicas.
    pub fn objeto(&mut self, regs: &Registros, inicio: u64, fin: u64, grandes: bool) -> Result<u64, Fallo> {
        if self.libre + 32 > INSTANCIA {
            return Err(Fallo::nuevo(controlador::Causa::Lleno, "la memoria de instancia de la pantalla está llena"));
        }
        let donde = self.direccion + self.libre;
        let palabras: [u32; 6] = match self.generacion {
            Generacion::NvDisplay => {
                let banderas = if grandes { 0x05 } else { 0x45 };
                let (i, f) = (inicio >> 8, fin >> 8);
                [banderas, i as u32, (i >> 32) as u32, f as u32, (f >> 32) as u32, 0]
            }
            _ => {
                let banderas = if grandes { 0x09 } else { 0x49 };
                [banderas, (inicio >> 8) as u32, (fin >> 8) as u32, 0, 0, 0]
            }
        };
        for (n, p) in palabras.iter().enumerate() {
            mem::escribir32(regs, donde + n as u64 * 4, *p);
        }
        let desplazamiento = self.libre;
        self.libre += 32;
        Ok(desplazamiento)
    }

    /// Anota en la RAMHT que `asa` es el objeto en `objeto` para el canal
    /// `clase`.
    pub fn atar(&mut self, regs: &Registros, clase: Clase, asa: u32, objeto: u64) -> Result<(), Fallo> {
        let (_, canal) = self.generacion.indices(clase);
        let canal = canal as u32;
        let entradas = 1u32 << self.bits;
        let mut resto = asa;
        let mut h = 0u32;
        while resto != 0 {
            h ^= resto & (entradas - 1);
            resto >>= self.bits;
        }
        h ^= canal << (self.bits - 4);
        let h = h & (entradas - 1);
        let contexto = (objeto as u32) << 9
            | match self.generacion {
                Generacion::NvDisplay => canal << 25 | 0x40,
                _ => canal << 27 | 0x01,
            };
        for paso in 0..entradas {
            let donde = self.direccion + u64::from((h + paso) & (entradas - 1)) * 8;
            let actual = mem::leer32(regs, donde);
            let mismo = actual == asa && canal_de(self.generacion, mem::leer32(regs, donde + 4)) == canal;
            if actual == 0 || mismo {
                mem::escribir32(regs, donde + 4, contexto);
                mem::escribir32(regs, donde, asa);
                return Ok(());
            }
        }
        Err(Fallo::nuevo(controlador::Causa::Lleno, "la RAMHT de la pantalla está llena"))
    }
}

fn canal_de(generacion: Generacion, contexto: u32) -> u32 {
    match generacion {
        Generacion::NvDisplay => (contexto >> 25) & 0x7f,
        _ => (contexto >> 27) & 0x0f,
    }
}

/// Un canal de DMA con su anillo de órdenes.
pub struct Anillo {
    pub clase: Clase,
    generacion: Generacion,
    /// Dónde está el anillo en la VRAM.
    base: u64,
    /// Próxima palabra a escribir.
    actual: u32,
    /// Lo último que se le dijo al canal que leyera (en palabras).
    avisado: u32,
    abierto: bool,
}

impl Anillo {
    pub fn nuevo(regs: &Registros, vram: &mut Vram, generacion: Generacion, clase: Clase) -> Result<Anillo, Fallo> {
        let base = vram.reservar(u64::from(PALABRAS) * 4, 0x1000)?;
        mem::rellenar(regs, base, u64::from(PALABRAS) * 4, 0);
        Ok(Anillo { clase, generacion, base, actual: 0, avisado: 0, abierto: false })
    }

    /// Lo deja como recién creado: después de que la gráfica perdió su estado.
    pub fn reiniciar(&mut self, regs: &Registros) {
        mem::rellenar(regs, self.base, u64::from(PALABRAS) * 4, 0);
        self.actual = 0;
        self.avisado = 0;
        self.abierto = false;
    }

    fn control(&self) -> usize {
        self.generacion.indices(self.clase).0
    }

    fn registro_control(&self) -> usize {
        match self.generacion {
            Generacion::NvDisplay => 0x61_04e0 + self.control() * 4,
            _ => 0x61_0490 + self.control() * 0x10,
        }
    }

    /// Los canales EVO tienen un fallo de fábrica que no deja usar las últimas
    /// 12 palabras del anillo.
    fn tope(&self) -> u32 {
        match self.generacion {
            Generacion::NvDisplay => PALABRAS - 1,
            _ => PALABRAS - 1 - 12,
        }
    }

    /// Espera a que el canal de NVDisplay quede quieto.
    fn quieto_nvdisplay(&self, regs: &Registros) -> Result<(), Fallo> {
        let c = self.control();
        let (registro, mascara, esperado) = if c == 0 {
            (0x61_0630, 0x001f_0000, 0x000b_0000)
        } else {
            (0x61_0664 + (c - 1) * 4, 0x000f_0000, 0x0004_0000)
        };
        espera::bits(&format!("el canal {c} de NVDisplay no queda quieto"), 2_000_000, mascara, esperado, || {
            regs.leer32(registro)
        })?;
        Ok(())
    }

    /// Entrega el anillo al canal y lo enciende. Al reanudar, sigue desde
    /// donde estaba.
    pub fn abrir(&mut self, regs: &Registros) -> Result<(), Fallo> {
        if self.abierto {
            return Ok(());
        }
        mem::asentar(regs)?;
        let c = self.control();
        let donde = 0x0000_0001 | (self.base >> 8);
        let area = self.generacion.area(self.clase);
        match self.generacion {
            Generacion::NvDisplay => {
                regs.escribir32(0x61_0b24 + c * 0x10, donde as u32);
                regs.escribir32(0x61_0b20 + c * 0x10, (donde >> 32) as u32);
                regs.escribir32(0x61_0b28 + c * 0x10, 0x0000_0001);
                regs.escribir32(0x61_0b2c + c * 0x10, 0x0000_0040);
                regs.cambiar32(self.registro_control(), 0x10, 0x10);
                regs.escribir32(area, self.actual * 4);
                regs.escribir32(self.registro_control(), 0x0000_0013);
                self.quieto_nvdisplay(regs)?;
            }
            _ => {
                let empuje = if self.generacion == Generacion::EvoPascal { 0x61_1494 } else { 0x61_0494 };
                regs.escribir32(empuje + c * 0x10, donde as u32);
                regs.escribir32(empuje + 4 + c * 0x10, 0x0001_0000);
                regs.escribir32(empuje + 8 + c * 0x10, 0x0000_0001);
                let control = self.registro_control();
                regs.cambiar32(control, 0x10, 0x10);
                regs.escribir32(area, self.actual * 4);
                regs.escribir32(control, if c == 0 { 0x0100_0013 } else { 0x0000_0013 });
                espera::bits(&format!("el canal {c} de EVO no arranca"), 2_000_000, 0x8000_0000, 0, || {
                    regs.leer32(control)
                })?;
            }
        }
        self.avisado = self.actual;
        self.abierto = true;
        Ok(())
    }

    /// La posición (en palabras) hasta donde el canal ya leyó.
    fn leido(&self, regs: &Registros) -> u32 {
        regs.leer32(self.generacion.area(self.clase) + 4) >> 2
    }

    /// Avisa al canal de lo escrito.
    pub fn lanzar(&mut self, regs: &Registros) -> Result<(), Fallo> {
        if !self.abierto || self.actual == self.avisado {
            return Ok(());
        }
        mem::asentar(regs)?;
        regs.escribir32(self.generacion.area(self.clase), self.actual * 4);
        self.avisado = self.actual;
        Ok(())
    }

    /// Hace lugar para `n` palabras seguidas.
    fn lugar(&mut self, regs: &Registros, n: u32) -> Result<(), Fallo> {
        if n + 1 >= self.tope() {
            return Err(Fallo::protocolo(format!("una orden de {n} palabras no cabe en el anillo")));
        }
        if self.actual + n + 1 >= self.tope() {
            // Vuelta al principio. El canal tiene que haber salido de la
            // palabra 0: PUT igual a GET no le diría nada.
            if self.leido(regs) == 0 {
                self.lanzar(regs)?;
                if !espera::hasta(2_000_000, || self.leido(regs) != 0) {
                    return Err(Fallo::plazo("el canal de la pantalla no empieza a leer su anillo"));
                }
            }
            mem::escribir32(regs, self.base + u64::from(self.actual) * 4, 0x2000_0000);
            self.actual = 0;
            mem::asentar(regs)?;
            regs.escribir32(self.generacion.area(self.clase), 0);
            self.avisado = 0;
        }
        let (actual, tope) = (self.actual, self.tope());
        let hay = espera::hasta(2_000_000, || {
            let leido = self.leido(regs);
            let libre = if leido > actual { (leido - actual).saturating_sub(5) } else { tope - actual };
            libre > n
        });
        if !hay {
            return Err(Fallo::plazo(&format!(
                "el canal {:?} de la pantalla dejó de leer (GET {:#x}, PUT {:#x})",
                self.clase,
                self.leido(regs),
                self.avisado
            )));
        }
        Ok(())
    }

    /// Escribe el método `metodo` (y los que le siguen) con `datos`.
    pub fn metodo(&mut self, regs: &Registros, metodo: u32, datos: &[u32]) -> Result<(), Fallo> {
        if !self.abierto {
            return Err(Fallo::protocolo(format!("el canal {:?} de la pantalla no está abierto", self.clase)));
        }
        let n = datos.len() as u32;
        self.lugar(regs, n + 1)?;
        let base = self.base + u64::from(self.actual) * 4;
        mem::escribir32(regs, base, n << 18 | metodo);
        for (i, d) in datos.iter().enumerate() {
            mem::escribir32(regs, base + 4 + i as u64 * 4, *d);
        }
        self.actual += n + 1;
        Ok(())
    }

    /// Apaga el canal, esperando a que termine lo que tenía.
    pub fn cerrar(&mut self, regs: &Registros) -> Result<(), Fallo> {
        if !self.abierto {
            return Ok(());
        }
        self.abierto = false;
        let control = self.registro_control();
        let area = self.generacion.area(self.clase);
        let resultado = match self.generacion {
            Generacion::NvDisplay => {
                regs.cambiar32(control, 0x10, 0);
                let r = self.quieto_nvdisplay(regs);
                regs.cambiar32(control, 0x02, 0);
                r
            }
            _ => {
                let c = self.control();
                if c == 0 {
                    regs.cambiar32(control, 0x10, 0);
                } else {
                    regs.cambiar32(control, 0x1010, 0x1000);
                }
                regs.cambiar32(control, 0x03, 0);
                espera::bits(&format!("el canal {c} de EVO no se apaga"), 2_000_000, 0x001e_0000, 0, || {
                    regs.leer32(control)
                })
                .map(|_| ())
            }
        };
        self.actual = (regs.leer32(area) >> 2).min(self.tope());
        resultado
    }

    pub fn abierto(&self) -> bool {
        self.abierto
    }

    /// El estado del canal, para mostrarlo en un fallo.
    pub fn describir(&self, regs: &Registros) -> alloc::string::String {
        format!(
            "{:?}: control {:#010x}, PUT {:#x}, GET {:#x}",
            self.clase,
            regs.leer32(self.registro_control()),
            self.avisado * 4,
            self.leido(regs) * 4
        )
    }
}

/// Un canal que solo coloca (el puntero, o el plano superpuesto de EVO): se
/// maneja escribiendo sus registros.
pub struct Cursor {
    generacion: Generacion,
    clase: Clase,
    abierto: bool,
}

impl Cursor {
    pub fn nuevo(generacion: Generacion, clase: Clase) -> Cursor {
        Cursor { generacion, clase, abierto: false }
    }

    fn clase(&self) -> Clase {
        self.clase
    }

    fn registro_control(&self) -> usize {
        let (c, _) = self.generacion.indices(self.clase());
        match self.generacion {
            Generacion::NvDisplay => 0x61_04e0 + c * 4,
            _ => 0x61_0490 + c * 0x10,
        }
    }

    fn quieto(&self, regs: &Registros) -> Result<(), Fallo> {
        let (c, _) = self.generacion.indices(self.clase());
        let control = self.registro_control();
        let (registro, mascara, esperado) = match self.generacion {
            Generacion::NvDisplay => (0x61_0664 + (c - 1) * 4, 0x0007_0000, 0x0004_0000),
            _ => (control, 0x0003_0000, 0x0001_0000),
        };
        espera::bits("el canal del puntero no arranca", 2_000_000, mascara, esperado, || regs.leer32(registro))?;
        Ok(())
    }

    pub fn abrir(&mut self, regs: &Registros) -> Result<(), Fallo> {
        if self.abierto {
            return Ok(());
        }
        regs.escribir32(self.registro_control(), 0x0000_0001);
        self.quieto(regs)?;
        self.abierto = true;
        Ok(())
    }

    /// Mueve el puntero; vale en el acto.
    pub fn mover(&self, regs: &Registros, x: i32, y: i32) {
        if !self.abierto {
            return;
        }
        let area = self.generacion.area(self.clase());
        let punto = (x.clamp(-32768, 32767) as u32 & 0xffff) | (y.clamp(-32768, 32767) as u32 & 0xffff) << 16;
        let (posicion, aplicar, orden) = match self.generacion {
            Generacion::NvDisplay => (0x208, 0x200, 1),
            _ => (0x84, 0x80, 0),
        };
        // `FREE`: lugar en la cola del canal.
        if !espera::hasta(2_000, || regs.leer32(area + 0x08) & 0x3f >= 2) {
            return;
        }
        regs.escribir32(area + posicion, punto);
        regs.escribir32(area + aplicar, orden);
    }

    pub fn cerrar(&mut self, regs: &Registros) -> Result<(), Fallo> {
        if !self.abierto {
            return Ok(());
        }
        self.abierto = false;
        let control = self.registro_control();
        match self.generacion {
            Generacion::NvDisplay => {
                regs.cambiar32(control, 0x10, 0x10);
                let r = self.quieto(regs);
                regs.cambiar32(control, 0x01, 0);
                r
            }
            _ => {
                regs.cambiar32(control, 0x01, 0);
                espera::bits("el canal del puntero no se apaga", 2_000_000, 0x0003_0000, 0, || regs.leer32(control))?;
                Ok(())
            }
        }
    }
}
