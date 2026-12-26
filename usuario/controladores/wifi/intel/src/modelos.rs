//! Qué chip es cada uno: su generación, su radio, sus límites y el nombre de su
//! firmware.
//!
//! Desde la serie 9000 el identificador PCI solo dice el MAC; la radio va aparte
//! (`HW_RF_ID`) y con las dos se arma el nombre del archivo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use intel_wifi::{Familia, Mac, Transporte};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Radio {
    /// La que va dentro del chip, antes de 9000.
    Propia,
    Jf,
    Hr,
    Gf,
    Fm,
    Wh,
}

/// Cómo está guardada la memoria de fábrica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormaNvm {
    /// Serie 7000: todo en la sección de hardware y la de software.
    Vieja,
    /// 3168.
    Sdp,
    /// De 8000 en adelante.
    Extendida,
}

#[derive(Clone, Debug)]
pub struct Modelo {
    pub nombre: &'static str,
    pub dispositivo: u16,
    pub mac: Mac,
    pub radio: Radio,
    /// Trabaja en dos bandas a la vez.
    pub doble: bool,
    /// El canal más ancho, en MHz.
    pub ancho_max: u16,
    pub banda6: bool,
    pub eht: bool,
    pub ldpc: bool,
    /// Recibe en grupo (MU-MIMO).
    pub mu_mimo: bool,
    /// Transmite por una antena, y la elige él entre las dos.
    pub una_tx: bool,
    pub nvm: FormaNvm,
    /// La sección de hardware de la NVM.
    pub seccion_hw: u8,
    /// Dónde deja el chip su dirección.
    pub mac_en_csr: Option<u32>,
    /// Lo que tarda en arrancar el cristal, en µs.
    pub cristal_us: u32,
    pub cristal_lento: bool,
    /// Cuánto demorar el aviso de latencia: 0 nada, 1 200 µs, 2 2500 µs, 3 1820 µs.
    pub demora_ltr: u32,
    /// Bits que se agregan a la configuración de la radio.
    pub radio_extra: u32,
    /// El reloj del chip (GP2), en µs.
    pub gp2: Option<u32>,
    /// La cola de envío más corta que admite.
    pub cola_min: usize,
    /// Temperatura en que el equipo lo apaga y en que lo vuelve a prender, cuando
    /// no lo hace el firmware.
    pub calor: (i32, i32),
    /// Los firmware que sirven, del más nuevo al más viejo.
    pub firmware: Vec<String>,
    pub pnvm: Option<String>,
}

/// La generación de un identificador PCI; hace falta antes de tocar el chip.
pub fn mac_de(dispositivo: u16) -> Option<Mac> {
    let de = Mac::de;
    Some(match dispositivo {
        0x08b1 | 0x08b2 => Mac { cristal_lp: true, modo_agrupar: true, ..de(Familia::S7000) },
        0x08b3 | 0x08b4 => Mac { modo_agrupar: true, ..de(Familia::S7000) },
        0x3165 | 0x3166 | 0x24fb | 0x095a | 0x095b => de(Familia::S7000),
        0x24f3..=0x24f6 | 0x24fd => de(Familia::S8000),
        0x2526 | 0x271b | 0x271c => de(Familia::S9000),
        0x30dc | 0x31dc | 0x9df0 | 0xa370 => Mac { integrado: true, ..de(Familia::S9000) },
        0x02f0 | 0x06f0 | 0x34f0 | 0x3df0 | 0x4df0 | 0x43f0 | 0xa0f0 => Mac { integrado: true, ..de(Familia::S22000) },
        0x2723 => Mac { bisr: true, ..de(Familia::S22000) },
        0x2725 => de(Familia::Ax210),
        0x7af0 | 0x7f70 | 0x51f0 | 0x54f0 | 0x2729 | 0x7e40 => Mac { integrado: true, ..de(Familia::Ax210) },
        0x7a70 | 0x51f1 => Mac { integrado: true, imr: true, ..de(Familia::Ax210) },
        0x272b => de(Familia::Bz),
        0xa840 | 0x7740 | 0x4d40 => Mac { integrado: true, ..de(Familia::Bz) },
        0xe440 | 0xe340 | 0xd340 | 0x6e70 | 0xd240 | 0x9327 => Mac { integrado: true, ..de(Familia::Sc) },
        _ => return None,
    })
}

impl Modelo {
    /// El modelo de un chip ya identificado.
    pub fn de(t: &Transporte, dispositivo: u16) -> Result<Modelo, Fallo> {
        let mut m = Modelo::viejo(t, dispositivo);
        if t.mac.familia >= Familia::S9000 {
            m.con_radio(t)?;
        }
        Ok(m)
    }

