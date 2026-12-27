//! El regulador TPS68470 de TI: su reloj, sus alimentaciones y sus líneas.
//! Cómo está cableado a cada sensor no lo dice el ACPI; se sabe por el `_HID`
//! del sensor en las máquinas conocidas.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::buses::i2c::AparatoI2c;
use controlador::modulo::Diario;
use controlador::{Fallo, espera, fallo::Con};

const PLAZO_MS: u32 = 100;

// Registros.
const POSTDIV2: u8 = 0x06;
const BOOSTDIV: u8 = 0x07;
const BUCKDIV: u8 = 0x08;
const PLLSWR: u8 = 0x09;
const XTALDIV: u8 = 0x0a;
const PLLDIV: u8 = 0x0b;
const POSTDIV: u8 = 0x0c;
const PLLCTL: u8 = 0x0d;
const CLKCFG1: u8 = 0x0f;
const CLKCFG2: u8 = 0x10;
const GPCTL0A: u8 = 0x14;
const SGPO: u8 = 0x22;
const GPDO: u8 = 0x27;
const VIOVAL: u8 = 0x3f;
const RESET: u8 = 0x50;
const REVID: u8 = 0xff;

/// Las líneas 0 a 6 son corrientes; 7 a 9 son las salidas para el segundo sensor.
const LINEAS_CORRIENTES: u8 = 7;
const MODO_SALIDA: u8 = 2;
const MODO_MASCARA: u8 = 3;
/// PLL con cristal y sus condensadores, todavía apagado.
const PLLCTL_BASE: u8 = 0xd0;

/// Una alimentación: registro del voltaje, registro y máscara de encendido.
#[derive(Clone, Copy)]
struct Riel {
    voltaje: u8,
    control: u8,
    mascara: u8,
}

const NUCLEO: Riel = Riel { voltaje: 0x42, control: 0x48, mascara: 0x01 };
const ANALOGICA: Riel = Riel { voltaje: 0x41, control: 0x47, mascara: 0x01 };
const MOTOR: Riel = Riel { voltaje: 0x3c, control: 0x44, mascara: 0x01 };
const VSIO: Riel = Riel { voltaje: 0x40, control: 0x43, mascara: 0x03 };
const AUX1: Riel = Riel { voltaje: 0x3d, control: 0x45, mascara: 0x01 };
const AUX2: Riel = Riel { voltaje: 0x3e, control: 0x46, mascara: 0x01 };

// Valores de los selectores de voltaje: el del núcleo es 900 mV + 25 mV·n y los
// demás 875 mV + 17,8 mV·n.
const V1_2_NUCLEO: u8 = 12;
const V1_213: u8 = 19;
const V1_8: u8 = 52;
const V2_815: u8 = 109;

struct Perfil {
    hid: &'static str,
    rieles: &'static [(Riel, u8)],
    /// Líneas que se ponen en alto para que el sensor ande.
    lineas: &'static [u8],
    /// El I²C del sensor pasa por el regulador (líneas 1 y 2 como entrada).
    puente: bool,
}

const PERFILES: &[Perfil] = &[
    // Surface Go: la trasera, la infrarroja.
    Perfil { hid: "INT347A", rieles: &[(VSIO, V1_8), (NUCLEO, V1_2_NUCLEO), (ANALOGICA, V2_815), (MOTOR, V2_815)], lineas: &[9, 7], puente: false },
    Perfil { hid: "INT347E", rieles: &[(VSIO, V1_8), (AUX1, V2_815), (AUX2, V1_8)], lineas: &[5], puente: false },
    // Dell Latitude 7212 y 5285.
    Perfil { hid: "INT3479", rieles: &[(VSIO, V1_8), (AUX1, V1_213), (AUX2, V1_8)], lineas: &[3, 4], puente: false },
    Perfil { hid: "INT3477", rieles: &[(VSIO, V1_8), (NUCLEO, V1_2_NUCLEO), (ANALOGICA, V2_815)], lineas: &[9, 7], puente: false },
    // MSI Prestige AI+ Evo.
    Perfil { hid: "OVTI5675", rieles: &[(VSIO, V1_8), (NUCLEO, V1_2_NUCLEO), (ANALOGICA, V2_815)], lineas: &[9], puente: true },
    // Plataforma de referencia Nova Lake.
    Perfil { hid: "OVTI13B1", rieles: &[(VSIO, V1_8), (NUCLEO, V1_2_NUCLEO), (ANALOGICA, V2_815), (MOTOR, V2_815)], lineas: &[9], puente: true },
];

pub struct Tps {
    i2c: Box<dyn AparatoI2c>,
    revision: u8,
    encendido: Option<&'static Perfil>,
}

