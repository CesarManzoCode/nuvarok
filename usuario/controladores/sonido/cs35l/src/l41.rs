//! CS35L41 sin el programa de su DSP: el sonido entra por el enlace y va
//! directo al conversor, con ganancia fija. El equipo lo describe en su `_DSD`
//! o, si no, está en la tabla por `_SUB` de `datos.rs`.
//!
//! Hay dos montajes: detrás de un códec de HD Audio (`CSC3551`, `CLSA0100/1`),
//! con un I²S siempre a 48 kHz, y colgado del DSP de la máquina (`CSC3541`,
//! `CLSA3541`), donde el reloj, el formato y la ranura los dice la topología y
//! cada amplificador es su propio aparato con su `_DSD`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::Fallo;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::sonido::{CodecSonido, Enlace, EnlaceDigital, EnlaceI2s, FormatoI2s, Novedad, Punto, TipoEnlace};
use controlador::familias::{Comun, Reanudacion};

use crate::{Registros32, datos, dormir_ms, propiedad, reinicio_dsd, tomar_linea};

const DEVID: u32 = 0x0000_0000;
const REVID: u32 = 0x0000_0004;
const OTPID: u32 = 0x0000_0010;
const REINICIO: u32 = 0x0000_0020;
const CLAVE_PRUEBA: u32 = 0x0000_0040;
const OTP_MEM0: u32 = 0x0000_0400;
const PWR_CTRL1: u32 = 0x0000_2014;
const PWR_CTRL2: u32 = 0x0000_2018;
const PROTECCION: u32 = 0x0000_2034;
const PADS_GPIO: u32 = 0x0000_242c;
const PLL_RELOJ: u32 = 0x0000_2c04;
const RELOJ_GLOBAL: u32 = 0x0000_2c0c;
const MONITOR_FS: u32 = 0x0000_2d10;
const SP_FORMATO: u32 = 0x0000_4808;
const SP_ALTA_Z: u32 = 0x0000_480c;
const SP_BITS_RX: u32 = 0x0000_4840;
const DAC_FUENTE: u32 = 0x0000_4c00;
const GPIO2_CTRL1: u32 = 0x0001_100c;
const BST_PICO: u32 = 0x0000_3808;
const BST_COEFICIENTES: u32 = 0x0000_3810;
const BST_PENDIENTE: u32 = 0x0000_3814;
const SP_ENABLES: u32 = 0x0000_4800;
const SP_RANURAS_RX: u32 = 0x0000_4820;
const DSP1_RX1_SRC: u32 = 0x0000_4c40;
const DSP1_RX2_SRC: u32 = 0x0000_4c44;
const IRQ1_STATUS1: u32 = 0x0001_0010;
const IRQ1_STATUS3: u32 = 0x0001_0018;
const IRQ1_STATUS4: u32 = 0x0001_001c;
const GPIO1_CTRL1: u32 = 0x0001_1008;
const DSP1_CCM: u32 = 0x02bc_1000;

/// Vueltas de 1 ms que se espera un bit del aparato.
const VUELTAS: u32 = 100;
const PALABRAS_OTP: usize = 32;
const ORDEN_REINICIO: u32 = 0x5a00_0000;
const ID_CS35L41: u32 = 0x35a40;
const ID_CS35L41R: u32 = 0x35b40;
const OTP_ARRANCADO: u32 = 0x02;
const OTP_CON_ERROR: u32 = 0x8000_0000;
const ENCENDIDO_LISTO: u32 = 0x0100_0000;
const APAGADO_LISTO: u32 = 0x0080_0000;

