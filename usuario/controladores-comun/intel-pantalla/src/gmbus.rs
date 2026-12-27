//! El I²C del monitor (DDC): por el controlador GMBUS y, si este no termina,
//! por los pines GPIO a mano (`pantalla::ddc::Ddc`).
//!
//! En las plataformas que lo piden (SPT, CNP, Broxton) quien llama apaga antes
//! el recorte de reloj del GMBUS y lo vuelve a poner después.

use alloc::format;

use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};
use pantalla::ddc::{Datos, Ddc, Tramo};

/// Dónde está GMBUS0 según la plataforma: en el propio chip (gen 4 sin PCH),
/// en el PCH (Ironlake en adelante) o en la zona de pantalla de Valleyview y
/// Cherryview.
pub const GMBUS0_CHIP: usize = 0x5100;
pub const GMBUS0_PCH: usize = 0xc_5100;
pub const GMBUS0_VLV: usize = 0x18_5100;

const GMBUS1: usize = 0x04;
const GMBUS2: usize = 0x08;
const GMBUS3: usize = 0x0c;
const GMBUS4: usize = 0x10;

const BORRAR_INT: u32 = 1 << 31;
const LISTO_SW: u32 = 1 << 30;
const CICLO_ESPERA: u32 = 1 << 25;
const CICLO_PARAR: u32 = 4 << 25;
const LARGO_DESPLAZA: u32 = 16;

const EN_ESPERA: u32 = 1 << 14;
const LISTO_HW: u32 = 1 << 11;
const SIN_RESPUESTA: u32 = 1 << 10;
const ACTIVO: u32 = 1 << 9;

/// Lo más que se pide en un ciclo (el campo de gen 4 a 8 tiene 9 bits).
const MAXIMO: usize = 256;
const PLAZO_US: u64 = 50_000;

/// Los pines de GMBUS de las generaciones 4 a 8 (pares de «GMBUS0»).
pub mod pin {
    pub const SSC: u8 = 1;
    pub const VGA: u8 = 2;
    pub const PANEL: u8 = 3;
    /// En Cherryview el 3 es el DDC del puerto D.
    pub const PUERTO_D_CHV: u8 = 3;
    pub const PUERTO_C: u8 = 4;
    pub const PUERTO_B: u8 = 5;
    pub const PUERTO_D: u8 = 6;
}

/// El registro GPIO de los pines de un par de GMBUS en gen 4 a 8, para el
/// respaldo a mano. `gmbus0` es el registro GMBUS0 de la plataforma.
pub fn gpio_gen4(gmbus0: usize, par: u8) -> Option<usize> {
    let n = match par {
        pin::SSC => 1,
        pin::VGA => 0,
        pin::PANEL => 2,
        pin::PUERTO_C => 3,
        pin::PUERTO_B => 4,
        pin::PUERTO_D => 5,
        _ => return None,
    };
    Some(registro_gpio(gmbus0, n))
}

/// El registro de control del GPIO número `n` (0 = GPIOA).
pub fn registro_gpio(gmbus0: usize, n: usize) -> usize {
    gmbus0 - 0xf0 + 4 * n
}

/// Un par de pines del controlador GMBUS.
pub struct Gmbus<'a> {
    pub regs: &'a Registros,
    /// Registro GMBUS0 de la plataforma.
    pub base: usize,
    pub par: u8,
    /// Registro GPIO de esos pines, para cuando el controlador no responde.
    pub gpio: Option<usize>,
}

