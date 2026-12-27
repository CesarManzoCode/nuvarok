//! Sensores de movimiento y de luz: acelerómetros y giróscopos (KXCJK/KXTJ,
//! BMI120/160, MPU/ICM, LSM6DS y LIS3DH/LIS2DH12) y luz ambiente (CM32181,
//! LTR, AL3010, AL3320A, TSL2583), proximidad (LTR501/559 y VCNL4000/4010/4020/4040/4200)
//! y campo magnético (AK8963, AK8975, AK09911, AK09912,
//! AK09916 y AK09918) por I²C, y el sensor de
//! luz del ACPI (ACPI0008), y el concentrador de sensores HID.
//!
//! Cada uno se pone en una escala fija, se lee cuando se pide y se apaga al
//! suspender o soltar. Los ejes salen como los da el chip.

#![no_std]
#![no_main]

extern crate alloc;

mod concentrador;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, Lectura, Magnitud, Novedad, Parte, Plataforma, Sensor, Suceso, Vector,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::{AparatoModulo, Diario};
use biblioteca::interfaz::Paquete;
use controlador::{Avisos, Causa, Contexto, Fallo, Regla, espera};

const KXCJK: u64 = 1;
const BMI160: u64 = 2;
const MPU: u64 = 3;
const LSM6: u64 = 4;
const LIS3: u64 = 5;
const CM32181: u64 = 6;
const LTR: u64 = 7;
const AL3010: u64 = 8;
const AL3320A: u64 = 9;
const TSL2583: u64 = 10;
const ALS_ACPI: u64 = 11;
const LTR_PROXIMIDAD: u64 = 12;
const VCNL: u64 = 13;
const AK89: u64 = 14;
const AK09911: u64 = 15;
const AK09912: u64 = 16;
const AK8963: u64 = 17;
// El 18 es el concentrador.
const AK09916: u64 = 19;
const AK09918: u64 = 20;
const VCNL4040: u64 = 21;
const VCNL4200: u64 = 22;

/// Cuentas desde las que hay algo cerca: la décima parte del fondo. Los chips
/// no dan milímetros; la medida depende del vidrio de cada equipo.
const CERCA_LTR: u16 = 0x7ff / 10;
const CERCA_VCNL: u16 = u16::MAX / 10;

const fn r(id: &str, chip: u64) -> Regla {
    Regla::acpi(id).dato(chip)
}

