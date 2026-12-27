//! La memoria de fábrica: una EEPROM, o una OTP que hace de EEPROM. Trae la
//! dirección, las antenas, la calibración de esa unidad y qué canales puede usar.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::espera;
use controlador::familias::wifi::{Banda, CanalChip, Mac, limite, mhz_de};
use intel_wifi::reg::{self, *};
use intel_wifi::{Transporte, en8, en16};

use crate::modelos::Modelo;

/// Bytes que se leen.
const TAMANO: usize = 2048;
/// Lo que se espera cada palabra y el permiso de leer.
const PALABRA_US: u64 = 5000;
const PERMISO_INTENTOS: u32 = 1000;
const MASCARA_DIRECCION: u32 = 0xfffc;
/// Quién manda en la EEPROM; en cero, la lectura es de la OTP.
const DUENO: u32 = 0x180;
const APMG_REINICIO_ANALOGICO: u32 = 0x0400_0000;

/// Lugares fijos, en bytes.
const DIRECCION: usize = 0x2a;
const VERSION: usize = 0x88;
const HABILITADO: usize = 0x8a;
const RADIO: usize = 0x90;
const DIRECCIONES: usize = 0x98;
/// Dónde empiezan las partes que cambian de lugar.
const ENLACE_REGULATORIO: usize = 0xcc;
const ENLACE_CALIBRACION: usize = 0xce;
const ENLACE_POTENCIAS: usize = 0xd4;
const ENLACE_LARGO_POTENCIAS: usize = 0xd6;
/// Lugares dentro de la calibración.
const CRISTAL: usize = 0x250;
const KELVIN: usize = 0x254;
const TEMPERATURA: usize = 0x256;

/// Las marcas de un canal.
const VALIDO: u8 = 1 << 0;
const IBSS: u8 = 1 << 1;
const ACTIVO: u8 = 1 << 3;
const RADAR: u8 = 1 << 4;

const BANDAS: [(usize, Banda, &[u8]); 5] = [
    (0x08, Banda::G2, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]),
    (0x26, Banda::G5, &[183, 184, 185, 187, 188, 189, 192, 196, 7, 8, 11, 12, 16]),
    (0x42, Banda::G5, &[34, 36, 38, 40, 42, 44, 46, 48, 52, 56, 60, 64]),
    (0x5c, Banda::G5, &[100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140]),
    (0x74, Banda::G5, &[145, 149, 153, 157, 161, 165]),
];
/// Los primarios de abajo de cada par de 40 MHz; el de arriba es cuatro más.
const PARES_G2: &[u8] = &[1, 2, 3, 4, 5, 6, 7];
const PARES_G5: &[u8] = &[36, 44, 52, 60, 100, 108, 116, 124, 132, 149, 157];

/// Las marcas de la tabla ampliada de potencias.
const POT_VALIDA: u8 = 1 << 0;
const POT_G5: u8 = 1 << 1;
const POT_40: u8 = 1 << 3;