impl Gmbus<'_> {
    fn r(&self, d: usize) -> usize {
        self.base + d
    }

    fn esperar(&self, que: u32, nombre: &str) -> Result<(), Fallo> {
        let mut estado = 0;
        let bien = espera::hasta(PLAZO_US, || {
            estado = self.regs.leer32(self.r(GMBUS2));
            estado & (que | SIN_RESPUESTA) != 0
        });
        if estado == u32::MAX {
            return Err(Fallo::ausente("el GMBUS"));
        }
        if estado & SIN_RESPUESTA != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("GMBUS par {}: nadie contesta ({}, {:#010x})", self.par, nombre, estado)));
        }
        if !bien {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("GMBUS par {}: {} no llegó ({:#010x})", self.par, nombre, estado)));
        }
        Ok(())
    }

    fn inactivo(&self) -> bool {
        espera::hasta(10_000, || self.regs.leer32(self.r(GMBUS2)) & ACTIVO == 0)
    }

    /// Borra el error y deja el controlador quieto.
    fn limpiar(&self) {
        let _ = self.inactivo();
        self.regs.escribir32(self.r(GMBUS1), BORRAR_INT);
        self.regs.escribir32(self.r(GMBUS1), 0);
        self.regs.escribir32(self.base, 0);
    }

    fn ciclo(&self, direccion: u8, largo: usize, lee: bool) {
        let orden = CICLO_ESPERA
            | (largo as u32) << LARGO_DESPLAZA
            | u32::from(direccion) << 1
            | u32::from(lee)
            | LISTO_SW;
        self.regs.escribir32(self.r(GMBUS1), orden);
    }

    fn escribir_tramo(&self, direccion: u8, datos: &[u8]) -> Result<(), Fallo> {
        let palabra = |t: &[u8]| {
            let mut p = [0u8; 4];
            p[..t.len()].copy_from_slice(t);
            u32::from_le_bytes(p)
        };
        for parte in datos.chunks(MAXIMO).chain(datos.is_empty().then_some(datos)) {
            let mut trozos = parte.chunks(4);
            self.regs.escribir32(self.r(GMBUS3), trozos.next().map_or(0, palabra));
            self.ciclo(direccion, parte.len(), false);
            for t in trozos {
                self.regs.escribir32(self.r(GMBUS3), palabra(t));
                self.esperar(LISTO_HW, "el lugar para más datos")?;
            }
            self.esperar(EN_ESPERA, "el fin de la escritura")?;
        }
        Ok(())
    }

    fn leer_tramo(&self, direccion: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        for parte in destino.chunks_mut(MAXIMO) {
            self.ciclo(direccion, parte.len(), true);
            for t in parte.chunks_mut(4) {
                self.esperar(LISTO_HW, "los datos leídos")?;
                let p = self.regs.leer32(self.r(GMBUS3)).to_le_bytes();
                let l = t.len();
                t.copy_from_slice(&p[..l]);
            }
            self.esperar(EN_ESPERA, "el fin de la lectura")?;
        }
        Ok(())
    }

    fn una_vez(&self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        // Velocidad de 100 kHz.
        self.regs.escribir32(self.base, u32::from(self.par));
        self.regs.escribir32(self.r(GMBUS4), 0);
        for t in tramos.iter_mut() {
            match &mut t.datos {
                Datos::Escribir(d) => self.escribir_tramo(t.direccion, d)?,
                Datos::Leer(d) => self.leer_tramo(t.direccion, d)?,
            }
        }
        self.regs.escribir32(self.r(GMBUS1), CICLO_PARAR | LISTO_SW);
        if !self.inactivo() {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("GMBUS par {}: no quedó inactivo al parar", self.par)));
        }
        self.regs.escribir32(self.base, 0);
        Ok(())
    }
}

impl Ddc for Gmbus<'_> {
    fn transferir(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        let mut resultado = self.una_vez(tramos);
        if resultado.as_ref().is_err_and(|f| f.causa == Causa::Rechazado) {
            // Hay adaptadores pasivos que no contestan la primera vez.
            self.limpiar();
            resultado = self.una_vez(tramos);
        }
        let Err(f) = resultado else { return Ok(()) };
        self.limpiar();
        match self.gpio {
            Some(gpio) if f.causa == Causa::PlazoVencido => {
                GpioI2c { regs: self.regs, registro: gpio }.transferir(tramos).map_err(|g| {
                    Fallo::nuevo(g.causa, format!("{}; a mano por el GPIO {:#x}: {}", f.texto, gpio, g.texto))
                })
            }
            _ => Err(f),
        }
    }
}

// --- A mano -------------------------------------------------------------------------------

const RELOJ_DIR_MASCARA: u32 = 1 << 0;
const RELOJ_SALIDA: u32 = 1 << 1;
const RELOJ_VAL_MASCARA: u32 = 1 << 2;
const RELOJ_ENTRADA: u32 = 1 << 4;
const RELOJ_SIN_RESISTENCIA: u32 = 1 << 5;
const DATO_DIR_MASCARA: u32 = 1 << 8;
const DATO_SALIDA: u32 = 1 << 9;
const DATO_VAL_MASCARA: u32 = 1 << 10;
const DATO_ENTRADA: u32 = 1 << 12;
const DATO_SIN_RESISTENCIA: u32 = 1 << 13;