controlador::modulo! {
    nombre: "ctl-plataforma-movimiento-luz",
    familia: Plataforma,
    reglas: &[
        r("KIOX0008", KXCJK), r("KIOX0009", KXCJK), r("KIOX000A", KXCJK), r("KIOX010A", KXCJK), r("KIOX020A", KXCJK),
        r("KXCJ1008", KXCJK), r("KXCJ1013", KXCJK), r("KXCJ9000", KXCJK), r("KXJ2109", KXCJK), r("KXTJ1009", KXCJK),
        r("BMI0120", BMI160), r("BMI0160", BMI160), r("bosch,bmi120", BMI160), r("bosch,bmi160", BMI160),
        r("INVN6500", MPU), r("invensense,mpu6050", MPU), r("invensense,mpu6500", MPU), r("invensense,mpu9250", MPU),
        r("invensense,icm20608", MPU),
        r("st,lsm6ds3", LSM6), r("st,lsm6ds3h", LSM6), r("st,lsm6dsl", LSM6), r("st,lsm6dsm", LSM6), r("st,lsm6dso", LSM6),
        r("SMO8840", LIS3), r("st,lis3dh-accel", LIS3), r("st,lis2dh12-accel", LIS3),
        r("CPLM3218", CM32181), r("capella,cm32181", CM32181), r("capella,cm3218", CM32181),
        r("LTER0301", LTR), r("LTER0303", LTR), r("liteon,ltr301", LTR), r("liteon,ltr303", LTR), r("liteon,ltr329", LTR),
        r("liteon,ltr501", LTR_PROXIMIDAD), r("liteon,ltr559", LTR_PROXIMIDAD),
        r("vishay,vcnl4000", VCNL), r("vishay,vcnl4010", VCNL), r("vishay,vcnl4020", VCNL),
        r("vishay,vcnl4040", VCNL4040), r("vishay,vcnl4200", VCNL4200),
        r("AK8963", AK8963), r("AK8975", AK89), r("asahi-kasei,ak8963", AK8963), r("asahi-kasei,ak8975", AK89),
        r("AK09911", AK09911), r("AK009911", AK09911), r("AKM9911", AK09911), r("asahi-kasei,ak09911", AK09911),
        r("AK09912", AK09912), r("asahi-kasei,ak09912", AK09912),
        r("AK09916", AK09916), r("asahi-kasei,ak09916", AK09916), r("AK09918", AK09918), r("asahi-kasei,ak09918", AK09918),
        r("dynaimage,al3010", AL3010), r("dynaimage,al3320a", AL3320A), r("amstaos,tsl2583", TSL2583),
        r("ACPI0008", ALS_ACPI),
        Regla::usb_hid_sensores().dato(CONCENTRADOR),
        r("hid-pagina/0020", CONCENTRADOR),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// El concentrador de sensores HID.
const CONCENTRADOR: u64 = 18;

const PLAZO: u32 = 200;
const AVISO: u32 = 1;
const AUSENCIAS: u8 = 3;

enum Bus {
    I2c(Box<dyn AparatoI2c>),
    Acpi(Box<dyn AparatoAcpi>),
}

struct MovimientoLuz {
    bus: Bus,
    chip: u64,
    /// Lo que mide cada parte.
    canales: Vec<(&'static str, Magnitud)>,
    ausencias: u8,
    /// Ajuste de fábrica de cada eje del magnetómetro.
    ajuste: [u8; 3],
    diario: Diario,
}

impl MovimientoLuz {
    fn i2c(&self) -> Result<&dyn AparatoI2c, Fallo> {
        match &self.bus {
            Bus::I2c(b) => Ok(b.as_ref()),
            Bus::Acpi(_) => Err(Fallo::no_soportado("eso en un sensor del ACPI")),
        }
    }

    fn pedir(&mut self, que: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        let r = self.i2c()?.pedir(&[que], destino, PLAZO);
        match &r {
            Ok(()) => self.ausencias = 0,
            Err(f) if f.causa == Causa::Ausente => self.ausencias = self.ausencias.saturating_add(1),
            Err(_) => {}
        }
        r.map_err(|f| f.en(&format!("al leer el registro {:#04x}", que)))
    }

    fn byte(&mut self, registro: u8) -> Result<u8, Fallo> {
        let mut b = [0u8];
        self.pedir(registro, &mut b)?;
        Ok(b[0])
    }

    fn poner(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.i2c()?
            .escribir_registro(registro, valor, PLAZO)
            .map_err(|f| f.en(&format!("al escribir {:#04x} en el registro {:#04x}", valor, registro)))
    }

    /// Tres palabras con signo.
    fn tres(&mut self, registro: u8, alto_primero: bool) -> Result<[i64; 3], Fallo> {
        let mut b = [0u8; 6];
        self.pedir(registro, &mut b)?;
        let mut v = [0i64; 3];
        for (eje, par) in v.iter_mut().zip(b.chunks_exact(2)) {
            let par = [par[0], par[1]];
            *eje = i64::from(if alto_primero { i16::from_be_bytes(par) } else { i16::from_le_bytes(par) });
        }
        Ok(v)
    }

    fn identificar(&mut self, registro: u8, validos: &[u8]) -> Result<u8, Fallo> {
        let id = self.byte(registro)?;
        if validos.contains(&id) {
            return Ok(id);
        }
        Err(Fallo::protocolo(format!("identificador {:#04x} en el registro {:#04x}: no es de los conocidos", id, registro)))
    }

    /// Lo identifica y lo enciende.
    fn encender(&mut self) -> Result<(), Fallo> {
        const G: (&str, Magnitud) = ("aceleración", Magnitud::Aceleracion);
        const W: (&str, Magnitud) = ("giro", Magnitud::VelocidadAngular);
        const L: (&str, Magnitud) = ("luz ambiente", Magnitud::Iluminancia);
        const P: (&str, Magnitud) = ("proximidad", Magnitud::Proximidad);
        const M: (&str, Magnitud) = ("campo magnético", Magnitud::CampoMagnetico);
        let canales: &[(&str, Magnitud)] = match self.chip {
            KXCJK => {
                // Parado para configurar; 12 bits, ±2 g, y en marcha.
                let c = self.byte(0x1b)? & !(0x80 | 0x18);
                self.poner(0x1b, c)?;
                self.poner(0x1b, c | 0x40)?;
                self.poner(0x1b, c | 0x40 | 0x80)?;
                &[G]
            }
            BMI160 => {
                self.identificar(0x00, &[0xd1, 0xd3])?;
                // Cada orden al registro de mandos tarda en aplicarse.
                self.poner(0x7e, 0x11)?;
                espera::pausa_ms(5);
                self.poner(0x7e, 0x15)?;
                espera::pausa_ms(100);
                self.poner(0x41, 0x03)?;
                self.poner(0x43, 0x00)?;
                &[G, W]
            }
            MPU => {
                self.identificar(0x75, &[0x68, 0x70, 0x71, 0x73, 0x74, 0x78])?;
                let p = self.byte(0x6b)?;
                self.poner(0x6b, p & !0x40)?;
                espera::pausa_ms(30);
                // ±2 g y ±2000 °/s.
                self.poner(0x1c, 0x00)?;
                self.poner(0x1b, 0x18)?;
                &[G, W]
            }
            LSM6 => {
                self.identificar(0x0f, &[0x69, 0x6a, 0x6b, 0x6c])?;
                // 104 Hz, ±2 g y ±250 °/s.
                self.poner(0x10, 0x40)?;
                self.poner(0x11, 0x40)?;
                &[G, W]
            }
            LIS3 => {
                self.identificar(0x0f, &[0x33])?;
                self.poner(0x23, 0x80)?;
                self.poner(0x20, 0x57)?;
                &[G]
            }
            CM32181 => {
                // Palabra de órdenes: 100 ms y encendido.
                self.i2c()?.escribir(&[0x00, 0x10, 0x08], PLAZO)?;
                &[L]
            }
            LTR => {
                let parte = self.byte(0x86)? >> 4;
                let modo = match parte {
                    0x8 => 0x03,
                    0x9 | 0xa => 0x01,
                    _ => return Err(Fallo::protocolo(format!("LTR con parte {:#x} desconocida", parte))),
                };
                self.poner(0x80, modo)?;
                espera::pausa_ms(10);
                &[L]
            }
            AL3010 => {
                self.poner(0x00, 0x01)?;
                self.poner(0x10, 0x20)?;
                &[L]
            }
            AL3320A => {
                self.poner(0x00, 0x01)?;
                self.poner(0x07, 0x02)?;
                self.poner(0x09, 4)?;
                self.poner(0x06, 0)?;
                &[L]
            }
            TSL2583 => {
                // Las órdenes llevan el bit 7; el identificador es 0x9x.
                let id = self.byte(0x80 | 0x12)?;
                if id & 0xf0 != 0x90 {
                    return Err(Fallo::protocolo(format!("identificador de TSL2583 {:#04x}", id)));
                }
                self.poner(0x80, 0x01)?;
                espera::pausa_ms(3);
                // 37 ciclos de 2,7 ms (100 ms) y ganancia 1.
                self.poner(0x81, 219)?;
                self.poner(0x87, 0)?;
                self.poner(0x80, 0x03)?;
                &[L]
            }
            LTR_PROXIMIDAD => {
                let parte = self.byte(0x86)? >> 4;
                let modo = match parte {
                    0x8 => 0x03,
                    0x9 => 0x01,
                    _ => return Err(Fallo::protocolo(format!("LTR con parte {:#x} sin proximidad conocida", parte))),
                };
                self.poner(0x80, modo)?;
                // Proximidad en marcha.
                self.poner(0x81, 0x03)?;
                espera::pausa_ms(10);
                &[L, P]
            }
            VCNL => {
                let producto = self.byte(0x81)? >> 4;
                if producto != 1 && producto != 2 {
                    return Err(Fallo::protocolo(format!("VCNL con producto {:#x}: no es 4000, 4010 ni 4020", producto)));
                }
                &[L, P]
            }
            VCNL4040 | VCNL4200 => {
                // Identificador: en 0x0C el 4040 y en 0x0E el 4200.
                let (registro, producto) = if self.chip == VCNL4040 { (0x0c, 0x86) } else { (0x0e, 0x58) };
                self.identificar(registro, &[producto])?;
                self.palabra(0x00, 0)?;
                // Proximidad de 16 bits, con su corriente y sus pulsos.
                self.palabra(0x03, 0x0800)?;
                self.palabra(0x04, 0x0360)?;
                espera::pausa_ms(100);
                &[L, P]
            }
            AK89 | AK8963 => {
                self.identificar(0x00, &[0x48])?;
                // El ajuste está en la memoria de fusibles, con su modo.
                self.poner(0x0a, 0x00)?;
                espera::pausa_ms(1);
                self.poner(0x0a, 0x0f)?;
                espera::pausa_ms(1);
                let mut a = [0u8; 3];
                self.pedir(0x10, &mut a)?;
                self.ajuste = a;
                self.poner(0x0a, 0x00)?;
                &[M]
            }
            AK09911 | AK09912 | AK09916 | AK09918 => {
                self.identificar(0x00, &[0x48])?;
                let segundo: &[u8] = match self.chip {
                    AK09911 => &[0x05],
                    AK09916 => &[0x09],
                    AK09918 => &[0x0c],
                    _ => &[0x04],
                };
                self.identificar(0x01, segundo)?;
                self.poner(0x31, 0x00)?;
                espera::pausa_ms(1);
                self.poner(0x31, 0x1f)?;
                espera::pausa_ms(1);
                let mut a = [0u8; 3];
                self.pedir(0x60, &mut a)?;
                // Sin ajuste guardado (ceros), factor uno.
                self.ajuste = if a == [0; 3] { [128; 3] } else { a };
                self.poner(0x31, 0x00)?;
                &[M]
            }
            _ => &[L],
        };
        self.canales = canales.to_vec();
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        match self.chip {
            KXCJK => {
                let c = self.byte(0x1b)?;
                self.poner(0x1b, c & !0x80)
            }
            BMI160 => {
                self.poner(0x7e, 0x14)?;
                espera::pausa_ms(5);
                self.poner(0x7e, 0x10)
            }
            MPU => {
                let p = self.byte(0x6b)?;
                self.poner(0x6b, p | 0x40)
            }
            LSM6 => {
                self.poner(0x10, 0)?;
                self.poner(0x11, 0)
            }
            LIS3 => self.poner(0x20, 0),
            CM32181 => self.i2c()?.escribir(&[0x00, 0x11, 0x08], PLAZO),
            LTR => self.poner(0x80, 0),
            LTR_PROXIMIDAD => {
                self.poner(0x81, 0)?;
                self.poner(0x80, 0)
            }
            // Mide cuando se le pide y queda apagado solo.
            VCNL => Ok(()),
            AK89 | AK8963 => self.poner(0x0a, 0),
            AK09911 | AK09912 | AK09916 | AK09918 => self.poner(0x31, 0),
            VCNL4040 | VCNL4200 => {
                self.palabra(0x00, 1)?;
                self.palabra(0x03, 1)
            }
            AL3010 | AL3320A => self.poner(0x00, 0),
            TSL2583 => self.poner(0x80, 0),
            _ => Ok(()),
        }
    }

    /// Escribe un registro de 16 bits, primero el byte bajo.
    fn palabra(&mut self, registro: u8, valor: u16) -> Result<(), Fallo> {
        let [bajo, alto] = valor.to_le_bytes();
        self.i2c()?.escribir(&[registro, bajo, alto], PLAZO)
    }

    /// Una medida de luz y de proximidad de un VCNL40x0, en cuentas.
    fn medir_vcnl(&mut self) -> Result<(u16, u16), Fallo> {
        self.poner(0x80, 0x18)?;
        let mut listo = false;
        for _ in 0..20 {
            if self.byte(0x80)? & 0x60 == 0x60 {
                listo = true;
                break;
            }
            espera::pausa_ms(20);
        }
        if !listo {
            return Err(Fallo::protocolo("el VCNL no terminó de medir en 400 ms"));
        }
        let mut b = [0u8; 4];
        self.pedir(0x85, &mut b)?;
        Ok((u16::from_be_bytes([b[0], b[1]]), u16::from_be_bytes([b[2], b[3]])))
    }

    /// `Some(0)` si hay algo cerca: los chips no dan la distancia.
    fn proximidad(&mut self) -> Result<Option<i64>, Fallo> {
        let cerca = if self.chip == VCNL {
            self.medir_vcnl()?.1 >= CERCA_VCNL
        } else if matches!(self.chip, VCNL4040 | VCNL4200) {
            let mut b = [0u8; 2];
            self.pedir(0x08, &mut b)?;
            u16::from_le_bytes(b) >= CERCA_VCNL
        } else {
            let mut b = [0u8; 2];
            self.pedir(0x8d, &mut b)?;
            u16::from_le_bytes(b) & 0x7ff >= CERCA_LTR
        };
        Ok(cerca.then_some(0))
    }

    /// Un disparo del magnetómetro, en nT.
    fn campo_magnetico(&mut self) -> Result<[i64; 3], Fallo> {
        // Modo, estado, datos, segundo estado y los nT por paso × 2560.
        let (modo, estado, datos, cierre, escala): (u8, u8, u8, u8, i64) = match self.chip {
            AK89 => (0x0a, 0x02, 0x03, 0x09, 3000),
            // El AK8963 es la mitad de sensible que el AK8975.
            AK8963 => (0x0a, 0x02, 0x03, 0x09, 6000),
            AK09911 => (0x31, 0x10, 0x11, 0x18, 6000),
            _ => (0x31, 0x10, 0x11, 0x18, 1500),
        };
        self.poner(modo, 0x01)?;
        let mut listo = false;
        for _ in 0..20 {
            espera::pausa_ms(2);
            if self.byte(estado)? & 0x01 != 0 {
                listo = true;
                break;
            }
        }
        if !listo {
            return Err(Fallo::protocolo("el magnetómetro no terminó de medir"));
        }
        let v = self.tres(datos, false)?;
        // Leer el segundo estado libera los datos; bit 3, desbordado.
        if self.byte(cierre)? & 0x08 != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el magnetómetro se desbordó: hay un imán cerca"));
        }
        let mut ejes = [0i64; 3];
        for ((eje, crudo), ajuste) in ejes.iter_mut().zip(v).zip(self.ajuste) {
            *eje = crudo * (i64::from(ajuste) + 128) * escala / 2560;
        }
        Ok(ejes)
    }

    fn vector(&mut self, magnitud: Magnitud) -> Result<[i64; 3], Fallo> {
        if magnitud == Magnitud::CampoMagnetico {
            return self.campo_magnetico();
        }
        let giro = magnitud == Magnitud::VelocidadAngular;
        // Fondo de escala: ±2 g en mm/s² y ±2000 °/s en mrad/s.
        let fondo = if giro { 34_907 } else { 19_613 };
        Ok(match self.chip {
            // 12 bits arriba, 9582 µm/s² por paso.
            KXCJK => self.tres(0x06, false)?.map(|v| (v >> 4) * 9582 / 1000),
            BMI160 => self.tres(if giro { 0x0c } else { 0x12 }, false)?.map(|v| v * fondo / 32768),
            MPU => self.tres(if giro { 0x43 } else { 0x3b }, true)?.map(|v| v * fondo / 32768),
            // 61 µg y 8,75 m°/s por paso.
            LSM6 if giro => self.tres(0x22, false)?.map(|v| v * 152_716 / 1_000_000),
            LSM6 => self.tres(0x28, false)?.map(|v| v * 61 * 9807 / 1_000_000),
            // El bit 7 de la dirección avanza de registro; 1 mg por paso.
            LIS3 => self.tres(0x80 | 0x28, false)?.map(|v| (v >> 4) * 9807 / 1000),
            _ => return Err(Fallo::no_soportado("ejes en este sensor")),
        })
    }

    /// En milésimas de lux.
    fn luz(&mut self) -> Result<i64, Fallo> {
        let mut palabra = [0u8; 2];
        Ok(match self.chip {
            CM32181 => {
                self.pedir(0x04, &mut palabra)?;
                i64::from(u16::from_le_bytes(palabra)) * 40
            }
            VCNL => i64::from(self.medir_vcnl()?.0) * 250,
            VCNL4040 | VCNL4200 => {
                self.pedir(0x09, &mut palabra)?;
                i64::from(u16::from_le_bytes(palabra)) * if self.chip == VCNL4040 { 100 } else { 24 }
            }
            LTR | LTR_PROXIMIDAD => {
                let mut b = [0u8; 4];
                self.pedir(0x88, &mut b)?;
                let infrarroja = i64::from(u16::from_le_bytes([b[0], b[1]]));
                let visible = i64::from(u16::from_le_bytes([b[2], b[3]]));
                if visible == 0 {
                    return Ok(0);
                }
                // La parte de infrarrojo elige los coeficientes.
                let parte = (infrarroja * 100 + infrarroja + visible - 1) / (infrarroja + visible);
                let lux = match parte {
                    ..45 => 1774 * visible + 1105 * infrarroja,
                    45..64 => 3772 * visible - 1336 * infrarroja,
                    64..85 => 1690 * visible - 169 * infrarroja,
                    _ => 0,
                };
                lux.max(0) / 1000 * 1000
            }
            AL3010 => {
                self.pedir(0x0c, &mut palabra)?;
                i64::from(u16::from_le_bytes(palabra)) * 742 / 10
            }
            AL3320A => {
                self.pedir(0x22, &mut palabra)?;
                i64::from(u16::from_le_bytes(palabra)) * 128
            }
            TSL2583 => {
                let mut b = [0u8; 4];
                for (i, v) in b.iter_mut().enumerate() {
                    *v = self.byte(0x80 | (0x14 + i as u8))?;
                }
                let c0 = u64::from(u16::from_le_bytes([b[0], b[1]]));
                let c1 = u64::from(u16::from_le_bytes([b[2], b[3]]));
                // Saturado: al 90 % del fondo de 37 ciclos.
                if c0 >= 37 * 922 || c1 >= 37 * 922 {
                    return Err(Fallo::nuevo(Causa::Rechazado, "el sensor de luz está saturado"));
                }
                if c0 == 0 {
                    return Ok(0);
                }
                let proporcion = (c1 << 15) / c0;
                // Proporción, coeficiente del canal 0 y del 1 (vidrio claro).
                const TABLA: [(u64, u64, u64); 4] =
                    [(9830, 8520, 15729), (12452, 10807, 23344), (14746, 6383, 11705), (17695, 4063, 6554)];
                let lux = TABLA
                    .iter()
                    .find(|t| t.0 >= proporcion)
                    .map_or(0, |t| (c0 * t.1).saturating_sub(c1 * t.2));
                // Dos bloques de 50 ms; la tabla lleva un factor de 8192.
                (((lux + 1) / 2 * 1000) >> 13) as i64
            }
            _ => {
                let Bus::Acpi(a) = &self.bus else { return Err(Fallo::no_soportado("leer la luz de este sensor")) };
                match a.evaluar("_ALI", &[]).map_err(|f| f.en("_ALI"))? {
                    // ACPI 6.5, 9.2.2: en lux; todo unos, fuera de rango.
                    Valor::Entero(v) if v < u64::from(u32::MAX) => (v as i64).saturating_mul(1000),
                    v => return Err(Fallo::protocolo(format!("_ALI dio {:?}", v))),
                }
            }
        })
    }
}

impl Drop for MovimientoLuz {
    fn drop(&mut self) {
        if let Err(f) = self.apagar() {
            self.diario.avisar(format!("no se apagó el sensor: {}", f));
        }
    }
}

impl Comun for MovimientoLuz {
    fn describir(&self) -> String {
        format!("sensor de {}\n", self.canales.first().map_or("nada", |c| c.0))
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausencias >= AUSENCIAS
    }

    fn suspender(&mut self) -> Vec<String> {
        match self.apagar() {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("no se apagó el sensor: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.ausencias = 0;
        self.encender()?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorPlataforma for MovimientoLuz {
    fn partes(&self) -> Vec<Parte> {
        self.canales
            .iter()
            .enumerate()
            .map(|(i, c)| Parte { id: i as IdParte, clase: Clase::Sensor, nombre: String::from(c.0), ruta: String::new() })
            .collect()
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        let Some(&(_, magnitud)) = self.canales.get(usize::from(parte)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        };
        if magnitud == Magnitud::Iluminancia {
            let valor = Some(self.luz()?);
            return Ok(Lectura::Sensor(Sensor { magnitud, valor, ..Sensor::default() }));
        }
        if magnitud == Magnitud::Proximidad {
            let valor = self.proximidad()?;
            return Ok(Lectura::Sensor(Sensor { magnitud, valor, ..Sensor::default() }));
        }
        Ok(Lectura::Vector(Vector { magnitud, ejes: self.vector(magnitud)? }))
    }

    /// El sensor del ACPI avisa (0x80) cuando cambia la luz.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        if numero != AVISO || paquete.datos[0] & 0xff != 0x80 {
            return Vec::new();
        }
        alloc::vec![Suceso { parte: 0, que: Novedad::Cambio }]
    }
}

/// El transporte HID según por dónde llegó.
fn concentrador_de(aparato: AparatoModulo, avisos: Avisos, mut diario: Diario) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let (transporte, descriptor): (Box<dyn hid::Transporte>, Vec<u8>) = match aparato {
        AparatoModulo::Usb(usb) => {
            let t = hid::usb::Usb::abrir(usb, avisos)?;
            let descriptor = t.descriptor_de_informes()?;
            (Box::new(t), descriptor)
        }
        AparatoModulo::I2c(bus) => {
            let (t, descriptor, _) = hid::i2c::arrancar(bus, avisos, &mut diario)?;
            (Box::new(t), descriptor)
        }
        otro => return Err(Fallo::nuevo(Causa::Argumento, format!("un concentrador de sensores no llega por {}", otro.bus()))),
    };
    Ok(Box::new(concentrador::Concentrador::nuevo(transporte, &descriptor, diario)?))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, dato, avisos, mut diario, .. } = contexto;
    if dato == CONCENTRADOR {
        return concentrador_de(aparato, avisos, diario);
    }
    let bus = match aparato {
        AparatoModulo::I2c(b) if dato != ALS_ACPI => Bus::I2c(b),
        AparatoModulo::Acpi(a) if dato == ALS_ACPI => {
            if let Err(f) = a.avisar_notificaciones(&avisos, AVISO) {
                diario.avisar(format!("sin avisos de cambio de luz: {}", f));
            }
            Bus::Acpi(a)
        }
        _ => return Err(Fallo::nuevo(Causa::Argumento, "el aparato no llegó por el bus de su sensor")),
    };
    let mut s = MovimientoLuz { bus, chip: dato, canales: Vec::new(), ausencias: 0, ajuste: [128; 3], diario };
    s.encender()?;
    Ok(Box::new(s))
}