    fn viejo(t: &Transporte, dispositivo: u16) -> Modelo {
        // El 7265D tiene los identificadores del 7265.
        let d = matches!(dispositivo, 0x095a | 0x095b) && t.id.revision & 0x000f_fff0 == 0x210;
        let (nombre, archivo, api) = match dispositivo {
            0x08b1 | 0x08b2 => ("Intel Wireless 7260", "7260", 17),
            0x08b3 | 0x08b4 => ("Intel Dual Band Wireless-AC 3160", "3160", 17),
            0x3165 | 0x3166 => ("Intel Dual Band Wireless-AC 3165", "7265D", 29),
            0x24fb => ("Intel Dual Band Wireless-AC 3168", "3168", 29),
            0x095a | 0x095b if d => ("Intel Dual Band Wireless-AC 7265 (D)", "7265D", 29),
            0x095a | 0x095b => ("Intel Dual Band Wireless-AC 7265", "7265", 17),
            0x24fd => ("Intel Dual Band Wireless-AC 8265", "8265", 36),
            0x24f5 | 0x24f6 => ("Intel Dual Band Wireless-AC 4165", "8000C", 36),
            _ => ("Intel Dual Band Wireless-AC 8260", "8000C", 36),
        };
        let serie7000 = t.mac.familia == Familia::S7000;
        Modelo {
            nombre,
            dispositivo,
            mac: t.mac,
            radio: Radio::Propia,
            doble: false,
            ancho_max: 80,
            banda6: false,
            eht: false,
            ldpc: matches!(dispositivo, 0x095a | 0x095b) || !serie7000,
            mu_mimo: dispositivo == 0x24fd,
            una_tx: false,
            nvm: match (dispositivo, serie7000) {
                (0x24fb, _) => FormaNvm::Sdp,
                (_, true) => FormaNvm::Vieja,
                _ => FormaNvm::Extendida,
            },
            seccion_hw: if serie7000 { 0 } else { 10 },
            mac_en_csr: None,
            cristal_us: 0,
            cristal_lento: false,
            demora_ltr: 0,
            radio_extra: 0,
            gp2: None,
            cola_min: 16,
            calor: match (dispositivo, t.subsistema()) {
                (0x08b1, 0x4a70 | 0x4a6e | 0x4a6c) | (0x24f3..=0x24f6 | 0x24fd, _) => (if serie7000 { 118 } else { 115 }, if serie7000 { 96 } else { 93 }),
                _ => (118, 96),
            },
            firmware: [format!("iwlwifi-{}-{}.ucode", archivo, api)].into(),
            pnvm: None,
        }
    }