/// Frecuencia de muestreo y su código en `GLOBAL_CLK_CTRL`.
const FRECUENCIAS_FS: &[(u32, u32)] = &[
    (8000, 0x11), (11025, 0x09), (12000, 0x01), (16000, 0x12), (22050, 0x0a), (24000, 0x02), (32000, 0x13),
    (44100, 0x0b), (48000, 0x03), (88200, 0x0c), (96000, 0x04), (176400, 0x0d), (192000, 0x05),
];
/// (reloj de bit, código de `REFCLK_FREQ`, ventanas del monitor de trama).
const RELOJES: &[(u32, u32, u32, u32)] = &[
    (256_000, 0x0f, 292, 484), (384_000, 0x11, 196, 324), (512_000, 0x12, 148, 244), (705_600, 0x13, 100, 164),
    (768_000, 0x15, 100, 164), (1_024_000, 0x17, 76, 124), (1_411_200, 0x19, 52, 84), (1_536_000, 0x1b, 52, 84),
    (2_048_000, 0x1d, 40, 64), (2_822_400, 0x1f, 28, 44), (3_072_000, 0x21, 28, 44), (4_096_000, 0x24, 22, 34),
    (5_644_800, 0x26, 16, 24), (6_144_000, 0x28, 16, 24), (12_288_000, 0x33, 0x10, 0x24), (24_576_000, 0x3b, 0x10, 0x24),
];