/// Medio periodo: unos 50 kHz, que aceptan los monitores lentos.
const MEDIO_US: u64 = 10;
/// Lo que un esclavo puede estirar el reloj.
const ESTIRADO_US: u64 = 2_200;

/// Un par de pines movido a mano: reloj y dato en colector abierto.
pub struct GpioI2c<'a> {
    pub regs: &'a Registros,
    pub registro: usize,
}

impl GpioI2c<'_> {
    fn conservar(&self) -> u32 {
        self.regs.leer32(self.registro) & (RELOJ_SIN_RESISTENCIA | DATO_SIN_RESISTENCIA)
    }

    /// Línea en alto = soltarla (entrada); en bajo = salida en 0.
    fn poner(&self, mascara_dir: u32, salida: u32, mascara_val: u32, alto: bool) {
        let bits = if alto { mascara_dir } else { mascara_dir | salida | mascara_val };
        self.regs.escribir32(self.registro, self.conservar() | bits);
        self.regs.asentar(self.registro);
    }

    fn reloj(&self, alto: bool) {
        self.poner(RELOJ_DIR_MASCARA, RELOJ_SALIDA, RELOJ_VAL_MASCARA, alto);
    }

    fn dato(&self, alto: bool) {
        self.poner(DATO_DIR_MASCARA, DATO_SALIDA, DATO_VAL_MASCARA, alto);
    }

    fn lee_dato(&self) -> bool {
        self.regs.leer32(self.registro) & DATO_ENTRADA != 0
    }

    /// Suelta el reloj y espera a que el esclavo lo deje subir.
    fn subir_reloj(&self) -> Result<(), Fallo> {
        self.reloj(true);
        if !espera::hasta(ESTIRADO_US, || self.regs.leer32(self.registro) & RELOJ_ENTRADA != 0) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("I²C por GPIO {:#x}: el reloj quedó abajo", self.registro)));
        }
        espera::pausa_us(MEDIO_US);
        Ok(())
    }

    fn inicio(&self) -> Result<(), Fallo> {
        self.dato(true);
        espera::pausa_us(MEDIO_US);
        self.subir_reloj()?;
        self.dato(false);
        espera::pausa_us(MEDIO_US);
        self.reloj(false);
        Ok(())
    }

    fn parada(&self) {
        self.dato(false);
        espera::pausa_us(MEDIO_US);
        let _ = self.subir_reloj();
        self.dato(true);
        espera::pausa_us(MEDIO_US);
    }

    fn bit(&self, alto: bool) -> Result<bool, Fallo> {
        self.dato(alto);
        espera::pausa_us(MEDIO_US);
        self.subir_reloj()?;
        let leido = self.lee_dato();
        self.reloj(false);
        Ok(leido)
    }

    /// Manda un byte; `true` si lo aceptaron.
    fn enviar(&self, byte: u8) -> Result<bool, Fallo> {
        for n in (0..8).rev() {
            self.bit(byte >> n & 1 != 0)?;
        }
        Ok(!self.bit(true)?)
    }

    fn recibir(&self, ultimo: bool) -> Result<u8, Fallo> {
        let mut byte = 0u8;
        for _ in 0..8 {
            byte = byte << 1 | u8::from(self.bit(true)?);
        }
        // El maestro no acepta el último.
        self.bit(ultimo)?;
        Ok(byte)
    }

    fn todos(&self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        let nadie = |d: u8| Fallo::nuevo(Causa::Rechazado, format!("I²C por GPIO: nadie contesta en {:#04x}", d));
        for t in tramos.iter_mut() {
            let lee = matches!(t.datos, Datos::Leer(_));
            self.inicio()?;
            if !self.enviar(t.direccion << 1 | u8::from(lee))? {
                return Err(nadie(t.direccion));
            }
            match &mut t.datos {
                Datos::Escribir(d) => {
                    for &b in d.iter() {
                        if !self.enviar(b)? {
                            return Err(nadie(t.direccion));
                        }
                    }
                }
                Datos::Leer(d) => {
                    let n = d.len();
                    for (i, b) in d.iter_mut().enumerate() {
                        *b = self.recibir(i + 1 == n)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Ddc for GpioI2c<'_> {
    fn transferir(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        let r = self.todos(tramos);
        self.parada();
        r
    }
}
