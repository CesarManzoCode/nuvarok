//! Cirrus Logic CS35L56 y CS35L63: amplificador con DSP que arranca solo desde
//! su ROM. Por SoundWire, I²C o SPI; registros y valores de 32 bits.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::chip::{A_48K, Admite, CORRIENTES, Chip, DefPunto, Entorno, Escala, i2s, sin_reloj};

const DEVID: u32 = 0x0000;
const REVID: u32 = 0x0004;
const RELOJ_ASP: u32 = 0x4804;
const FORMATO_ASP: u32 = 0x4808;
const HABILITAR_ASP: u32 = 0x4800;
const PALABRA_ASP: u32 = 0x4840;
/// Buzón de órdenes al DSP: vuelve a cero cuando la orden se cumplió.
const BUZON: u32 = 0x1_1020;
const SONAR: u32 = 0x0b00_0001;
const PAUSAR: u32 = 0x0b00_0002;
const ARRANCADO: u32 = 2;

/// Frecuencias de reloj de bit que admite como referencia, con su código.
const RELOJES: &[(u32, u32)] = &[
    (128_000, 0x0c), (256_000, 0x0f), (384_000, 0x11), (512_000, 0x12), (768_000, 0x15), (1_024_000, 0x17),
    (1_500_000, 0x1a), (1_536_000, 0x1b), (2_000_000, 0x1c), (2_048_000, 0x1d), (2_400_000, 0x1e),
    (3_000_000, 0x20), (3_072_000, 0x21), (4_000_000, 0x23), (4_096_000, 0x24), (4_800_000, 0x25),
    (6_000_000, 0x27), (6_144_000, 0x28), (6_250_000, 0x29), (6_400_000, 0x2a), (8_000_000, 0x2e),
    (8_192_000, 0x2f), (9_600_000, 0x30), (12_000_000, 0x32), (12_288_000, 0x33), (13_500_000, 0x37),
    (19_200_000, 0x38), (22_579_200, 0x39), (24_576_000, 0x3b),
];

/// El volumen del usuario va en cuartos de dB con signo en los bits 15:6.
const VOLUMEN: Escala = Escala { cero: 400, minimo: 0, paso: 25 };

pub struct Cs35l56 {
    /// El CS35L63 mueve algunos controles del DSP.
    l63: bool,
    puntos: [DefPunto; 1],
}

impl Cs35l56 {
    pub fn nuevo(l63: bool) -> Cs35l56 {
        Cs35l56 { l63, puntos: [DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 1)] }
    }

    fn volumen_usuario(&self) -> u32 {
        if self.l63 { 0x0340_0028 } else { 0x0340_002c }
    }

    fn silencio_usuario(&self) -> u32 {
        if self.l63 { 0x0340_0020 } else { 0x0340_0024 }
    }

    fn estado_transductor(&self) -> u32 {
        if self.l63 { 0x0340_00f4 } else { 0x0340_0150 }
    }

    fn orden(&self, a: &Acceso, orden: u32) -> Result<(), Fallo> {
        a.escribir(BUZON, orden)?;
        a.hasta("el DSP del amplificador no atiende su buzón", BUZON, u32::MAX, 0, 100)?;
        Ok(())
    }
}

impl Chip for Cs35l56 {
    fn nombre(&self) -> String {
        String::from(if self.l63 { "CS35L63" } else { "CS35L56" })
    }

    fn puntos(&self) -> &[DefPunto] {
        &self.puntos
    }

    fn es_amplificador(&self) -> bool {
        true
    }

    fn admite(&self) -> Admite {
        if self.l63 { A_48K } else { CORRIENTES }
    }

    fn arrancar(&mut self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        // Tras salir del reinicio, el puerto de control tarda un poco.
        nv::hilo::dormir(Duracion::desde_ms(3));
        let revision = a.leer(REVID).con("leer la revisión del amplificador")? & 0xff;
        let estado = match (self.l63, revision) {
            (true, _) => 0x0280_3c04,
            (false, 0xb0) => 0x0280_21e0,
            (false, _) => 0x0280_3d20,
        };
        let mut arrancado = false;
        for _ in 0..250 {
            let v = a.leer(estado)?;
            if (ARRANCADO..0xffff).contains(&v) {
                arrancado = true;
                break;
            }
            nv::hilo::dormir(Duracion::desde_ms(1));
        }
        if !arrancado {
            return Err(Fallo::plazo("el DSP del amplificador no arranca desde su ROM"));
        }
        let id = a.leer(DEVID)? & 0x00ff_ffff;
        if !matches!(id, 0x35_a54 | 0x35_a56 | 0x35_a57 | 0x35_a630 | 0x35_a620) {
            return Err(Fallo::no_soportado(&format!("no es un CS35L56: identidad {:#x}", id)));
        }
        // El reinicio suave no borra estos dos.
        a.escribir(self.silencio_usuario(), 0)?;
        a.escribir(self.volumen_usuario(), 0)?;
        e.diario.anotar(format!(
            "revisión {:#x}; suena con el ajuste de la ROM: el firmware y la calibración de la máquina no se cargan",
            revision
        ));
        Ok(())
    }

    fn configurar(&mut self, a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
        if a.soundwire().is_some() {
            return Ok(());
        }
        let x = i2s(enlace)?;
        let Some(&(_, codigo)) = RELOJES.iter().find(|r| r.0 == x.reloj_bit_hz) else {
            return Err(sin_reloj("CS35L56", x, enlace.formato.frecuencia));
        };
        let formato = match x.formato {
            FormatoI2s::I2s => 2,
            FormatoI2s::DspA => 0,
            _ => return Err(Fallo::no_soportado("ese formato de trama en el CS35L56")),
        };
        a.cambiar(RELOJ_ASP, 0x3f, codigo)?;
        a.cambiar(FORMATO_ASP, 0xff00_0700, (u32::from(x.bits_ranura) << 24) | (formato << 8))?;
        a.cambiar(PALABRA_ASP, 0x3f, enlace.formato.bits)?;
        Ok(())
    }

    fn activar(&mut self, a: &Acceso, _punto: usize, si: bool, _e: &mut Entorno) -> Result<(), Fallo> {
        if a.soundwire().is_none() {
            a.cambiar(HABILITAR_ASP, 0x3_0000, if si { 0x3_0000 } else { 0 })?;
        }
        if si {
            self.orden(a, SONAR).con("encender el amplificador")?;
            a.hasta("el amplificador no llega a encendido", self.estado_transductor(), u32::MAX, 0, 100)?;
        } else {
            self.orden(a, PAUSAR).con("apagar el amplificador")?;
        }
        Ok(())
    }

    fn volumen(&mut self, a: &Acceso, _punto: usize, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let (crudo, decimas) = VOLUMEN.crudo(volumen);
        let cuartos = (crudo as i32 - VOLUMEN.cero) as u32;
        a.cambiar(self.volumen_usuario(), 0xffc0, (cuartos & 0x3ff) << 6)?;
        a.cambiar(self.silencio_usuario(), 0x1, u32::from(silencio || volumen == 0))?;
        Ok(Some(decimas))
    }

    fn registros_de_informe(&self) -> &[(&'static str, u32)] {
        &[("identidad", DEVID), ("revisión", REVID)]
    }
}