impl Tps {
    pub fn abrir(i2c: Box<dyn AparatoI2c>, diario: &mut Diario) -> Result<Tps, Fallo> {
        let mut t = Tps { i2c, revision: 0, encendido: None };
        t.preparar()?;
        diario.anotar(format!("TPS68470 revisión {:#04x}", t.revision));
        Ok(t)
    }

    fn leer(&self, registro: u8) -> Result<u8, Fallo> {
        self.i2c.leer_registro(registro, PLAZO_MS).con(&format!("leer el registro {registro:#04x} del TPS68470"))
    }

    fn escribir(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.i2c.escribir_registro(registro, valor, PLAZO_MS).con(&format!("escribir el registro {registro:#04x} del TPS68470"))
    }

    fn cambiar(&self, registro: u8, mascara: u8, valor: u8) -> Result<(), Fallo> {
        let v = self.leer(registro)?;
        self.escribir(registro, v & !mascara | valor & mascara)
    }

    /// Reinicio por programa y la alimentación de entrada y salida, que queda puesta.
    pub fn preparar(&mut self) -> Result<(), Fallo> {
        self.encendido = None;
        self.escribir(RESET, 0xff)?;
        self.revision = self.leer(REVID)?;
        self.escribir(VIOVAL, V1_8)
    }

    pub fn describir(&self) -> String {
        format!("TPS68470 {:#04x}, {}", self.revision, self.encendido.map_or("sin sensor encendido", |p| p.hid))
    }

    /// El reloj: divisores para la frecuencia, salidas y PLL.
    fn reloj(&self, hz: u32) -> Result<(), Fallo> {
        let (xtal, pll, buck, boost) = match hz {
            19_200_000 => (170, 32, 2, 3),
            20_000_000 => (170, 40, 3, 4),
            24_000_000 => (170, 80, 4, 8),
            _ => return Err(Fallo::no_soportado(&format!("un reloj de {hz} Hz en el TPS68470"))),
        };
        for (registro, valor) in [
            (BOOSTDIV, boost),
            (BUCKDIV, buck),
            (PLLSWR, 0x03),
            (XTALDIV, xtal),
            (PLLDIV, pll),
            (POSTDIV, 1),
            (POSTDIV2, 1),
            (CLKCFG2, 0x05),
            (PLLCTL, PLLCTL_BASE),
            // Las dos salidas, encendidas.
            (CLKCFG1, 0x0a),
        ] {
            self.escribir(registro, valor)?;
        }
        self.cambiar(PLLCTL, 0x01, 0x01)?;
        // El bit de enganche no dice nada: se esperan 4 ms.
        espera::pausa_ms(5);
        Ok(())
    }

    fn linea(&self, n: u8, alto: bool) -> Result<(), Fallo> {
        let (registro, bit) = if n < LINEAS_CORRIENTES { (GPDO, n) } else { (SGPO, n - LINEAS_CORRIENTES) };
        self.cambiar(registro, 1 << bit, if alto { 1 << bit } else { 0 })?;
        if n < LINEAS_CORRIENTES {
            self.cambiar(GPCTL0A + 2 * n, MODO_MASCARA, MODO_SALIDA)?;
        }
        Ok(())
    }

    pub fn encender(&mut self, hid: &str, reloj_hz: u32) -> Result<(), Fallo> {
        let perfil = PERFILES
            .iter()
            .find(|p| p.hid == hid)
            .ok_or_else(|| Fallo::no_soportado(&format!("el sensor {hid} con TPS68470: no se sabe cómo está cableado")))?;
        self.encendido = Some(perfil);
        if perfil.puente {
            for n in [1u8, 2] {
                self.cambiar(GPCTL0A + 2 * n, MODO_MASCARA, 0)?;
            }
        }
        for &n in perfil.lineas {
            self.linea(n, false)?;
        }
        // El regulador del núcleo necesita el PLL andando: el reloj va primero.
        self.reloj(reloj_hz)?;
        for &(riel, selector) in perfil.rieles {
            self.escribir(riel.voltaje, selector)?;
            self.cambiar(riel.control, riel.mascara, riel.mascara)?;
        }
        espera::pausa_ms(2);
        for &n in perfil.lineas {
            self.linea(n, true)?;
        }
        espera::pausa_ms(10);
        Ok(())
    }

    pub fn apagar(&mut self) -> Result<(), Fallo> {
        let Some(perfil) = self.encendido.take() else { return Ok(()) };
        let mut primero = Ok(());
        for &n in perfil.lineas {
            primero = primero.and(self.linea(n, false));
        }
        for &(riel, _) in perfil.rieles.iter().rev() {
            primero = primero.and(self.cambiar(riel.control, riel.mascara, 0));
        }
        primero = primero.and(self.cambiar(PLLCTL, 0x01, 0));
        primero.and(self.escribir(CLKCFG1, 0))
    }
}
