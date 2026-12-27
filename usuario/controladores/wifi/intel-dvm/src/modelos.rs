//! Cada tarjeta y en qué se distingue. El identificador dice la serie y el
//! subsistema si trae 802.11n: el mismo chip se vendió con y sin él.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use intel_wifi::{Familia, Mac};

/// Las series como las distingue su firmware: comparten calibración, límites de
/// calor y trato con el Bluetooth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Serie {
    /// 1000 y 100.
    K1000,
    /// 2200.
    K2000,
    K105,
    /// 2230 y 135.
    K2030,
    /// 5100, 5300 y 5350.
    K5000,
    K5150,
    /// 6200 y 6300.
    K6000,
    /// 6205.
    K6005,
    /// 1030, 130, 6230 y 6235.
    K6030,
    /// 6150 y 6250.
    K6050,
}

/// Con qué se arma la sensibilidad del receptor.
#[derive(Clone, Copy, Debug)]
pub struct Sensibilidad {
    pub energia_min_cck: u32,
    /// Mínimo y máximo de: OFDM, OFDM combinada, OFDM×1 y OFDM×1 combinada.
    pub ofdm: [(u32, u32); 4],
    pub cck: (u32, u32),
    pub cck_combinada: (u32, u32),
    pub energia_cck: u32,
    pub energia_ofdm: u32,
    /// Barker, Barker combinada y energía para dar el canal por ocupado.
    pub fijas: [u32; 3],
}

const S1000: Sensibilidad = Sensibilidad {
    energia_min_cck: 95,
    ofdm: [(90, 120), (170, 210), (120, 155), (240, 290)],
    cck: (125, 200),
    cck_combinada: (170, 400),
    energia_cck: 95,
    energia_ofdm: 95,
    fijas: [190, 390, 62],
};
const S2000: Sensibilidad = Sensibilidad {
    energia_min_cck: 97,
    ofdm: [(80, 145), (128, 232), (105, 110), (192, 232)],
    cck: (125, 175),
    cck_combinada: (160, 310),
    energia_cck: 97,
    energia_ofdm: 100,
    fijas: [190, 390, 62],
};
const S5000: Sensibilidad = Sensibilidad {
    energia_min_cck: 100,
    ofdm: [(90, 120), (170, 210), (105, 120), (220, 240)],
    cck: (125, 200),
    cck_combinada: (200, 400),
    energia_cck: 100,
    energia_ofdm: 100,
    fijas: [190, 390, 62],
};
const S5150: Sensibilidad = Sensibilidad {
    energia_min_cck: 95,
    ofdm: [(90, 120), (170, 210), (105, 105), (220, 220)],
    cck: (125, 200),
    cck_combinada: (170, 400),
    energia_cck: 95,
    energia_ofdm: 95,
    fijas: [190, 390, 62],
};
const S6000: Sensibilidad = Sensibilidad {
    energia_min_cck: 110,
    ofdm: [(80, 145), (128, 232), (105, 110), (192, 232)],
    cck: (125, 175),
    cck_combinada: (160, 310),
    energia_cck: 110,
    energia_ofdm: 110,
    fijas: [190, 336, 62],
};

/// La corrección de temperatura que se le da al firmware antes de calibrar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Correccion {
    Ninguna,
    Simple,
    ConVoltaje,
}

#[derive(Clone, Debug)]
pub struct Modelo {
    pub dispositivo: u16,
    pub nombre: &'static str,
    pub serie: Serie,
    /// Los firmware que sirven, del más nuevo al más viejo.
    pub firmware: Vec<String>,
    /// Las versiones más viejas de la memoria de fábrica y de su calibración.
    pub fabrica: (u16, u8),
    /// Antenas de envío y recepción cuando no valen las grabadas.
    pub antenas: (u8, u8),
    /// Trae 802.11n.
    pub n: bool,
    /// Recibe con dos antenas aunque anuncie un solo flujo.
    pub diversidad: bool,
    /// Lleva WiMAX en el mismo chip.
    pub wimax: bool,
    /// Bloques que se recorren para hallar la imagen de la OTP.
    pub bloques_otp: usize,
    /// La radio de dos antenas de envío con amplificador dentro del chip.
    pub amplificador_propio: bool,
    /// Un 6150: un flujo de envío en un chip de dos.
    pub uno_por_dos: bool,
}