/// (bit en `IRQ1_STATUS1`, bit que lo suelta en `PROTECCION`, es del refuerzo, qué pasó).
const AVERIAS: &[(u32, u32, bool, &str)] = &[
    (0x8000_0000, 0x02, false, "cortocircuito en la salida del amplificador"),
    (0x0000_0100, 0x04, true, "cortocircuito en la bobina del refuerzo"),
    (0x0000_0040, 0x08, true, "sobretensión del refuerzo"),
    (0x0000_0080, 0x10, true, "tensión baja del refuerzo"),
    (0x0000_8000, 0x20, false, "aviso de temperatura alta"),
    (0x0002_0000, 0x40, false, "sobretemperatura"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refuerzo {
    /// Bobina (nH), corriente de pico (mA) y condensador (µF).
    Interno(u32, u32, u32),
    Externo,
    /// Externo sin la línea que corta su tensión (CLSA0100): no se puede dormir.
    ExternoFijo,
}

/// Lo que el equipo dice de este amplificador.
struct Cableado {
    /// 0 izquierdo, 1 derecho, 2 central (mezcla).
    posicion: u32,
    refuerzo: Refuerzo,
    /// Recurso GPIO (contando solo los GPIO) y línea que lo reinician.
    reinicio: Option<(usize, usize)>,
    /// Lo del amplificador colgado del DSP de la máquina; `None` detrás de HD
    /// Audio.
    plataforma: Option<Plataforma>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Pin {
    invertido: bool,
    salida: bool,
    funcion: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Plataforma {
    gpio1: Pin,
    gpio2: Pin,
    /// `cirrus,asp-sdout-hiz`.
    alta_z: Option<u32>,
}

struct Amplificador {
    regs: Registros32,
    cableado: Cableado,
    /// Se guarda para que la línea siga siendo nuestra y en alto.
    linea: Option<Box<dyn LineaGpio>>,
    revision: u32,
    sonando: bool,
    callado: bool,
    diario: Vec<String>,
    fallos: Vec<String>,
}

impl Amplificador {
    fn clave(&self, abrir: bool) -> Result<(), Fallo> {
        let (a, b) = if abrir { (0x55, 0xaa) } else { (0xcc, 0x33) };
        self.regs.escribir(CLAVE_PRUEBA, a)?;
        self.regs.escribir(CLAVE_PRUEBA, b)
    }

    /// Reinicio por programa, identidad, correcciones, recortes de fábrica,
    /// refuerzo, pines y canal. Queda callado y apagado.
    fn preparar_chip(&mut self) -> Result<(), Fallo> {
        dormir_ms(2);
        self.regs.escribir(REINICIO, ORDEN_REINICIO)?;
        dormir_ms(2);
        self.regs.esperar(IRQ1_STATUS4, OTP_ARRANCADO, VUELTAS, "cargar su memoria de fábrica")?;
        if self.regs.leer(IRQ1_STATUS3)? & OTP_CON_ERROR != 0 {
            return Err(Fallo::protocolo("el CS35L41 dice que su memoria de fábrica está dañada"));
        }
        let id = self.regs.leer(DEVID)?;
        self.revision = self.regs.leer(REVID)?;
        let esperado = if self.revision & 0x0f & 1 != 0 { ID_CS35L41R } else { ID_CS35L41 };
        if id != esperado {
            return Err(Fallo::protocolo(format!("identificador {:#x} con revisión {:#x}: no es un CS35L41", id, self.revision)));
        }
        let errata = match self.revision {
            0xa0 => datos::ERRATA_A0,
            0xb0 => datos::ERRATA_B0,
            0xb2 => datos::ERRATA_B2,
            otra => return Err(Fallo::no_soportado(&format!("la revisión {:#x} del CS35L41", otra))),
        };
        self.clave(true)?;
        let r = self.regs.secuencia(errata).and_then(|_| self.regs.escribir(DSP1_CCM, 0)).and_then(|_| self.recortes());
        let cerrada = self.clave(false);
        r?;
        cerrada?;
        self.regs.secuencia(datos::CALLAR)?;
        self.refuerzo()?;
        match self.cableado.plataforma {
            // Las ranuras van con el enlace.
            Some(p) => self.pines_de_plataforma(&p),
            None => {
                self.pines()?;
                self.regs.cambiar(SP_RANURAS_RX, 0x3f, if self.cableado.posicion == 1 { 1 } else { 0 })
            }
        }
    }

    /// GPIO1 y GPIO2 como los dice el `_DSD`.
    fn pines_de_plataforma(&self, p: &Plataforma) -> Result<(), Fallo> {
        for (registro, pin, mascara, desplazamiento) in
            [(GPIO1_CTRL1, p.gpio1, 0x0003_0000, 16), (GPIO2_CTRL1, p.gpio2, 0x0700_0000, 24)]
        {
            let valor = u32::from(pin.invertido) << 12 | u32::from(!pin.salida) << 31;
            self.regs.cambiar(registro, 0x8000_1000, valor)?;
            if let Some(f) = pin.funcion {
                self.regs.cambiar(PADS_GPIO, mascara, f.wrapping_shl(desplazamiento))?;
            }
        }
        Ok(())
    }

    /// El puerto serie como lo dice el enlace que armó la tarjeta.
    fn configurar_enlace(&self, enlace: &Enlace) -> Result<(), Fallo> {
        let EnlaceDigital::I2s(i2s) = enlace.digital else {
            return Err(Fallo::no_soportado("el CS35L41 de este equipo va por I²S y la tarjeta le dio otro enlace"));
        };
        let EnlaceI2s { formato, bits_ranura, reloj_bit_hz, codec_amo, .. } = i2s;
        let tipo = match formato {
            FormatoI2s::I2s => 2,
            FormatoI2s::DspA => 0,
            otro => return Err(Fallo::no_soportado(&format!("el formato {:?} en el CS35L41", otro))),
        };
        let ancho = u32::from(bits_ranura);
        if !matches!(ancho, 16 | 24 | 32) {
            return Err(Fallo::no_soportado(&format!("ranuras de {} bits en el CS35L41", ancho)));
        }
        let frecuencia = enlace.formato.frecuencia;
        let Some((_, fs)) = FRECUENCIAS_FS.iter().find(|(f, _)| *f == frecuencia) else {
            return Err(Fallo::no_soportado(&format!("{} Hz en el CS35L41", frecuencia)));
        };
        let Some((_, codigo, fs1, fs2)) = RELOJES.iter().find(|r| r.0 == reloj_bit_hz) else {
            return Err(Fallo::no_soportado(&format!("un reloj de bit de {} Hz en el CS35L41", reloj_bit_hz)));
        };
        // Si los relojes los pone el amplificador, es maestro de bit y de trama.
        let amo = if codec_amo { 0x11 } else { 0 };
        self.regs.cambiar(SP_FORMATO, 0xff00_0000 | 0x0700 | 0x55, ancho << 24 | tipo << 8 | amo)?;
        self.regs.cambiar(RELOJ_GLOBAL, 0x1f, *fs)?;
        self.regs.cambiar(SP_BITS_RX, 0x3f, enlace.formato.bits.min(ancho))?;
        // El PLL toma el reloj de bit (fuente 0); se cambia en lazo abierto.
        let querido = codigo << 5 | 0x10;
        if self.regs.leer(PLL_RELOJ)? & (0x0800 | 0x07e0 | 0x10 | 0x07) != querido {
            self.regs.cambiar(PLL_RELOJ, 0x0800, 0x0800)?;
            self.regs.cambiar(PLL_RELOJ, 0x07e0, codigo << 5)?;
            self.regs.cambiar(PLL_RELOJ, 0x10, 0)?;
            self.regs.cambiar(PLL_RELOJ, 0x07, 0)?;
            self.regs.cambiar(PLL_RELOJ, 0x0800, 0)?;
            self.regs.cambiar(PLL_RELOJ, 0x10, 0x10)?;
        }
        self.regs.escribir(MONITOR_FS, fs1 | (fs2 << 12 & 0x00ff_f800))?;
        // El izquierdo oye la ranura 0 y el derecho la 1.
        let ranuras = if self.cableado.posicion == 1 { 1 } else { 1 << 8 };
        self.regs.cambiar(SP_RANURAS_RX, 0x3f3f, ranuras)
    }

    /// Los recortes de fábrica van empaquetados bit a bit en la memoria OTP.
    fn recortes(&self) -> Result<(), Fallo> {
        let id = self.regs.leer(OTPID)?;
        let Some((_, mapa)) = datos::MAPAS.iter().find(|(i, _)| *i == id) else {
            return Err(Fallo::no_soportado(&format!("el mapa de memoria de fábrica {:#x} del CS35L41", id)));
        };
        let mut memoria = [0u32; PALABRAS_OTP];
        let mut registro = OTP_MEM0;
        for p in memoria.iter_mut() {
            *p = self.regs.leer(registro)?;
            registro = registro.saturating_add(4);
        }
        // Todos los mapas empiezan en el bit 16 de la palabra 2.
        let mut bit: usize = 2 * 32 + 16;
        for (destino, desplazamiento, bits) in mapa.iter() {
            let bits = u32::from(*bits);
            let palabra = |i: usize| u64::from(memoria.get(i).copied().unwrap_or(0));
            let dos = palabra(bit / 32) | (palabra(bit / 32 + 1) << 32);
            let ancho = if bits >= 32 { u32::MAX } else { (1u32 << bits) - 1 };
            let valor = (dos >> (bit % 32)) as u32 & ancho;
            bit = bit.saturating_add(bits as usize);
            if *destino != 0 {
                let d = u32::from(*desplazamiento);
                self.regs.cambiar(*destino, ancho.wrapping_shl(d), valor.wrapping_shl(d))?;
            }
        }
        Ok(())
    }

    fn refuerzo(&self) -> Result<(), Fallo> {
        match self.cableado.refuerzo {
            Refuerzo::Interno(bobina, pico, condensador) => {
                let l: usize = match bobina {
                    1000 => 0,
                    1200 => 1,
                    1500 => 2,
                    2200 => 3,
                    otra => return Err(Fallo::protocolo(format!("bobina del refuerzo de {} nH: no se admite", otra))),
                };
                let c: usize = match condensador {
                    0..=19 => 0,
                    20..=50 => 1,
                    51..=100 => 2,
                    101..=200 => 3,
                    _ => 4,
                };
                if !(1600..=4500).contains(&pico) {
                    return Err(Fallo::protocolo(format!("corriente de pico del refuerzo de {} mA: fuera de 1600-4500", pico)));
                }
                let k = |t: &[[u8; 5]; 4]| t.get(l).and_then(|f| f.get(c)).copied().map(u32::from);
                let (Some(k1), Some(k2), Some(pendiente)) = (k(&datos::K1), k(&datos::K2), datos::PENDIENTE.get(l).copied()) else {
                    return Err(Fallo::protocolo("no hay coeficientes para ese refuerzo"));
                };
                self.regs.cambiar(BST_COEFICIENTES, 0xffff, k1 | (k2 << 8))?;
                self.regs.cambiar(BST_PENDIENTE, 0xff03, (u32::from(pendiente) << 8) | l as u32)?;
                self.regs.cambiar(BST_PICO, 0x7f, (pico - 1600) / 50 + 0x10)?;
                self.regs.cambiar(PWR_CTRL2, 0x30, 0x20)
            }
            Refuerzo::Externo | Refuerzo::ExternoFijo => {
                self.regs.escribir(GPIO1_CTRL1, 0x0000_0001)?;
                self.regs.secuencia(datos::DE_REINICIO_A_SEGURO)?;
                self.regs.cambiar(PWR_CTRL2, 0x30, 0)
            }
        }
    }

    /// GPIO1: salida que corta la tensión del refuerzo externo, o sin uso.
    fn pines(&self) -> Result<(), Fallo> {
        let con_interruptor = self.cableado.refuerzo == Refuerzo::Externo;
        let entrada = if con_interruptor { 0 } else { 0x8000_0000 };
        self.regs.cambiar(GPIO1_CTRL1, 0x8000_1000, entrada)?;
        if self.cableado.refuerzo != Refuerzo::ExternoFijo {
            self.regs.cambiar(PADS_GPIO, 0x0003_0000, if con_interruptor { 1 << 16 } else { 0 })?;
        }
        Ok(())
    }

    fn activo(&self, encender: bool) -> Result<(), Fallo> {
        let ahora = self.regs.leer(PWR_CTRL1)? & 1 != 0;
        if ahora == encender {
            return Ok(());
        }
        let (bit, que) = if encender { (ENCENDIDO_LISTO, "encenderse (¿llega el reloj del enlace?)") } else { (APAGADO_LISTO, "apagarse") };
        if let Refuerzo::Interno(..) = self.cableado.refuerzo {
            self.regs.cambiar(PWR_CTRL1, 1, u32::from(encender))?;
            let r = self.regs.esperar(IRQ1_STATUS1, bit, VUELTAS, que);
            self.regs.escribir(IRQ1_STATUS1, bit)?;
            return r;
        }
        let (antes, despues) = if encender {
            (datos::DE_SEGURO_A_ACTIVO, datos::DE_SEGURO_A_ACTIVO_FIN)
        } else {
            (datos::DE_ACTIVO_A_SEGURO, datos::DE_ACTIVO_A_SEGURO_FIN)
        };
        let r = self
            .regs.secuencia(antes)
            .and_then(|_| self.regs.esperar(IRQ1_STATUS1, bit, VUELTAS, que))
            .and_then(|_| self.regs.escribir(IRQ1_STATUS1, bit))
            .and_then(|_| self.regs.secuencia(despues));
        // Al encender, la clave queda abierta hasta aquí; al apagar, el final la cierra.
        if encender || r.is_err() {
            let cerrada = self.clave(false);
            return r.and(cerrada);
        }
        r
    }

    /// Lee las averías que quedaron retenidas, las anota y las suelta.
    fn soltar_averias(&mut self) -> Result<(), Fallo> {
        let estado = self.regs.leer(IRQ1_STATUS1)?;
        for (bit, suelta, del_refuerzo, que) in AVERIAS {
            if estado & bit == 0 {
                continue;
            }
            self.fallos.push(format!("CS35L41: {}", que));
            let interno = *del_refuerzo && matches!(self.cableado.refuerzo, Refuerzo::Interno(..));
            if interno {
                self.regs.cambiar(PWR_CTRL2, 0x30, 0)?;
            }
            self.regs.escribir(IRQ1_STATUS1, *bit)?;
            self.regs.escribir(PROTECCION, 0)?;
            self.regs.cambiar(PROTECCION, *suelta, *suelta)?;
            self.regs.cambiar(PROTECCION, *suelta, 0)?;
            if interno {
                self.regs.cambiar(PWR_CTRL2, 0x30, 0x20)?;
            }
        }
        Ok(())
    }

    fn ganancia(&self) -> Result<(), Fallo> {
        self.regs.secuencia(if self.callado { datos::CALLAR } else { datos::SONAR })
    }

    fn sonar(&mut self) -> Result<(), Fallo> {
        if self.sonando {
            return Ok(());
        }
        self.sonando = true;
        match self.cableado.plataforma {
            Some(p) => {
                self.regs.escribir(DAC_FUENTE, 0x08)?;
                if let Some(z) = p.alta_z.filter(|z| *z <= 3) {
                    self.regs.cambiar(SP_ALTA_Z, 0x03, z)?;
                }
            }
            None => {
                self.regs.secuencia(datos::CONFIGURACION)?;
                self.regs.secuencia(datos::SIN_DSP)?;
            }
        }
        let central = self.cableado.posicion == 2;
        self.regs.escribir(SP_ENABLES, 0x0001_0000 | if central { 0x0002_0000 } else { 0 })?;
        self.regs.escribir(DSP1_RX1_SRC, 0x08)?;
        self.regs.escribir(DSP1_RX2_SRC, if central { 0x09 } else { 0x08 })?;
        self.regs.cambiar(PWR_CTRL2, 1, 1)?;
        if self.cableado.refuerzo == Refuerzo::Externo {
            self.regs.escribir(GPIO1_CTRL1, 0x0000_8001)?;
        }
        let encendido = self.activo(true);
        self.ganancia()?;
        encendido
    }

    fn parar(&mut self) -> Result<(), Fallo> {
        if !self.sonando {
            return Ok(());
        }
        self.sonando = false;
        self.regs.secuencia(datos::CALLAR)?;
        let apagado = self.activo(false);
        self.regs.cambiar(PWR_CTRL2, 1, 0)?;
        if self.cableado.refuerzo == Refuerzo::Externo {
            self.regs.escribir(GPIO1_CTRL1, 0x0000_0001)?;
        }
        self.soltar_averias()?;
        apagado
    }
}

impl Comun for Amplificador {
    fn describir(&self) -> String {
        format!(
            "amplificador CS35L41 en I²C {:#04x}, revisión {:#x}, altavoz {}, refuerzo {}\n",
            self.regs.i2c.direccion(),
            self.revision,
            match self.cableado.posicion {
                0 => "izquierdo",
                1 => "derecho",
                _ => "central",
            },
            match self.cableado.refuerzo {
                Refuerzo::Interno(..) => "interno",
                Refuerzo::Externo | Refuerzo::ExternoFijo => "externo",
            },
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if let Err(f) = self.parar() {
            notas.push(format!("CS35L41 al dormir: {}", f));
        }
        if self.cableado.refuerzo == Refuerzo::Externo {
            // Deja el refuerzo externo en su estado seguro antes de perder la corriente.
            if let Err(f) = self.regs.escribir(GPIO1_CTRL1, 0x0000_0001).and_then(|_| self.regs.secuencia(datos::A_SEGURO_PARA_REINICIO)) {
                notas.push(format!("CS35L41 al dormir: {}", f));
            }
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        if self.cableado.refuerzo == Refuerzo::ExternoFijo {
            notas.push(String::from("CS35L41: este equipo no permite reiniciarlo al despertar"));
            return Ok(Reanudacion { retomado: false, perdidas: 0, notas });
        }
        if let Some(l) = &self.linea {
            l.escribir(true)?;
        }
        self.sonando = false;
        self.preparar_chip()?;
        notas.push(String::from("CS35L41: reiniciado y configurado"));
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl CodecSonido for Amplificador {
    fn enlace(&self) -> TipoEnlace {
        TipoEnlace::I2s
    }

    fn es_amplificador(&self) -> bool {
        true
    }

    fn puntos(&self) -> Vec<Punto> {
        Vec::new()
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.fijar_volumen(punto, volumen, silencio)
    }

    fn conectar(&mut self, _punto: u32, enlace: &Enlace) -> Result<(), Fallo> {
        if self.cableado.plataforma.is_some() && !self.sonando {
            self.configurar_enlace(enlace)?;
        }
        self.sonar()
    }

    fn desconectar(&mut self, _punto: u32) -> Result<(), Fallo> {
        self.parar()
    }

    /// La ganancia es fija: el volumen lo pone el conversor del códec y aquí
    /// solo se calla.
    fn fijar_volumen(&mut self, _punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.callado = silencio || volumen == 0;
        if self.sonando {
            self.ganancia()?;
        }
        Ok(None)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        Vec::new()
    }
}

/// Cableado según el `_DSD` del firmware. `None` si no trae el de Cirrus.
fn del_firmware(acpi: &dyn AparatoAcpi, direccion: u16) -> Result<Option<Cableado>, Fallo> {
    let Some(indices) = propiedad(acpi, "cirrus,dev-index")? else {
        return Ok(None);
    };
    let Some(i) = indices.iter().position(|d| *d == u64::from(direccion)) else {
        return Err(Fallo::protocolo(format!("cirrus,dev-index no nombra la dirección {:#x}", direccion)));
    };
    let de = |nombre: &str| -> Result<Option<u64>, Fallo> { Ok(propiedad(acpi, nombre)?.and_then(|v| v.get(i).copied())) };
    let exigida = |nombre: &str| -> Result<u64, Fallo> {
        de(nombre)?.ok_or_else(|| Fallo::protocolo(format!("el _DSD no dice {} del amplificador {}", nombre, i)))
    };
    let posicion = u32::try_from(exigida("cirrus,speaker-position")?).unwrap_or(2).min(2);
    let medida = |nombre: &str| -> Result<u32, Fallo> { Ok(de(nombre)?.and_then(|v| u32::try_from(v).ok()).unwrap_or(0)) };
    let (bobina, pico, condensador) =
        (medida("cirrus,boost-ind-nanohenry")?, medida("cirrus,boost-peak-milliamp")?, medida("cirrus,boost-cap-microfarad")?);
    let refuerzo = if bobina > 0 || pico > 0 || condensador > 0 { Refuerzo::Interno(bobina, pico, condensador) } else { Refuerzo::Externo };
    Ok(Some(Cableado { posicion, refuerzo, reinicio: reinicio_dsd(acpi, i)?, plataforma: None }))
}

/// El amplificador colgado del DSP: propiedades sueltas en el `_DSD` de su
/// aparato y la posición en su `_UID` (0 y 2 izquierdos, 1 y 3 derechos).
fn de_plataforma(acpi: &dyn AparatoAcpi) -> Result<Cableado, Fallo> {
    let de = |nombre: &str| -> Result<Option<u32>, Fallo> {
        Ok(propiedad(acpi, nombre)?.and_then(|v| v.first().copied()).and_then(|v| u32::try_from(v).ok()))
    };
    let hay = |nombre: &str| -> Result<bool, Fallo> { Ok(propiedad(acpi, nombre)?.is_some()) };
    if hay("cirrus,shared-boost-active")? || hay("cirrus,shared-boost-passive")? {
        return Err(Fallo::no_soportado("el CS35L41 con el refuerzo compartido entre amplificadores"));
    }
    let tipo = de("cirrus,boost-type")?.unwrap_or(0);
    let refuerzo = match tipo {
        0 => {
            let exigida = |nombre: &str| -> Result<u32, Fallo> {
                de(nombre)?.ok_or_else(|| Fallo::protocolo(format!("el _DSD del amplificador no dice {}", nombre)))
            };
            Refuerzo::Interno(
                exigida("cirrus,boost-ind-nanohenry")?,
                exigida("cirrus,boost-peak-milliamp")?,
                exigida("cirrus,boost-cap-microfarad")?,
            )
        }
        1 => Refuerzo::Externo,
        otro => return Err(Fallo::no_soportado(&format!("el refuerzo de tipo {} del CS35L41", otro))),
    };
    let pin = |n: u8| -> Result<Pin, Fallo> {
        Ok(Pin {
            invertido: hay(&format!("cirrus,gpio{}-polarity-invert", n))?,
            salida: hay(&format!("cirrus,gpio{}-output-enable", n))?,
            funcion: de(&format!("cirrus,gpio{}-src-select", n))?,
        })
    };
    let plataforma = Plataforma { gpio1: pin(1)?, gpio2: pin(2)?, alta_z: de("cirrus,asp-sdout-hiz")? };
    let posicion = u32::from(acpi.uid().bytes().next_back().is_some_and(|c| c.is_ascii_digit() && (c - b'0') % 2 == 1));
    Ok(Cableado { posicion, refuerzo, reinicio: reinicio_dsd(acpi, 0)?, plataforma: Some(plataforma) })
}

fn cableado(acpi: &dyn AparatoAcpi, direccion: u16) -> Result<Cableado, Fallo> {
    let orden = usize::from(direccion != 0x40);
    let hid = acpi.hid();
    if hid == "CSC3541" || hid == "CLSA3541" {
        return de_plataforma(acpi);
    }
    if hid == "CLSA0100" || hid == "CLSA0101" {
        let refuerzo = if hid == "CLSA0100" { Refuerzo::ExternoFijo } else { Refuerzo::Externo };
        return Ok(Cableado { posicion: orden as u32, refuerzo, reinicio: Some((0, 0)), plataforma: None });
    }
    let sub = match acpi.tiene("_SUB") {
        true => match acpi.evaluar("_SUB", &[])? {
            Valor::Texto(t) => Some(t),
            _ => None,
        },
        false => None,
    };
    let equipo = sub.as_deref().and_then(|s| datos::EQUIPOS.iter().find(|e| e.sub.eq_ignore_ascii_case(s)));
    let Some(e) = equipo else {
        return del_firmware(acpi, direccion)?.ok_or_else(|| {
            Fallo::no_soportado(&format!(
                "este equipo (_SUB {}) no describe sus amplificadores CS35L41 y no está en la tabla",
                sub.as_deref().unwrap_or("sin _SUB")
            ))
        });
    };
    // Con 3 o 4 van en 0x40..0x43; con 2, el primero en 0x40 y el segundo en otra.
    let i = if e.cuantos > 2 { usize::from(direccion.saturating_sub(0x40)) } else { orden };
    let Some(posicion) = e.canales.get(i).copied() else {
        return Err(Fallo::protocolo(format!("dirección {:#x} fuera de los {} amplificadores del equipo", direccion, e.cuantos)));
    };
    let refuerzo = match e.interno {
        Some((l, p, c)) => Refuerzo::Interno(u32::from(l), u32::from(p), u32::from(c)),
        None => Refuerzo::Externo,
    };
    let reinicio = match e.reinicio {
        Some(n) => Some((usize::from(n), 0)),
        None => reinicio_dsd(acpi, i)?,
    };
    Ok(Cableado { posicion: u32::from(posicion), refuerzo, reinicio, plataforma: None })
}

pub fn arrancar(i2c: Box<dyn AparatoI2c>) -> Result<Box<dyn CodecSonido>, Fallo> {
    let Some(acpi) = i2c.acpi() else {
        return Err(Fallo::ausente("el aparato del ACPI del amplificador"));
    };
    let cableado = cableado(acpi, i2c.direccion())?;
    let mut diario = Vec::new();
    let linea = tomar_linea(acpi, cableado.reinicio, &mut diario);
    let mut a = Amplificador {
        regs: Registros32 { i2c },
        cableado,
        linea,
        revision: 0,
        sonando: false,
        callado: false,
        diario,
        fallos: Vec::new(),
    };
    a.preparar_chip()?;
    Ok(Box::new(a))
}
