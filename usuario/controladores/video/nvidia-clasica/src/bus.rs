//! Los pines con los que se habla con la placa y con los monitores: señales GPIO,
//! I²C a mano por los pines DDC y los canales AUX de DisplayPort. Registros:
//! datos de hardware de nouveau y envytools (I-091).

use alloc::format;

use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, espera};
use pantalla::canal_aux::{Aux, Contestacion};
use pantalla::ddc::{Datos, Ddc, Tramo};

use crate::bios::dcb::{Gpio, Puerto};
use crate::chip::{Chip, Familia};

// --- GPIO -------------------------------------------------------------------------------

/// El registro de control de cada línea (GF119 en adelante).
const GPIO_LINEA: usize = 0x00_d610;
/// Aplica los cambios de las líneas.
const GPIO_APLICAR: usize = 0x00_d604;

fn linea(l: u8) -> usize {
    GPIO_LINEA + usize::from(l & 0x3f) * 4
}

/// Pone la señal en su estado lógico `estado`.
pub fn gpio_poner(regs: &Registros, g: &Gpio, estado: bool) {
    let logica = g.logica[usize::from(estado)];
    let (entrada, nivel) = (logica & 2 != 0, logica & 1 != 0);
    let datos = u32::from(!entrada) << 13 | u32::from(nivel) << 12;
    regs.cambiar32(linea(g.linea), 0x3000, datos);
    regs.cambiar32(GPIO_APLICAR, 1, 1);
}

/// ¿La señal está activa?
pub fn gpio_activo(regs: &Registros, g: &Gpio) -> bool {
    let nivel = regs.leer32(linea(g.linea)) & 0x4000 != 0;
    nivel == (g.logica[1] & 1 != 0)
}

/// Deja la señal como la pone el arranque de la placa: nivel inicial y
/// selecciones de entrada y salida.
pub fn gpio_reiniciar(regs: &Registros, g: &Gpio) {
    gpio_poner(regs, g, g.inicial);
    regs.cambiar32(linea(g.linea), 0xff, u32::from(g.seleccion_salida));
    if let Some(entrada) = g.seleccion_entrada.checked_sub(1) {
        regs.cambiar32(0x00_d740 + usize::from(entrada) * 4, 0xff, u32::from(g.linea));
    }
}

/// Las líneas que cambiaron desde la última vez (una bajada y subida cuenta), en
/// una máscara. Sirve para los avisos cortos de DisplayPort.
pub fn gpio_cambios(regs: &Registros) -> u32 {
    let bajas = regs.leer32(0x00_dc00);
    let altas = regs.leer32(0x00_dc80);
    regs.escribir32(0x00_dc00, bajas);
    regs.escribir32(0x00_dc80, altas);
    ((bajas | bajas >> 16) & 0xffff) | ((altas | altas >> 16) & 0xffff) << 16
}

// --- Macros de pads compartidos ----------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ModoPad {
    I2c,
    Aux,
}

/// Elige si el macro de pads que comparten un I²C y un AUX habla uno u otro.
pub fn elegir_pad(regs: &Registros, chip: &Chip, puerto: &Puerto, modo: ModoPad) {
    let Some(pad) = puerto.compartido else { return };
    let base = if chip.familia >= Familia::Maxwell2 { 0x00_d970 } else { 0x00_e500 } + usize::from(pad) * 0x50;
    let valor = match modo {
        ModoPad::I2c => 0xc001,
        ModoPad::Aux => 0x0002,
    };
    regs.cambiar32(base, 0xc003, valor);
    regs.cambiar32(base + 0x0c, 1, 0);
}

// --- I²C --------------------------------------------------------------------------------

/// Medio periodo del reloj: unos 100 kHz.
const MEDIO_US: u64 = 5;
/// Cuánto puede estirar el reloj un esclavo.
const ESTIRAR_US: u64 = 2_200;

pub struct I2c<'a> {
    regs: &'a Registros,
    registro: usize,
}