impl Modelo {
    pub fn de(dispositivo: u16, subsistema: u16) -> Option<Modelo> {
        use Serie::*;
        let nib = subsistema & 0xf;
        let n = !matches!(nib, 6 | 7);
        // nombre, serie, archivo, API máxima y mínima, fábrica y antenas
        let (nombre, serie, base, max, min, fabrica, antenas): (_, _, &str, u32, u32, _, _) = match dispositivo {
            0x4232 | 0x4237 => ("Intel WiFi Link 5100", K5000, "5000", 5, 1, (0x11a, 4), (0b010, 0b011)),
            0x4235 | 0x4236 => ("Intel Ultimate N WiFi Link 5300", K5000, "5000", 5, 1, (0x11a, 4), (0b111, 0b111)),
            0x423a | 0x423b => ("Intel WiMAX/WiFi Link 5350", K5000, "5000", 5, 1, (0x21e, 4), (0, 0)),
            0x423c | 0x423d => ("Intel WiMAX/WiFi Link 5150", K5150, "5150", 2, 1, (0x21e, 4), (0, 0)),
            0x422b | 0x4238 => ("Intel Centrino Ultimate-N 6300", K6000, "6000", 6, 4, (0x423, 4), (0, 0)),
            0x422c | 0x4239 => ("Intel Centrino Advanced-N 6200", K6000, "6000", 6, 4, (0x423, 4), (0b110, 0b110)),
            0x0082 | 0x0085 => (
                match subsistema {
                    0x4820 => "Intel Centrino Advanced-N 6205D",
                    0x1304 => "Intel Centrino Advanced-N 6206",
                    0x1305 => "Intel Centrino Advanced-N 6207",
                    s if s & 0xf000 == 0xc000 => "Intel Centrino Advanced-N 6205S",
                    _ => "Intel Centrino Advanced-N 6205",
                },
                K6005,
                "6000g2a",
                6,
                5,
                (0x709, 6),
                (0, 0),
            ),
            0x008a | 0x008b => ("Intel Centrino Wireless-N 1030", K6030, "6000g2b", 6, 5, (0x709, 6), (0, 0)),
            0x0090 | 0x0091 => ("Intel Centrino Advanced-N 6230", K6030, "6000g2b", 6, 5, (0x709, 6), (0, 0)),
            0x0896 | 0x0897 => ("Intel Centrino Wireless-N 130", K6030, "6000g2b", 6, 5, (0x709, 6), (0, 0)),
            0x088e | 0x088f => ("Intel Centrino Advanced-N 6235", K6030, "6000g2b", 6, 6, (0x753, 6), (0, 0)),
            0x0087 | 0x0089 => ("Intel Centrino Advanced-N + WiMAX 6250", K6050, "6050", 5, 4, (0x532, 4), (0b011, 0b011)),
            0x0885 | 0x0886 => ("Intel Centrino Wireless-N + WiMAX 6150", K6050, "6050", 5, 4, (0x553, 6), (0, 0)),
            0x0083 | 0x0084 => ("Intel Centrino Wireless-N 1000", K1000, "1000", 5, 1, (0x15c, 4), (0, 0)),
            0x08ae | 0x08af => ("Intel Centrino Wireless-N 100", K1000, "100", 5, 5, (0x15c, 4), (0, 0)),
            0x0890 | 0x0891 => ("Intel Centrino Wireless-N 2200", K2000, "2000", 6, 5, (0x805, 6), (0, 0)),
            0x0887 | 0x0888 => ("Intel Centrino Wireless-N 2230", K2030, "2030", 6, 5, (0x805, 6), (0, 0)),
            0x0894 | 0x0895 => ("Intel Centrino Wireless-N 105", K105, "105", 6, 5, (0x805, 6), (0, 0)),
            0x0892 | 0x0893 => ("Intel Centrino Wireless-N 135", K2030, "135", 6, 5, (0x805, 6), (0, 0)),
            _ => return None,
        };
        Some(Modelo {
            dispositivo,
            nombre,
            serie,
            firmware: (min..=max).rev().map(|v| format!("iwlwifi-{}-{}.ucode", base, v)).collect(),
            fabrica,
            antenas,
            n,
            diversidad: matches!(base, "100" | "105" | "135") || matches!(dispositivo, 0x0896 | 0x0897),
            wimax: matches!(dispositivo, 0x423a..=0x423d | 0x0087 | 0x0089 | 0x0885 | 0x0886),
            bloques_otp: match serie {
                K1000 => 3,
                K6050 => 7,
                _ => 4,
            },
            amplificador_propio: matches!(dispositivo, 0x422c | 0x4239),
            uno_por_dos: matches!(dispositivo, 0x0885 | 0x0886),
        })
    }

