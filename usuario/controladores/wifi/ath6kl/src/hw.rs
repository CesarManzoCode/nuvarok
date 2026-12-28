//! Las versiones de AR6003 y AR6004, lo que cambia entre ellas y las imágenes
//! de firmware de cada una.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::Causa;
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware};
use qualcomm_wifi::archivos::{cuerpo, elementos};
use qualcomm_wifi::le::o32;

pub const OBJETIVO_AR6003: u32 = 3;
pub const OBJETIVO_AR6004: u32 = 5;

#[derive(Clone, Copy)]
pub struct Hw {
    pub version: u32,
    pub nombre: &'static str,
    pub carpeta: &'static str,
    /// Dónde va el dato de placa; 0: lo dice la ROM.
    pub dato_placa: u32,
    pub carga: u32,
    pub placa_extendida: u32,
    pub ram_reservada: u32,
    /// 0: no se escribe.
    pub reloj_hz: u32,
    pub pata_uart: u32,
    pub parche_datos: u32,
    /// Corregir errores de CRC por SDIO.
    pub error_crc: bool,
    /// Dónde arranca la aplicación; 0: lo dice el OTP.
    pub arranque: u32,
    /// El archivo de placa por omisión si no hay `bdata.bin`.
    pub placa_omision: &'static str,
}

const fn hw(version: u32, nombre: &'static str, carpeta: &'static str) -> Hw {
    Hw {
        version,
        nombre,
        carpeta,
        dato_placa: 0,
        carga: 0x1234,
        placa_extendida: 0,
        ram_reservada: 0,
        reloj_hz: 26_000_000,
        pata_uart: 11,
        parche_datos: 0,
        error_crc: false,
        arranque: 0,
        placa_omision: "bdata.bin",
    }
}

const fn ar6004(version: u32, nombre: &'static str, carpeta: &'static str, parche: u32, ram: u32, placa: u32, reloj: u32) -> Hw {
    Hw {
        parche_datos: parche,
        placa_extendida: 0x437000,
        ram_reservada: ram,
        dato_placa: placa,
        reloj_hz: reloj,
        ..hw(version, nombre, carpeta)
    }
}

pub const VERSIONES: [Hw; 7] = [
    Hw {
        parche_datos: 0x57e884,
        carga: 0x543180,
        placa_extendida: 0x57e500,
        ram_reservada: 6912,
        pata_uart: 8,
        error_crc: true,
        arranque: 0x944c00,
        placa_omision: "bdata.SD31.bin",
        ..hw(0x3000_0384, "AR6003 2.0", "ath6k/AR6003/hw2.0")
    },
    Hw {
        parche_datos: 0x57ff74,
        placa_extendida: 0x542330,
        ram_reservada: 512,
        pata_uart: 8,
        error_crc: true,
        placa_omision: "bdata.SD31.bin",
        ..hw(0x3000_0582, "AR6003 2.1.1", "ath6k/AR6003/hw2.1.1")
    },
    Hw { placa_omision: "bdata.DB132.bin", ..ar6004(0x3000_0623, "AR6004 1.0", "ath6k/AR6004/hw1.0", 0x57e884, 19456, 0x433900, 26_000_000) },
    Hw { placa_omision: "bdata.DB132.bin", ..ar6004(0x3000_0001, "AR6004 1.1", "ath6k/AR6004/hw1.1", 0x57e884, 11264, 0x43d400, 40_000_000) },
    ar6004(0x3000_07e8, "AR6004 1.2", "ath6k/AR6004/hw1.2", 0x436ecc, 9216, 0x435c00, 40_000_000),
    ar6004(0x31c8_088a, "AR6004 1.3", "ath6k/AR6004/hw1.3", 0x437860, 7168, 0x436400, 0),
    ar6004(0x31c8_09f8, "AR6004 3.0", "ath6k/AR6004/hw3.0", 0, 7168, 0x436400, 0),
];

pub fn por_version(v: u32) -> Option<Hw> {
    VERSIONES.iter().copied().find(|h| h.version == v)
}

/// Capacidades del firmware (bits del elemento `CAPABILITIES`).
pub mod cap {
    pub const P2P_DUPLEX: u32 = 2;
}

pub struct Imagenes {
    pub otp: Option<Vec<u8>>,
    pub firmware: Vec<u8>,
    pub parche: Option<Vec<u8>>,
    pub placa: Vec<u8>,
    pub capacidades: u64,
    pub version: String,
    pub archivo: String,
}

impl Imagenes {
    /// Las imágenes de `hw`; las del contenedor `fw-N.bin` corrigen sus
    /// direcciones.
    pub fn cargar(fw: &Firmware, hw: &mut Hw, diario: &mut Diario) -> Result<Imagenes, Fallo> {
        let carpeta = hw.carpeta;
        let ruta = |a: &str| format!("{}/{}", carpeta, a);
        let placa = match fw.leer_ya(&ruta("bdata.bin")) {
            Ok(p) => p,
            Err(_) => fw.leer(&ruta(hw.placa_omision))?,
        };
        for n in (2..=5).rev() {
            let nombre = ruta(&format!("fw-{}.bin", n));
            let datos = match fw.leer(&nombre) {
                Ok(d) => d,
                Err(f) if f.causa == Causa::FaltaFirmware => continue,
                Err(f) => return Err(f),
            };
            return Imagenes::de_contenedor(&datos, nombre, placa, hw);
        }
        diario.anotar(format!("sin fw-N.bin en {}: se usan los archivos sueltos", carpeta));
        let (otp, principal) = if hw.arranque != 0 { ("otp.bin.z77", "athwlan.bin.z77") } else { ("otp.bin", "athwlan.bin") };
        let firmware = fw.leer(&ruta(principal))?;
        Ok(Imagenes {
            otp: fw.leer(&ruta(otp)).ok(),
            firmware,
            parche: fw.leer(&ruta("data.patch.bin")).ok(),
            placa,
            capacidades: 0,
            version: String::from("sin versión"),
            archivo: ruta(principal),
        })
    }

    fn de_contenedor(datos: &[u8], nombre: String, placa: Vec<u8>, hw: &mut Hw) -> Result<Imagenes, Fallo> {
        let resto = cuerpo(datos, "QCA-ATH6KL", false, &nombre)?;
        let mut r = Imagenes {
            otp: None,
            firmware: Vec::new(),
            parche: None,
            placa,
            capacidades: 0,
            version: String::new(),
            archivo: nombre,
        };
        for e in elementos(resto, false)? {
            let valor = o32(e.datos, 0);
            match e.id {
                0 => r.version = String::from_utf8_lossy(e.datos).trim_end_matches('\0').into(),
                2 => r.otp = Some(e.datos.to_vec()),
                3 => r.firmware = e.datos.to_vec(),
                4 => r.parche = Some(e.datos.to_vec()),
                5 => hw.ram_reservada = valor,
                6 => {
                    for (i, &b) in e.datos.iter().take(8).enumerate() {
                        r.capacidades |= u64::from(b) << (8 * i);
                    }
                }
                7 => hw.parche_datos = valor,
                8 => hw.dato_placa = valor,
                _ => {}
            }
        }
        if r.firmware.is_empty() {
            return Err(Fallo::protocolo(format!("«{}» no trae la imagen del firmware", r.archivo)));
        }
        Ok(r)
    }
}