#[derive(Clone, Copy, Debug)]
pub struct CanalFabrica {
    pub banda: Banda,
    pub numero: u8,
    pub limites: u16,
    /// En medios dBm.
    pub medios: i16,
    pub radar: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Fabrica {
    pub mac: Mac,
    pub direcciones: u16,
    pub version: u16,
    /// Versión de la calibración y tensión con que se hizo.
    pub calibracion: u8,
    pub tension: u16,
    pub cristal: [u8; 4],
    pub kelvin: u16,
    pub kelvin_tension: u16,
    pub temperatura: u16,
    /// Tipo, paso y variante de la radio.
    pub radio: (u8, u8, u8),
    pub tx: u8,
    pub rx: u8,
    pub n: bool,
    pub g2: bool,
    pub g5: bool,
    /// Deja tener una red propia junto a la que se está unido.
    pub dos_redes: bool,
    pub canales: Vec<CanalFabrica>,
    /// La potencia más alta que deja, en medios dBm.
    pub medios_max: i16,
}

/// Lee la memoria entera. Deja el chip encendido; lo apaga quien llama.
pub fn leer(t: &mut Transporte, m: &Modelo) -> Result<Vec<u8>, Fallo> {
    t.abrir_chip()?;
    let otp = !m.solo_eeprom() && t.registros().leer32(OTP_GP) & OTP_DEVICE_SELECT != 0;
    let gp = t.registros().leer32(EEPROM_GP);
    let firma = gp & EEPROM_FIRMA;
    if if otp { firma != 1 } else { firma != 2 && firma != 4 } {
        return Err(Fallo::protocolo(format!("la memoria de fábrica ({}) no tiene firma válida: EEPROM_GP {:#010x}", if otp { "OTP" } else { "EEPROM" }, gp)));
    }
    pedir_permiso(t)?;
    let leido = if otp { leer_otp(t, m) } else { leer_eeprom(t) };
    t.registros().cambiar32(HW_IF_CONFIG, IF_EEPROM_SEM, 0);
    leido
}

/// La memoria la comparten el equipo y el firmware de administración.
fn pedir_permiso(t: &Transporte) -> Result<(), Fallo> {
    for _ in 0..PERMISO_INTENTOS {
        t.registros().cambiar32(HW_IF_CONFIG, 0, IF_EEPROM_SEM);
        if espera::hasta(10, || t.registros().leer32(HW_IF_CONFIG) & IF_EEPROM_SEM != 0) {
            return Ok(());
        }
    }
    Err(Fallo::plazo("el permiso para leer la memoria de fábrica"))
}

fn palabra(t: &Transporte, en: usize) -> Result<u16, Fallo> {
    let r = t.registros();
    r.escribir32(EEPROM_REG, (en as u32) << 1 & MASCARA_DIRECCION);
    if !espera::hasta(PALABRA_US, || r.leer32(EEPROM_REG) & EEPROM_LISTO != 0) {
        return Err(Fallo::plazo("leer la memoria de fábrica").en(&format!("byte {:#x}", en)));
    }
    Ok((r.leer32(EEPROM_REG) >> 16) as u16)
}

fn leer_eeprom(t: &Transporte) -> Result<Vec<u8>, Fallo> {
    let mut v = Vec::with_capacity(TAMANO);
    for en in (0..TAMANO).step_by(2) {
        v.extend_from_slice(&palabra(t, en)?.to_le_bytes());
    }
    Ok(v)
}

fn palabra_otp(t: &mut Transporte, en: usize) -> Result<u16, Fallo> {
    let v = palabra(t, en)?;
    let estado = t.registros().leer32(OTP_GP);
    if estado & OTP_ECC_UNCORR != 0 {
        t.registros().cambiar32(OTP_GP, 0, OTP_ECC_UNCORR);
        return Err(Fallo::protocolo(format!("la OTP de fábrica tiene dañado el byte {:#x}", en)));
    }
    if estado & OTP_ECC_CORR != 0 {
        t.registros().cambiar32(OTP_GP, 0, OTP_ECC_CORR);
        t.nota(format!("la OTP de fábrica corrigió un error en el byte {:#x}", en));
    }
    Ok(v)
}

fn leer_otp(t: &mut Transporte, m: &Modelo) -> Result<Vec<u8>, Fallo> {
    t.modificar_prph(reg::APMG_PS_CTRL, 0, APMG_REINICIO_ANALOGICO)?;
    espera::pausa_us(5);
    t.modificar_prph(reg::APMG_PS_CTRL, APMG_REINICIO_ANALOGICO, 0)?;
    if m.otp_directa() {
        t.registros().cambiar32(DBG_LINK_PWR, 0, LINK_PWR_DISABLED);
    }
    t.registros().cambiar32(EEPROM_GP, DUENO, 0);
    // Los errores anotados se borran escribiendo un uno.
    t.registros().cambiar32(OTP_GP, 0, OTP_ECC_CORR | OTP_ECC_UNCORR);
    let desde = if m.otp_directa() { 0 } else { hallar_imagen(t, m)? };
    let mut v = Vec::with_capacity(TAMANO);
    for en in (desde..desde + TAMANO).step_by(2) {
        v.extend_from_slice(&palabra_otp(t, en)?.to_le_bytes());
    }
    Ok(v)
}

/// Cada regrabación encadena un bloque nuevo: su primera palabra apunta al
/// siguiente y vale el último que no está vacío.
fn hallar_imagen(t: &mut Transporte, m: &Modelo) -> Result<usize, Fallo> {
    t.registros().cambiar32(OTP_GP, OTP_ACCESS_MODE, 0);
    let mut enlace = usize::from(palabra_otp(t, 0)?) * 2;
    if enlace == 0 {
        return Err(Fallo::protocolo("la OTP de fábrica está vacía"));
    }
    let mut actual = 0;
    for _ in 0..m.bloques_otp {
        let bloque = actual;
        actual = enlace;
        // Un número de 16 bits por dos: cabe en la dirección de la OTP.
        enlace = usize::from(palabra_otp(t, actual)?) * 2;
        if enlace == 0 {
            return Ok(bloque + 2);
        }
    }
    Err(Fallo::protocolo("la OTP de fábrica no tiene ningún bloque válido"))
}

impl Fabrica {
    pub fn de(d: &[u8], m: &Modelo) -> Result<Fabrica, Fallo> {
        if d.len() < TAMANO {
            return Err(Fallo::protocolo(format!("la memoria de fábrica dio {} bytes", d.len())));
        }
        // Las partes movibles las señala una palabra, contada en palabras.
        let parte = |enlace: usize| usize::from(en16(d, enlace)) * 2;
        let cal = parte(ENLACE_CALIBRACION);
        let regla = parte(ENLACE_REGULATORIO);
        if cal + TEMPERATURA + 2 > TAMANO || regla + 0x92 + 2 * PARES_G5.len() > TAMANO {
            return Err(Fallo::protocolo(format!("la memoria de fábrica señala fuera de sí misma: calibración en {:#x} y canales en {:#x}", cal, regla)));
        }
        let radio = en16(d, RADIO);
        let hay = en16(d, HABILITADO);
        let mut f = Fabrica {
            direcciones: en16(d, DIRECCIONES),
            version: en16(d, VERSION),
            calibracion: en8(d, cal),
            tension: en16(d, cal + 2),
            kelvin: en16(d, cal + KELVIN),
            kelvin_tension: en16(d, cal + KELVIN + 2),
            temperatura: en16(d, cal + TEMPERATURA),
            radio: ((radio & 3) as u8, (radio >> 2 & 3) as u8, (radio >> 4 & 3) as u8),
            tx: (radio >> 8 & 0xf) as u8,
            rx: (radio >> 12 & 0xf) as u8,
            g2: hay & 1 << 4 != 0,
            g5: hay & 1 << 5 != 0,
            n: hay & 1 << 6 != 0 && m.n,
            dos_redes: hay & 1 << 8 != 0,
            ..Fabrica::default()
        };
        if let Some(b) = d.get(DIRECCION..DIRECCION + 6) {
            f.mac.copy_from_slice(b);
        }
        if let Some(b) = d.get(cal + CRISTAL..cal + CRISTAL + 4) {
            f.cristal.copy_from_slice(b);
        }
        if f.mac[0] & 1 != 0 || f.mac == [0; 6] {
            return Err(Fallo::protocolo(format!("la memoria de fábrica trae una dirección que no sirve: {:02x?}", f.mac)));
        }
        if f.version < m.fabrica.0 && f.calibracion < m.fabrica.1 {
            return Err(Fallo::no_soportado(&format!("una memoria de fábrica tan vieja (versión {:#x}, calibración {})", f.version, f.calibracion)));
        }
        if m.antenas.0 != 0 {
            f.tx = m.antenas.0;
        }
        if m.antenas.1 != 0 {
            f.rx = m.antenas.1;
        }
        if f.tx & 7 == 0 || f.rx & 7 == 0 {
            return Err(Fallo::protocolo(format!("la memoria de fábrica no declara antenas: {:#x} y {:#x}", f.tx, f.rx)));
        }
        f.leer_canales(d, regla, m);
        if m.potencia_ampliada() {
            f.subir_potencias(d, parte(ENLACE_POTENCIAS), en16(d, ENLACE_LARGO_POTENCIAS));
        }
        f.medios_max = f.canales.iter().map(|c| c.medios).max().unwrap_or(0);
        Ok(f)
    }