    fn con_radio(&mut self, t: &Transporte) -> Result<(), Fallo> {
        let tipo = t.id.tipo_mac();
        let familia = t.mac.familia;
        let sub = t.subsistema();
        let angosto = sub & 0x200 != 0;
        self.doble = t.id.doble();
        let una = matches!(t.id.tipo_radio(), 0x108 | 0x10c);
        self.radio = match t.id.tipo_radio() {
            0x105 | 0x108 => Radio::Jf,
            0x10a | 0x10c => Radio::Hr,
            0x10d => Radio::Gf,
            0x112 => Radio::Fm,
            0x113 => Radio::Wh,
            otro => return Err(Fallo::no_soportado(&format!("la radio {:#x} con el chip {:#x}", otro, t.id.revision))),
        };
        self.ldpc = true;
        self.mu_mimo = true;
        self.nvm = FormaNvm::Extendida;
        self.calor = (115, 93);
        self.una_tx = t.id.tipo_radio() == 0x10c;
        self.banda6 = matches!(self.radio, Radio::Gf | Radio::Fm | Radio::Wh) && !matches!((self.radio, sub), (Radio::Gf, 0x0294 | 0x4294));
        self.eht = matches!(self.radio, Radio::Fm | Radio::Wh) && !matches!((self.radio, sub), (Radio::Wh, 0x0514 | 0x4514));
        self.ancho_max = match self.radio {
            Radio::Jf if angosto => 80,
            Radio::Hr if angosto || una => 80,
            Radio::Gf if !self.banda6 => 80,
            Radio::Fm | Radio::Wh if angosto || matches!(sub, 0x1730 | 0x1731 | 0x1735 | 0x1736) => 160,
            Radio::Fm | Radio::Wh if self.eht => 320,
            _ => 160,
        };
        self.mac_en_csr = Some(if familia >= Familia::Bz { 0x30 } else { 0x380 });
        self.gp2 = match familia {
            Familia::S22000 => Some(0xa0_2c68),
            f if f >= Familia::Ax210 => Some(0xd0_2c68),
            _ => None,
        };
        self.cola_min = if familia >= Familia::Ax210 { 128 } else { 16 };
        (self.cristal_us, self.cristal_lento, self.demora_ltr) = match self.dispositivo {
            0x9df0 | 0xa370 => (650, false, 0),
            0x30dc => (2820, false, 0),
            0x31dc => (670, false, 0),
            0x02f0 | 0x06f0 => (500, false, 1),
            0x34f0 | 0x3df0 | 0x4df0 => (1820, false, 3),
            0x43f0 | 0xa0f0 | 0x51f0 | 0x54f0 | 0x7a70 | 0x51f1 => (12000, true, 2),
            0x2725 => (500, false, 0),
            0x7af0 | 0x7f70 => (500, false, 1),
            0x272b => (12000, true, 0),
            _ if familia >= Familia::Bz => (12000, true, 2),
            _ => (0, false, 0),
        };
        if self.dispositivo == 0x31dc {
            // Comparte el reloj con el procesador.
            self.radio_extra = 1 << 31;
        }
        self.nombre = self.comercial(una);

        let paso = |n: u8| match n {
            0xf => 'z',
            0xe => 'a',
            n => char::from(b'a' + n.min(20)),
        };
        let mio = paso(t.id.paso);
        let base = match tipo {
            0x31 | 0x32 if t.id.paso != 1 && t.id.paso != 2 => {
                return Err(Fallo::no_soportado(&format!("el paso {} de este 9000: es de antes de venderse y no tiene firmware", mio)));
            }
            0x31 => String::from("9000-pu-b0"),
            0x32 => String::from("9260-th-b0"),
            0x33 => format!("Qu-{}0", mio),
            0x34 => String::from("cc-a0"),
            0x35 => String::from("QuZ-a0"),
            0x37 | 0x43 => String::from("so-a0"),
            0x42 => String::from("ty-a0"),
            0x44 => format!("ma-{}0", mio),
            0x46 | 0x4b => format!("bz-{}0", mio),
            0x47 => format!("gl-{}0", mio),
            0x48 => format!("sc-{}0", mio),
            0x49 | 0x4a => format!("sc2-{}0", mio),
            otro => return Err(Fallo::no_soportado(&format!("el MAC {:#x} (revisión {:#x})", otro, t.id.revision))),
        };
        let cuatro = if self.doble { "4" } else { "" };
        let suya = paso(t.id.paso_radio());
        let radio = match self.radio {
            Radio::Jf => String::from("jf-b0"),
            Radio::Hr => String::from("hr-b0"),
            Radio::Gf => format!("gf{}-a0", cuatro),
            Radio::Fm => format!("fm{}-{}0", cuatro, suya),
            Radio::Wh if t.id.paso_radio() == 0 => {
                return Err(Fallo::no_soportado("la radio WH de paso A: es de antes de venderse y no tiene firmware"));
            }
            Radio::Wh => format!("wh{}-{}0", cuatro, suya),
            Radio::Propia => String::new(),
        };
        let pre = if tipo == 0x34 { format!("iwlwifi-{}", base) } else { format!("iwlwifi-{}-{}", base, radio) };
        let versiones: &[&str] = match (familia, self.radio) {
            (Familia::S9000, _) => &["46"],
            (Familia::S22000, _) | (Familia::Ax210, Radio::Jf) => &["77"],
            (Familia::Ax210, _) => &["89"],
            (_, Radio::Hr | Radio::Gf) => &["100"],
            _ => &["c110", "c109", "c108", "c107"],
        };
        self.firmware = versiones.iter().map(|v| format!("{}-{}.ucode", pre, v)).collect();
        if familia >= Familia::Ax210 {
            self.pnvm = Some(format!("{}.pnvm", pre));
        }
        Ok(())
    }

    fn comercial(&self, una: bool) -> &'static str {
        let angosto = self.ancho_max;
        match (self.radio, self.dispositivo) {
            (Radio::Jf, 0x2526) if una => "Intel Wireless-AC 9461/9462",
            (Radio::Jf, 0x2526 | 0x271b | 0x271c) => "Intel Wireless-AC 9260",
            (Radio::Jf, _) if una => "Intel Wireless-AC 9461/9462",
            (Radio::Jf, _) => "Intel Wireless-AC 9560",
            (Radio::Hr, 0x2723) => "Intel Wi-Fi 6 AX200",
            (Radio::Hr, _) if una => "Intel Wi-Fi 6 AX101",
            (Radio::Hr, _) if angosto == 80 => "Intel Wi-Fi 6 AX203",
            (Radio::Hr, _) => "Intel Wi-Fi 6 AX201",
            (Radio::Gf, 0x2725) => "Intel Wi-Fi 6E AX210",
            (Radio::Gf, _) if self.doble => "Intel Wi-Fi 6E AX411",
            (Radio::Gf, _) if !self.banda6 => "Intel Wi-Fi 6 AX231",
            (Radio::Gf, _) => "Intel Wi-Fi 6E AX211",
            (Radio::Fm, _) if angosto == 160 => "Intel Wi-Fi 7 BE202",
            (Radio::Fm, 0x272b) => "Intel Wi-Fi 7 BE200",
            (Radio::Fm, _) if self.doble => "Intel Wi-Fi 7 BE401",
            (Radio::Fm, _) => "Intel Wi-Fi 7 BE201",
            (Radio::Wh, _) if !self.eht => "Intel Wi-Fi 6E AX221",
            (Radio::Wh, _) if angosto == 160 => "Intel Wi-Fi 7 BE213",
            (Radio::Wh, _) => "Intel Wi-Fi 7 BE211",
            (Radio::Propia, _) => self.nombre,
        }
    }
}
