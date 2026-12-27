//! La forma discreta: cada línea GPIO de `_CRS` es una alimentación, el reloj,
//! el reinicio o una luz, según lo dice su `_DSM`. Sin línea de reloj, el
//! reloj se enciende por otro `_DSM`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::modulo::Diario;
use controlador::{Fallo, espera, fallo::Con};

/// `79234640-9e10-4fea-a5c1-b5aa8b19756f`, en el orden de bytes del ACPI.
const DSM_LINEAS: [u8; 16] =
    [0x40, 0x46, 0x23, 0x79, 0x10, 0x9e, 0xea, 0x4f, 0xa5, 0xc1, 0xb5, 0xaa, 0x8b, 0x19, 0x75, 0x6f];
/// `82c0d13a-78c5-4244-9bb1-eb8b539a8d11`.
const DSM_RELOJ: [u8; 16] =
    [0x3a, 0xd1, 0xc0, 0x82, 0xc5, 0x78, 0x44, 0x42, 0x9b, 0xb1, 0xeb, 0x8b, 0x53, 0x9a, 0x8d, 0x11];

// Qué es cada línea (byte 0 de lo que contesta `_DSM`).
const REINICIO: u8 = 0x00;
const APAGADO: u8 = 0x01;
const DESTELLO: u8 = 0x02;
const ENERGIA_1: u8 = 0x08;
const ENERGIA: u8 = 0x0b;
const RELOJ: u8 = 0x0c;
const LUZ_PRIVACIDAD: u8 = 0x0d;
const DOVDD: u8 = 0x0f;
const AVDD: u8 = 0x10;
const DVDD: u8 = 0x11;
const APRETON: u8 = 0x12;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Papel {
    Alimentacion,
    Reloj,
    Reinicio,
    Luz,
}

struct Linea {
    linea: Box<dyn LineaGpio>,
    papel: Papel,
    tipo: u8,
    /// El nivel con el que el sensor anda (o la luz alumbra).
    encendido: bool,
}

pub struct Discreta {
    acpi: Box<dyn AparatoAcpi>,
    lineas: Vec<Linea>,
    /// Cuál reloj de imagen es, y si se gobierna por `_DSM`.
    reloj: u8,
    reloj_dsm: bool,
    reloj_hz: u32,
}

/// El selector de frecuencia del `_DSM` del reloj: 1 es 19,2 MHz; 24 MHz es 0
/// donde el campo tiene un bit (Tiger, Jasper, Alder y Raptor Lake) y 3 donde
/// tiene dos (Meteor Lake en adelante).
fn selector_de_frecuencia(hz: u32) -> u64 {
    if hz != 24_000_000 {
        return 1;
    }
    let eax = core::arch::x86_64::__cpuid(1).eax;
    let familia = eax >> 8 & 0xf;
    let modelo = (eax >> 4 & 0xf) | (eax >> 12 & 0xf0);
    let un_bit = familia == 6 && matches!(modelo, 0x8c | 0x8d | 0x9c | 0x97 | 0x9a | 0xbe | 0xb7 | 0xba | 0xbf);
    if un_bit { 0 } else { 3 }
}