    fn leer_canales(&mut self, d: &[u8], regla: usize, m: &Modelo) {
        for (desde, banda, numeros) in BANDAS {
            if !(if banda == Banda::G2 { self.g2 } else { self.g5 }) {
                continue;
            }
            for (k, n) in numeros.iter().enumerate() {
                let (marcas, dbm) = (en8(d, regla + desde + 2 * k), en8(d, regla + desde + 2 * k + 1) as i8);
                if marcas & VALIDO == 0 {
                    continue;
                }
                // De 40 MHz para abajo mientras no lo diga la tabla de pares.
                let mut limites = limite::SIN_40_ARRIBA | limite::SIN_40_ABAJO | limite::SIN_80 | limite::SIN_160 | limite::SIN_320;
                if marcas & IBSS == 0 || marcas & ACTIVO == 0 {
                    limites |= limite::SOLO_ESCUCHAR;
                }
                if marcas & RADAR != 0 {
                    limites |= limite::RADAR;
                }
                self.canales.push(CanalFabrica { banda, numero: *n, limites, medios: i16::from(dbm) * 2, radar: marcas & RADAR != 0 });
            }
        }
        if !self.n {
            return;
        }
        let (g2, g5) = m.pares();
        for (desde, banda, numeros) in [(Some(g2), Banda::G2, PARES_G2), (g5, Banda::G5, PARES_G5)] {
            let Some(desde) = desde else { continue };
            for (k, n) in numeros.iter().enumerate() {
                if en8(d, regla + desde + 2 * k) & VALIDO == 0 {
                    continue;
                }
                for c in self.canales.iter_mut().filter(|c| c.banda == banda) {
                    if c.numero == *n {
                        c.limites &= !limite::SIN_40_ARRIBA;
                    } else if c.numero == n + 4 {
                        c.limites &= !limite::SIN_40_ABAJO;
                    }
                }
            }
        }
    }