impl<'a> I2c<'a> {
    pub fn nuevo(regs: &'a Registros, bus: u8) -> I2c<'a> {
        let registro = 0x00_d014 + usize::from(bus & 0x1f) * 0x20;
        // Las dos líneas sueltas y el control del puerto en manos del procesador.
        regs.escribir32(registro, 0x7);
        I2c { regs, registro }
    }

    fn scl(&self, alto: bool) {
        self.regs.cambiar32(self.registro, 1, u32::from(alto));
    }

    fn sda(&self, alto: bool) {
        self.regs.cambiar32(self.registro, 2, u32::from(alto) << 1);
    }

    fn lee_scl(&self) -> bool {
        self.regs.leer32(self.registro) & 0x10 != 0
    }

    fn lee_sda(&self) -> bool {
        self.regs.leer32(self.registro) & 0x20 != 0
    }

    fn pausa(&self) {
        espera::pausa_us(MEDIO_US);
    }

    /// Suelta el reloj y espera a que suba.
    fn subir_reloj(&self) -> Result<(), Fallo> {
        self.scl(true);
        espera::exigir("I²C: el reloj no sube", ESTIRAR_US, || self.lee_scl())?;
        self.pausa();
        Ok(())
    }

    fn inicio(&self) -> Result<(), Fallo> {
        self.sda(true);
        self.subir_reloj()?;
        if !self.lee_sda() {
            // Un esclavo quedó a medio byte: se le dan relojes hasta que suelte.
            for _ in 0..9 {
                self.scl(false);
                self.pausa();
                self.subir_reloj()?;
                if self.lee_sda() {
                    break;
                }
            }
        }
        self.sda(false);
        self.pausa();
        self.scl(false);
        self.pausa();
        Ok(())
    }

    fn parada(&self) {
        self.sda(false);
        self.pausa();
        let _ = self.subir_reloj();
        self.sda(true);
        self.pausa();
    }

    fn bit_fuera(&self, bit: bool) -> Result<(), Fallo> {
        self.sda(bit);
        self.pausa();
        self.subir_reloj()?;
        self.scl(false);
        Ok(())
    }

    fn bit_dentro(&self) -> Result<bool, Fallo> {
        self.sda(true);
        self.pausa();
        self.subir_reloj()?;
        let bit = self.lee_sda();
        self.scl(false);
        Ok(bit)
    }

    /// Manda un byte; `true` si lo aceptan.
    fn byte_fuera(&self, b: u8) -> Result<bool, Fallo> {
        for i in (0..8).rev() {
            self.bit_fuera(b >> i & 1 != 0)?;
        }
        Ok(!self.bit_dentro()?)
    }

    fn byte_dentro(&self, seguir: bool) -> Result<u8, Fallo> {
        let mut b = 0;
        for _ in 0..8 {
            b = b << 1 | u8::from(self.bit_dentro()?);
        }
        self.bit_fuera(!seguir)?;
        Ok(b)
    }

    fn tramos(&self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        for t in tramos {
            self.inicio()?;
            let lee = matches!(t.datos, Datos::Leer(_));
            if !self.byte_fuera(t.direccion << 1 | u8::from(lee))? {
                return Err(Fallo::ausente(&format!("I²C: nadie contesta en la dirección {:#04x}", t.direccion)));
            }
            match &mut t.datos {
                Datos::Escribir(bytes) => {
                    for &b in bytes.iter() {
                        if !self.byte_fuera(b)? {
                            return Err(Fallo::nuevo(
                                Causa::Rechazado,
                                format!("I²C {:#04x}: rechaza un byte", t.direccion),
                            ));
                        }
                    }
                }
                Datos::Leer(destino) => {
                    let n = destino.len();
                    for (i, d) in destino.iter_mut().enumerate() {
                        *d = self.byte_dentro(i + 1 < n)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Ddc for I2c<'_> {
    fn transferir(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        let r = self.tramos(tramos);
        self.parada();
        r
    }
}

// --- AUX --------------------------------------------------------------------------------

/// Un canal AUX. GM200 cambió de sitio los registros.
pub struct CanalAux<'a> {
    regs: &'a Registros,
    base: usize,
    nuevo: bool,
}

impl<'a> CanalAux<'a> {
    pub fn nuevo(regs: &'a Registros, chip: &Chip, canal: u8) -> CanalAux<'a> {
        let nuevo = chip.familia >= Familia::Maxwell2;
        let primero = if nuevo { 0x00_d930 } else { 0x00_e4c0 };
        CanalAux { regs, base: primero + usize::from(canal & 0x0f) * 0x50, nuevo }
    }

    // Desplazamientos dentro del canal: datos de salida (+0), de entrada (+0x10),
    // dirección (+0x20), control (+0x24), estado (+0x28) y DPCD solo (+0x38).
    fn control(&self) -> usize {
        self.base + 0x24
    }

    fn soltar(&self) {
        let mascara = if self.nuevo { 0x0071_0000 } else { 0x0031_0000 };
        self.regs.cambiar32(self.control(), mascara, 0);
        if self.nuevo {
            self.regs.cambiar32(self.base + 0x38, 0x0001_0000, 0x0001_0000);
        }
    }

    /// Pide el canal: lo comparten el controlador, la PMU y el hardware.
    fn tomar(&self) -> Result<(), Fallo> {
        let (ocupado, dueno, mascara) =
            if self.nuevo { (0x0701_0000, 0x0700_0000, 0x0070_0000) } else { (0x0301_0000, 0x0300_0000, 0x0030_0000) };
        espera::bits("AUX: el canal no queda libre", 1_000, ocupado, 0, || self.regs.leer32(self.control()))?;
        self.regs.cambiar32(self.control(), mascara, 0x0010_0000);
        let tomado =
            espera::bits("AUX: no entrega el canal", 1_000, dueno, 0x0100_0000, || self.regs.leer32(self.control()));
        if let Err(f) = tomado {
            self.soltar();
            return Err(f);
        }
        Ok(())
    }

    fn una(&self, tipo: u8, direccion: u32, escribir: &[u8], leer: &mut [u8]) -> Result<Contestacion, Fallo> {
        let estado = self.base + 0x28;
        // Bit 28: hay algo enchufado.
        if self.regs.leer32(estado) & 0x1000_0000 == 0 {
            return Err(Fallo::ausente("AUX: no hay nada enchufado"));
        }
        if self.nuevo {
            self.regs.cambiar32(self.base + 0x38, 0x0001_0000, 0);
        }
        let lee = tipo & 1 != 0;
        let largo = if lee { leer.len() } else { escribir.len() }.min(16);
        if !lee {
            let mut palabras = [0u8; 16];
            palabras[..largo].copy_from_slice(&escribir[..largo]);
            for i in 0..4 {
                let p = [palabras[i * 4], palabras[i * 4 + 1], palabras[i * 4 + 2], palabras[i * 4 + 3]];
                self.regs.escribir32(self.base + i * 4, u32::from_le_bytes(p));
            }
        }
        let mut control = self.regs.leer32(self.control()) & !0x0001_f1ff;
        control |= u32::from(tipo & 0x0f) << 12;
        // Con 0 bytes la transacción es solo la dirección (bit 8).
        control |= if largo == 0 { 0x100 } else { largo as u32 - 1 };
        self.regs.escribir32(self.base + 0x20, direccion);
        self.regs.escribir32(self.control(), 0x8000_0000 | control);
        self.regs.escribir32(self.control(), control);
        self.regs.escribir32(self.control(), 0x0001_0000 | control);
        espera::bits("AUX: la transacción no termina", 2_000, 0x0001_0000, 0, || self.regs.leer32(self.control()))?;
        let st = self.regs.leer32(estado);
        if st & 0x100 != 0 {
            return Err(Fallo::plazo(&format!("AUX {direccion:#07x}: el monitor no contesta (estado {st:#010x})")));
        }
        if st & 0xe00 != 0 {
            return Err(Fallo::protocolo(format!("AUX {direccion:#07x}: error de recepción (estado {st:#010x})")));
        }
        let codigo = ((st >> 16) & 0x0f) as u8;
        let bytes = if lee {
            let n = ((st & 0x1f) as usize).min(largo);
            let mut palabras = [0u8; 16];
            for i in 0..4 {
                palabras[i * 4..i * 4 + 4]
                    .copy_from_slice(&self.regs.leer32(self.base + 0x10 + i * 4).to_le_bytes());
            }
            leer[..n].copy_from_slice(&palabras[..n]);
            n
        } else {
            largo
        };
        Ok(Contestacion { codigo, bytes })
    }
}

impl Aux for CanalAux<'_> {
    fn transaccion(&mut self, tipo: u8, direccion: u32, escribir: &[u8], leer: &mut [u8]) -> Result<Contestacion, Fallo> {
        self.tomar()?;
        let r = self.una(tipo, direccion, escribir, leer);
        self.soltar();
        r
    }
}