impl Discreta {
    pub fn abrir(acpi: Box<dyn AparatoAcpi>, reloj: u8, diario: &mut Diario) -> Result<Discreta, Fallo> {
        let mut lineas = Vec::new();
        // La función 1 es la cuenta; desde la 2, una por línea.
        let mut funcion = 2u64;
        for (n, recurso) in acpi.recursos()?.iter().enumerate() {
            if !matches!(recurso, Recurso::Gpio { .. }) {
                continue;
            }
            let Ok(Valor::Entero(v)) = acpi.dsm(DSM_LINEAS, 0, funcion, Valor::Paquete(Vec::new())) else {
                diario.avisar(format!("la línea GPIO del recurso {n} no está descrita en su _DSM"));
                continue;
            };
            funcion += 1;
            let tipo = v as u8;
            let encendido = (v >> 24) as u8 != 0;
            let papel = match tipo {
                REINICIO | APAGADO => Papel::Reinicio,
                ENERGIA_1 | ENERGIA | DOVDD | AVDD | DVDD | APRETON => Papel::Alimentacion,
                RELOJ => Papel::Reloj,
                LUZ_PRIVACIDAD | DESTELLO => Papel::Luz,
                _ => {
                    diario.anotar(format!("línea de tipo {tipo:#04x}: no se usa"));
                    continue;
                }
            };
            let linea = acpi.gpio(n, 0).con(&format!("la línea de tipo {tipo:#04x}"))?;
            // Todo apagado hasta que se use.
            linea.escribir(!encendido).con(&format!("apagar la línea de tipo {tipo:#04x}"))?;
            diario.anotar(format!("línea de tipo {tipo:#04x}, encendida en {}", u8::from(encendido)));
            lineas.push(Linea { linea, papel, tipo, encendido });
        }
        let mascara = acpi.dsm(DSM_RELOJ, 0, 0, Valor::Paquete(Vec::new()));
        let reloj_dsm = !lineas.iter().any(|l| l.papel == Papel::Reloj)
            && matches!(&mascara, Ok(Valor::Bytes(b)) if b.first().is_some_and(|m| m & 2 != 0));
        if lineas.is_empty() {
            return Err(Fallo::protocolo("el INT3472 no describe ninguna línea"));
        }
        Ok(Discreta { acpi, lineas, reloj, reloj_dsm, reloj_hz: 0 })
    }

    pub fn describir(&self) -> String {
        format!(
            "líneas {:?}, reloj {} por _DSM: {}, {} Hz",
            self.lineas.iter().map(|l| l.tipo).collect::<Vec<_>>(),
            self.reloj,
            self.reloj_dsm,
            self.reloj_hz
        )
    }

    fn poner(&self, papel: Papel, si: bool) -> Result<(), Fallo> {
        for l in self.lineas.iter().filter(|l| l.papel == papel) {
            l.linea.escribir(l.encendido == si).con(&format!("la línea de tipo {:#04x}", l.tipo))?;
        }
        Ok(())
    }

    fn reloj(&self, si: bool) -> Result<(), Fallo> {
        if !self.reloj_dsm {
            return self.poner(Papel::Reloj, si);
        }
        let argumento = Valor::Paquete(alloc::vec![
            Valor::Entero(u64::from(self.reloj)),
            Valor::Entero(u64::from(si)),
            Valor::Entero(selector_de_frecuencia(self.reloj_hz)),
        ]);
        self.acpi.dsm(DSM_RELOJ, 0, 1, argumento).map(drop).con("encender el reloj del sensor por _DSM")
    }

    /// Alimentaciones, reloj y al final soltar el reinicio, con sus esperas.
    pub fn encender(&mut self, reloj_hz: u32) -> Result<(), Fallo> {
        self.reloj_hz = reloj_hz;
        self.poner(Papel::Alimentacion, true)?;
        // La alimentación por apretón de manos tarda hasta 200 ms.
        let espera_ms = if self.lineas.iter().any(|l| l.tipo == APRETON) { 200 } else { 2 };
        espera::pausa_ms(espera_ms);
        self.reloj(true)?;
        espera::pausa_ms(2);
        self.poner(Papel::Reinicio, true)?;
        espera::pausa_ms(10);
        Ok(())
    }

    pub fn apagar(&mut self) -> Result<(), Fallo> {
        // Se intenta todo aunque algo falle.
        let a = self.luz(false);
        let b = self.poner(Papel::Reinicio, false);
        let c = self.reloj(false);
        let d = self.poner(Papel::Alimentacion, false);
        espera::pausa_ms(2);
        a.and(b).and(c).and(d)
    }

    /// La luz de cámara en uso y el iluminador infrarrojo.
    pub fn luz(&mut self, si: bool) -> Result<(), Fallo> {
        self.poner(Papel::Luz, si)
    }
}