    /// La tabla ampliada: renglones de ocho bytes con lo que admite cada cadena.
    fn subir_potencias(&mut self, d: &[u8], desde: usize, palabras: u16) {
        let renglones = usize::from(palabras) * 2 / 8;
        for k in 0..renglones {
            let Some(r) = d.get(desde + 8 * k..desde + 8 * k + 8) else { break };
            if r[0] & POT_VALIDA == 0 {
                continue;
            }
            let v = |i: usize| i16::from(r[i] as i8);
            let mut medios = 0;
            for cadena in 0..3 {
                if self.tx & 1 << cadena != 0 {
                    medios = medios.max(v(2 + cadena));
                }
            }
            let cadenas = self.tx.count_ones();
            if cadenas == 2 {
                medios = medios.max(v(6));
            }
            if cadenas == 3 {
                medios = medios.max(v(7));
            }
            let banda = if r[0] & POT_G5 != 0 { Banda::G5 } else { Banda::G2 };
            for c in self.canales.iter_mut().filter(|c| c.banda == banda && (r[1] == 0 || r[1] == c.numero)) {
                // La de 40 MHz no dice nada del canal solo.
                if r[0] & POT_40 == 0 {
                    c.medios = c.medios.max(medios);
                }
            }
        }
    }

    pub fn canales_de(&self, banda: Banda) -> Vec<CanalChip> {
        self.canales
            .iter()
            .filter(|c| c.banda == banda)
            .filter_map(|c| Some(CanalChip { mhz: mhz_de(c.banda, c.numero)?, potencia_max: ((c.medios + 1) / 2).clamp(0, 30) as i8, limites: c.limites }))
            .collect()
    }

    pub fn canal(&self, banda: Banda, numero: u8) -> Option<&CanalFabrica> {
        self.canales.iter().find(|c| c.banda == banda && c.numero == numero)
    }
}