    pub fn mac(&self) -> Mac {
        // El 1000 y los 5000 arrancan con un ajuste del PLL.
        Mac { pll: self.vieja(), ..Mac::de(Familia::Dvm) }
    }

    /// Las que frenan por calor bajando la potencia, sin quitar antenas.
    pub fn vieja(&self) -> bool {
        matches!(self.serie, Serie::K1000 | Serie::K5000 | Serie::K5150)
    }

    /// Nunca trae OTP: siempre una EEPROM.
    pub fn solo_eeprom(&self) -> bool {
        matches!(self.serie, Serie::K5000 | Serie::K5150)
    }

    /// La OTP se lee entera, sin buscar en qué bloque está la imagen.
    pub fn otp_directa(&self) -> bool {
        !matches!(self.serie, Serie::K1000)
    }

    pub fn sensibilidad(&self) -> &'static Sensibilidad {
        match self.serie {
            Serie::K1000 => &S1000,
            Serie::K2000 | Serie::K105 | Serie::K2030 => &S2000,
            Serie::K5000 => &S5000,
            Serie::K5150 => &S5150,
            _ => &S6000,
        }
    }

    /// La segunda versión de la tabla ampliada de sensibilidad.
    pub fn ampliada_dos(&self) -> bool {
        matches!(self.serie, Serie::K2000 | Serie::K105 | Serie::K2030)
    }

    pub fn correccion(&self) -> Correccion {
        match self.serie {
            Serie::K6005 | Serie::K6030 => Correccion::Simple,
            Serie::K2000 | Serie::K105 | Serie::K2030 => Correccion::ConVoltaje,
            _ => Correccion::Ninguna,
        }
    }

    /// Hay que decirle el ajuste del cristal.
    pub fn cristal(&self) -> bool {
        self.serie != Serie::K5150
    }

    /// Comparte la antena con un Bluetooth del mismo chip y negocia con él.
    pub fn bluetooth(&self) -> bool {
        matches!(self.serie, Serie::K2030 | Serie::K6030)
    }

    /// El firmware sale solo del corte por calor al llegar a otra temperatura.
    pub fn sale_del_corte(&self) -> bool {
        !matches!(self.serie, Serie::K5000 | Serie::K5150)
    }

    /// Grados con que el firmware corta la radio.
    pub fn corte(&self) -> i32 {
        if self.vieja() { 110 } else { 114 }
    }

    pub fn ahorro_avanzado(&self) -> bool {
        matches!(self.serie, Serie::K105 | Serie::K2030 | Serie::K6030)
    }

    /// El firmware cambia de canal solo, a la hora que se le diga.
    pub fn cambia_solo(&self) -> bool {
        matches!(self.serie, Serie::K5000 | Serie::K5150 | Serie::K6000)
    }

    /// Las agregadas van precedidas de RTS y no de un CTS propio.
    pub fn rts_al_agregar(&self) -> bool {
        !matches!(self.serie, Serie::K5000 | Serie::K5150)
    }

    /// Lo que vale una unidad de ruido entre cadenas.
    pub fn escala_ruido(&self) -> i32 {
        if self.serie == Serie::K6050 { 1500 } else { 1000 }
    }

    /// Errores de cabecera por cada 100 ms con que se reinicia la radio.
    pub fn tope_plcp(&self) -> u32 {
        match self.serie {
            Serie::K1000 => 200,
            Serie::K5000 | Serie::K5150 => 100,
            _ => 50,
        }
    }

    /// La memoria de fábrica trae la tabla ampliada de potencias.
    pub fn potencia_ampliada(&self) -> bool {
        !self.vieja()
    }

    /// Dónde están los canales de 40 MHz de 2.4 y de 5 GHz en la memoria de fábrica.
    pub fn pares(&self) -> (usize, Option<usize>) {
        match self.serie {
            Serie::K1000 => (0x82, None),
            Serie::K5000 | Serie::K5150 => (0x82, Some(0x92)),
            Serie::K2000 | Serie::K105 | Serie::K2030 => (0x80, None),
            _ => (0x80, Some(0x92)),
        }
    }

    /// Dónde acaba la memoria de datos del chip.
    pub fn fin_datos(&self) -> u32 {
        if self.vieja() { 0x80_c000 } else { 0x81_4000 }
    }
}
